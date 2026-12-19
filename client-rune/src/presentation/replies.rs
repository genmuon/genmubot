//! Reply bubbles follow an execution task and the models that actually ran it.
use crate::model::JsonExt;
use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value, json};

#[derive(Clone, Copy, Default)]
pub(super) struct RunModel<'a> {
    pub(super) phase: usize,
    provider: Option<&'a Value>,
    vendor: Option<&'a Value>,
    model: Option<&'a Value>,
    execution_node: Option<&'a Value>,
}

impl<'a> RunModel<'a> {
    pub(super) fn observe(&mut self, entry: &'a Value) {
        let event = &entry["event"];
        let fallback = event["kind"] == "fallback";
        if !fallback && event["kind"] != "running" {
            return;
        }
        let data = &event["data"];
        let provider = data
            .get("provider")
            .filter(|value| value.is_string())
            .or_else(|| data.get("to").filter(|value| fallback && value.is_string()));
        let field = |key| {
            data.get(key)
                .filter(|value| value.is_string() || value.is_null())
        };
        let next = Self {
            phase: self.phase,
            provider,
            vendor: field("vendor"),
            model: field("model"),
            // A model handoff stays on the computer selected when this turn started.
            execution_node: field("execution_node").or(self.execution_node),
        };
        let changed = [
            (self.provider, next.provider),
            (self.vendor, next.vendor),
            (self.model, next.model),
        ]
        .into_iter()
        .any(|(before, after)| matches!((before, after), (Some(a), Some(b)) if a != b));
        // Old fallback records only have 'from' and 'to', even when the start isn't in history.
        let legacy_change = self.provider.is_none()
            && fallback
            && ((data["from"].is_string() && provider.is_some_and(|to| &data["from"] != to))
                || data["from_vendor"].as_str().unwrap_or("")
                    != data["to_vendor"].as_str().unwrap_or(""));
        if changed || legacy_change {
            *self = Self {
                phase: self.phase + 1,
                ..next
            };
        } else {
            self.provider = next.provider.or(self.provider);
            self.vendor = next.vendor.or(self.vendor);
            self.model = next.model.or(self.model);
            self.execution_node = next.execution_node;
        }
    }

    pub(super) fn label(self, secrets: &[String]) -> Option<Value> {
        let fields = [
            ("provider", self.provider),
            ("vendor", self.vendor),
            ("model", self.model),
            ("execution_node", self.execution_node),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_owned(), super::safe_value(value?, secrets, 0))))
        .collect::<Map<_, _>>();
        (!fields.is_empty()).then_some(Value::Object(fields))
    }
}

pub type ReplyModels = HashMap<String, (usize, Value)>;

pub fn entry_ids(message: &Value) -> impl Iterator<Item = i64> + '_ {
    message["entry"]
        .as_i64()
        .into_iter()
        .chain(message.list("entry_ids").iter().filter_map(Value::as_i64))
}

pub fn has_entry(message: &Value, entry: i64) -> bool {
    message["id"].as_i64() == Some(entry) || entry_ids(message).any(|id| id == entry)
}

pub fn message_key(message: &Value, index: usize) -> String {
    if let Some(id) = message["id"].as_str() {
        format!("message-{id}")
    } else if let Some(id) = message["id"].as_i64() {
        format!("message-{id}")
    } else {
        format!("message-row-{index}")
    }
}

type PositionedRow = (usize, Value);

#[derive(Default)]
struct Reply<'a> {
    prompt: Option<usize>,
    live: Option<(usize, &'a str)>,
    phases: BTreeMap<usize, Vec<PositionedRow>>,
    plan: Option<PositionedRow>,
    ending: Option<PositionedRow>,
}

