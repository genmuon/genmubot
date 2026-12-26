use super::{
    Value, json,
    replies::RunModel,
    results::{CheckEvidence, PullEvidence},
    string, t,
};
use crate::model::JsonExt;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
};

static NULL: Value = Value::Null;

fn envelope(value: &Value) -> Option<Cow<'_, Value>> {
    match value {
        Value::Object(_) => Some(Cow::Borrowed(value)),
        Value::String(text) => {
            let mut parsed: Value = serde_json::from_str(text).ok()?;
            for _ in 1..16 {
                match parsed {
                    Value::Object(_) => return Some(Cow::Owned(parsed)),
                    Value::String(ref next) => parsed = serde_json::from_str(next).ok()?,
                    _ => return None,
                }
            }
            None
        }
        _ => None,
    }
}

fn envelope_or_null(value: &Value) -> Cow<'_, Value> {
    envelope(value).unwrap_or(Cow::Borrowed(&NULL))
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum EntryKey<'a> {
    Int(i64),
    Str(&'a str),
    Owned(String),
}

impl<'a> EntryKey<'a> {
    pub(super) fn from_id(id: &'a Value) -> Self {
        id.as_i64()
            .map(Self::Int)
            .or_else(|| id.as_str().map(Self::Str))
            .unwrap_or_else(|| Self::Owned(id.to_string()))
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(v) => v.as_f64().is_some_and(|v| v != 0.0),
        Value::String(v) => !v.is_empty(),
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

fn output(entry: &Value) -> Option<Cow<'_, Value>> {
    (kind(entry) == "output")
        .then(|| envelope(&entry["event"]["data"]))
        .flatten()
}

fn short_tool_name(name: &str) -> &str {
    name.rsplit("__").next().unwrap_or(name)
}

fn codex_tool_name<'a>(what: &'a str, tool: &'a str) -> &'a str {
    if what == "mcp_tool_call" { tool } else { what }
}

fn codex_ignored_item(what: &str, tool: &str) -> bool {
    matches!(what, "" | "agent_message" | "reasoning" | "todo_list") || plan_tool(tool)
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

fn assistant_id_value(value: &Value) -> Option<Option<String>> {
    if value["type"] != "assistant" || has_error(value) {
        return None;
    }
    let message = envelope(&value["message"])?;
    (!message_text(&message).trim().is_empty()).then(|| message["id"].as_str().map(str::to_owned))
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
    pub(super) quiet: HashSet<&'a str>,
    pub(super) compact_tasks: HashSet<&'a str>,
    pub(super) room_turns: HashSet<&'a str>,
    pub(super) last_task: &'a str,
    pub(super) entry_pos: HashMap<(&'a str, EntryKey<'a>), usize>,
    pub(super) tool_ask_pos: HashMap<&'a str, usize>,
}

struct Stream<'a> {
    anchor: Value,
    position: usize,
    model: RunModel<'a>,
    blocks: BTreeMap<i64, (String, String)>,
    last_text_block: Option<i64>,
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
    let (mut quiet, mut compact_tasks, mut room_turns) =
        (HashSet::new(), HashSet::new(), HashSet::new());
    let mut last_task = "";
    let mut entry_pos = HashMap::<(&str, EntryKey<'_>), usize>::new();
    let mut tool_ask_pos = HashMap::<&str, usize>::new();
    // Tasks with a question that reached the owner. A refused call leaves none, and the Bot goes on
    // in words: the call that counts is the last one before the question, or the first after it
    // when the question was saved ahead of the run's output.
    let mut questioned = HashSet::<&str>::new();
    let mut settled = HashSet::<&str>::new();

    for (pos, entry) in entries.iter().enumerate() {
        let task = string(entry, "task_id");
        let origin = string(entry, "origin");
        if let Some(task_str) = entry["task_id"].as_str() {
            match origin {
                "quiet" => {
                    quiet.insert(task_str);
                }
                "room" => {
                    quiet.insert(task_str);
                    room_turns.insert(task_str);
                }
                "compact" => {
                    compact_tasks.insert(task_str);
                }
                _ => {}
            }
        }
        if entry["kind"] == "user_message"
            && !matches!(origin, "review" | "compact" | "notice" | "quiet")
        {
            last_task = entry["task_id"].as_str().unwrap_or("");
        }
        let id_key = EntryKey::from_id(&entry["id"]);
        if !task.is_empty() {
            entry_pos.entry((task, id_key.clone())).or_insert(pos);
        }
        if !seen.insert((task, id_key)) {
            continue;
        }
        let model = models.entry(task).or_default();
        model.observe(kind(entry), &entry["event"]["data"]);
        let model = *model;
        let execution = (task, model.phase);
        let value = output(entry);
        if !task.is_empty()
            && !settled.contains(task)
            && value.as_deref().is_some_and(asks_user_tool_value)
        {
            tool_ask_pos.insert(task, pos);
            if questioned.contains(task) {
                settled.insert(task);
            }
        }
        if action_id(entry).is_some()
            && entry["event"]["data"]["connector"] == "question"
            && questioned.insert(task)
            && tool_ask_pos.contains_key(task)
        {
            settled.insert(task);
        }
        if let Some(value) = value.as_deref().filter(|value| {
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
                            last_text_block: None,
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
                        if block_kind == "text" {
                            stream.last_text_block = Some(index);
                        }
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
        if let Some(value) = value.as_deref() {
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
                let content = message.list("content");
                let text = text_content(&message);
                if let Some(stream) = message["id"]
                    .as_str()
                    .and_then(|id| streams.get_mut(&(execution, id.to_owned())))
                    .filter(|_| !text.is_empty())
                {
                    if let (1, Some(index)) = (content.len(), stream.last_text_block) {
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
    let (mut snapshots, mut hidden, mut success_rows) =
        (HashMap::new(), HashSet::new(), Vec::new());
    for (index, (entry, model)) in rows
        .iter()
        .enumerate()
        .filter_map(|(index, row)| row.as_ref().map(|row| (index, row)))
    {
        let task = string(entry, "task_id");
        let execution = (task, model.phase);
        if let Some(value) = output(entry) {
            if !task.is_empty()
                && let Some(id) = assistant_id_value(&value)
            {
                authoritative.insert(execution);
                if let Some(id) = id
                    && let Some(previous) = snapshots.insert((execution, id), index)
                {
                    hidden.insert(previous);
                }
            } else if value["type"] == "result"
                && value["subtype"] == "success"
                && !has_error(&value)
            {
                success_rows.push((
                    index,
                    execution,
                    !message_text(&entry["event"]["data"]).trim().is_empty(),
                ));
            }
        }
    }
    let fallback: HashSet<_> = success_rows
        .iter()
        .filter(|(_, execution, nonempty)| *nonempty && !authoritative.contains(execution))
        .map(|(_, execution, _)| *execution)
        .collect();
    for ((execution, _), stream) in &streams {
        if !stream.authoritative && fallback.contains(execution) {
            hidden.insert(stream.position);
        }
    }
    for (index, execution, _) in success_rows {
        if !execution.0.is_empty() && authoritative.contains(&execution) {
            hidden.insert(index);
        }
    }
    tool_ask_pos.retain(|task, _| settled.contains(task));
    Presented {
        rows: rows
            .into_iter()
            .enumerate()
            .filter_map(|(index, row)| row.filter(|_| !hidden.contains(&index)))
            .collect(),
        models,
        quiet,
        compact_tasks,
        room_turns,
        last_task,
        entry_pos,
        tool_ask_pos,
    }
}

fn dialogue_from(entry: &Value, parsed_output: Option<&Value>) -> Option<String> {
    if kind(entry) != "output" {
        return None;
    }
    if let Some(text) = entry["assistantText"].as_str() {
        return Some(text.to_owned());
    }
    let value = parsed_output.filter(|value| !has_error(value))?;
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

pub fn dialogue(entry: &Value) -> Option<String> {
    if kind(entry) != "output" {
        return None;
    }
    if let Some(text) = entry["assistantText"].as_str() {
        return Some(text.to_owned());
    }
    dialogue_from(entry, output(entry).as_deref())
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

fn asks_user_tool_value(value: &Value) -> bool {
    if value["type"] == "assistant"
        && !has_error(value)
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
        string(value, "type"),
        "item.started" | "item.updated" | "item.completed"
    ) && envelope(&value["item"]).is_some_and(|item| {
        item["type"] == "mcp_tool_call" && is_ask_user_name(string(&item, "tool"))
    })
}

pub(super) struct VisibleRow {
    pub(super) index: usize,
    pub(super) dialogue: Option<String>,
    pub(super) compaction: bool,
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
fn compaction_value(value: &Value) -> bool {
    value["type"] == "system" && value["subtype"] == "compact_boundary"
        || value["type"] == "item.completed"
            && envelope(&value["item"]).is_some_and(|item| item["type"] == "context_compaction")
}

pub(super) fn visible_rows(
    presented: &Presented<'_>,
    tasks: &HashMap<String, Value>,
) -> Vec<VisibleRow> {
    let mut asked = HashSet::new();
    presented
        .rows
        .iter()
        .enumerate()
        .filter_map(|(index, (entry, _))| {
            let task = string(entry, "task_id");
            if action_id(entry).is_some() {
                if entry["event"]["data"]["connector"] == "question"
                    && !presented.tool_ask_pos.contains_key(task)
                {
                    asked.insert(task.to_owned());
                }
                return Some(VisibleRow {
                    index,
                    dialogue: None,
                    compaction: false,
                });
            }
            let user = entry["kind"] == "user_message";
            let ev_kind = kind(entry);
            if (user && entry["origin"] == "quiet")
                || (!user && entry["origin"] == "setup" && ev_kind != "bot_file")
                || (!user && entry["origin"] == "compact" && ev_kind != "file_changes")
            {
                return None;
            }
            let parsed = (ev_kind == "output").then(|| output(entry)).flatten();
            let text = dialogue_from(entry, parsed.as_deref());
            let compaction = parsed.as_deref().is_some_and(compaction_value);
            let said = text.as_deref().unwrap_or("").trim();
            let status = tasks
                .get(task)
                .map(|task| string(task, "status"))
                .unwrap_or("");
            if (presented.quiet.contains(task)
                && matches!(status, "running" | "completed")
                && said.starts_with("[[")
                && super::SILENT.starts_with(said))
                || (entry["origin"] == "room" && only_emoji(said))
            {
                return None;
            }
            let after_ask = if let Some(&cutoff) = presented.tool_ask_pos.get(task) {
                presented
                    .entry_pos
                    .get(&(task, EntryKey::from_id(&entry["id"])))
                    .is_some_and(|&pos| pos > cutoff)
            } else {
                asked.contains(task)
            };
            let keep = user
                || matches!(ev_kind, "bot_file" | "runner_notice" | "file_changes")
                || compaction
                || (text.is_some() && (!after_ask || said.contains("```genmubot-card")));
            keep.then_some(VisibleRow {
                index,
                dialogue: text,
                compaction,
            })
        })
        .collect()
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
    has_error(&value)
        || value["type"] == "error"
        || (value["type"] == "result" && string(&value, "subtype").starts_with("error"))
        || value["status"] == "failed"
        || (value["type"] == "stream_event"
            && envelope(&value["event"])
                .is_some_and(|frame| has_error(&frame) || frame["type"] == "error"))
}

pub(crate) const LIMIT_UNKNOWN: &str = "模型的额度用完了或请求太频繁，过一会儿再试";
pub(crate) const SPEND_LIMIT: &str = "当前 API 项目的额度或消费已达上限，请检查用量和账单";
const RATE_LIMIT: &str = "请求太频繁，请稍后重试";
pub(crate) const CONTEXT_FULL: &str = "上下文已满";
/// A bare 413: one large picture and a long history both cause it.
pub(crate) const REQUEST_TOO_LARGE: &str = "这次发送的内容太大";
pub(crate) const OUTPUT_LIMIT: &str = "回答太长，超出了模型一次能写的长度，可以让 Bot 分几次写";
pub(crate) const VENDOR_NOT_FOUND: &str = "找不到所选模型或接口地址，请检查模型名称和供应商地址";
pub(crate) const CONTENT_FILTERED: &str = "回答被模型供应商的安全策略拦截，请调整提示词后重试";
pub(crate) const NON_SSE_RESPONSE: &str =
    "模型供应商返回的不是流式接口数据，请检查供应商接口地址是否正确";
use crate::turn_failure::{
    KEY_REFUSED as VENDOR_AUTH_DENIED, NOT_SIGNED_IN as CLI_AUTH_FAILED,
    OLD_KEY_REFUSED as VENDOR_AUTH_DENIED_BEFORE, TurnFailure,
};

// Priority causes outrank any HTTP status code (e.g. Anthropic reports credit balance as 400).
const PRIORITY_CAUSES: &[(&[&str], &str)] = &[
    (
        &[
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
        ],
        CONTEXT_FULL,
    ),
    (
        &[
            "max_output_tokens",
            "output token maximum",
            "finishreason: max_tokens",
            "output limit reached",
        ],
        OUTPUT_LIMIT,
    ),
    (
        &[
            "billing_error",
            "credit balance",
            "insufficient balance",
            "insufficient_balance",
        ],
        SPEND_LIMIT,
    ),
];

// "stopped by upstream" alone also covers a malformed tool call or an overloaded vendor, so only
// the reasons vendors give for their content rules count.
const SAFETY_NEEDLES: &[&str] = &[
    "refused by upstream",
    "blocked by gemini",
    "content_filter",
    "stopped by upstream (refusal",
    "stopped by upstream (safety",
    "stopped by upstream (blocked",
    "finishreason: safety",
    "finishreason: recitation",
    "finishreason: blocklist",
    "finishreason: prohibited_content",
    "finishreason: spii",
];

const NON_SSE_NEEDLES: &[&str] = &["unexpected non-sse response"];

const AUTH_NEEDLES: &[&str] = &[
    "authentication_failed",
    "authentication_error",
    "invalid_api_key",
    "invalid x-api-key",
    "failed to authenticate",
    "not logged in",
    "401 unauthorized",
    "api error: 401 ",
    "missing bearer",
];

const SERVER_NEEDLES: &[&str] = &[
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
    "stream timed out",
    "empty or non-sse stream",
    "stopped by upstream",
];

const NETWORK_NEEDLES: &[&str] = &[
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
];

/// `vendor`: the run went through a model vendor (an API key, often a relay), not the CLI's sign-in.
fn plain_cause(text: &str, vendor: bool, http_status: Option<u16>) -> String {
    // Saved failures from clients that could persist a Gemini choice without a vendor.
    if http_status.is_none()
        && text == "A Gemini run requires a configured Google or Vertex AI vendor"
    {
        return t(crate::composition::models::GEMINI_SOURCE_REQUIRED, &[]);
    }
    if text == VENDOR_AUTH_DENIED_BEFORE {
        return t(VENDOR_AUTH_DENIED, &[]);
    }
    // Compacting fixes a full context whatever status came with it: the server's
    // `is_context_length_error` words, plus Claude Code's and Codex's own notices.
    // Known limit: the stderr fallback in `ending` reads its lines through here too, so on a run
    // that failed with no stated reason, a warning that merely mentions these words names a full
    // context. The spend, limit, network and output-limit words below share this; a warning that
    // only names `CLAUDE_CODE_MAX_OUTPUT_TOKENS` reads as the output limit. Cursor, OpenCode and
    // Antigravity output-limit wordings are unknown.
    let said = text.to_lowercase();
    for &(needles, cause) in PRIORITY_CAUSES {
        if needles.iter().any(|words| said.contains(words)) {
            return t(cause, &[]);
        }
    }
    if http_status == Some(402) {
        return t(SPEND_LIMIT, &[]);
    }
    if http_status == Some(413) {
        return t(REQUEST_TOO_LARGE, &[]);
    }
    if (http_status.is_none() || matches!(http_status, Some(400 | 422)))
        && SAFETY_NEEDLES.iter().any(|words| said.contains(words))
    {
        return t(CONTENT_FILTERED, &[]);
    }
    // Only exact bridge categories refine the status. Never echo an upstream body.
    if vendor {
        match (http_status, text.trim()) {
            (
                Some(400 | 403),
                "API Error: 400 invalid_api_key" | "API Error: 403 invalid_api_key",
            ) => return t(VENDOR_AUTH_DENIED, &[]),
            (Some(400 | 422), _) => {
                return t("模型供应商无法处理这次请求，请检查所选模型和参数", &[]);
            }
            (Some(404), _) => return t(VENDOR_NOT_FOUND, &[]),
            (Some(429), "API Error: 429 insufficient_quota") => return t(SPEND_LIMIT, &[]),
            (Some(429), "API Error: 429 rate_limit_exceeded") => return t(RATE_LIMIT, &[]),
            _ => {}
        }
    }
    // An explicit status takes precedence over phrases quoted in the provider's body.
    let (text, lower) = if http_status.is_some() {
        ("", "")
    } else {
        (text, said.as_str())
    };
    let any = |values: &[&str]| values.iter().any(|value| lower.contains(value));
    if any(NON_SSE_NEEDLES) {
        return t(NON_SSE_RESPONSE, &[]);
    }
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
        crate::turn_failure::MODEL_ACCESS_DENIED
    } else if matches!(http_status, Some(401 | 403))
        || (!vendor && lower.contains("authentication failed or timed out"))
        || any(AUTH_NEEDLES)
    {
        if vendor {
            VENDOR_AUTH_DENIED
        } else {
            CLI_AUTH_FAILED
        }
    } else if text
        // A routine's own line says more around it: which one, and that it is paused.
        .split_once("Cannot launch ")
        .is_some_and(|(before, _)| before.is_ascii())
    {
        "这个模型的程序还没装好"
    } else if http_status == Some(429)
        || rate_limit
        || standalone_429
        || any(&["usage limit", "quota", "too many requests"])
    {
        LIMIT_UNKNOWN
    } else if matches!(http_status, Some(500..=599)) || any(SERVER_NEEDLES) {
        if vendor {
            "模型供应商服务暂时异常，请稍后重试或切换其他模型"
        } else {
            "模型服务暂时异常，请稍后重试"
        }
    } else if any(NETWORK_NEEDLES) {
        "连不上模型服务，检查网络后重试"
    } else if text.contains("upstream returned an empty response") {
        "模型没有返回内容，请重试"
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
    (status.len() == 3)
        .then(|| status.parse().ok())
        .flatten()
        .filter(|code| (400..600).contains(code))
}

/// Pass a parsed HTTP status to `plain_cause` (which suppresses raw body text) for vendor runs or
/// whenever the status code itself maps to a localized cause.
fn status_for_plain_cause(vendor: bool, status: Option<u16>) -> Option<u16> {
    status.filter(|&code| vendor || matches!(code, 401 | 402 | 403 | 413 | 429 | 500..=599))
}

fn has_han(text: &str) -> bool {
    text.chars()
        .any(|ch| ('\u{4E00}'..='\u{9FFF}').contains(&ch))
}

/// Why a routine's run failed, in the reader's words: the server's own sentence, or the cause
/// behind an engine's.
pub fn routine_reason(text: &str) -> String {
    let shown = genmubot_client_core::i18n::t_server(text);
    if shown != text || has_han(text) {
        return shown;
    }
    let cause = plain_cause(text, false, None);
    if cause.is_empty() { shown } else { cause }
}

/// The server's sentence. One that carries a reason (a routine's) is translated around it, so the
/// reason is put in the reader's words first.
fn server_sentence(text: &str) -> String {
    let text = match text.split_once("原因：") {
        Some((head, reason)) if !head.is_empty() => {
            &format!("{head}原因：{}", routine_reason(reason))
        }
        _ => text,
    };
    genmubot_client_core::i18n::t_server(text)
}

fn failure_reason(entry: &Value, vendor: bool, foreign: &mut Vec<String>) -> (String, Option<u16>) {
    let value = envelope_or_null(&entry["event"]["data"]);
    if value["type"] == "result" {
        match string(&value, "subtype") {
            "error_no_progress" => {
                return (
                    t(
                        "多次操作都得到相同结果，已暂停。请核对最后一步再继续。",
                        &[],
                    ),
                    None,
                );
            }
            "error_max_turns" => {
                return (t("这一轮的步数用完了，可以让 Bot 接着做", &[]), None);
            }
            _ => {}
        }
    }
    let frame = (value["type"] == "stream_event")
        .then(|| envelope(&value["event"]))
        .flatten();
    let error = value
        .get("error")
        .filter(|value| !value.is_null())
        .or_else(|| frame.as_deref().map(|f| &f["error"]))
        .unwrap_or(&NULL);
    let errors = value
        .list("errors")
        .iter()
        .filter_map(Value::as_str)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(&t("；", &[]));
    let detail = envelope_or_null(error);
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
        errors.as_str(),
        // Claude's catch-all codes name no cause; the words that come with them do.
        error
            .as_str()
            .filter(|code| !matches!(*code, "unknown" | "invalid_request"))
            .unwrap_or(""),
        string(&detail, "message"),
        string(&value, "message"),
        string(&value, "result"),
    ];
    let reason = auth
        .or_else(|| alternatives.into_iter().find(|text| !text.is_empty()))
        .unwrap_or("");
    let parsed_status = alternatives.into_iter().find_map(http_status_from_prefix);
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
    let shown = server_sentence(&first);
    // The server writes its own lines in Chinese, and the dictionary translates the ones it
    // knows. Anything else is an engine's or a CLI's own words: details, not the reason.
    // Known limit: a foreign line that quotes Chinese, such as a path, still reads as a reason.
    if shown == first && !first.is_empty() && !has_han(&first) {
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
    pub(crate) failure_code: Option<TurnFailure>,
    /// Details of the last automatic fallback during this turn, if any.
    pub fallback: Option<FallbackNotice>,
    pub reasons: Vec<String>,
    /// Failure lines an engine or CLI wrote in its own words and the HTTP status, kept out of
    /// `reasons`.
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
        .is_some_and(|entry| entry["event"]["data"].str_nonempty("vendor").is_some());
    // Only the server says a run failed, in the `failed` event it ends on. A tool call that
    // failed, a reconnect or a retry is a step of a run that carries on; once the run has
    // failed, those steps say why.
    let terminal = after.iter().rfind(|entry| kind(entry) == "failed");
    let ended_failed = terminal.is_some();
    let failure_code = terminal.and_then(|entry| TurnFailure::read(&entry["event"]["data"]));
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
    let failures: Vec<_> = after
        .iter()
        .filter(|entry| ended_failed && failed(entry))
        .collect();
    let capped = failures.iter().any(|entry| {
        output(entry)
            .is_some_and(|value| value["type"] == "result" && value["subtype"] == "error_max_turns")
    });
    let (mut reasons, mut detail, mut http_status) = (Vec::new(), Vec::new(), None);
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
    if [
        SPEND_LIMIT,
        RATE_LIMIT,
        CONTEXT_FULL,
        REQUEST_TOO_LARGE,
        OUTPUT_LIMIT,
        CONTENT_FILTERED,
    ]
    .iter()
    .any(|cause| reasons.contains(&t(cause, &[])))
    {
        let generic = t(LIMIT_UNKNOWN, &[]);
        reasons.retain(|reason| reason != &generic);
    }
    // A CLI may emit a generic authentication_failed before the actual denial.
    if http_status == Some(403) && (!vendor || failure_code == Some(TurnFailure::ModelUnavailable))
    {
        let login = t(CLI_AUTH_FAILED, &[]);
        let key = t(VENDOR_AUTH_DENIED, &[]);
        reasons.retain(|reason| reason != &login && reason != &key);
        let denied = t(crate::turn_failure::MODEL_ACCESS_DENIED, &[]);
        if !reasons.contains(&denied) {
            reasons.push(denied);
        }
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
        detail.push(format!("HTTP {status}"));
    }
    (!reasons.is_empty() || fallback.is_some() || interrupted || stopped || cut).then_some(Ending {
        failure_code,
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
    let short = short_tool_name(name);
    if matches!(
        short,
        "connector_request" | "connector_call" | "connector_tools"
    ) {
        return envelope(input)
            .as_deref()
            .and_then(|input| input.str_nonempty("connector"))
            .map(str::to_owned);
    }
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
    const TOOLS: &[&str] = &[
        "browser_navigate",
        "browser_screenshot",
        "browser_read",
        "browser_click",
        "browser_type",
    ];
    let short = short_tool_name(name);
    TOOLS
        .iter()
        .copied()
        .find(|t| short.eq_ignore_ascii_case(t))
}

fn browser_fallback_text(tool: &str, input: &Value) -> String {
    match tool {
        "browser_navigate" => string(input, "url").to_owned(),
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
    let short = short_tool_name(name);
    match short {
        "ask_user" => "ask",
        "bot_ask" => "delegate",
        "send_file" => "file",
        "make_picture" => "picture",
        _ if matches!(
            short.to_ascii_lowercase().as_str(),
            "grep" | "grep_search" | "ripgrep" | "search"
        ) =>
        {
            "search"
        }
        _ => tool_kind(name, input)
            .and_then(|kind| BUILT_IN.iter().find(|built| **built == kind).copied())
            .unwrap_or("connector"),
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
                Some(
                    [Some(connector), method, what]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" "),
                )
            } else {
                pick(&["url", "Url", "tool"])
            }
        }
        "delegate" => pick(&["bot", "to", "name"]),
        "subtask" | "picture" => pick(&["description", "Role", "prompt"]).map(|raw| {
            let line = raw.lines().next().unwrap_or("").trim();
            let mut chars = line.chars();
            let head: String = chars.by_ref().take(60).collect();
            if chars.next().is_some() {
                format!("{head}…")
            } else {
                head
            }
        }),
        _ => short_name
            .eq_ignore_ascii_case("glob")
            .then(|| pick(&["pattern", "path"]))
            .flatten(),
    }
}

fn extract_error_line(raw: &Value) -> Option<Value> {
    let clean = |s: &str| {
        let t = s.trim();
        (!t.is_empty()).then(|| json!(t))
    };
    if let Some(s) = raw.as_str() {
        return clean(s);
    }
    if let Some(msg) = raw.get("message").and_then(Value::as_str).and_then(clean) {
        return Some(msg);
    }
    raw.as_array()?.iter().find_map(|item| {
        item.as_str()
            .or_else(|| item.get("text").and_then(Value::as_str))
            .and_then(clean)
    })
}

fn make_run_step(name: &str, label: &str, brief: Option<&str>, input: &Value) -> Value {
    let kind = step_kind(name, input);
    let browser_tool = browser_tool_name(name);
    let text = brief
        .map(str::to_owned)
        .or_else(|| browser_tool.map(|tool| browser_fallback_text(tool, input)))
        .or_else(|| fallback_step_text(label, kind, input))
        .or_else(|| (kind == "tool").then(|| label.to_owned()))
        .unwrap_or_default();
    let mut step = json!({"kind": kind, "text": text, "status": "running"});
    if let Some(tool) = browser_tool {
        step["tool"] = json!(tool);
    }
    step
}

fn step_failure_reason(obj: &Value, failed: bool, fallback_key: &str) -> Value {
    if !failed {
        return Value::Null;
    }
    if obj["failure"].is_string() {
        return obj["failure"].clone();
    }
    extract_error_line(&obj["error"])
        .or_else(|| extract_error_line(&obj[fallback_key]))
        .unwrap_or(Value::Null)
}

fn thinking_or_text(obj: &Value) -> Option<&str> {
    obj["thinking"].as_str().or_else(|| obj["text"].as_str())
}

fn reasoning_item_text(item: &Value) -> Option<String> {
    if let Some(text) = item
        .str_nonempty("text")
        .or_else(|| item.str_nonempty("thinking"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(text.to_owned());
    }
    let joined = item["summary"]
        .as_array()?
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

fn unwrap_mcp_tool<'a>(name: &'a str, raw_input: &'a Value) -> (Cow<'a, str>, Cow<'a, Value>) {
    if name == "call_mcp_tool"
        && let Some(tool) = raw_input.str_nonempty("ToolName")
    {
        let mapped = match raw_input.str_nonempty("ServerName") {
            Some(srv) if !tool.starts_with("mcp__") => Cow::Owned(format!("mcp__{srv}__{tool}")),
            _ => Cow::Borrowed(tool),
        };
        let args = envelope(&raw_input["Arguments"]).unwrap_or_else(|| Cow::Owned(json!({})));
        return (mapped, args);
    }
    (Cow::Borrowed(name), Cow::Borrowed(raw_input))
}

fn push_claude_step(
    steps: &mut Vec<(String, Value)>,
    entry: &Value,
    at: usize,
    block: &Value,
    name: &str,
    raw_input: &Value,
) {
    let id = block["id"]
        .as_str()
        .map_or_else(|| format!("{}:{at}", entry["id"]), str::to_owned);
    if steps
        .iter()
        .rev()
        .any(|(seen, step)| *seen == id && step["status"] == "running")
    {
        return;
    }
    let (eff_name, input) = unwrap_mcp_tool(name, raw_input);
    let step = make_run_step(
        &eff_name,
        short_tool_name(&eff_name),
        block.str_nonempty("brief"),
        &input,
    );
    steps.push((id, step));
}

fn finish_run_step(steps: &mut [(String, Value)], id: &str, failed: bool, why: &Value) {
    if let Some((_, step)) = steps.iter_mut().rev().find(|(at, _)| at == id) {
        step["status"] = json!(if failed { "failed" } else { "done" });
        if failed && why.is_string() {
            step["error"] = why.clone();
        }
    }
}

fn observe_thinking_stream(
    frame: &Value,
    entry_id: &str,
    current_msg: &mut Option<String>,
    upsert: &mut impl FnMut(String, &str, bool),
) {
    let msg_id = |cur: &Option<String>| cur.clone().unwrap_or_else(|| format!("stream:{entry_id}"));
    match string(frame, "type") {
        "message_start" => {
            *current_msg = envelope(&frame["message"])
                .and_then(|m| m["id"].as_str().map(str::to_owned))
                .or_else(|| Some(format!("stream:{entry_id}")));
        }
        "content_block_start" => {
            if let (Some(i), Some(b)) = (frame["index"].as_i64(), envelope(&frame["content_block"]))
                && b["type"] == "thinking"
            {
                let m = msg_id(current_msg);
                upsert(
                    format!("msg:{m}:{i}"),
                    thinking_or_text(&b).unwrap_or(""),
                    false,
                );
            }
        }
        "content_block_delta" => {
            if let (Some(i), Some(d)) = (frame["index"].as_i64(), envelope(&frame["delta"]))
                && d["type"] == "thinking_delta"
                && let Some(c) = thinking_or_text(&d).filter(|c| !c.is_empty())
            {
                let m = msg_id(current_msg);
                upsert(format!("msg:{m}:{i}"), c, true);
            }
        }
        "message_stop" => *current_msg = None,
        _ => {}
    }
}

pub(super) const WANT_PLAN: u8 = 1;
pub(super) const WANT_THINKING: u8 = 2;
pub(super) const WANT_RUN_STEPS: u8 = 4;
pub(super) const WANT_RESULTS: u8 = 8;
const WANT_RUNNING_STEP: u8 = 16;

pub(super) struct TaskArtifacts {
    pub(super) plan: Vec<Step>,
    pub(super) thinking: Option<String>,
    pub(super) run_steps: Vec<Value>,
    pub(super) checks: Vec<CheckEvidence>,
    pub(super) pulls: Vec<PullEvidence>,
    pub(super) has_ending_signal: bool,
    pub(super) last_terminal: &'static str,
    pub(super) has_user_origin: bool,
    pub(super) has_memory_receipt: bool,
    running_step: Option<String>,
}

/// Unified single-pass per-task fold collecting plan, thinking, run steps, result evidence,
/// running step, and ending signals in one chronological walk with one envelope parse per output.
pub(super) fn collect_task_artifacts<'a>(
    records: impl IntoIterator<Item = &'a Value>,
    flags: u8,
) -> TaskArtifacts {
    let (want_plan, want_thinking, want_steps, want_results, want_running) = (
        flags & WANT_PLAN != 0,
        flags & WANT_THINKING != 0,
        flags & WANT_RUN_STEPS != 0,
        flags & WANT_RESULTS != 0,
        flags & WANT_RUNNING_STEP != 0,
    );

    let (mut plan_list, mut started, mut finished, mut tools, mut last_done) = (
        Vec::<(String, String)>::new(),
        HashMap::<String, i64>::new(),
        HashMap::<String, i64>::new(),
        HashMap::<String, Vec<String>>::new(),
        None,
    );
    let (mut think_order, mut think_segments, mut current_msg, mut seen_think) = (
        Vec::<String>::new(),
        HashMap::<String, String>::new(),
        None::<String>,
        HashSet::<i64>::new(),
    );
    let mut steps = Vec::<(String, Value)>::new();
    let (mut checks, mut pulls, mut result_calls, mut seen_results) = (
        Vec::<CheckEvidence>::new(),
        Vec::<PullEvidence>::new(),
        HashMap::<String, String>::new(),
        HashSet::<i64>::new(),
    );
    let (mut running, mut last_kind, mut turn) = (None, String::new(), 0usize);
    let (mut has_ending_signal, mut last_terminal, mut has_user_origin, mut has_memory_receipt) =
        (false, "", false, false);

    let mut start_running = |kind: String| {
        if kind != last_kind {
            turn += 1;
            last_kind.clone_from(&kind);
        }
        Some(format!("{kind}:{turn}"))
    };
    let mut upsert_thinking = |key: String, text: &str, append: bool| {
        if !think_segments.contains_key(&key) {
            think_order.push(key.clone());
        }
        if append {
            think_segments.entry(key).or_default().push_str(text);
        } else {
            think_segments.insert(key, text.to_owned());
        }
    };
    let mut apply_plan = |entry: &Value,
                          called: Vec<String>,
                          writes: Vec<Vec<(String, String)>>| {
        for kinds in called {
            let Some((text, _)) = plan_list
                .iter()
                .find(|(_, status)| status == "in_progress")
                .or_else(|| plan_list.iter().find(|(_, status)| status != "completed"))
            else {
                continue;
            };
            let used = tools.entry(text.clone()).or_default();
            if !used.contains(&kinds) {
                used.push(kinds);
            }
        }
        let mut writes = writes.into_iter().filter(|w| !w.is_empty()).peekable();
        if writes.peek().is_none() {
            return;
        }
        let at = event_time(entry).map(|time| time.timestamp());
        for write in writes {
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
            plan_list = write;
        }
    };

    for (idx, entry) in records.into_iter().enumerate() {
        let ev_kind = kind(entry);
        let data = &entry["event"]["data"];
        match ev_kind {
            "completed" => last_terminal = "completed",
            "failed" => {
                last_terminal = "failed";
                has_ending_signal = true;
            }
            "stopped" => {
                last_terminal = "stopped";
                has_ending_signal = true;
            }
            "fallback" | "interrupted" => has_ending_signal = true,
            _ => {}
        }
        if entry["kind"] == "user_message" && matches!(string(entry, "origin"), "" | "user") {
            has_user_origin = true;
        }
        if ev_kind == "memory_receipt"
            || entry.get("memory_receipt").is_some()
            || data.get("memory_receipt").is_some()
        {
            has_memory_receipt = true;
        }
        let fresh_results = want_results
            && entry["id"]
                .as_i64()
                .is_none_or(|id| seen_results.insert(id));
        match ev_kind {
            "running" | "fallback" if fresh_results => result_calls.clear(),
            "tool_result" | "connector_action_finished" => {
                if fresh_results
                    && matches!(data["status"].as_str(), Some("succeeded" | "executed"))
                    && let Some(url) = data["result_pull"].as_str()
                {
                    pulls.push((url.to_owned(), true));
                }
                if want_steps && ev_kind == "connector_action_finished" {
                    let id = format!("action:{}", string(data, "action_id"));
                    match string(data, "status") {
                        "approved" | "" => {}
                        "executed" | "answered" => {
                            finish_run_step(&mut steps, &id, false, &Value::Null)
                        }
                        other => finish_run_step(&mut steps, &id, true, &json!(other)),
                    }
                }
            }
            "connector_action" if want_steps && data["connector"] != "question" => {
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
                steps.push((
                    format!("action:{}", string(data, "action_id")),
                    json!({"kind": "approval", "text": what, "status": "running"}),
                ));
            }
            "output" => {
                let Some(value) = envelope(data) else {
                    continue;
                };
                let val_type = string(&value, "type");
                if val_type == "result" && value["stop_reason"] == "max_tokens" {
                    has_ending_signal = true;
                }
                if !want_plan && !want_thinking && !want_steps && !fresh_results && !want_running {
                    continue;
                }
                let think_eid = want_thinking
                    .then(|| {
                        let fresh = entry["id"].as_i64().is_none_or(|id| seen_think.insert(id));
                        (fresh && !has_error(&value)).then(|| {
                            entry["id"]
                                .as_i64()
                                .map(|n| n.to_string())
                                .unwrap_or_else(|| format!("idx:{idx}"))
                        })
                    })
                    .flatten();
                match val_type {
                    "stream_event" => {
                        let frame = envelope_or_null(&value["event"]);
                        if want_running {
                            let block = envelope_or_null(&frame["content_block"]);
                            let name = string(&block, "name");
                            if frame["type"] == "content_block_start"
                                && block["type"] == "tool_use"
                                && !plan_tool(name)
                                && let Some(k) = tool_kind(name, &block["input"])
                            {
                                running = start_running(k);
                            }
                        }
                        if let Some(entry_id) = think_eid.as_deref()
                            && frame.is_object()
                            && !has_error(&frame)
                        {
                            observe_thinking_stream(
                                &frame,
                                entry_id,
                                &mut current_msg,
                                &mut upsert_thinking,
                            );
                        }
                    }
                    "assistant" | "user" => {
                        let is_assistant = val_type == "assistant";
                        let message = envelope_or_null(&value["message"]);
                        let content = message.list("content");
                        let think_msg_id = think_eid
                            .filter(|_| is_assistant && !content.is_empty())
                            .map(|eid| {
                                message["id"]
                                    .as_str()
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| format!("assistant:{eid}"))
                            });
                        let (mut plan_writes, mut plan_called) = (Vec::new(), Vec::new());
                        for (at, raw_block) in content.iter().enumerate() {
                            let block = envelope_or_null(raw_block);
                            let btype = string(&block, "type");
                            if let Some(msg_id) = think_msg_id.as_deref()
                                && btype == "thinking"
                                && let Some(text) =
                                    thinking_or_text(&block).filter(|t| !t.trim().is_empty())
                            {
                                upsert_thinking(format!("msg:{msg_id}:{at}"), text, false);
                            }
                            match btype {
                                "tool_use" | "server_tool_use" => {
                                    let name = string(&block, "name");
                                    let is_plan = plan_tool(name);
                                    if want_running && !(btype == "tool_use" && is_plan) {
                                        running = start_running(
                                            tool_kind(name, &block["input"])
                                                .unwrap_or_else(|| "tool".into()),
                                        );
                                    }
                                    let raw_input = if (want_plan && is_assistant)
                                        || (want_steps && !is_plan)
                                    {
                                        envelope_or_null(&block["input"])
                                    } else {
                                        Cow::Borrowed(&NULL)
                                    };
                                    if want_plan && is_assistant {
                                        if is_plan {
                                            plan_writes.push(written(
                                                raw_input
                                                    .get("steps")
                                                    .unwrap_or(&raw_input["todos"]),
                                            ));
                                        } else {
                                            plan_called.extend(tool_kind(name, &raw_input));
                                        }
                                    }
                                    if want_steps && !is_plan {
                                        push_claude_step(
                                            &mut steps, entry, at, &block, name, &raw_input,
                                        );
                                    }
                                    if fresh_results
                                        && is_assistant
                                        && btype == "tool_use"
                                        && let (Some(id), Some(cmd)) =
                                            (block["id"].as_str(), block["result_check"].as_str())
                                    {
                                        result_calls.insert(id.to_owned(), cmd.to_owned());
                                    }
                                }
                                "tool_result" => {
                                    if want_running {
                                        running = None;
                                    }
                                    if want_steps {
                                        let failed = block["is_error"] == true;
                                        let why = step_failure_reason(&block, failed, "content");
                                        finish_run_step(
                                            &mut steps,
                                            string(&block, "tool_use_id"),
                                            failed,
                                            &why,
                                        );
                                    }
                                    if fresh_results
                                        && !is_assistant
                                        && let (Some(id), Some(failed)) = (
                                            block["tool_use_id"].as_str(),
                                            block["is_error"].as_bool(),
                                        )
                                        && let Some(cmd) = result_calls.remove(id)
                                    {
                                        checks.push((cmd, !failed, None));
                                    }
                                }
                                "text" if want_running => running = None,
                                _ => {}
                            }
                        }
                        if want_plan && is_assistant {
                            apply_plan(entry, plan_called, plan_writes);
                        }
                    }
                    "item.started" | "item.updated" | "item.completed" => {
                        let item = envelope_or_null(&value["item"]);
                        let (what, tool) = (string(&item, "type"), string(&item, "tool"));
                        if let Some(entry_id) = think_eid.as_deref()
                            && what == "reasoning"
                            && let Some(text) = reasoning_item_text(&item)
                        {
                            let id = item
                                .str_nonempty("id")
                                .map_or_else(|| format!("item:{entry_id}"), str::to_owned);
                            upsert_thinking(format!("reasoning:{id}"), &text, false);
                        }
                        let is_step_item = matches!(val_type, "item.started" | "item.completed")
                            && !codex_ignored_item(what, tool);
                        if want_running && is_step_item {
                            running = if val_type == "item.started" {
                                let name = if what == "mcp_tool_call" {
                                    item["tool"].as_str().unwrap_or(what)
                                } else {
                                    what
                                };
                                start_running(
                                    tool_kind(name, &item["arguments"])
                                        .unwrap_or_else(|| "tool".into()),
                                )
                            } else {
                                None
                            };
                        }
                        let arguments = if want_plan || (want_steps && is_step_item) {
                            envelope_or_null(&item["arguments"])
                        } else {
                            Cow::Borrowed(&NULL)
                        };
                        if want_plan {
                            let (mut writes, mut called) = (Vec::new(), Vec::new());
                            if what == "todo_list" {
                                writes.push(written(&item["items"]));
                            } else if what == "mcp_tool_call" && plan_tool(tool) {
                                writes.push(written(&arguments["steps"]));
                            } else if val_type == "item.started"
                                && !matches!(what, "" | "agent_message" | "reasoning")
                            {
                                called.extend(tool_kind(codex_tool_name(what, tool), &arguments));
                            }
                            if !called.is_empty() || !writes.is_empty() {
                                apply_plan(entry, called, writes);
                            }
                        }
                        if want_steps && is_step_item {
                            let id = item
                                .str_nonempty("id")
                                .map_or_else(|| entry["id"].to_string(), str::to_owned);
                            if !steps.iter().any(|(seen, _)| *seen == id) {
                                let name = codex_tool_name(what, tool);
                                steps.push((
                                    id.clone(),
                                    make_run_step(
                                        name,
                                        name,
                                        item.str_nonempty("brief"),
                                        &arguments,
                                    ),
                                ));
                            }
                            if val_type == "item.completed" {
                                let failed = item["failed"] == true;
                                let why = step_failure_reason(&item, failed, "aggregated_output");
                                finish_run_step(&mut steps, &id, failed, &why);
                            }
                        }
                        if fresh_results
                            && val_type == "item.completed"
                            && what == "command_execution"
                        {
                            let result = &item["result_evidence"];
                            if let (Some(cmd), Some(passed), Some(code)) = (
                                result["check"].as_str(),
                                result["passed"].as_bool(),
                                result["exit_code"].as_i64(),
                            ) {
                                checks.push((cmd.to_owned(), passed, Some(code)));
                            }
                            if let Some(url) = result["pull"].as_str() {
                                pulls.push((url.to_owned(), false));
                            }
                        }
                    }
                    "thinking" | "reasoning" => {
                        if let Some(entry_id) = think_eid.as_deref()
                            && let Some(text) = thinking_or_text(&value)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                        {
                            upsert_thinking(format!("direct:{entry_id}"), text, false);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    let plan = plan_list
        .into_iter()
        .map(|(text, status)| {
            let secs = match (started.get(&text), finished.get(&text)) {
                (Some(begun), Some(done)) if status == "completed" => (done - begun).max(0) as u64,
                _ => 0,
            };
            let used = tools.remove(&text).unwrap_or_default();
            (text, status, secs, used)
        })
        .collect();
    let thinking = {
        let joined = think_order
            .into_iter()
            .filter_map(|key| think_segments.remove(&key))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        (!joined.is_empty()).then_some(joined)
    };
    let run_steps = steps
        .into_iter()
        .map(|(id, mut step)| {
            if !id.is_empty() {
                step["id"] = json!(id);
            }
            step
        })
        .collect();
    TaskArtifacts {
        plan,
        thinking,
        run_steps,
        checks,
        pulls,
        has_ending_signal,
        last_terminal,
        has_user_origin,
        has_memory_receipt,
        running_step: running,
    }
}

fn collect_for_task(entries: &[Value], task: &str, flags: u8) -> TaskArtifacts {
    collect_task_artifacts(
        entries
            .iter()
            .filter(|e| e["task_id"].as_str() == Some(task)),
        flags,
    )
}

#[allow(dead_code)]
/// Extracted reasoning / thinking text for an assistant turn, kept strictly separate from
/// `dialogue()` so main reply text, copy actions, and Markdown rendering stay clean.
pub fn turn_thinking(entries: &[Value], task: &str) -> Option<String> {
    collect_for_task(entries, task, WANT_THINKING).thinking
}

#[allow(dead_code)]
/// Everything a run did, in order, for the step list under its reply: each tool call as
/// {id, kind, text, status: running / done / failed, error}, and each approval it waited on.
/// The server keeps only `brief` (what a call worked on) and `failure` (why it failed).
pub fn run_steps(entries: &[Value], task: &str) -> Vec<Value> {
    collect_for_task(entries, task, WANT_RUN_STEPS).run_steps
}

/// The kinds of tool every engine has; any other kind `tool_kind` gives is a connected app's
/// id, whose logo marks the step in the task list.
pub const BUILT_IN: [&str; 7] = [
    "command", "read", "edit", "search", "web", "subtask", "tool",
];

fn plan_tool(name: &str) -> bool {
    matches!(short_tool_name(name), "task_plan" | "TodoWrite")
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
    collect_for_task(entries, task, WANT_PLAN).plan
}

/// What the task is doing now, as `kind:turn`, where turn counts how many times the kind has
/// changed in this task.
pub fn running_step(entries: &[Value], task: &str) -> Option<String> {
    collect_for_task(entries, task, WANT_RUNNING_STEP).running_step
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
fn a_drawing_step_says_what_is_drawn() {
    let name = "mcp__genmubot__make_picture";
    let step = make_run_step(name, "make_picture", None, &json!({"prompt":"a cat"}));
    assert_eq!(step["kind"], "picture");
    assert_eq!(step["text"], "a cat");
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

#[test]
fn streaming_single_block_assistant_snapshot_after_block_stop_does_not_duplicate_or_overwrite() {
    // Thinking (block 0) + text (block 1) -> content_block_stop -> single-block assistant snapshot.
    let thinking_then_text = vec![
        json!({"id": 1, "task_id": "t1", "kind": "user_message", "content": "hi"}),
        json!({"id": 2, "task_id": "t1", "event": {"kind": "output", "data": {
            "type": "stream_event",
            "event": {"type": "message_start", "message": {"id": "msg-1"}}
        }}}),
        json!({"id": 3, "task_id": "t1", "event": {"kind": "output", "data": {
            "type": "stream_event",
            "event": {"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}
        }}}),
        json!({"id": 4, "task_id": "t1", "event": {"kind": "output", "data": {
            "type": "stream_event",
            "event": {"type": "content_block_stop", "index": 0}
        }}}),
        json!({"id": 5, "task_id": "t1", "event": {"kind": "output", "data": {
            "type": "stream_event",
            "event": {"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}
        }}}),
        json!({"id": 6, "task_id": "t1", "event": {"kind": "output", "data": {
            "type": "stream_event",
            "event": {"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Hello"}}
        }}}),
        json!({"id": 7, "task_id": "t1", "event": {"kind": "output", "data": {
            "type": "stream_event",
            "event": {"type": "content_block_stop", "index": 1}
        }}}),
        json!({"id": 8, "task_id": "t1", "event": {"kind": "output", "data": {
            "type": "assistant",
            "message": {"id": "msg-1", "content": [{"type": "text", "text": "Hello"}]}
        }}}),
    ];
    let presented = present(&thinking_then_text);
    assert_eq!(presented.rows.len(), 2);
    assert_eq!(presented.rows[1].0["assistantText"], "Hello");

    // Text (block 0) + tool_use (block 1) + text (block 2) -> content_block_stop -> single-block snapshot.
    let tool_use_then_text = vec![
        json!({"id": 10, "task_id": "t2", "kind": "user_message", "content": "run"}),
        json!({"id": 11, "task_id": "t2", "event": {"kind": "output", "data": {
            "type": "stream_event",
            "event": {"type": "message_start", "message": {"id": "msg-2"}}
        }}}),
        json!({"id": 12, "task_id": "t2", "event": {"kind": "output", "data": {
            "type": "stream_event",
            "event": {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}
        }}}),
        json!({"id": 13, "task_id": "t2", "event": {"kind": "output", "data": {
            "type": "stream_event",
            "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Part 1"}}
        }}}),
        json!({"id": 14, "task_id": "t2", "event": {"kind": "output", "data": {
            "type": "stream_event",
            "event": {"type": "content_block_stop", "index": 0}
        }}}),
        json!({"id": 15, "task_id": "t2", "event": {"kind": "output", "data": {
            "type": "stream_event",
            "event": {"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "name": "Read"}}
        }}}),
        json!({"id": 16, "task_id": "t2", "event": {"kind": "output", "data": {
            "type": "stream_event",
            "event": {"type": "content_block_stop", "index": 1}
        }}}),
        json!({"id": 17, "task_id": "t2", "event": {"kind": "output", "data": {
            "type": "stream_event",
            "event": {"type": "content_block_start", "index": 2, "content_block": {"type": "text", "text": ""}}
        }}}),
        json!({"id": 18, "task_id": "t2", "event": {"kind": "output", "data": {
            "type": "stream_event",
            "event": {"type": "content_block_delta", "index": 2, "delta": {"type": "text_delta", "text": "Part 2"}}
        }}}),
        json!({"id": 19, "task_id": "t2", "event": {"kind": "output", "data": {
            "type": "stream_event",
            "event": {"type": "content_block_stop", "index": 2}
        }}}),
        json!({"id": 20, "task_id": "t2", "event": {"kind": "output", "data": {
            "type": "assistant",
            "message": {"id": "msg-2", "content": [{"type": "text", "text": "Part 2"}]}
        }}}),
    ];
    let presented = present(&tool_use_then_text);
    assert_eq!(presented.rows.len(), 2);
    assert_eq!(presented.rows[1].0["assistantText"], "Part 1\nPart 2");
}

#[test]
fn notice_and_quiet_turns_do_not_steal_last_task_from_failed_or_stopped_turn() {
    for origin in ["notice", "quiet"] {
        // Stopped turn followed by notice/quiet turn keeps Retry/Continue (retryable=true).
        let stopped_entries = vec![
            json!({
                "id": 1,
                "task_id": "user-turn",
                "kind": "user_message",
                "content": "fix it",
                "task": {"id": "user-turn", "status": "stopped"}
            }),
            json!({
                "id": 2,
                "task_id": "user-turn",
                "event": {"kind": "started", "data": {}}
            }),
            json!({
                "id": 3,
                "task_id": "user-turn",
                "event": {"kind": "stopped", "data": {"reason": "stopped"}}
            }),
            json!({
                "id": 4,
                "task_id": "sys-turn",
                "kind": "user_message",
                "origin": origin,
                "content": "system check",
                "task": {"id": "sys-turn", "status": "completed"}
            }),
        ];
        let presented = present(&stopped_entries);
        assert_eq!(presented.last_task, "user-turn", "origin={origin}");

        let rows = crate::presentation::dialogue(&stopped_entries);
        let note_row = rows
            .iter()
            .find(|row| row["id"] == "ending:user-turn")
            .expect("ending note row for stopped turn");
        assert_eq!(
            note_row["retryable"], true,
            "stopped user turn must remain retryable/continuable after {origin} turn"
        );

        // Failed turn followed by notice/quiet turn also keeps Retry (retryable=true).
        let failed_entries = vec![
            json!({
                "id": 10,
                "task_id": "failed-turn",
                "kind": "user_message",
                "content": "try again",
                "task": {"id": "failed-turn", "status": "failed"}
            }),
            json!({
                "id": 11,
                "task_id": "failed-turn",
                "event": {"kind": "failed", "data": {"message": "boom"}}
            }),
            json!({
                "id": 12,
                "task_id": "sys-turn-2",
                "kind": "user_message",
                "origin": origin,
                "content": "system notice",
                "task": {"id": "sys-turn-2", "status": "completed"}
            }),
        ];
        let rows = crate::presentation::dialogue(&failed_entries);
        let note_row = rows
            .iter()
            .find(|row| row["id"] == "ending:failed-turn")
            .expect("ending note row for failed turn");
        assert_eq!(
            note_row["retryable"], true,
            "failed user turn must remain retryable after {origin} turn"
        );
    }
}
