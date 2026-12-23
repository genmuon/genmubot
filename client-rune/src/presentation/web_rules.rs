use super::{Value, json, replies::RunModel, string, t};
use crate::model::JsonExt;
use std::collections::{BTreeMap, HashMap, HashSet};

fn envelope(value: &Value) -> Option<Value> {
    let mut value = value.clone();
    for _ in 0..16 {
        match value {
            Value::Object(_) => return Some(value),
            Value::String(ref text) => value = serde_json::from_str(text).ok()?,
            _ => return None,
        }
    }
    None
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|value| value != 0.0),
        Value::String(value) => !value.is_empty(),
        _ => true,
    }
}

fn has_error(value: &Value) -> bool {
    value["is_error"] == true
        || truthy(&value["error"])
        || match &value["errors"] {
            Value::Array(errors) => !errors.is_empty(),
            value => truthy(value),
        }
}

fn kind(entry: &Value) -> &str {
    string(&entry["event"], "kind")
}

fn output(entry: &Value) -> Option<Value> {
    (kind(entry) == "output")
        .then(|| envelope(&entry["event"]["data"]))
        .flatten()
}

// messageText is used only to detect duplicate terminal snapshots. It
// deliberately does not decide which arbitrary CLI values may become conversation.
fn message_text(value: &Value) -> String {
    match value {
        Value::String(text) => serde_json::from_str::<Value>(text)
            .ok()
            .map(|value| message_text(&value))
            .unwrap_or_else(|| text.clone()),
        Value::Array(values) => values
            .iter()
            .map(message_text)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(fields) => {
            for key in ["text", "result"] {
                if let Some(text) = fields.get(key).and_then(Value::as_str) {
                    return text.to_owned();
                }
            }
            for key in ["content", "message", "item", "delta"] {
                if let Some(value) = fields.get(key).filter(|value| truthy(value)) {
                    let text = message_text(value);
                    if !text.is_empty() {
                        return text;
                    }
                }
            }
            String::new()
        }
        _ => String::new(),
    }
}

fn text_content(message: &Value) -> String {
    message
        .list("content")
        .iter()
        .filter_map(|block| {
            let block = envelope(block)?;
            (block["type"] == "text")
                .then(|| block["text"].as_str().map(str::to_owned))
                .flatten()
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn assistant_id(entry: &Value) -> Option<Option<String>> {
    let value = output(entry)?;
    if value["type"] != "assistant" || has_error(&value) {
        return None;
    }
    let message = envelope(&value["message"])?;
    if message_text(&message).trim().is_empty() {
        return None;
    }
    Some(message["id"].as_str().map(str::to_owned))
}

fn success_result(entry: &Value) -> bool {
    output(entry).is_some_and(|value| {
        value["type"] == "result" && value["subtype"] == "success" && !has_error(&value)
    })
}

fn non_text(kind: &str) -> bool {
    matches!(
        kind,
        "thinking" | "redacted_thinking" | "tool_use" | "server_tool_use"
    )
}

type Execution<'a> = (&'a str, usize);

pub(super) struct Presented<'a> {
    pub(super) rows: Vec<(Value, RunModel<'a>)>,
    pub(super) models: HashMap<&'a str, RunModel<'a>>,
}

struct Stream<'a> {
    anchor: Value,
    position: usize,
    model: RunModel<'a>,
    blocks: BTreeMap<i64, (String, String)>,
    open_block: Option<i64>,
    authoritative: bool,
}

// presentChatEntries: preserve the first frame's position, merge text blocks by their
// documented indices, replace them with SDK snapshots, and hide duplicate success lines.
pub(super) fn present(entries: &[Value]) -> Presented<'_> {
    let mut rows = Vec::new();
    let mut models = HashMap::<&str, RunModel<'_>>::new();
    let mut streams = HashMap::<(Execution<'_>, String), Stream<'_>>::new();
    let mut current = HashMap::<Execution<'_>, (Execution<'_>, String)>::new();
    let mut seen = HashSet::new();
    for entry in entries {
        let task = string(entry, "task_id");
        if !seen.insert((task, entry["id"].to_string())) {
            continue;
        }
        let model = models.entry(task).or_default();
        model.observe(kind(entry), &entry["event"]["data"]);
        let model = *model;
        let execution = (task, model.phase);
        let value = output(entry);
        if let Some(value) = value.as_ref().filter(|value| {
            value["type"] == "stream_event" && !task.is_empty() && !has_error(value)
        }) && let Some(frame) = envelope(&value["event"]).filter(|frame| !has_error(frame))
        {
            let frame_kind = string(&frame, "type");
            if frame_kind == "message_start"
                && let Some(message) = envelope(&frame["message"])
                && let Some(id) = message["id"].as_str()
            {
                let key = (execution, id.to_owned());
                if !streams.contains_key(&key) {
                    streams.insert(
                        key.clone(),
                        Stream {
                            anchor: entry.clone(),
                            position: rows.len(),
                            model,
                            blocks: BTreeMap::new(),
                            open_block: None,
                            authoritative: false,
                        },
                    );
                    rows.push(None);
                }
                current.insert(execution, key);
                continue;
            }
            if let Some(stream) = current.get(&execution).and_then(|key| streams.get_mut(key)) {
                if frame_kind == "content_block_start"
                    && let (Some(index), Some(block)) =
                        (frame["index"].as_i64(), envelope(&frame["content_block"]))
                {
                    let block_kind = string(&block, "type");
                    if block_kind == "text" || non_text(block_kind) {
                        stream.blocks.insert(
                            index,
                            (block_kind.to_owned(), string(&block, "text").to_owned()),
                        );
                        stream.open_block = Some(index);
                        continue;
                    }
                }
                if frame_kind == "content_block_delta"
                    && let (Some(index), Some(delta)) =
                        (frame["index"].as_i64(), envelope(&frame["delta"]))
                    && let Some(block) = stream.blocks.get_mut(&index)
                {
                    if block.0 == "text"
                        && delta["type"] == "text_delta"
                        && let Some(text) = delta["text"].as_str()
                    {
                        block.1.push_str(text);
                        continue;
                    }
                    if non_text(&block.0)
                        && matches!(
                            string(&delta, "type"),
                            "thinking_delta" | "signature_delta" | "input_json_delta"
                        )
                    {
                        continue;
                    }
                }
                if frame_kind == "content_block_stop" {
                    stream.open_block = None;
                    continue;
                }
            }
            if frame_kind == "message_stop" {
                current.remove(&execution);
                continue;
            }
            if matches!(frame_kind, "message_delta" | "ping") {
                continue;
            }
        }
        if let Some(value) = value.as_ref() {
            if value["type"] == "item.completed"
                && !task.is_empty()
                && let Some(item) =
                    envelope(&value["item"]).filter(|item| item["type"] == "agent_message")
                && let (Some(id), Some(text)) = (item["id"].as_str(), item["text"].as_str())
                && let Some(stream) = streams.get_mut(&(execution, id.to_owned()))
            {
                stream.blocks = BTreeMap::from([(0, ("text".into(), text.to_owned()))]);
                stream.authoritative = true;
                continue;
            }
            if value["type"] == "assistant"
                && !task.is_empty()
                && !has_error(value)
                && let Some(message) = envelope(&value["message"])
            {
                let content = message["content"].as_array().cloned().unwrap_or_default();
                let text = text_content(&message);
                if let Some(stream) = message["id"]
                    .as_str()
                    .and_then(|id| streams.get_mut(&(execution, id.to_owned())))
                    .filter(|_| !text.is_empty())
                {
                    if let (1, Some(index)) = (content.len(), stream.open_block) {
                        stream.blocks.insert(index, ("text".into(), text));
                    } else {
                        for (index, block) in content.iter().enumerate() {
                            if let Some(block) =
                                envelope(block).filter(|block| block["type"] == "text")
                                && let Some(text) = block["text"].as_str()
                            {
                                stream
                                    .blocks
                                    .insert(index as i64, ("text".into(), text.to_owned()));
                            }
                        }
                    }
                    stream.authoritative = true;
                    continue;
                }
                if text.is_empty()
                    && !content.is_empty()
                    && content.iter().all(|block| {
                        envelope(block).is_some_and(|block| non_text(string(&block, "type")))
                    })
                {
                    continue;
                }
            }
        }
        rows.push(Some((entry.clone(), model)));
    }
    let mut authoritative = HashSet::new();
    for ((execution, id), stream) in &streams {
        let text = stream
            .blocks
            .values()
            .filter(|(kind, _)| kind == "text")
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if text.is_empty() {
            continue;
        }
        if stream.authoritative {
            authoritative.insert(*execution);
        }
        let mut row = stream.anchor.clone();
        row["assistantText"] = json!(text);
        row["event"]["data"] = if stream.authoritative {
            json!({"type":"assistant","message":{"id":id,"content":[{"type":"text","text":text}]}})
        } else {
            json!({"text":text})
        };
        rows[stream.position] = Some((row, stream.model));
    }
    let mut snapshots = HashMap::new();
    let mut hidden = HashSet::new();
    for (index, (entry, model)) in rows
        .iter()
        .enumerate()
        .filter_map(|(index, row)| row.as_ref().map(|row| (index, row)))
    {
        let task = string(entry, "task_id");
        let execution = (task, model.phase);
        if let Some(id) = assistant_id(entry).filter(|_| !task.is_empty()) {
            authoritative.insert(execution);
            if let Some(id) = id
                && let Some(previous) = snapshots.insert((execution, id), index)
            {
                hidden.insert(previous);
            }
        }
    }
    let fallback = rows
        .iter()
        .flatten()
        .filter_map(|(entry, model)| {
            let execution = (string(entry, "task_id"), model.phase);
            (success_result(entry)
                && !message_text(&entry["event"]["data"]).trim().is_empty()
                && !authoritative.contains(&execution))
            .then_some(execution)
        })
        .collect::<HashSet<_>>();
    for ((execution, _), stream) in &streams {
        if !stream.authoritative && fallback.contains(execution) {
            hidden.insert(stream.position);
        }
    }
    // The sets borrow task ids from the rows. Only the skipped indices need to outlive them.
    for (index, row) in rows.iter().enumerate() {
        if let Some((entry, model)) = row {
            let task = string(entry, "task_id");
            if !task.is_empty()
                && authoritative.contains(&(task, model.phase))
                && success_result(entry)
            {
                hidden.insert(index);
            }
        }
    }
    Presented {
        rows: rows
            .into_iter()
            .enumerate()
            .filter_map(|(index, row)| row.filter(|_| !hidden.contains(&index)))
            .collect(),
        models,
    }
}

