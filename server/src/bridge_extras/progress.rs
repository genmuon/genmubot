//! Same decisions on both native tool loops. No call IDs, arguments or
//! tool output are retained in the progress window or timing metadata.
use serde_json::{json, Value};
use std::{
    future::Future,
    hash::{DefaultHasher, Hash, Hasher},
    time::{Duration, Instant},
};

/// Insert only at a complete, saved tool boundary. Keep a failed or edited
/// offer on the ordinary queue, and never expose the receipt to the model.
pub(crate) async fn follow_up<T>(
    proxy: Option<&crate::tool_proxy::ProxyConfig>,
    history: &mut Vec<T>,
    user: impl FnOnce(String) -> T,
    save: impl Fn(&[T]) -> Result<(), String>,
) -> Result<bool, String> {
    let Some(proxy) = proxy else { return Ok(false) };
    let Some(input) = proxy.follow_up(false).await else {
        return Ok(false);
    };
    history.push(user(input.text));
    if save(history).is_err() {
        history.pop();
        let _ = proxy.acknowledge(&input.receipt, false).await;
        return Ok(false);
    }
    // A lost reply can follow a successful commit. Only an explicit rejection
    // can undo an input already saved in the native conversation.
    if proxy.acknowledge(&input.receipt, true).await == Some(false) {
        history.pop();
        save(history)?;
        return Ok(false);
    }
    Ok(true)
}

const CHANGE: &str = "No progress: identical operations keep returning the same observation. Change the approach and revise any active task plan. If blocked, describe the blocker. Do not repeat a write.";
pub(crate) const STOP: &str = "No progress after repeated identical tool results. Stopped to avoid more calls. Check the last result before continuing.";
pub(crate) const REVISE: &str = "A tool failed. Check what actually completed, revise any active task plan, and use a different approach if necessary. Verify uncertain writes before retrying.";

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

// A 429 alone does not distinguish a spend cap from a burst. Pass only a
// known category to the client, without the project or account details.
pub(crate) fn limit_reason(body: &str) -> Option<&'static str> {
    let parsed = serde_json::from_str::<Value>(body).ok()?;
    let root = parsed.get(0).unwrap_or(&parsed);
    let error = &root["error"];
    ["code", "type"]
        .into_iter()
        .find_map(|field| match error[field].as_str()? {
            "insufficient_quota"
            | "credit_balance_exhausted"
            | "organization_spend_limit_exceeded"
            | "project_spend_limit_exceeded"
            | "api_key_spend_limit_exceeded"
            | "organization_usage_limit_exceeded" => Some("insufficient_quota"),
            "rate_limit_exceeded" | "rate_limit_error" => Some("rate_limit_exceeded"),
            _ => None,
        })
}

/// Overloads and brief outages that providers expect clients to retry. A 429 can
/// still be a hard cap, which `rate_limit_delay` refuses.
pub(crate) fn transient_status(status: u16) -> bool {
    matches!(status, 429 | 500 | 502 | 503 | 504 | 529)
}

fn parse_retry_after(raw: &str, now: std::time::SystemTime) -> Option<Duration> {
    let trimmed = raw.trim();
    if let Ok(secs) = trimmed.parse::<f64>() {
        return Duration::try_from_secs_f64(secs).ok();
    }
    let target = chrono::DateTime::parse_from_rfc2822(trimmed).ok()?;
    let now_secs = now
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs_f64();
    let target_secs = target.timestamp() as f64 + f64::from(target.timestamp_subsec_nanos()) * 1e-9;
    Duration::try_from_secs_f64((target_secs - now_secs).max(0.0)).ok()
}

// Retry only an HTTP refusal or a connection that never opened, before any streamed output
// or tool dispatch. Never shorten a provider's minimum wait or replay the entire agent turn.
fn rate_limit_delay(
    attempt: u8,
    after: Option<&reqwest::header::HeaderValue>,
    body: &str,
) -> Option<Duration> {
    rate_limit_delay_at(attempt, after, body, std::time::SystemTime::now())
}

