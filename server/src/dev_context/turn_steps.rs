//! Paired, secret-redacted, size-capped execution step details for a single turn.
use crate::{unknown, ApiError, ApiResult, App};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use rusqlite::params;
use serde_json::{json, Value};

const CAP_COMMAND: usize = 4 * 1024;
const CAP_INPUT: usize = 8 * 1024;
const CAP_OUTPUT: usize = 24 * 1024;
const CAP_ERROR: usize = 24 * 1024;
const CAP_DIFF: usize = 24 * 1024;
const REDACT_PRE_CAP: usize = 256 * 1024;

// ============================================================================
// GET /api/bots/{id}/turns/{task}/steps
// ============================================================================

/// Returns paired, secret-redacted, size-capped execution step details for a single turn.
pub async fn turn_steps(
    State(a): State<App>,
    Path((bot, task)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult {
    let raw_events = {
        let c = a.read_db();
        let exists: bool = c.query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM tasks t
                 LEFT JOIN bot_metadata m ON m.bot_id = t.bot_id
                 WHERE t.id = ?1 AND t.bot_id = ?2 AND m.deleted_at IS NULL
                   AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
             )",
            params![task, bot],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(unknown("找不到这轮任务"));
        }

        if a.hooks.policy().shared(&a) {
            a.hooks.policy().central_same_bot(&c, &headers, &task)?;
            let thread = a.hooks.policy().central_task_thread(&c, &task)?;
            if !crate::bot_pulls::thread_visible_for_pulls(&a, &headers, &bot, &thread) {
                return Err(ApiError(
                    StatusCode::FORBIDDEN,
                    "无权查看这轮任务的执行步骤".into(),
                ));
            }
            if !thread.is_empty()
                && crate::bot_workbench::threads::owned_open(&c, &bot, &thread)? == Some(false)
            {
                return Err(unknown("找不到这轮任务"));
            }
        }

        let mut stmt = c.prepare(
            "SELECT id, kind, data FROM events
             WHERE task_id = ?1 AND kind IN ('running','fallback','output', 'tool_result', 'stderr')
             ORDER BY id ASC",
        )?;
        let rows: Vec<(i64, String, String)> = stmt
            .query_map([&task], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows
    };

    let mut trace = build_turn_steps(&raw_events, &a.usage);
    trace["task_id"] = json!(task);
    Ok(Json(trace))
}

#[derive(Default)]
struct StepRecord {
    id: String,
    kind: &'static str,
    name: String,
    status: &'static str,
    command: Option<String>,
    input: Option<String>,
    output: Option<String>,
    error: Option<String>,
    exit_code: Option<i64>,
    diff: Option<String>,
    duration_ms: Option<f64>,
    model_call_id: Option<i64>,
}

impl StepRecord {
    fn running(id: String, kind: &'static str, name: impl Into<String>) -> Self {
        Self {
            id,
            kind,
            name: name.into(),
            status: "running",
            ..Self::default()
        }
    }

    fn for_tool(id: String, name: &str, input: &Value) -> Self {
        let unwrapped = crate::bot_workbench::run_results::unwrap_mcp_call(name, input);
        let (effective_name, effective_input) = match &unwrapped {
            Some((unwrapped_name, unwrapped_args)) => (unwrapped_name.as_str(), unwrapped_args),
            None => (name, input),
        };
        Self {
            command: extract_command(effective_name, effective_input),
            input: format_input(effective_input),
            diff: build_tool_diff(effective_name, effective_input),
            ..Self::running(
                id,
                step_kind(effective_name, effective_input),
                effective_name,
            )
        }
    }

    fn into_json(self) -> Value {
        let mut truncated = false;
        let mut cap =
            |v: Option<String>, limit| v.map(|s| redact_and_cap(&s, limit, &mut truncated));

        json!({
            "id": self.id,
            "kind": self.kind,
            "name": self.name,
            "status": self.status,
            "command": cap(self.command, CAP_COMMAND),
            "input": cap(self.input, CAP_INPUT),
            "output": cap(self.output, CAP_OUTPUT),
            "error": cap(self.error, CAP_ERROR),
            "exit_code": self.exit_code,
            "diff": cap(self.diff, CAP_DIFF),
            "duration_ms": self.duration_ms,
            "model_call_id": self.model_call_id,
            "truncated": truncated,
        })
    }
}

fn redact_and_cap(text: &str, limit: usize, truncated: &mut bool) -> String {
    let pre_clipped = text.len() > REDACT_PRE_CAP;
    let slice = if pre_clipped {
        *truncated = true;
        &text[..text.floor_char_boundary(REDACT_PRE_CAP)]
    } else {
        text
    };
    let mut clean = crate::upgrade::without_secrets(slice);
    if clean.len() > limit {
        *truncated = true;
        let end = clean.floor_char_boundary(limit);
        clean.truncate(end);
    }
    clean
}

fn envelope(value: &Value) -> Option<Value> {
    let mut current = value.clone();
    for _ in 0..16 {
        match current {
            Value::Object(_) => return Some(current),
            Value::String(ref text) => current = serde_json::from_str(text).ok()?,
            _ => return None,
        }
    }
    None
}

fn parse_json_or_clone(value: &Value) -> Value {
    match value {
        Value::String(text) => serde_json::from_str(text).unwrap_or_else(|_| value.clone()),
        other => other.clone(),
    }
}

use crate::bot_workbench::plan_tool;

fn step_kind(name: &str, input: &Value) -> &'static str {
    let short = name.rsplit("__").next().unwrap_or(name);
    match short {
        "ask_user" => "ask",
        "bot_ask" => "delegate",
        "send_file" => "file",
        "connector_request" | "connector_call" | "connector_tools" => "connector",
        _ => match short.to_ascii_lowercase().as_str() {
            "bash"
            | "powershell"
            | "command_execution"
            | "computer_run_command"
            | "run_command"
            | "run_shell_command" => "command",
            "read" | "glob" | "grep" | "ls" | "list" | "computer_read_file" | "read_file"
            | "list_files" | "grep_search" => "read",
            "edit"
            | "write"
            | "multiedit"
            | "notebookedit"
            | "file_change"
            | "computer_write_file"
            | "edit_file"
            | "write_file" => "edit",
            "websearch" | "web_search" => "search",
            "webfetch" => "web",
            "task" | "agent" => "subtask",
            _ => {
                if input
                    .get("connector")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                {
                    "connector"
                } else {
                    "tool"
                }
            }
        },
    }
}