pub fn dialogue(entry: &Value) -> Option<String> {
    if kind(entry) != "output" {
        return None;
    }
    if let Some(text) = entry["assistantText"].as_str() {
        return Some(text.to_owned());
    }
    let value = output(entry).filter(|value| !has_error(value))?;
    if value["type"] == "assistant"
        && let Some(message) = envelope(&value["message"])
    {
        let text = text_content(&message);
        if !text.is_empty() {
            return Some(text);
        }
    }
    if let Some(item) = envelope(&value["item"]).filter(|item| item["type"] == "agent_message")
        && let Some(text) = item["text"].as_str()
    {
        return Some(text.to_owned());
    }
    (value["type"] == "result" && value["subtype"] == "success")
        .then(|| value["result"].as_str().map(str::to_owned))
        .flatten()
}

pub fn action_id(entry: &Value) -> Option<String> {
    (kind(entry) == "connector_action")
        .then(|| {
            entry["event"]["data"]["action_id"]
                .as_str()
                .map(str::to_owned)
        })
        .flatten()
}

// Generated from JS \p{Extended_Pictographic} with Node's Unicode 17 tables. Emoji
// modifiers, ZWJ and variation selectors follow it.
fn pictographic(ch: char) -> bool {
    matches!(ch as u32,
        0xa9 | 0xae | 0x203c | 0x2049 | 0x2122 | 0x2139 | 0x2194..=0x2199 | 0x21a9..=0x21aa | 0x231a..=0x231b | 0x2328 | 0x23cf | 0x23e9..=0x23f3 | 0x23f8..=0x23fa | 0x24c2 | 0x25aa..=0x25ab | 0x25b6 | 0x25c0 | 0x25fb..=0x25fe | 0x2600..=0x2604 | 0x260e | 0x2611 | 0x2614..=0x2615 | 0x2618 | 0x261d | 0x2620 | 0x2622..=0x2623 | 0x2626 | 0x262a | 0x262e..=0x262f | 0x2638..=0x263a | 0x2640 | 0x2642 | 0x2648..=0x2653 | 0x265f..=0x2660 | 0x2663 | 0x2665..=0x2666 | 0x2668 | 0x267b | 0x267e..=0x267f | 0x2692..=0x2697 | 0x2699 | 0x269b..=0x269c | 0x26a0..=0x26a1 | 0x26a7 | 0x26aa..=0x26ab | 0x26b0..=0x26b1 | 0x26bd..=0x26be | 0x26c4..=0x26c5 | 0x26c8 | 0x26ce..=0x26cf | 0x26d1 | 0x26d3..=0x26d4 | 0x26e9..=0x26ea | 0x26f0..=0x26f5 | 0x26f7..=0x26fa | 0x26fd | 0x2702 | 0x2705 | 0x2708..=0x270d | 0x270f | 0x2712 | 0x2714 | 0x2716 | 0x271d | 0x2721 | 0x2728 | 0x2733..=0x2734 | 0x2744 | 0x2747 | 0x274c | 0x274e | 0x2753..=0x2755 | 0x2757 | 0x2763..=0x2764 | 0x2795..=0x2797 | 0x27a1 | 0x27b0 | 0x27bf | 0x2934..=0x2935 | 0x2b05..=0x2b07 | 0x2b1b..=0x2b1c | 0x2b50 | 0x2b55 | 0x3030 | 0x303d | 0x3297 | 0x3299 | 0x1f004 | 0x1f02c..=0x1f02f | 0x1f094..=0x1f09f | 0x1f0af..=0x1f0b0 | 0x1f0c0 | 0x1f0cf..=0x1f0d0 | 0x1f0f6..=0x1f0ff | 0x1f170..=0x1f171 | 0x1f17e..=0x1f17f | 0x1f18e | 0x1f191..=0x1f19a | 0x1f1ae..=0x1f1e5 | 0x1f201..=0x1f20f | 0x1f21a | 0x1f22f | 0x1f232..=0x1f23a | 0x1f23c..=0x1f23f | 0x1f249..=0x1f25f | 0x1f266..=0x1f321 | 0x1f324..=0x1f393 | 0x1f396..=0x1f397 | 0x1f399..=0x1f39b | 0x1f39e..=0x1f3f0 | 0x1f3f3..=0x1f3f5 | 0x1f3f7..=0x1f3fa | 0x1f400..=0x1f4fd | 0x1f4ff..=0x1f53d | 0x1f549..=0x1f54e | 0x1f550..=0x1f567 | 0x1f56f..=0x1f570 | 0x1f573..=0x1f57a | 0x1f587 | 0x1f58a..=0x1f58d | 0x1f590 | 0x1f595..=0x1f596 | 0x1f5a4..=0x1f5a5 | 0x1f5a8 | 0x1f5b1..=0x1f5b2 | 0x1f5bc | 0x1f5c2..=0x1f5c4 | 0x1f5d1..=0x1f5d3 | 0x1f5dc..=0x1f5de | 0x1f5e1 | 0x1f5e3 | 0x1f5e8 | 0x1f5ef | 0x1f5f3 | 0x1f5fa..=0x1f64f | 0x1f680..=0x1f6c5 | 0x1f6cb..=0x1f6d2 | 0x1f6d5..=0x1f6e5 | 0x1f6e9 | 0x1f6eb..=0x1f6f0 | 0x1f6f3..=0x1f6ff | 0x1f7da..=0x1f7ff | 0x1f80c..=0x1f80f | 0x1f848..=0x1f84f | 0x1f85a..=0x1f85f | 0x1f888..=0x1f88f | 0x1f8ae..=0x1f8af | 0x1f8bc..=0x1f8bf | 0x1f8c2..=0x1f8cf | 0x1f8d9..=0x1f8ff | 0x1f90c..=0x1f93a | 0x1f93c..=0x1f945 | 0x1f947..=0x1f9ff | 0x1fa58..=0x1fa5f | 0x1fa6e..=0x1faff | 0x1fc00..=0x1fffd)
}

fn only_emoji(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(pictographic)
        && chars
            .all(|ch| pictographic(ch) || matches!(ch as u32, 0x1f3fb..=0x1f3ff | 0x200d | 0xfe0f))
}

fn is_ask_user_name(name: &str) -> bool {
    name == "ask_user" || name.ends_with("__ask_user")
}

fn asks_user_tool(entry: &Value) -> bool {
    let Some(value) = output(entry) else {
        return false;
    };
    if value["type"] == "assistant"
        && !has_error(&value)
        && let Some(message) = envelope(&value["message"])
    {
        return message.list("content").iter().any(|block| {
            let Some(block) = envelope(block) else {
                return false;
            };
            if block["type"] != "tool_use" {
                return false;
            }
            let name = string(&block, "name");
            is_ask_user_name(name)
                || (name == "call_mcp_tool"
                    && envelope(&block["input"])
                        .is_some_and(|input| is_ask_user_name(string(&input, "ToolName"))))
        });
    }
    matches!(
        string(&value, "type"),
        "item.started" | "item.updated" | "item.completed"
    ) && envelope(&value["item"]).is_some_and(|item| {
        item["type"] == "mcp_tool_call" && is_ask_user_name(string(&item, "tool"))
    })
}