fn rate_limit_delay_at(
    attempt: u8,
    after: Option<&reqwest::header::HeaderValue>,
    body: &str,
    now: std::time::SystemTime,
) -> Option<Duration> {
    if attempt >= 2 || limit_reason(body) == Some("insufficient_quota") {
        return None;
    }
    let lower = body.to_ascii_lowercase();
    if [
        "perday",
        "per day",
        "daily limit",
        "limit: 0,",
        "insufficient_quota",
        "billing_hard_limit_reached",
    ]
    .iter()
    .any(|hint| lower.contains(hint))
    {
        return None;
    }
    let seconds = |s: &str| Duration::try_from_secs_f64(s.trim().parse().ok()?).ok();
    let mut delay = Duration::from_secs(1 << attempt);
    if let Some(parsed) = after
        .and_then(|value| value.to_str().ok())
        .and_then(|raw| parse_retry_after(raw, now))
    {
        delay = delay.max(parsed);
    }
    if let Ok(parsed) = serde_json::from_str::<Value>(body) {
        let root = parsed.get(0).unwrap_or(&parsed);
        for rule in root["error"]["details"].as_array().into_iter().flatten() {
            if let Some(hint) = rule.get("retryDelay") {
                delay = delay.max(seconds(hint.as_str()?.strip_suffix('s')?)?);
            }
        }
    }
    (delay <= Duration::from_secs(30)).then_some(delay)
}

pub(crate) struct ModelCall {
    start: Instant,
    rate_retries: u8,
    pub requests: u32,
}

impl ModelCall {
    pub fn start() -> Self {
        Self {
            start: Instant::now(),
            requests: 0,
            rate_retries: 0,
        }
    }