fn extract_command(name: &str, input: &Value) -> Option<String> {
    let short = name.rsplit("__").next().unwrap_or(name);
    let is_cmd_tool = matches!(
        short.to_ascii_lowercase().as_str(),
        "bash"
            | "powershell"
            | "command_execution"
            | "computer_run_command"
            | "run_command"
            | "run_shell_command"
    );
    let raw = match input.get("command") {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        Some(Value::Array(words)) => {
            let joined = words
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            (!joined.trim().is_empty()).then_some(joined)
        }
        _ => input
            .get("CommandLine")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned),
    };
    if is_cmd_tool {
        raw
    } else {
        raw.filter(|_| input.get("file_path").is_none() && input.get("path").is_none())
    }
}

fn format_input(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::String(s) => Some(s.clone()),
        Value::Object(map) if map.is_empty() => None,
        Value::Array(arr) if arr.is_empty() => None,
        other => serde_json::to_string_pretty(other).ok(),
    }
}

fn extract_tool_result_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) => (!s.is_empty()).then(|| s.clone()),
        Value::Array(parts) => {
            let joined = parts
                .iter()
                .filter_map(|part| match part {
                    Value::String(s) => Some(s.as_str()),
                    Value::Object(map) => map
                        .get("text")
                        .and_then(Value::as_str)
                        .or_else(|| map.get("message").and_then(Value::as_str)),
                    _ => None,
                })
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            (!joined.is_empty()).then_some(joined)
        }
        Value::Object(map) => {
            if let Some(content) = map.get("content") {
                if let Some(text) = extract_tool_result_text(content) {
                    return Some(text);
                }
            }
            for key in ["text", "message", "stdout", "output"] {
                if let Some(s) = map
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    return Some(s.to_owned());
                }
            }
            (!map.is_empty())
                .then(|| serde_json::to_string_pretty(value).ok())
                .flatten()
        }
        other => Some(other.to_string()),
    }
}