pub fn visible(
    presented: &[(Value, RunModel<'_>)],
    entries: &[Value],
    tasks: &HashMap<String, Value>,
) -> Vec<usize> {
    let quiet = entries
        .iter()
        .filter(|entry| matches!(string(entry, "origin"), "quiet" | "room"))
        .map(|entry| string(entry, "task_id"))
        .collect::<HashSet<_>>();
    // Anchor post-question suppression on the actual `ask_user` tool call in the output stream
    // when present. Out-of-band `connector_action` DB events are written synchronously during MCP
    // execution and can receive lower event IDs than pre-tool assistant text/cards once streaming
    // deltas are dropped after turn completion.
    let mut entry_pos = HashMap::<(&str, String), usize>::new();
    let mut tool_ask_pos = HashMap::<&str, usize>::new();
    for (pos, entry) in entries.iter().enumerate() {
        let task = string(entry, "task_id");
        if task.is_empty() {
            continue;
        }
        entry_pos
            .entry((task, entry["id"].to_string()))
            .or_insert(pos);
        if asks_user_tool(entry) {
            tool_ask_pos.entry(task).or_insert(pos);
        }
    }
    let mut asked = HashSet::new();
    presented
        .iter()
        .enumerate()
        .filter_map(|(index, (entry, _))| {
            let task = string(entry, "task_id");
            if action_id(entry).is_some() {
                if entry["event"]["data"]["connector"] == "question"
                    && !tool_ask_pos.contains_key(task)
                {
                    asked.insert(task.to_owned());
                }
                return Some(index);
            }
            let user = entry["kind"] == "user_message";
            if user && entry["origin"] == "quiet" {
                return None;
            }
            if !user && entry["origin"] == "setup" && kind(entry) != "bot_file" {
                return None;
            }
            if !user && entry["origin"] == "compact" {
                return None;
            }
            let text = dialogue(entry);
            let said = text.as_deref().unwrap_or("").trim();
            let status = tasks
                .get(task)
                .map(|task| string(task, "status"))
                .unwrap_or("");
            if quiet.contains(task)
                && matches!(status, "running" | "completed")
                && said.starts_with("[[")
                && super::SILENT.starts_with(said)
            {
                return None;
            }
            if entry["origin"] == "room" && only_emoji(said) {
                return None;
            }
            let after_ask = if let Some(&cutoff) = tool_ask_pos.get(task) {
                entry_pos
                    .get(&(task, entry["id"].to_string()))
                    .is_some_and(|&pos| pos > cutoff)
            } else {
                asked.contains(task)
            };
            (user
                || matches!(kind(entry), "bot_file" | "runner_notice" | "file_changes")
                || compaction(entry)
                || (text.is_some() && (!after_ask || said.contains("```genmubot-card"))))
            .then_some(index)
        })
        .collect()
}

/// The engine compacted its own context: Claude Code's `compact_boundary` or a finished Codex
/// `context_compaction` item, the markers `turn_engine::compacted_since_last_turn` reads.
/// Known limit: the built-in HTTP runners compact without a marker, and Cursor, Antigravity,
/// OpenCode and `codex exec` report none. A `/compact` the owner sent reads as automatic, since
/// the chat drops `compact_metadata`, and a room's divider does not name the member. A marker on
/// a page not loaded yet shows when it loads, and one past the save budget is never saved.
/// Stdout redaction (`runner/stream.rs`) loses a marker when a secret the run redacts is part
/// of its `compact_boundary` value (1-16 characters), or of the Codex item's `type` key (1-4)
/// or `context_compaction` value (1-18), none of which it keeps fixed.
pub(super) fn compaction(entry: &Value) -> bool {
    output(entry).is_some_and(|value| {
        value["type"] == "system" && value["subtype"] == "compact_boundary"
            || value["type"] == "item.completed"
                && envelope(&value["item"]).is_some_and(|item| item["type"] == "context_compaction")
    })
}

fn failed(entry: &Value) -> bool {
    if entry["event"].is_null() {
        return false;
    }
    if ["error", "failed", "failure", "blocked"]
        .iter()
        .any(|word| kind(entry).contains(word))
    {
        return true;
    }
    let Some(value) = envelope(&entry["event"]["data"]) else {
        return false;
    };
    if has_error(&value)
        || value["type"] == "error"
        || (value["type"] == "result" && string(&value, "subtype").starts_with("error"))
        || value["status"] == "failed"
    {
        return true;
    }
    value["type"] == "stream_event"
        && envelope(&value["event"])
            .is_some_and(|frame| has_error(&frame) || frame["type"] == "error")
}

pub(crate) const LIMIT_UNKNOWN: &str = "模型的额度用完了或请求太频繁，过一会儿再试";
pub(crate) const SPEND_LIMIT: &str = "当前 API 项目的额度或消费已达上限，请检查用量和账单";
const RATE_LIMIT: &str = "请求太频繁，请稍后重试";
pub(crate) const CONTEXT_FULL: &str = "上下文已满";
pub(crate) const OUTPUT_LIMIT: &str = "回答太长，超出了模型一次能写的长度，可以让 Bot 分几次写";

/// `vendor`: the run went through a model vendor (an API key, often a relay), not the CLI's sign-in.
fn plain_cause(text: &str, vendor: bool, http_status: Option<u16>) -> String {
    // Saved failures from clients that could persist a Gemini choice without a vendor.
    if http_status.is_none()
        && text == "A Gemini run requires a configured Google or Vertex AI vendor"
    {
        return t(crate::composition::models::GEMINI_SOURCE_REQUIRED, &[]);
    }
    // Compacting fixes a full context whatever status came with it: the server's
    // `is_context_length_error` words, plus Claude Code's and Codex's own notices.
    // Known limit: the stderr fallback in `ending` reads its lines through here too, so on a run
    // that failed with no stated reason, a warning that merely mentions these words names a full
    // context. The spend, limit, network and output-limit words below share this; a warning that
    // only names `CLAUDE_CODE_MAX_OUTPUT_TOKENS` reads as the output limit. Cursor, OpenCode and
    // Antigravity output-limit wordings are unknown.
    let said = text.to_lowercase();
    if [
        "context length",
        "context_length",
        "prompt is too long",
        "too many tokens",
        "maximum context",
        "maximum number of tokens",
        "token count exceeds",
        "exceeds the context window",
        "context window exceeded",
        "context limit reached",
        "ran out of room in the model",
    ]
    .iter()
    .any(|words| said.contains(words))
    {
        return t(CONTEXT_FULL, &[]);
    }
    // An answer longer than the model writes at once: Claude Code's and Codex's notices, the
    // Responses runner's stream error and Gemini's empty `MAX_TOKENS` stop, whatever the status.
    if [
        "max_output_tokens",
        "output token maximum",
        "finishreason: max_tokens",
    ]
    .iter()
    .any(|words| said.contains(words))
    {
        return t(OUTPUT_LIMIT, &[]);
    }
    // A spent balance also outranks any status: Anthropic sends it as a 400.
    if ["billing_error", "credit balance"]
        .iter()
        .any(|words| said.contains(words))
    {
        return t(SPEND_LIMIT, &[]);
    }
    // Only exact bridge categories refine the status. Never echo an upstream body.
    if vendor {
        match (http_status, text.trim()) {
            (
                Some(400 | 403),
                "API Error: 400 invalid_api_key" | "API Error: 403 invalid_api_key",
            ) => {
                return t(
                    "模型供应商拒绝了这次请求，到设置的模型供应商页检查 API Key 和模型",
                    &[],
                );
            }
            (Some(400), _) => return t("模型供应商无法处理这次请求，请检查所选模型和参数", &[]),
            (Some(429), "API Error: 429 insufficient_quota") => return t(SPEND_LIMIT, &[]),
            (Some(429), "API Error: 429 rate_limit_exceeded") => return t(RATE_LIMIT, &[]),
            _ => {}
        }
    }
    // An explicit status takes precedence over phrases quoted in the provider's body.
    let text = if http_status.is_some() { "" } else { text };
    let lower = text.to_lowercase();
    let any = |values: &[&str]| values.iter().any(|value| lower.contains(value));
    let rate_limit = lower.match_indices("rate").any(|(at, _)| {
        let tail = &lower[at + 4..];
        tail.starts_with("limit")
            || tail
                .chars()
                .next()
                .is_some_and(|ch| tail[ch.len_utf8()..].starts_with("limit"))
    });
    let standalone_429 = lower.match_indices("429").any(|(at, _)| {
        let word = |ch: Option<char>| ch.is_some_and(|ch| ch.is_alphanumeric() || ch == '_');
        !word(lower[..at].chars().last()) && !word(lower[at + 3..].chars().next())
    });
    let cause = if !vendor && http_status == Some(403) {
        "模型供应商拒绝了访问，请确认账号有权使用这个模型，或切换模型"
    } else if matches!(http_status, Some(401 | 403))
        || (!vendor && lower.contains("authentication failed or timed out"))
        || any(&[
            "authentication_failed",
            "authentication_error",
            "invalid_api_key",
            "invalid x-api-key",
            "failed to authenticate",
            "not logged in",
            "401 unauthorized",
            "api error: 401 ",
            "missing bearer",
        ])
    {
        if vendor {
            "模型供应商拒绝了这次请求，到设置的模型供应商页检查 API Key 和模型"
        } else {
            "执行设备上的 CLI 未通过身份验证，请在「模型供应商」检查该设备的登录状态"
        }
    } else if text.starts_with("Cannot launch ") {
        "这个模型的程序还没装好，到设置的模型页安装"
    } else if http_status == Some(429)
        || rate_limit
        || standalone_429
        || any(&["usage limit", "quota", "too many requests"])
    {
        LIMIT_UNKNOWN
    } else if matches!(http_status, Some(500..=599))
        || any(&[
            "server_error",
            "overloaded_error",
            "service_unavailable",
            "bad gateway",
            "gateway timeout",
            "service unavailable",
            "internal server error",
            "the server had an error",
            "temporarily overloaded",
            "server is overloaded",
            "currently overloaded",
            "api error: 500",
            "api error: 502",
            "api error: 503",
            "api error: 504",
            "api error: 529",
            "incomplete model stream",
            "stream interrupted",
        ])
    {
        if vendor {
            "模型供应商服务暂时异常，请稍后重试或切换其他模型"
        } else {
            "模型服务暂时异常，请稍后重试"
        }
    } else if any(&[
        "enotfound",
        "econnrefused",
        "econnreset",
        "getaddrinfo",
        "fetch failed",
        "network error",
        "request timed out",
        "unable to connect",
        "upstream connection failed",
        "network request failed",
    ]) {
        "连不上模型服务，检查网络后重试"
    } else if text.starts_with("今天的用量到上限了") && text.contains("公司 → 用量")
    {
        "今天的用量到上限了，明天自动恢复，也可以请管理员在 公司 → 用量 里调高上限"
    } else if text.starts_with("今天的用量到上限了") {
        "今天的用量到上限了，明天自动恢复，也可以在 Bot 设置里调高上限"
    } else if text.contains("exceeded the 12 hour") {
        "运行超过 12 小时，已经停下"
    } else {
        return String::new();
    };
    t(cause, &[])
}

/// Read a status from a known CLI error prefix without displaying the provider's body or URL.
fn http_status_from_prefix(text: &str) -> Option<u16> {
    let text = text.trim_start();
    let status = ["unexpected status ", "API Error: ", "HTTP "]
        .into_iter()
        .find_map(|prefix| {
            let (head, rest) = text.split_at_checked(prefix.len())?;
            head.eq_ignore_ascii_case(prefix).then_some(rest)
        })?
        .split(|ch: char| !ch.is_ascii_digit())
        .next()?;
    if status.len() != 3 {
        return None;
    }
    status.parse().ok().filter(|code| (400..600).contains(code))
}

/// Pass a parsed HTTP status to `plain_cause` (which suppresses raw body text) for vendor runs or
/// whenever the status code itself maps to a localized cause.
fn status_for_plain_cause(vendor: bool, status: Option<u16>) -> Option<u16> {
    status.filter(|&code| vendor || matches!(code, 401 | 403 | 429 | 500..=599))
}

fn failure_reason(entry: &Value, vendor: bool, foreign: &mut Vec<String>) -> (String, Option<u16>) {
    let value = envelope(&entry["event"]["data"]).unwrap_or(Value::Null);
    if value["type"] == "result" && value["subtype"] == "error_no_progress" {
        return (
            t(
                "多次操作都得到相同结果，已暂停。请核对最后一步再继续。",
                &[],
            ),
            None,
        );
    }
    // The bridges' round cap: the turn ran out of steps, and the Bot can carry on.
    if value["type"] == "result" && value["subtype"] == "error_max_turns" {
        return (t("这一轮的步数用完了，可以让 Bot 接着做", &[]), None);
    }
    let frame = (value["type"] == "stream_event")
        .then(|| envelope(&value["event"]))
        .flatten()
        .unwrap_or(Value::Null);
    let error = value
        .get("error")
        .filter(|value| !value.is_null())
        .unwrap_or(&frame["error"]);
    let errors = value
        .list("errors")
        .iter()
        .filter_map(Value::as_str)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(&t("；", &[]));
    // Providers can send an authentication type alongside an arbitrary response body.
    // Match only known codes and keep explicit HTTP statuses authoritative.
    let detail = envelope(error).unwrap_or_default();
    let auth = ["type", "code"]
        .into_iter()
        .map(|key| string(&detail, key))
        .find(|code| {
            matches!(
                *code,
                "authentication_failed" | "authentication_error" | "invalid_api_key"
            )
        });
    let alternatives = [
        errors,
        // Claude's catch-all codes name no cause; the words that come with them do.
        error
            .as_str()
            .filter(|code| !matches!(*code, "unknown" | "invalid_request"))
            .unwrap_or("")
            .to_owned(),
        string(&detail, "message").to_owned(),
        string(&value, "message").to_owned(),
        string(&value, "result").to_owned(),
    ];
    let reason = auth
        .or_else(|| {
            alternatives
                .iter()
                .map(String::as_str)
                .find(|text| !text.is_empty())
        })
        .unwrap_or("");
    let parsed_status = alternatives
        .iter()
        .find_map(|text| http_status_from_prefix(text));
    let status = parsed_status.filter(|&code| vendor || matches!(code, 401 | 403));
    if reason.starts_with("CLI exited unsuccessfully") || reason.starts_with("CLI did not emit") {
        return (String::new(), status);
    }
    let cause = plain_cause(
        reason,
        vendor,
        status_for_plain_cause(vendor, parsed_status),
    );
    if !cause.is_empty() || status.is_some() {
        return (cause, status);
    }
    let first: String = reason
        .trim()
        .split('\n')
        .next()
        .unwrap_or("")
        .chars()
        .take(300)
        .collect();
    let shown = genmubot_client_core::i18n::t_server(&first);
    // The server writes its own lines in Chinese, and the dictionary translates the ones it
    // knows. Anything else is an engine's or a CLI's own words: details, not the reason.
    // Known limit: a foreign line that quotes Chinese, such as a path, still reads as a reason.
    let chinese = first
        .chars()
        .any(|ch| ('\u{4E00}'..='\u{9FFF}').contains(&ch));
    if shown == first && !first.is_empty() && !chinese {
        if !foreign.contains(&first) {
            foreign.push(first);
        }
        return (String::new(), None);
    }
    (shown, None)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FallbackNotice {
    pub from: String,
    pub to: String,
    pub from_vendor: String,
    pub to_vendor: String,
    pub reason: String,
}

pub struct Ending {
    /// Details of the last automatic fallback during this turn, if any.
    pub fallback: Option<FallbackNotice>,
    pub reasons: Vec<String>,
    /// Failure lines an engine or CLI wrote in its own words, kept out of `reasons`.
    pub detail: Vec<String>,
    /// Genmubot stopped or restarted under the run (the server's `interrupted` event).
    pub interrupted: bool,
    /// Someone stopped the run after it had started.
    pub stopped: bool,
    /// The run succeeded, but its final answer stopped at the output limit.
    pub cut: bool,
    /// The built-in runner's round cap ended the run.
    pub capped: bool,
}

pub fn ending(records: &[&Value]) -> Option<Ending> {
    let switched = records.iter().rposition(|entry| kind(entry) == "fallback");
    let fallback = switched.map(|at| {
        let data = &records[at]["event"]["data"];
        FallbackNotice {
            from: string(data, "from").to_owned(),
            to: string(data, "to").to_owned(),
            from_vendor: string(data, "from_vendor").to_owned(),
            to_vendor: string(data, "to_vendor").to_owned(),
            reason: string(data, "reason").to_owned(),
        }
    });
    let after = &records[switched.map_or(0, |index| index + 1)..];
    // The model the run was last on: the `running` event, or the switch it made.
    let vendor = records
        .iter()
        .rev()
        .find(|entry| matches!(kind(entry), "running" | "fallback"))
        .is_some_and(|entry| {
            entry["event"]["data"]["vendor"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
        });
    // Only the server says a run failed, in the `failed` event it ends on. A tool call that
    // failed, a reconnect or a retry is a step of a run that carries on; once the run has
    // failed, those steps say why.
    let ended_failed = after.iter().any(|entry| kind(entry) == "failed");
    let interrupted = !ended_failed && after.iter().any(|entry| kind(entry) == "interrupted");
    // A run stopped while still queued never started: all it has is its `queued` event and what
    // Stop wrote, which marks every run it halts `delegation_stopped`, queued ones included. Any
    // other event says the run started, even when its `running` event is on an older page.
    let stopped = !ended_failed
        && !interrupted
        && after.iter().any(|entry| kind(entry) == "stopped")
        && records.iter().any(|entry| {
            !matches!(
                kind(entry),
                "" | "queued" | "delegation_stopped" | "stopped"
            )
        });
    // The runner marked the final answer as cut at its output limit; the run still succeeded.
    // Known limit: only the built-in API and Gemini runners mark it (Claude Code and Codex fail
    // instead, see `OUTPUT_LIMIT`). Stdout redaction (`runner/stream.rs`) loses the mark when a
    // secret the run redacts is part of the `stop_reason` key (1-11 characters) or its
    // `max_tokens` value (1-10), neither of which it keeps fixed.
    let cut = !ended_failed
        && after
            .iter()
            .filter_map(|entry| output(entry))
            .any(|value| value["type"] == "result" && value["stop_reason"] == "max_tokens");
    let failures = after
        .iter()
        .filter(|entry| ended_failed && failed(entry))
        .collect::<Vec<_>>();
    let capped = failures.iter().any(|entry| {
        output(entry)
            .is_some_and(|value| value["type"] == "result" && value["subtype"] == "error_max_turns")
    });
    let mut reasons = Vec::new();
    let mut detail = Vec::new();
    let mut http_status = None;
    for entry in &failures {
        let (reason, status) = failure_reason(entry, vendor, &mut detail);
        http_status = status.or(http_status);
        if !reasons.contains(&reason) {
            reasons.push(reason);
        }
    }
    let stderr = after
        .iter()
        .filter(|entry| kind(entry) == "stderr")
        .map(|entry| string(&entry["event"]["data"], "text"));
    if ended_failed && http_status.is_none() {
        http_status = stderr
            .clone()
            .rev()
            .find_map(http_status_from_prefix)
            .filter(|&code| vendor || matches!(code, 401 | 403));
    }
    // The runner also emits its generic limit marker for failover, and Claude's full-context
    // notice reads to it like a spent plan. Prefer the API detail, the full context or the
    // output limit.
    if [SPEND_LIMIT, RATE_LIMIT, CONTEXT_FULL, OUTPUT_LIMIT]
        .iter()
        .any(|cause| reasons.contains(&t(cause, &[])))
    {
        let generic = t(LIMIT_UNKNOWN, &[]);
        reasons.retain(|reason| reason != &generic);
    }
    // A CLI may emit a generic authentication_failed before the actual denial.
    if !vendor && http_status == Some(403) {
        let login = t(
            "执行设备上的 CLI 未通过身份验证，请在「模型供应商」检查该设备的登录状态",
            &[],
        );
        reasons.retain(|reason| reason != &login);
    }
    if ended_failed
        && !reasons.iter().any(|reason| !reason.is_empty())
        && let Some(cause) = stderr
            .map(|text| {
                let status = status_for_plain_cause(
                    vendor,
                    http_status.or_else(|| http_status_from_prefix(text)),
                );
                plain_cause(text, vendor, status)
            })
            .find(|text| !text.is_empty())
    {
        reasons = vec![cause];
    }
    if let Some(status) = http_status {
        reasons.push(format!("HTTP {status}"));
    }
    (!reasons.is_empty() || fallback.is_some() || interrupted || stopped || cut).then_some(Ending {
        fallback,
        reasons,
        detail,
        interrupted,
        stopped,
        cut,
        capped,
    })
}

// toolStep and runningStep: the tool a running task started and hasn't
// heard back from. Claude says so in tool_use blocks and tool_result replies; Codex in
// item.started and item.completed. A connector call is named by its connector (github,
// notion, ...); any other tool by what it does. None for a connector call whose input hasn't
// said which connector yet, as when Claude's stream opens the block.
fn tool_kind(name: &str, input: &Value) -> Option<String> {
    let short = name.rsplit("__").next().unwrap_or(name);
    if matches!(
        short,
        "connector_request" | "connector_call" | "connector_tools"
    ) {
        return envelope(input)
            .as_ref()
            .and_then(|input| input["connector"].as_str())
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
    }
    // OpenCode names its tools in lower case.
    Some(
        // Genmubot's own tools for another of the owner's computers read as the engine's own.
        match short.to_ascii_lowercase().as_str() {
            "bash"
            | "powershell"
            | "command_execution"
            | "computer_run_command"
            | "run_command"
            | "run_shell_command" => "command",
            "read" | "glob" | "grep" | "ls" | "list" | "computer_read_file" | "read_file"
            | "grep_search" | "list_files" => "read",
            "edit"
            | "write"
            | "multiedit"
            | "notebookedit"
            | "file_change"
            | "computer_write_file"
            | "write_file"
            | "edit_file" => "edit",
            "websearch" | "web_search" => "search",
            "webfetch" | "browser_navigate" | "browser_screenshot" | "browser_read"
            | "browser_click" | "browser_type" => "web",
            "task" | "agent" => "subtask",
            _ => "tool",
        }
        .to_owned(),
    )
}

fn browser_tool_name(name: &str) -> Option<&'static str> {
    match name
        .rsplit("__")
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase()
        .as_str()
    {
        "browser_navigate" => Some("browser_navigate"),
        "browser_screenshot" => Some("browser_screenshot"),
        "browser_read" => Some("browser_read"),
        "browser_click" => Some("browser_click"),
        "browser_type" => Some("browser_type"),
        _ => None,
    }
}

fn browser_fallback_text(tool: &str, input: &Value) -> String {
    match tool {
        "browser_navigate" => input["url"].as_str().unwrap_or("").to_owned(),
        "browser_click" => input["selector"]
            .as_str()
            .or_else(|| input["text"].as_str())
            .unwrap_or("")
            .to_owned(),
        _ => String::new(),
    }
}

/// What a step of the run's list is: a built-in kind (see tool_kind), a connector call, or one
/// of Genmubot's own tools that the owner would recognise.
fn step_kind(name: &str, input: &Value) -> &'static str {
    let short = name.rsplit("__").next().unwrap_or(name);
    match short {
        "ask_user" => "ask",
        "bot_ask" => "delegate",
        "send_file" => "file",
        _ if matches!(
            short.to_ascii_lowercase().as_str(),
            "grep" | "grep_search" | "ripgrep" | "search"
        ) =>
        {
            "search"
        }
        _ => match tool_kind(name, input) {
            Some(kind) => BUILT_IN
                .iter()
                .find(|built| **built == kind)
                .copied()
                .unwrap_or("connector"),
            None => "connector",
        },
    }
}

fn fallback_step_text(short_name: &str, kind: &str, input: &Value) -> Option<String> {
    let pick = |keys: &[&str]| -> Option<String> {
        keys.iter()
            .find_map(|k| input.str_nonempty(k))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    match kind {
        "read" | "edit" => pick(&[
            "file_path",
            "path",
            "Path",
            "AbsolutePath",
            "TargetFile",
            "DirectoryPath",
            "SearchPath",
            "target_file",
            "notebook_path",
            "pattern",
            "query",
            "Query",
        ]),
        "command" => pick(&["command", "CommandLine", "cmd"]),
        "search" => pick(&["query", "Query", "pattern", "q", "search", "SearchPath"]),
        "web" => pick(&["url", "Url", "query", "Query"]),
        "connector" => {
            if let Some(connector) = pick(&["connector", "service"]) {
                let method = pick(&["method"]);
                let what = pick(&["path"])
                    .map(|p| p.split('?').next().unwrap_or(&p).to_owned())
                    .or_else(|| pick(&["tool"]));
                let line = [Some(connector), method, what]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" ");
                Some(line)
            } else {
                pick(&["url", "Url", "tool"])
            }
        }
        "delegate" => pick(&["bot", "to", "name"]),
        "subtask" => pick(&["description", "Role", "prompt"]).map(|raw| {
            let line = raw.lines().next().unwrap_or("").trim();
            let mut chars = line.chars();
            let head: String = chars.by_ref().take(60).collect();
            if chars.next().is_some() {
                format!("{head}…")
            } else {
                head
            }
        }),
        _ => {
            if short_name.eq_ignore_ascii_case("glob") {
                pick(&["pattern", "path"])
            } else {
                None
            }
        }
    }
}

fn extract_error_line(raw: &Value) -> Option<Value> {
    if let Some(s) = raw.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| json!(trimmed));
    }
    if let Some(msg) = raw.get("message").and_then(Value::as_str) {
        let trimmed = msg.trim();
        if !trimmed.is_empty() {
            return Some(json!(trimmed));
        }
    }
    if let Some(items) = raw.as_array() {
        for item in items {
            if let Some(text) = item
                .as_str()
                .or_else(|| item.get("text").and_then(Value::as_str))
            {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return Some(json!(trimmed));
                }
            }
        }
    }
    None
}