    pub async fn retry_rate_limit(
        &mut self,
        after: Option<&reqwest::header::HeaderValue>,
        body: &str,
    ) -> bool {
        let Some(delay) = rate_limit_delay(self.rate_retries, after, body) else {
            return false;
        };
        self.rate_retries += 1;
        tokio::time::sleep(delay).await;
        true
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
/// The hint a failed round appended is left out, so the result's own tail stays.
pub(crate) fn excerpt(text: &str) -> String {
    let text = [REVISE, CHANGE]
        .into_iter()
        .find_map(|hint| text.strip_suffix(&format!("\n\n[{hint}]")))
        .unwrap_or(text);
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

/// A Gemini response as text for an excerpt, without the hint a failed round
/// added to it. A tool's own `hint` field is kept.
#[cfg(test)]
pub(crate) fn without_hint(response: &Value) -> String {
    match (response, response["hint"].as_str()) {
        (Value::Object(fields), Some(REVISE | CHANGE)) => {
            let mut fields = fields.clone();
            fields.remove("hint");
            Value::Object(fields).to_string()
        }
        _ => response.to_string(),
    }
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

    #[test]
    fn limit_wait_respects_both_minima_and_skips_hard_caps() {
        use reqwest::header::HeaderValue;
        let wait = |n, header, body: &str| {
            let h = HeaderValue::from_static(header);
            rate_limit_delay(n, Some(&h), body)
        };
        let google = r#"{"error":{"details":[{"retryDelay":"3.5s"}]}}"#;
        assert_eq!(wait(0, "2", google), Some(Duration::from_millis(3500)));
        assert_eq!(wait(1, "5", google), Some(Duration::from_secs(5)));
        assert_eq!(wait(1, "0", "busy"), Some(Duration::from_secs(2)));
        assert_eq!(wait(2, "0", "busy"), None);
        assert_eq!(wait(0, "61", google), None);
        // Unparseable Retry-After falls back to exponential backoff / body retryDelay.
        assert_eq!(
            wait(0, "invalid", google),
            Some(Duration::from_millis(3500))
        );
        assert_eq!(wait(1, "invalid", "busy"), Some(Duration::from_secs(2)));
        for error in [
            json!({"code":"insufficient_quota"}),
            json!({"type":"project_spend_limit_exceeded"}),
            json!({"details":[{"violations":[{"quotaId":"RequestsPerDayPerProject"}]}]}),
            json!({"details":[{"retryDelay":"90s"}]}),
        ] {
            assert_eq!(wait(0, "1", &json!({"error":error}).to_string()), None);
        }
        // Gemini array-wrapped error payloads are unwrapped cleanly.
        let array_retry = r#"[{"error":{"details":[{"retryDelay":"4.5s"}]}}]"#;
        assert_eq!(
            rate_limit_delay(0, None, array_retry),
            Some(Duration::from_millis(4500))
        );
        let array_quota = r#"[{"error":{"code":"insufficient_quota"}}]"#;
        assert_eq!(limit_reason(array_quota), Some("insufficient_quota"));
        assert_eq!(rate_limit_delay(0, None, array_quota), None);
        assert_eq!(
            limit_reason(r#"[{"error":{"type":"rate_limit_error"}}]"#),
            Some("rate_limit_exceeded")
        );

        // RFC 9110 HTTP-date Retry-After is parsed against current time and honors the 30s cap.
        let fixed_now = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let ten_secs = HeaderValue::from_static("Tue, 14 Nov 2023 22:13:30 GMT");
        assert_eq!(
            rate_limit_delay_at(0, Some(&ten_secs), "busy", fixed_now),
            Some(Duration::from_secs(10))
        );
        let sixty_secs = HeaderValue::from_static("Tue, 14 Nov 2023 22:14:20 GMT");
        assert_eq!(
            rate_limit_delay_at(0, Some(&sixty_secs), "busy", fixed_now),
            None
        );
        let in_past = HeaderValue::from_static("Tue, 14 Nov 2023 22:13:00 GMT");
        assert_eq!(
            rate_limit_delay_at(0, Some(&in_past), "busy", fixed_now),
            Some(Duration::from_secs(1))
        );
    }

    #[tokio::test]
    async fn only_an_explicit_rejection_can_undo_an_already_saved_follow_up() {
        use crate::tool_proxy::{ToolLease, CHECKPOINT};
        for (ack, accepted) in [
            (json!(false), false),
            (json!(true), true),
            (Value::Null, true),
        ] {
            let lease = ToolLease::start(
                json!([]),
                std::sync::Arc::new(move |name, body| {
                    assert_eq!(name, CHECKPOINT);
                    let response = if body["wait"] == false {
                        json!({"receipt":"input","text":"extra"})
                    } else {
                        assert_eq!(body["received"], "input");
                        ack.clone()
                    };
                    Box::pin(async move { Ok(response) })
                }),
                None,
            )
            .await
            .unwrap();
            let mut history = vec![String::from("initial")];
            let saved = std::cell::RefCell::new(Vec::new());
            let included = follow_up(
                Some(lease.config()),
                &mut history,
                |text| text,
                |next| {
                    *saved.borrow_mut() = next.to_vec();
                    Ok(())
                },
            )
            .await
            .unwrap();
            assert_eq!(included, accepted);
            assert_eq!(history.len(), 1 + usize::from(accepted));
            assert_eq!(history, saved.into_inner());
        }
    }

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

    proptest! {
        // Compaction quotes an older result without the hint its failed round
        // added, so an error keeps its tail and a JSON result keeps its fields.
        // A Gemini tool's own `hint` field is kept.
        #[test]
        fn a_progress_hint_never_changes_an_excerpt(
            text in prop_oneof![
                any::<String>(),
                ".{0,900}".prop_map(|log| format!("{log}\ntest result: FAILED\n[exit code: 101]")),
                ".{0,900}".prop_map(|log| json!({"log":log,"receipt":"r-42","status":"executed"}).to_string()),
            ],
            own_hint in prop::option::of(any::<String>()),
        ) {
            let mut response = json!({"exit_code":1,"stderr":&text});
            if let Some(own) = own_hint {
                response["hint"] = json!(own);
            }
            for hint in [REVISE, CHANGE] {
                prop_assert_eq!(excerpt(&format!("{text}\n\n[{hint}]")), excerpt(&text));
                // Stored as the Gemini runner does, where a tool's own `hint` wins.
                let mut hinted = response.clone();
                hinted.as_object_mut().unwrap().entry("hint").or_insert(hint.into());
                prop_assert_eq!(without_hint(&hinted), response.to_string());
            }
        }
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