fn extract_error_text(value: &Value) -> Option<String> {
    match value {
        Value::Null | Value::Bool(false) => None,
        Value::String(s) if s.trim().is_empty() => None,
        Value::String(s) => Some(s.clone()),
        Value::Object(map) => map
            .get("message")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| {
                (!map.is_empty())
                    .then(|| serde_json::to_string_pretty(value).ok())
                    .flatten()
            }),
        other => Some(other.to_string()),
    }
}

fn clean_tool_error(text: &str) -> (String, Option<i64>) {
    let cleaned = text
        .replace("<tool_use_error>", "")
        .replace("</tool_use_error>", "");
    let trimmed = cleaned.trim();
    let exit_code = trimmed
        .lines()
        .next()
        .and_then(|first| first.trim().strip_prefix("Exit code "))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|num| num.parse::<i64>().ok());
    (trimmed.to_owned(), exit_code)
}

fn unified_diff_text(path: &str, old: &str, new: &str) -> String {
    let label = if path.is_empty() { "file" } else { path };
    genmubot_collab::similar::TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{label}"), &format!("b/{label}"))
        .to_string()
}

fn build_tool_diff(name: &str, input: &Value) -> Option<String> {
    let short = name
        .rsplit("__")
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    if !matches!(
        short.as_str(),
        "edit" | "multiedit" | "write" | "edit_file" | "write_file"
    ) {
        return None;
    }
    let path = input
        .get("file_path")
        .or_else(|| input.get("filePath"))
        .or_else(|| input.get("path"))
        .or_else(|| input.get("Path"))
        .or_else(|| input.get("TargetFile"))
        .and_then(Value::as_str)
        .map(crate::bot_workbench::run_results::friendly_step_path)
        .unwrap_or("");
    let diff_pair = |obj: &Value| {
        let old = obj
            .get("old_string")
            .or_else(|| obj.get("old_str"))
            .or_else(|| obj.get("Target"))
            .and_then(Value::as_str)?;
        let new = obj
            .get("new_string")
            .or_else(|| obj.get("new_str"))
            .or_else(|| obj.get("Replacement"))
            .and_then(Value::as_str)?;
        Some(unified_diff_text(path, old, new))
    };

    if let Some(diff) = diff_pair(input) {
        return (!diff.is_empty()).then_some(diff);
    }

    if short == "multiedit" || short == "edit_file" {
        if let Some(edits) = input
            .get("edits")
            .or_else(|| input.get("Edits"))
            .and_then(Value::as_array)
        {
            let parts: Vec<String> = edits
                .iter()
                .filter_map(diff_pair)
                .filter(|p| !p.is_empty())
                .collect();
            return (!parts.is_empty()).then(|| parts.join("\n"));
        }
    }

    if short == "write" || short == "write_file" {
        if let Some(content) = input
            .get("content")
            .or_else(|| input.get("Content"))
            .and_then(Value::as_str)
        {
            let diff = unified_diff_text(path, "", content);
            return (!diff.is_empty()).then_some(diff);
        }
    }

    None
}

fn extract_file_change_diff(changes: &Value) -> Option<String> {
    let arr = changes.as_array()?;
    let diffs: Vec<&str> = arr
        .iter()
        .filter_map(|c| c.get("diff").and_then(Value::as_str))
        .filter(|d| !d.is_empty())
        .collect();
    (!diffs.is_empty()).then(|| diffs.join("\n"))
}

