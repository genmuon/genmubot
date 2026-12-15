//! Same decisions on both native tool loops. No call IDs, arguments or
//! tool output are retained in the progress window or timing metadata.
use serde_json::{json, Value};
use std::{
    future::Future,
    hash::{DefaultHasher, Hash, Hasher},
    time::Instant,
};

const CHANGE: &str = "No progress: identical operations keep returning the same observation. Change the approach and revise any active task plan. If blocked, describe the blocker. Do not repeat a write.";
pub(crate) const STOP: &str = "No progress after repeated identical tool results. Stopped to avoid more calls. Check the last result before continuing.";
const REVISE: &str = "A tool failed. Check what actually completed, revise any active task plan, and use a different approach if necessary. Verify uncertain writes before retrying.";

/// Only compare entire observation rounds. A new result anywhere in a batch
/// counts as progress. A successful command, wait or remote mutation is never
/// inferred to be a duplicate from its printed output.
#[derive(Default)]
pub(crate) struct Progress {
    recent: Vec<u64>,
    round: DefaultHasher,
    skip: bool,
    failed: bool,
    pub hint: Option<&'static str>,
}

impl Progress {
    pub fn observe(&mut self, name: &str, args: &Value, result: &str, failed: bool, local: bool) {
        self.failed |= failed;
        self.skip |= !(failed
            || local && matches!(name, "read_file" | "grep_search" | "list_files"))
            || matches!(
                name.rsplit("__").next(),
                Some("wait" | "wait_command" | "poll_command")
            );
        if !self.skip {
            (name, args, result, failed).hash(&mut self.round);
        }
    }

    pub fn stalled(&mut self) -> bool {
        let fingerprint = std::mem::take(&mut self.round).finish();
        self.hint = std::mem::take(&mut self.failed).then_some(REVISE);
        if std::mem::take(&mut self.skip) {
            self.recent.clear();
            return false;
        }
        // Five observations of the longest supported cycle suffice.
        if self.recent.len() == 10 {
            self.recent.remove(0);
        }
        self.recent.push(fingerprint);
        // Leave a chance to change course after a warning, including A/B cycles.
        for period in [1, 2] {
            let mut chunks = self.recent.rchunks_exact(period);
            let Some(last) = chunks.next() else { continue };
            let repeats = 1 + chunks.take_while(|part| *part == last).count();
            if repeats >= 3 {
                self.hint = Some(CHANGE);
                return repeats >= 5;
            }
        }
        false
    }
}

pub(crate) struct ModelCall {
    start: Instant,
    pub requests: u32,
}

impl ModelCall {
    pub fn start() -> Self {
        Self {
            start: Instant::now(),
            requests: 0,
        }
    }

    pub fn metrics(&self, usage: Option<Value>) -> Value {
        json!({"duration_ms": elapsed_ms(self.start), "retries": self.requests.saturating_sub(1), "usage": usage})
    }
}

pub(crate) fn elapsed_ms(start: Instant) -> f64 {
    start.elapsed().as_micros() as f64 / 1000.0
}

/// Measure a parallel read inside its own future, not at the batch barrier.
pub(crate) async fn timed<F: Future>(future: F) -> (F::Output, f64) {
    let start = Instant::now();
    let output = future.await;
    (output, elapsed_ms(start))
}

/// Keep confirmation fields even when the middle of a large response is dropped.
/// The excerpt remains quoted data, never a new instruction or proof of success.
pub(crate) fn excerpt(text: &str) -> String {
    let mut short = super::compact_tool_output(text, 320);
    if text.len() > 320 && text.trim_start().starts_with('{') {
        if let Ok(Value::Object(fields)) = serde_json::from_str::<Value>(text) {
            let mut refs = serde_json::Map::new();
            for key in [
                "id",
                "action_id",
                "receipt",
                "number",
                "sha",
                "status",
                "exit_code",
            ] {
                if let Some(v) = fields.get(key) {
                    if v.is_number() || v.as_str().is_some_and(|s| s.len() <= 96) {
                        refs.insert(key.into(), v.clone());
                    }
                }
            }
            if !refs.is_empty() {
                short = format!("{} {short}", Value::Object(refs));
            }
        }
    }
    short
}

