//! Paired, secret-redacted, size-capped execution step details for a single turn.
use crate::bot_workbench::{plan_tool, run_results};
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
        let unwrapped = run_results::unwrap_mcp_call(name, input);
        let (eff_name, eff_input) = match &unwrapped {
            Some((n, a)) => (n.as_str(), a),
            None => (name, input),
        };
        let short = short_tool_lower(eff_name);
        let command = run_results::extract_command(eff_input).filter(|_| {
            is_command_tool(&short)
                || (eff_input.get("file_path").is_none() && eff_input.get("path").is_none())
        });
        Self {
            command,
            input: format_input(eff_input),
            diff: build_tool_diff(&short, eff_input),
            ..Self::running(id, step_kind(&short, eff_input), eff_name)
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
    let slice = if text.len() > REDACT_PRE_CAP {
        *truncated = true;
        &text[..text.floor_char_boundary(REDACT_PRE_CAP)]
    } else {
        text
    };
    let mut clean = crate::upgrade::without_secrets(slice);
    if clean.len() > limit {
        *truncated = true;
        clean.truncate(clean.floor_char_boundary(limit));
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

fn short_tool_lower(name: &str) -> String {
    name.rsplit("__")
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase()
}

fn is_command_tool(short: &str) -> bool {
    matches!(
        short,
        "bash"
            | "powershell"
            | "command_execution"
            | "computer_run_command"
            | "run_command"
            | "run_shell_command"
    )
}

fn step_kind(short: &str, input: &Value) -> &'static str {
    match short {
        "ask_user" => "ask",
        "bot_ask" => "delegate",
        "send_file" => "file",
        "connector_request" | "connector_call" | "connector_tools" => "connector",
        s if is_command_tool(s) => "command",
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
        _ if input["connector"].as_str().is_some_and(|s| !s.is_empty()) => "connector",
        _ => "tool",
    }
}

fn format_input(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) => (!s.is_empty()).then(|| s.clone()),
        Value::Object(m) if m.is_empty() => None,
        Value::Array(a) if a.is_empty() => None,
        other => serde_json::to_string_pretty(other).ok(),
    }
}

fn extract_result_text(value: &Value, error_only: bool) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Bool(false) if error_only => None,
        Value::String(s) => {
            let empty = if error_only {
                s.trim().is_empty()
            } else {
                s.is_empty()
            };
            (!empty).then(|| s.clone())
        }
        Value::Array(parts) if !error_only => {
            let joined = parts
                .iter()
                .filter_map(|part| match part {
                    Value::String(s) => Some(s.as_str()),
                    Value::Object(m) => m
                        .get("text")
                        .and_then(Value::as_str)
                        .or_else(|| m.get("message").and_then(Value::as_str)),
                    _ => None,
                })
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            (!joined.is_empty()).then_some(joined)
        }
        Value::Object(map) => {
            if !error_only {
                if let Some(text) = map
                    .get("content")
                    .and_then(|c| extract_result_text(c, false))
                {
                    return Some(text);
                }
            }
            let keys: &[&str] = if error_only {
                &["message"]
            } else {
                &["text", "message", "stdout", "output"]
            };
            for key in keys {
                if let Some(s) = map.get(*key).and_then(Value::as_str) {
                    let ok = if error_only {
                        !s.trim().is_empty()
                    } else {
                        !s.is_empty()
                    };
                    if ok {
                        return Some(s.to_owned());
                    }
                }
            }
            (!map.is_empty())
                .then(|| serde_json::to_string_pretty(value).ok())
                .flatten()
        }
        other => Some(other.to_string()),
    }
}

fn unified_diff_text(path: &str, old: &str, new: &str) -> String {
    let label = if path.is_empty() { "file" } else { path };
    genmubot_collab::similar::TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{label}"), &format!("b/{label}"))
        .to_string()
}

fn build_tool_diff(short: &str, input: &Value) -> Option<String> {
    if !matches!(
        short,
        "edit" | "multiedit" | "write" | "edit_file" | "write_file"
    ) {
        return None;
    }
    let path = run_results::step_path(input).unwrap_or("");
    let diff_pair = |obj: &Value| {
        let old = ["old_string", "old_str", "Target"]
            .into_iter()
            .find_map(|k| obj[k].as_str())?;
        let new = ["new_string", "new_str", "Replacement"]
            .into_iter()
            .find_map(|k| obj[k].as_str())?;
        let diff = unified_diff_text(path, old, new);
        (!diff.is_empty()).then_some(diff)
    };

    if let Some(diff) = diff_pair(input) {
        return Some(diff);
    }
    if matches!(short, "multiedit" | "edit_file") {
        let edits = input["edits"]
            .as_array()
            .or_else(|| input["Edits"].as_array())?;
        let parts: Vec<String> = edits.iter().filter_map(diff_pair).collect();
        return (!parts.is_empty()).then(|| parts.join("\n"));
    }
    if matches!(short, "write" | "write_file") {
        let content = input["content"]
            .as_str()
            .or_else(|| input["Content"].as_str())?;
        let diff = unified_diff_text(path, "", content);
        return (!diff.is_empty()).then_some(diff);
    }
    None
}