fn format_file_changes_summary(changes: &Value) -> Option<String> {
    let arr = changes.as_array()?;
    let lines: Vec<String> = arr
        .iter()
        .filter_map(|c| {
            let path = c.get("path").and_then(Value::as_str)?;
            let kind = c.get("kind").and_then(Value::as_str).unwrap_or("update");
            Some(format!("{kind} {path}"))
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn apply_tool_result(steps: &mut [StepRecord], id: &str, block: &Value) {
    let is_error = block["is_error"] == true;
    let content = &block["content"];
    if id.is_empty() {
        return;
    }
    let Some(step) = steps.iter_mut().rev().find(|s| s.id == id) else {
        return;
    };
    step.duration_ms = block["duration_ms"]
        .as_f64()
        .filter(|t| *t >= 0.0)
        .or(step.duration_ms);
    step.status = if is_error { "failed" } else { "done" };
    if let Some(text) = extract_tool_result_text(content) {
        if is_error {
            let (cleaned, code) = clean_tool_error(&text);
            if step.exit_code.is_none() {
                step.exit_code = code;
            }
            if !cleaned.is_empty() {
                step.error = Some(cleaned);
            }
        } else {
            step.output = Some(text);
        }
    }
}

fn build_turn_steps(raw_events: &[(i64, String, String)], usage: &crate::usage::Usage) -> Value {
    let mut steps: Vec<StepRecord> = Vec::new();
    let mut model_calls = Vec::new();
    let mut launch = Value::Null;
    let mut plan = None;
    let mut estimate = usage.trace_estimator();

    for (event_id, event_kind, raw_data) in raw_events {
        let parsed: Value =
            serde_json::from_str(raw_data).unwrap_or_else(|_| Value::String(raw_data.clone()));

        match event_kind.as_str() {
            "running" | "fallback" => launch = parsed,
            "output" => {
                let Some(value) = envelope(&parsed) else {
                    continue;
                };
                if let Some(update) = crate::bot_workbench::event_plan(&value) {
                    plan = Some(update);
                }
                let runtime = &value["runtime"];
                let call_id = runtime["duration_ms"]
                    .as_f64()
                    .filter(|ms| *ms >= 0.0)
                    .map(|ms| {
                        model_calls.push(json!({
                            "id":event_id, "duration_ms":ms, "retries":runtime["retries"].as_u64(),
                            "status":if value["is_error"] == true {"failed"} else {"done"},
                            "usage":estimate(&launch,&runtime["usage"])
                        }));
                        *event_id
                    });
                match value["type"].as_str().unwrap_or("") {
                    "assistant" | "user" => {
                        let message = envelope(&value["message"]).unwrap_or_default();
                        for (at, raw_block) in message["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .enumerate()
                        {
                            let block = envelope(raw_block).unwrap_or_default();
                            let name = block["name"].as_str().unwrap_or("");
                            match block["type"].as_str().unwrap_or("") {
                                "tool_use" | "server_tool_use" if !plan_tool(name) => {
                                    let id = block["id"]
                                        .as_str()
                                        .filter(|s| !s.is_empty())
                                        .map_or_else(|| format!("{event_id}:{at}"), str::to_owned);
                                    if steps
                                        .iter()
                                        .rev()
                                        .any(|s| s.id == id && s.status == "running")
                                    {
                                        continue;
                                    }
                                    let input_val = parse_json_or_clone(&block["input"]);
                                    let mut step = StepRecord::for_tool(id, name, &input_val);
                                    step.model_call_id = call_id;
                                    steps.push(step);
                                }
                                "tool_result" => {
                                    let tool_use_id = block["tool_use_id"].as_str().unwrap_or("");
                                    apply_tool_result(&mut steps, tool_use_id, &block);
                                }
                                _ => {}
                            }
                        }
                    }
                    event_type @ ("item.started" | "item.completed") => {
                        let item = envelope(&value["item"]).unwrap_or_default();
                        let what = item["type"].as_str().unwrap_or("");
                        let tool = item["tool"].as_str().unwrap_or("");
                        if matches!(what, "" | "agent_message" | "reasoning" | "todo_list")
                            || plan_tool(tool)
                        {
                            continue;
                        }
                        let id = item["id"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map_or_else(|| event_id.to_string(), str::to_owned);

                        let idx = match steps.iter().position(|s| s.id == id) {
                            Some(pos) => pos,
                            None => {
                                let step = match what {
                                    "command_execution" => StepRecord {
                                        command: item["command"]
                                            .as_str()
                                            .filter(|s| !s.is_empty())
                                            .map(str::to_owned),
                                        ..StepRecord::running(
                                            id.clone(),
                                            "command",
                                            "command_execution",
                                        )
                                    },
                                    "mcp_tool_call" => {
                                        let name = if tool.is_empty() { what } else { tool };
                                        let args = parse_json_or_clone(&item["arguments"]);
                                        StepRecord::for_tool(id.clone(), name, &args)
                                    }
                                    "file_change" => StepRecord {
                                        input: format_input(&item["changes"]),
                                        diff: extract_file_change_diff(&item["changes"]),
                                        ..StepRecord::running(id.clone(), "edit", "file_change")
                                    },
                                    _ => StepRecord {
                                        input: item["query"]
                                            .as_str()
                                            .map(str::to_owned)
                                            .or_else(|| format_input(&item)),
                                        ..StepRecord::running(
                                            id.clone(),
                                            step_kind(what, &item),
                                            what,
                                        )
                                    },
                                };
                                steps.push(step);
                                steps.len() - 1
                            }
                        };

                        if event_type == "item.completed" {
                            let step = &mut steps[idx];
                            let err_field = extract_error_text(&item["error"]);
                            let mut failed =
                                matches!(item["status"].as_str(), Some("failed" | "declined"))
                                    || err_field.is_some();
                            match what {
                                "command_execution" => {
                                    if step.command.is_none() {
                                        step.command = item["command"]
                                            .as_str()
                                            .filter(|s| !s.is_empty())
                                            .map(str::to_owned);
                                    }
                                    let exit_code = item["exit_code"].as_i64();
                                    step.exit_code = exit_code;
                                    failed |= exit_code.is_some_and(|code| code != 0);
                                    let agg = item["aggregated_output"]
                                        .as_str()
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_owned);
                                    if failed {
                                        step.error = err_field.or_else(|| agg.clone());
                                    }
                                    step.output = agg;
                                }
                                "mcp_tool_call" => {
                                    if step.output.is_none() {
                                        step.output = extract_tool_result_text(&item["result"]);
                                    }
                                    if failed {
                                        step.error = err_field;
                                    }
                                }
                                "file_change" => {
                                    if step.input.is_none() {
                                        step.input = format_input(&item["changes"]);
                                    }
                                    if step.diff.is_none() {
                                        step.diff = extract_file_change_diff(&item["changes"]);
                                    }
                                    step.output = format_file_changes_summary(&item["changes"]);
                                    if failed {
                                        step.error = err_field;
                                    }
                                }
                                _ => {
                                    if failed {
                                        step.error = err_field;
                                    }
                                }
                            }
                            step.status = if failed { "failed" } else { "done" };
                        }
                    }
                    _ => {}
                }
            }
            "tool_result" => {
                let Some(value) = envelope(&parsed) else {
                    continue;
                };
                if let Some(tool_use_id) = value["tool_use_id"].as_str().filter(|s| !s.is_empty()) {
                    apply_tool_result(&mut steps, tool_use_id, &value);
                } else if let Some(call_id) = value["call_id"].as_str().filter(|s| !s.is_empty()) {
                    if let Some(step) = steps.iter_mut().rev().find(|s| s.id == call_id) {
                        match value["status"].as_str() {
                            Some("succeeded") => step.status = "done",
                            Some("failed" | "denied") => step.status = "failed",
                            _ => {}
                        }
                        if step.output.is_none() {
                            step.output = value["result_pull"]
                                .as_str()
                                .map(str::to_owned)
                                .or_else(|| extract_tool_result_text(&value["content"]));
                        }
                        if step.status == "failed" && step.error.is_none() {
                            step.error = extract_error_text(&value["error"]);
                        }
                    }
                }
            }
            "stderr" => {
                let text = parsed
                    .get("text")
                    .and_then(Value::as_str)
                    .or_else(|| parsed.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(text) = text {
                    if let Some(last) = steps.last_mut() {
                        if last.status == "failed" && last.error.is_none() {
                            last.error = Some(text.to_owned());
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let steps: Vec<_> = steps.into_iter().map(StepRecord::into_json).collect();
    json!({"steps":steps,"model_calls":model_calls,"plan":plan})
}