impl Reply<'_> {
    fn append(
        mut self,
        task: &str,
        run: Option<&(usize, Value)>,
        rows: &mut Vec<(usize, usize, Value)>,
    ) {
        let latest = run.map_or_else(
            || self.phases.last_key_value().map_or(0, |(phase, _)| *phase),
            |(phase, _)| *phase,
        );
        let streaming = self.live.is_some()
            || self.phases.last_key_value().is_some_and(|(_, parts)| {
                parts
                    .iter()
                    .rfind(|(_, part)| part["role"] == "assistant")
                    .is_some_and(|(_, part)| part["streaming"] == true)
            });
        if streaming || self.plan.is_some() || self.ending.is_some() {
            self.phases.entry(latest).or_default();
        }
        for (phase, parts) in self.phases {
            let plan = (phase == latest).then(|| self.plan.take()).flatten();
            let ending = (phase == latest).then(|| self.ending.take()).flatten();
            let live = phase == latest && streaming;
            let anchor = parts.first().or(plan.as_ref()).or(ending.as_ref());
            let Some(position) = self
                .prompt
                .or_else(|| anchor.map(|(index, _)| *index))
                .or_else(|| self.live.map(|(index, _)| index))
            else {
                continue;
            };
            let first_text = parts.iter().find(|(_, part)| part["role"] == "assistant");
            let mut message = first_text.or(parts.first()).map_or_else(
                || {
                    json!({
                        "created_at": anchor.map(|(_, row)| &row["created_at"]),
                        "timestamp": anchor.map(|(_, row)| &row["timestamp"]),
                    })
                },
                |(_, part)| part.clone(),
            );
            message["id"] = json!(format!("reply:{task}:{phase}"));
            message["task_id"] = json!(task);
            message["role"] = json!("assistant");
            message.as_object_mut().unwrap().remove("file");
            message["streaming"] = json!(live);
            if message["speaker"].is_null()
                && let Some((_, member)) = self.live
            {
                message["speaker"] = json!(member);
            }
            if phase == latest
                && let Some((_, label)) = run
            {
                message["run"] = label.clone();
            }
            if let Some(entry) = first_text
                .and_then(|(_, part)| part["entry"].as_i64())
                .or_else(|| parts.iter().find_map(|(_, part)| part["entry"].as_i64()))
            {
                message["entry"] = json!(entry);
            }
            message["entry_ids"] = json!(
                parts
                    .iter()
                    .filter_map(|(_, part)| part["id"].as_i64())
                    .filter(|id| message["entry"].as_i64() != Some(*id))
                    .collect::<Vec<_>>()
            );
            let mut files = Vec::new();
            let mut merged_receipt = None;
            let parts = parts
                .into_iter()
                .filter_map(|(_, mut part)| {
                    if let Some(clean) = super::safe_memory_receipt(&part["memory_receipt"], &[]) {
                        super::merge_memory_receipt(&mut merged_receipt, clean);
                    }
                    if part["role"] == "file" {
                        files.push(part["file"].take());
                        None
                    } else {
                        Some(part)
                    }
                })
                .collect::<Vec<_>>();
            if let Some(receipt) = merged_receipt {
                message["memory_receipt"] = receipt;
            } else {
                message.as_object_mut().unwrap().remove("memory_receipt");
            }
            let (items, field) = if parts.is_empty() {
                (&files, "filename")
            } else {
                (&parts, "text")
            };
            message["text"] = json!(
                items
                    .iter()
                    .filter_map(|item| item[field].as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n")
            );
            if !files.is_empty() {
                message["attachments"] = json!(files);
            }
            // Keep each engine message's Markdown boundaries, including any code fences.
            let count = parts.len();
            if count > 0 || message["attachments"].is_array() {
                message["parts"] =
                    json!(
                    parts.into_iter().enumerate().map(|(index, mut part)| json!({
                        "id": part["id"].take(), "text": part["text"].take(),
                        "streaming": live && index + 1 == count && part["streaming"] == true,
                    })).collect::<Vec<_>>()
                );
            }
            if let Some((_, mut plan)) = plan {
                message["steps"] = plan["steps"].take();
                message["activity"] = plan["activity"].take();
                message["run_steps"] = plan["run_steps"].take();
                if !plan["thinking"].is_null() {
                    message["thinking"] = plan["thinking"].take();
                }
            }
            if let Some((_, mut ending)) = ending {
                message["end_note"] = ending["text"].take();
                if let Some(detail) = ending.get_mut("detail") {
                    message["end_detail"] = detail.take();
                }
                message["failed"] = ending["failed"].take();
                message["retryable"] = ending["retryable"].take();
                message["end_continue"] = ending["continue"].take();
            }
            rows.push((position, phase + 1, message));
        }
    }
}

/// Each reply stays below its own prompt. A queued or steering message already has a task of
/// its own, so it gets its own reply only when that task starts.
pub fn reply_bubbles(
    rows: Vec<Value>,
    thinking: &[(String, String, String)],
    models: &ReplyModels,
) -> Vec<Value> {
    let mut replies = HashMap::<String, Reply>::new();
    for (index, (task, member, _)) in thinking.iter().enumerate() {
        if !task.is_empty() {
            replies.entry(task.clone()).or_default().live = Some((rows.len() + index, member));
        }
    }
    let mut shown = Vec::with_capacity(rows.len());
    for (index, row) in rows.into_iter().enumerate() {
        if let Some(task) = row.str_nonempty("task_id") {
            let reply = replies.entry(task.to_owned()).or_default();
            match row["role"].as_str() {
                Some("user") => {
                    reply.prompt.get_or_insert(index);
                    // One uninterrupted answer stays below all its accepted
                    // instructions, even when it was already streaming.
                    if let Some(parent) = row["follow_up_to"].as_str() {
                        replies.entry(parent.to_owned()).or_default().prompt = Some(index);
                    }
                }
                Some("assistant" | "file")
                    if row["notice"] != true && row["origin"] != "notice" =>
                {
                    let phase = row["model_phase"].as_u64().unwrap_or_default() as usize;
                    reply.phases.entry(phase).or_default().push((index, row));
                    continue;
                }
                Some("assistant")
                    if row["id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("ending:")) =>
                {
                    reply.ending = Some((index, row));
                    continue;
                }
                Some("plan") => {
                    reply.plan = Some((index, row));
                    continue;
                }
                _ => {}
            }
        }
        shown.push((index, 0, row));
    }
    for (task, reply) in replies {
        reply.append(&task, models.get(&task), &mut shown);
    }
    shown.sort_by_key(|(index, after, _)| (*index, *after));
    shown.into_iter().map(|(_, _, row)| row).collect()
}