fn extract_file_changes(changes: &Value) -> (Option<String>, Option<String>) {
    let Some(arr) = changes.as_array() else {
        return (None, None);
    };
    let diffs: Vec<&str> = arr
        .iter()
        .filter_map(|c| c["diff"].as_str().filter(|d| !d.is_empty()))
        .collect();
    let lines: Vec<String> = arr
        .iter()
        .filter_map(|c| {
            let path = c["path"].as_str()?;
            let kind = c["kind"].as_str().unwrap_or("update");
            Some(format!("{kind} {path}"))
        })
        .collect();
    (
        (!diffs.is_empty()).then(|| diffs.join("\n")),
        (!lines.is_empty()).then(|| lines.join("\n")),
    )
}

fn apply_tool_result(steps: &mut [StepRecord], id: &str, block: &Value) {
    if id.is_empty() {
        return;
    }
    let Some(step) = steps.iter_mut().rev().find(|s| s.id == id) else {
        return;
    };
    let is_error = block["is_error"] == true;
    step.duration_ms = block["duration_ms"]
        .as_f64()
        .filter(|t| *t >= 0.0)
        .or(step.duration_ms);
    step.status = if is_error { "failed" } else { "done" };
    if let Some(text) = extract_result_text(&block["content"], false) {
        if is_error {
            let (cleaned, code) = run_results::clean_tool_error(&text);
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
                                    apply_tool_result(
                                        &mut steps,
                                        block["tool_use_id"].as_str().unwrap_or(""),
                                        &block,
                                    );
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
                                        diff: extract_file_changes(&item["changes"]).0,
                                        ..StepRecord::running(id.clone(), "edit", "file_change")
                                    },
                                    _ => StepRecord {
                                        input: item["query"]
                                            .as_str()
                                            .map(str::to_owned)
                                            .or_else(|| format_input(&item)),
                                        ..StepRecord::running(
                                            id.clone(),
                                            step_kind(&short_tool_lower(what), &item),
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
                            let err_field = extract_result_text(&item["error"], true);
                            let mut failed =
                                matches!(item["status"].as_str(), Some("failed" | "declined"))
                                    || err_field.is_some();
                            let mut fallback_err = None;
                            match what {
                                "command_execution" => {
                                    if step.command.is_none() {
                                        step.command = item["command"]
                                            .as_str()
                                            .filter(|s| !s.is_empty())
                                            .map(str::to_owned);
                                    }
                                    step.exit_code = item["exit_code"].as_i64();
                                    failed |= step.exit_code.is_some_and(|code| code != 0);
                                    let agg = item["aggregated_output"]
                                        .as_str()
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_owned);
                                    fallback_err = agg.clone();
                                    step.output = agg;
                                }
                                "mcp_tool_call" => {
                                    step.output = step
                                        .output
                                        .take()
                                        .or_else(|| extract_result_text(&item["result"], false));
                                }
                                "file_change" => {
                                    let (diff, summary) = extract_file_changes(&item["changes"]);
                                    step.input = step
                                        .input
                                        .take()
                                        .or_else(|| format_input(&item["changes"]));
                                    step.diff = step.diff.take().or(diff);
                                    step.output = summary;
                                }
                                _ => {}
                            }
                            if failed {
                                step.error = err_field.or(fallback_err);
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
                                .or_else(|| extract_result_text(&value["content"], false));
                        }
                        if step.status == "failed" && step.error.is_none() {
                            step.error = extract_result_text(&value["error"], true);
                        }
                    }
                }
            }
            "stderr" => {
                let text = parsed["text"]
                    .as_str()
                    .or_else(|| parsed.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let (Some(text), Some(last)) = (text, steps.last_mut()) {
                    if last.status == "failed" && last.error.is_none() {
                        last.error = Some(text.to_owned());
                    }
                }
            }
            _ => {}
        }
    }

    let steps: Vec<_> = steps.into_iter().map(StepRecord::into_json).collect();
    json!({"steps":steps,"model_calls":model_calls,"plan":plan})
}