fn reasoning_item_text(item: &Value) -> Option<String> {
    if let Some(text) = item
        .str_nonempty("text")
        .or_else(|| item.str_nonempty("thinking"))
    {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    let summary = item["summary"].as_array()?;
    let joined = summary
        .iter()
        .filter_map(|part| {
            part.as_str()
                .or_else(|| part.get("text").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .collect::<Vec<_>>()
        .join("\n");
    (!joined.is_empty()).then_some(joined)
}

/// Extracted reasoning / thinking text for an assistant turn, kept strictly separate from
/// `dialogue()` so main reply text, copy actions, and Markdown rendering stay clean.
pub fn turn_thinking(entries: &[Value], task: &str) -> Option<String> {
    let mut order = Vec::<String>::new();
    let mut segments = HashMap::<String, String>::new();
    let mut current_msg: Option<String> = None;
    let mut seen_entries = HashSet::<String>::new();

    let upsert = |order: &mut Vec<String>,
                  segments: &mut HashMap<String, String>,
                  key: String,
                  text: String,
                  append: bool| {
        if !segments.contains_key(&key) {
            order.push(key.clone());
        }
        if append {
            segments.entry(key).or_default().push_str(&text);
        } else {
            segments.insert(key, text);
        }
    };

    for (idx, entry) in entries.iter().enumerate() {
        if entry["task_id"].as_str() != Some(task) {
            continue;
        }
        let entry_id = entry["id"]
            .as_i64()
            .map(|n| n.to_string())
            .unwrap_or_else(|| format!("idx:{idx}"));
        if !seen_entries.insert(entry_id.clone()) {
            continue;
        }
        let Some(value) = output(entry).filter(|v| !has_error(v)) else {
            continue;
        };
        match string(&value, "type") {
            "stream_event" => {
                let Some(frame) = envelope(&value["event"]).filter(|f| !has_error(f)) else {
                    continue;
                };
                match string(&frame, "type") {
                    "message_start" => {
                        current_msg = envelope(&frame["message"])
                            .and_then(|m| m["id"].as_str().map(str::to_owned))
                            .or_else(|| Some(format!("stream:{entry_id}")));
                    }
                    "content_block_start" => {
                        if let (Some(index), Some(block)) =
                            (frame["index"].as_i64(), envelope(&frame["content_block"]))
                            && string(&block, "type") == "thinking"
                        {
                            let msg_id = current_msg
                                .clone()
                                .unwrap_or_else(|| format!("stream:{entry_id}"));
                            let initial = block["thinking"]
                                .as_str()
                                .or_else(|| block["text"].as_str())
                                .unwrap_or("");
                            upsert(
                                &mut order,
                                &mut segments,
                                format!("msg:{msg_id}:{index}"),
                                initial.to_owned(),
                                false,
                            );
                        }
                    }
                    "content_block_delta" => {
                        if let (Some(index), Some(delta)) =
                            (frame["index"].as_i64(), envelope(&frame["delta"]))
                            && string(&delta, "type") == "thinking_delta"
                            && let Some(chunk) = delta["thinking"]
                                .as_str()
                                .or_else(|| delta["text"].as_str())
                            && !chunk.is_empty()
                        {
                            let msg_id = current_msg
                                .clone()
                                .unwrap_or_else(|| format!("stream:{entry_id}"));
                            upsert(
                                &mut order,
                                &mut segments,
                                format!("msg:{msg_id}:{index}"),
                                chunk.to_owned(),
                                true,
                            );
                        }
                    }
                    "message_stop" => {
                        current_msg = None;
                    }
                    _ => {}
                }
            }
            "assistant" => {
                let Some(message) = envelope(&value["message"]) else {
                    continue;
                };
                let msg_id = message["id"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("assistant:{entry_id}"));
                for (index, raw_block) in message.list("content").iter().enumerate() {
                    let Some(block) = envelope(raw_block) else {
                        continue;
                    };
                    if string(&block, "type") == "thinking"
                        && let Some(thinking) = block["thinking"]
                            .as_str()
                            .or_else(|| block["text"].as_str())
                        && !thinking.trim().is_empty()
                    {
                        upsert(
                            &mut order,
                            &mut segments,
                            format!("msg:{msg_id}:{index}"),
                            thinking.to_owned(),
                            false,
                        );
                    }
                }
            }
            "item.started" | "item.updated" | "item.completed" => {
                if let Some(item) = envelope(&value["item"])
                    && string(&item, "type") == "reasoning"
                    && let Some(text) = reasoning_item_text(&item)
                {
                    let id = item
                        .str_nonempty("id")
                        .map_or_else(|| format!("item:{entry_id}"), str::to_owned);
                    upsert(
                        &mut order,
                        &mut segments,
                        format!("reasoning:{id}"),
                        text,
                        false,
                    );
                }
            }
            "thinking" | "reasoning" => {
                if let Some(text) = value["thinking"]
                    .as_str()
                    .or_else(|| value["text"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    upsert(
                        &mut order,
                        &mut segments,
                        format!("direct:{entry_id}"),
                        text.to_owned(),
                        false,
                    );
                }
            }
            _ => {}
        }
    }

    let joined = order
        .into_iter()
        .filter_map(|key| segments.remove(&key))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    (!joined.is_empty()).then_some(joined)
}

/// Everything a run did, in order, for the step list under its reply: each tool call as
/// {id, kind, text, status: running / done / failed, error}, and each approval it waited on.
/// The server keeps only `brief` (what a call worked on) and `failure` (why it failed).
pub fn run_steps(entries: &[Value], task: &str) -> Vec<Value> {
    let mut steps = Vec::<(String, Value)>::new();
    let finish = |steps: &mut Vec<(String, Value)>, id: &str, failed: bool, why: &Value| {
        if let Some((_, step)) = steps.iter_mut().rev().find(|(at, _)| at == id) {
            step["status"] = json!(if failed { "failed" } else { "done" });
            if failed && why.is_string() {
                step["error"] = why.clone();
            }
        }
    };
    for entry in entries {
        if entry["task_id"].as_str() != Some(task) {
            continue;
        }
        let data = &entry["event"]["data"];
        match kind(entry) {
            // A question is its own card; an approval is a step the run waits on.
            "connector_action" if data["connector"] != "question" => {
                let path = string(data, "path");
                let what = [
                    string(data, "connector"),
                    string(data, "method"),
                    path.split('?').next().unwrap_or(path),
                ]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
                let id = format!("action:{}", string(data, "action_id"));
                steps.push((
                    id,
                    json!({"kind":"approval","text":what,"status":"running"}),
                ));
            }
            "connector_action_finished" => {
                let id = format!("action:{}", string(data, "action_id"));
                match string(data, "status") {
                    "approved" | "" => {}
                    "executed" | "answered" => finish(&mut steps, &id, false, &Value::Null),
                    other => finish(&mut steps, &id, true, &json!(other)),
                }
            }
            "output" => {
                let Some(value) = output(entry) else { continue };
                match value["type"].as_str().unwrap_or("") {
                    "assistant" | "user" => {
                        let message = envelope(&value["message"]).unwrap_or_default();
                        for (at, block) in message.list("content").iter().enumerate() {
                            let block = envelope(block).unwrap_or_default();
                            let name = block["name"].as_str().unwrap_or("");
                            match block["type"].as_str().unwrap_or("") {
                                "tool_use" | "server_tool_use" if !plan_tool(name) => {
                                    let id = block["id"].as_str().map_or_else(
                                        || format!("{}:{at}", entry["id"]),
                                        str::to_owned,
                                    );
                                    if steps.iter().rev().any(|(seen, step)| {
                                        *seen == id && step["status"] == "running"
                                    }) {
                                        continue;
                                    }
                                    let raw_input = envelope(&block["input"]).unwrap_or_default();
                                    let (effective_name, input) = if name == "call_mcp_tool"
                                        && let Some(tool) =
                                            raw_input.str_nonempty("ToolName").map(str::to_owned)
                                    {
                                        let mapped = match raw_input.str_nonempty("ServerName") {
                                            Some(server) if !tool.starts_with("mcp__") => {
                                                format!("mcp__{server}__{tool}")
                                            }
                                            _ => tool,
                                        };
                                        let args = envelope(&raw_input["Arguments"])
                                            .unwrap_or_else(|| json!({}));
                                        (mapped, args)
                                    } else {
                                        (name.to_owned(), raw_input)
                                    };
                                    let short = effective_name
                                        .rsplit("__")
                                        .next()
                                        .unwrap_or(&effective_name);
                                    let kind = step_kind(&effective_name, &input);
                                    let browser_tool = browser_tool_name(&effective_name);
                                    let text = block
                                        .str_nonempty("brief")
                                        .map(str::to_owned)
                                        .or_else(|| {
                                            browser_tool
                                                .map(|tool| browser_fallback_text(tool, &input))
                                        })
                                        .or_else(|| fallback_step_text(short, kind, &input))
                                        .or_else(|| (kind == "tool").then(|| short.to_owned()))
                                        .unwrap_or_default();
                                    let mut step =
                                        json!({"kind":kind,"text":text,"status":"running"});
                                    if let Some(tool) = browser_tool {
                                        step["tool"] = json!(tool);
                                    }
                                    steps.push((id, step));
                                }
                                "tool_result" => {
                                    let failed = block["is_error"] == true;
                                    let fallback_why = failed
                                        .then(|| {
                                            if block["failure"].is_string() {
                                                Some(block["failure"].clone())
                                            } else {
                                                extract_error_line(&block["error"]).or_else(|| {
                                                    extract_error_line(&block["content"])
                                                })
                                            }
                                        })
                                        .flatten()
                                        .unwrap_or(Value::Null);
                                    finish(
                                        &mut steps,
                                        string(&block, "tool_use_id"),
                                        failed,
                                        &fallback_why,
                                    );
                                }
                                _ => {}
                            }
                        }
                    }
                    kind @ ("item.started" | "item.completed") => {
                        let item = envelope(&value["item"]).unwrap_or_default();
                        let what = string(&item, "type");
                        let tool = string(&item, "tool");
                        if matches!(what, "" | "agent_message" | "reasoning" | "todo_list")
                            || plan_tool(tool)
                        {
                            continue;
                        }
                        let id = item
                            .str_nonempty("id")
                            .map_or_else(|| entry["id"].to_string(), str::to_owned);
                        if !steps.iter().any(|(seen, _)| *seen == id) {
                            let name = if what == "mcp_tool_call" { tool } else { what };
                            let input = envelope(&item["arguments"]).unwrap_or_default();
                            let kind = step_kind(name, &input);
                            let browser_tool = browser_tool_name(name);
                            let text = item
                                .str_nonempty("brief")
                                .map(str::to_owned)
                                .or_else(|| {
                                    browser_tool.map(|tool| browser_fallback_text(tool, &input))
                                })
                                .or_else(|| fallback_step_text(name, kind, &input))
                                .or_else(|| (kind == "tool").then(|| name.to_owned()))
                                .unwrap_or_default();
                            let mut step = json!({"kind":kind,"text":text,"status":"running"});
                            if let Some(tool) = browser_tool {
                                step["tool"] = json!(tool);
                            }
                            steps.push((id.clone(), step));
                        }
                        if kind == "item.completed" {
                            let failed = item["failed"] == true;
                            let fallback_why = failed
                                .then(|| {
                                    if item["failure"].is_string() {
                                        Some(item["failure"].clone())
                                    } else {
                                        extract_error_line(&item["error"]).or_else(|| {
                                            extract_error_line(&item["aggregated_output"])
                                        })
                                    }
                                })
                                .flatten()
                                .unwrap_or(Value::Null);
                            finish(&mut steps, &id, failed, &fallback_why);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    steps
        .into_iter()
        .map(|(id, mut step)| {
            if !id.is_empty() {
                step["id"] = json!(id);
            }
            step
        })
        .collect()
}

/// The kinds of tool every engine has; any other kind `tool_kind` gives is a connected app's
/// id, whose logo marks the step in the task list.
pub const BUILT_IN: [&str; 7] = [
    "command", "read", "edit", "search", "web", "subtask", "tool",
];

#[test]
fn only_a_connected_app_is_not_a_built_in_kind() {
    let none = Value::Null;
    for name in [
        "Bash",
        "Read",
        "Edit",
        "WebSearch",
        "WebFetch",
        "Agent",
        "mcp__x__other",
    ] {
        let kind = tool_kind(name, &none).unwrap();
        assert!(BUILT_IN.contains(&kind.as_str()), "{name} is {kind}");
    }
    for (name, kind) in [
        ("mcp__genmubot__computer_run_command", "command"),
        ("mcp__genmubot__computer_read_file", "read"),
        ("mcp__genmubot__computer_write_file", "edit"),
        ("mcp__genmubot__browser_navigate", "web"),
        ("mcp__genmubot__browser_screenshot", "web"),
        ("mcp__genmubot__browser_read", "web"),
        ("mcp__genmubot__browser_click", "web"),
        ("mcp__genmubot__browser_type", "web"),
    ] {
        assert_eq!(tool_kind(name, &none).as_deref(), Some(kind), "{name}");
    }
    let call = serde_json::json!({"connector": "github"});
    assert_eq!(
        tool_kind("mcp__genmubot__connector_call", &call).as_deref(),
        Some("github")
    );
}

#[test]
fn no_progress_failure_reports_what_to_check_instead_of_raw_output() {
    let event = json!({"event":{"kind":"output","data":{"type":"result","subtype":"error_no_progress","is_error":true,"result":"raw output"}}});
    let (why, status) = failure_reason(&event, true, &mut Vec::new());
    assert_eq!(
        why,
        t(
            "多次操作都得到相同结果，已暂停。请核对最后一步再继续。",
            &[]
        )
    );
    assert_eq!(status, None);
}

#[test]
fn run_steps_keep_reused_tool_ids_in_order() {
    let entry = |role: &str, block: Value| json!({"task_id":"t","event":{"kind":"output","data":{"type":role,"message":{"content":[block]}}}});
    let start = entry(
        "assistant",
        json!({"type":"tool_use","id":"reused","name":"read_file","brief":"note"}),
    );
    let result = |failed: bool| {
        entry(
            "user",
            json!({"type":"tool_result","tool_use_id":"reused","is_error":failed}),
        )
    };
    let steps = run_steps(
        &[
            start.clone(),
            start.clone(),
            result(true),
            start,
            result(false),
        ],
        "t",
    );
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0]["kind"], "read");
    assert_eq!(steps[0]["status"], "failed");
    assert_eq!(steps[1]["status"], "done");
}

#[test]
fn run_steps_preserves_correlation_ids() {
    let entries = vec![
        json!({
            "id": 1,
            "task_id": "t",
            "event": {
                "kind": "output",
                "data": {
                    "type": "assistant",
                    "message": {
                        "content": [
                            {"type": "tool_use", "id": "tu-1", "name": "Read", "brief": "src/lib.rs"},
                            {"type": "tool_use", "name": "Bash", "brief": "cargo check"},
                            {"type": "tool_use", "id": "", "name": "Edit", "brief": "a.rs"}
                        ]
                    }
                }
            }
        }),
        json!({
            "id": 2,
            "task_id": "t",
            "event": {
                "kind": "output",
                "data": {
                    "type": "user",
                    "message": {
                        "content": [
                            {"type": "tool_result", "tool_use_id": "tu-1", "is_error": false}
                        ]
                    }
                }
            }
        }),
        json!({
            "id": 3,
            "task_id": "t",
            "event": {
                "kind": "output",
                "data": {
                    "type": "item.started",
                    "item": {"id": "item-7", "type": "command_execution", "brief": "cargo test"}
                }
            }
        }),
        json!({
            "id": 4,
            "task_id": "t",
            "event": {
                "kind": "output",
                "data": {
                    "type": "item.completed",
                    "item": {"id": "item-7", "type": "command_execution", "failed": false}
                }
            }
        }),
        json!({
            "id": 5,
            "task_id": "t",
            "event": {
                "kind": "connector_action",
                "data": {"action_id": "act-9", "connector": "github", "method": "POST", "path": "/pulls"}
            }
        }),
        json!({
            "id": 6,
            "task_id": "t",
            "event": {
                "kind": "connector_action_finished",
                "data": {"action_id": "act-9", "status": "executed"}
            }
        }),
    ];
    let steps = run_steps(&entries, "t");
    assert_eq!(steps.len(), 5);
    assert_eq!(steps[0]["id"], "tu-1");
    assert_eq!(steps[0]["status"], "done");
    assert_eq!(steps[1]["id"], "1:1");
    assert_eq!(steps[1]["status"], "running");
    assert!(steps[2].get("id").is_none());
    assert_eq!(steps[3]["id"], "item-7");
    assert_eq!(steps[3]["status"], "done");
    assert_eq!(steps[4]["id"], "action:act-9");
    assert_eq!(steps[4]["status"], "done");
}

fn plan_tool(name: &str) -> bool {
    matches!(name.rsplit("__").next(), Some("task_plan" | "TodoWrite"))
}

/// A step of a task list: its text, pending / in_progress / completed, for a finished step
/// the seconds it took (0 when unknown), and the kinds of tool it called (see tool_kind), in
/// the order first called.
pub type Step = (String, String, u64, Vec<String>);

/// When an entry was written: the engine's event time, else the entry's.
pub(super) fn event_time(entry: &Value) -> Option<chrono::DateTime<chrono::Utc>> {
    use chrono::{DateTime, NaiveDateTime, Utc};
    let at = entry["event"]
        .str_nonempty("created_at")
        .or_else(|| entry["created_at"].as_str())?;
    DateTime::parse_from_rfc3339(at)
        .map(|time| time.with_timezone(&Utc))
        .or_else(|_| {
            NaiveDateTime::parse_from_str(at, "%Y-%m-%d %H:%M:%S%.f").map(|time| time.and_utc())
        })
        .ok()
}

/// One write of a task list, as (text, status).
fn written(list: &Value) -> Vec<(String, String)> {
    list.as_list()
        .iter()
        .filter_map(|step| {
            let text = step["text"].as_str().or(step["content"].as_str())?.trim();
            let status = match step["status"].as_str() {
                Some(status @ ("in_progress" | "completed")) => status,
                // Codex's exec says only whether a step is done.
                _ if step["completed"] == true => "completed",
                _ => "pending",
            };
            (!text.is_empty()).then(|| (text.to_owned(), status.to_owned()))
        })
        .collect()
}

/// The task list a task last wrote: Genmubot's task_plan tool from any engine, Claude's
/// TodoWrite, or Codex's own plan. Each write carries the whole list, so the last one is the
/// list; a finished step's time runs from when it started (or the step before it finished)
/// to the write that first marked it done. A tool call counts toward the step in progress,
/// else the first one not done.
pub fn plan(entries: &[Value], task: &str) -> Vec<Step> {
    let mut list: Vec<(String, String)> = Vec::new();
    let mut started = HashMap::<String, i64>::new();
    let mut finished = HashMap::<String, i64>::new();
    let mut tools = HashMap::<String, Vec<String>>::new();
    let mut last_done = None;
    for entry in entries {
        if entry["task_id"].as_str() != Some(task) {
            continue;
        }
        let Some(value) = output(entry) else { continue };
        let at = event_time(entry).map(|time| time.timestamp());
        let mut writes = Vec::new();
        let mut called = Vec::new();
        match value["type"].as_str().unwrap_or("") {
            "assistant" => {
                let message = envelope(&value["message"]).unwrap_or_default();
                for block in message.list("content") {
                    let block = envelope(block).unwrap_or_default();
                    if !matches!(block["type"].as_str(), Some("tool_use" | "server_tool_use")) {
                        continue;
                    }
                    let name = block["name"].as_str().unwrap_or("");
                    let input = envelope(&block["input"]).unwrap_or_default();
                    if plan_tool(name) {
                        writes.push(written(input.get("steps").unwrap_or(&input["todos"])));
                    } else {
                        called.extend(tool_kind(name, &input));
                    }
                }
            }
            kind @ ("item.started" | "item.updated" | "item.completed") => {
                let item = envelope(&value["item"]).unwrap_or_default();
                let what = item["type"].as_str().unwrap_or("");
                let tool = item["tool"].as_str().unwrap_or("");
                let arguments = envelope(&item["arguments"]).unwrap_or_default();
                if what == "todo_list" {
                    writes.push(written(&item["items"]));
                } else if what == "mcp_tool_call" && plan_tool(tool) {
                    writes.push(written(&arguments["steps"]));
                } else if kind == "item.started"
                    && !matches!(what, "" | "agent_message" | "reasoning")
                {
                    let name = if what == "mcp_tool_call" { tool } else { what };
                    called.extend(tool_kind(name, &arguments));
                }
            }
            _ => {}
        }
        for kinds in called {
            let Some((text, _)) = list
                .iter()
                .find(|(_, status)| status == "in_progress")
                .or_else(|| list.iter().find(|(_, status)| status != "completed"))
            else {
                continue;
            };
            let used = tools.entry(text.clone()).or_default();
            if !used.contains(&kinds) {
                used.push(kinds);
            }
        }
        for write in writes.into_iter().filter(|write| !write.is_empty()) {
            if let Some(at) = at {
                let mut from = last_done.unwrap_or(at);
                for (text, status) in &write {
                    match status.as_str() {
                        "in_progress" => {
                            started.entry(text.clone()).or_insert(at);
                        }
                        "completed" => {
                            let begun = *started.entry(text.clone()).or_insert(from);
                            let done = *finished.entry(text.clone()).or_insert(at);
                            from = done.max(begun);
                            last_done = Some(last_done.map_or(done, |last: i64| last.max(done)));
                        }
                        _ => {}
                    }
                }
            }
            list = write;
        }
    }
    list.into_iter()
        .map(|(text, status)| {
            let secs = match (started.get(&text), finished.get(&text)) {
                (Some(begun), Some(done)) if status == "completed" => (done - begun).max(0) as u64,
                _ => 0,
            };
            let used = tools.remove(&text).unwrap_or_default();
            (text, status, secs, used)
        })
        .collect()
}

/// What the task is doing now, as `kind:turn`, where turn counts how many times the kind has
/// changed in this task. The progress line (view/progress.rs) changes only when the kind does,
/// so ten file reads in a row keep one line.
pub fn running_step(entries: &[Value], task: &str) -> Option<String> {
    let mut step = None;
    let mut last = String::new();
    let mut turn = 0;
    let mut start = |kind: String| {
        if kind != last {
            turn += 1;
            last.clone_from(&kind);
        }
        Some(format!("{kind}:{turn}"))
    };
    for entry in entries {
        if entry["task_id"].as_str() != Some(task) {
            continue;
        }
        let Some(value) = output(entry) else { continue };
        match value["type"].as_str().unwrap_or("") {
            "stream_event" => {
                let event = envelope(&value["event"]).unwrap_or_default();
                let block = envelope(&event["content_block"]).unwrap_or_default();
                // A connector call waits for the finished block to say which connector, so
                // one call doesn't count as two changes.
                if event["type"] == "content_block_start"
                    && block["type"] == "tool_use"
                    && !plan_tool(block["name"].as_str().unwrap_or(""))
                    && let Some(kind) =
                        tool_kind(block["name"].as_str().unwrap_or(""), &block["input"])
                {
                    step = start(kind);
                }
            }
            "assistant" | "user" => {
                let message = envelope(&value["message"]).unwrap_or_default();
                for block in message.list("content") {
                    let block = envelope(block).unwrap_or_default();
                    match block["type"].as_str().unwrap_or("") {
                        // Writing the task list is not a step of the work.
                        "tool_use" if plan_tool(block["name"].as_str().unwrap_or("")) => {}
                        "tool_use" | "server_tool_use" => {
                            step = start(
                                tool_kind(block["name"].as_str().unwrap_or(""), &block["input"])
                                    .unwrap_or_else(|| "tool".into()),
                            );
                        }
                        "tool_result" | "text" => step = None,
                        _ => {}
                    }
                }
            }
            kind @ ("item.started" | "item.completed") => {
                let item = envelope(&value["item"]).unwrap_or_default();
                let what = item["type"].as_str().unwrap_or("");
                if matches!(what, "" | "agent_message" | "reasoning" | "todo_list")
                    || plan_tool(item["tool"].as_str().unwrap_or(""))
                {
                    continue;
                }
                step = if kind == "item.started" {
                    let name = if what == "mcp_tool_call" {
                        item["tool"].as_str().unwrap_or(what)
                    } else {
                        what
                    };
                    start(tool_kind(name, &item["arguments"]).unwrap_or_else(|| "tool".into()))
                } else {
                    None
                };
            }
            _ => {}
        }
    }
    step
}

/// How many runs wait ahead of this one for a sandbox, while the task's newest event is the
/// server's `queued` with `ahead`; any event after it means the run has started.
pub fn queue_ahead(entries: &[Value], task: &str) -> Option<u64> {
    let last = entries
        .iter()
        .rev()
        .find(|entry| entry["task_id"].as_str() == Some(task) && !entry["event"].is_null())?;
    (kind(last) == "queued")
        .then(|| last["event"]["data"]["ahead"].as_u64())
        .flatten()
}