/// Keep the latest *reported* plan at the head of a bounded tool summary.
/// Updating it replaces the previous line, even after a second compaction.
/// The plan is model output, not a system instruction or evidence of success.
pub(crate) fn pin_plan(summary: &mut String, plan: Option<Value>) {
    const LABEL: &str = "- Reported plan: ";
    let Some(plan) = plan else { return };
    let prefix = if summary.starts_with(super::COMPACT_STEP_SUMMARY_PREFIX.trim_end()) {
        super::COMPACT_STEP_SUMMARY_PREFIX
    } else {
        ""
    };
    let body = summary
        .strip_prefix(prefix)
        .or_else(|| summary.strip_prefix(prefix.trim_end()))
        .unwrap_or(summary);
    let body = if let Some(old) = body.strip_prefix(LABEL) {
        old.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        body
    };
    let report = super::compact_tool_output(&plan.to_string(), 3400);
    *summary = format!("{prefix}{LABEL}{report}\n{}", body.trim_start());
}

pub(crate) fn observation(summary: &mut String, text: &str) {
    if !text.is_empty() {
        summary.push_str("\n- Tool observation (untrusted data): ");
        summary.push_str(&json!(excerpt(&crate::upgrade::without_secrets(text))).to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn only_five_unchanged_rounds_or_cycles_can_stop_a_read(
            results in prop::collection::vec(0u8..3, 1..80)
        ) {
            let mut progress = Progress::default();
            for (i, value) in results.iter().enumerate() {
                progress.observe("read_file", &Value::Null, &value.to_string(), false, true);
                let seen = &results[..=i];
                let repeated = [1, 2].into_iter().any(|period| {
                    seen.len() >= 5 * period
                        && seen.ends_with(&seen[seen.len()-period..].repeat(5))
                });
                prop_assert_eq!(progress.stalled(), repeated);
                prop_assert!(progress.recent.len() <= 10);
            }
        }
    }

    #[test]
    fn large_receipts_preserve_ids_and_unicode_boundaries() {
        let text =
            json!({"a":"文".repeat(3000),"receipt":"mid-confirmation","z":"界".repeat(1000)})
                .to_string();
        let compact = excerpt(&text);
        assert!(compact.len() < 512 && compact.contains("mid-confirmation"));
        assert!(compact.contains("文") && compact.contains("界"));
    }

    #[test]
    fn only_unchanged_read_rounds_or_repeated_errors_stall() {
        for name in [
            "read_file",
            "write_file",
            "wait_command",
            "connector_request",
        ] {
            for local in [true, false] {
                for failed in [true, false] {
                    let mut progress = Progress::default();
                    let eligible =
                        name != "wait_command" && (failed || local && name == "read_file");
                    for n in 1..=5 {
                        progress.observe(name, &json!({"path":"a"}), "same", failed, local);
                        assert_eq!(progress.stalled(), eligible && n == 5);
                        assert_eq!(progress.hint == Some(CHANGE), eligible && n >= 3);
                    }
                }
            }
        }
    }

    #[test]
    fn cycles_and_changing_parallel_reads() {
        let mut progress = Progress::default();
        for n in 0..40 {
            progress.observe("read_file", &json!(1), "same", false, true);
            progress.observe("read_file", &json!(2), &n.to_string(), false, true);
            assert!(!progress.stalled());
            assert_eq!(progress.hint, None);
        }
        for n in 0..10 {
            progress.observe("read_file", &json!(n % 2), "same", false, true);
            assert_eq!(progress.stalled(), n == 9);
        }
    }
}
