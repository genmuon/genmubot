//! Choose native continuation or a handoff when the next queued run starts.
use super::*;
use crate::bridge_extras::compact_tool_output;
use std::collections::HashSet;

/// About 12k to 16k tokens, a small part of any engine's window. Cursor and Antigravity get the
/// prompt as one command-line argument, and Linux caps one at 128 KiB: with a full 32,000-byte
/// message and the memory notes the turn still fits. The others read a longer prompt from
/// standard input (`runner::command::pipe_prompt`).
pub(super) const HANDOFF_LIMIT: usize = 48 * 1024;
/// Below this the oldest turn that does not fit whole is left out rather than cut to a stub.
const HANDOFF_PART_MIN: usize = 1024;
/// A sent prompt can hold a 32,000-byte selection before the message and its file list after it.
/// A longer prompt keeps its head and tail, so one turn cannot push every older one out.
const HANDOFF_PROMPT_MAX: usize = 16 * 1024;
/// Compact per-turn tool activity line budget inside `<previous_conversation>`.
const HANDOFF_TOOL_SUMMARY_MAX: usize = 480;
/// Maximum character length for a single file path, query, or command argument in a tool summary.
const HANDOFF_TOOL_ARG_CHARS: usize = 80;

/// A turn its owner deleted, which the Bot is to forget. One sent again after it failed only left
/// the chat (`messages::retried`): the Bot goes on in the session that holds it.
fn deleted(task: &str) -> String {
    format!(
        "EXISTS(SELECT 1 FROM forgotten_turns f LEFT JOIN bot_messages r ON r.task_id=f.task_id
         WHERE f.task_id={task} AND json_extract(r.payload,'$.retried') IS NULL)"
    )
}

pub fn clip(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    format!("{}…", &text[..text.floor_char_boundary(limit)])
}
pub fn last_reply(c: &Connection, task: &str, provider: &str) -> rusqlite::Result<Option<String>> {
    let mut q = c.prepare_cached(
        "SELECT data FROM events WHERE task_id=?1 AND kind='output' ORDER BY id DESC LIMIT 400",
    )?;
    let mut rows = q.query([task])?;
    while let Some(row) = rows.next()? {
        if let Ok(v) = serde_json::from_str::<Value>(row.get_ref(0)?.as_str()?) {
            if let Some(reply) = runner::final_reply(provider, &v) {
                return Ok(Some(reply));
            }
        }
    }
    Ok(None)
}
/// Follow only the user's actual resends. A generated id, a fresh message
/// with the same words or a different author/tab never inherits a receipt.
pub(crate) fn retry_sources(c: &Connection, task: &str) -> rusqlite::Result<Vec<String>> {
    c.prepare_cached(&format!(
        "WITH RECURSIVE chain(id) AS (
             SELECT ?1 UNION ALL
             SELECT src.task_id FROM chain
             JOIN bot_messages cur ON cur.task_id=chain.id
             JOIN bot_messages src ON src.task_id=json_extract(cur.payload,'$.retry_of')
             JOIN tasks t ON t.id=src.task_id
             WHERE src.rowid<cur.rowid AND src.bot_id=cur.bot_id
               AND cur.origin='user' AND src.origin='user' AND src.author IS cur.author
               AND t.status IN ('failed','interrupted','stopped')
               AND json_extract(src.payload,'$.retried')=1 AND {}={}
        ) SELECT id FROM chain WHERE id<>?1",
        threads::of("src.task_id"),
        threads::of("cur.task_id")
    ))?
    .query_map([task], |r| r.get(0))?
    .collect()
}

/// Heads the earlier turns a new session is told: background, not requests to carry out again.
pub(crate) const HANDOFF_HEADER: &str =
    "请从之前的会话继续。下面的记录只当背景，不要重新执行其中的请求。\n";
/// Marks an earlier turn that failed or was cut off: what it did is unconfirmed. Empty for a turn
/// that ended any other way.
pub(crate) fn unconfirmed(status: &str) -> &'static str {
    match status {
        "failed" => "[执行失败，结果未确认。继续前请先核对进度，避免重复提交。]\n",
        "interrupted" => "[执行中断，结果未确认。继续前请先核对进度，避免重复提交。]\n",
        _ => "",
    }
}

/// Rebuild the latest public checklist and durable operation acknowledgements of a run that
/// failed, was cut off or was stopped, for a handoff or a room member starting over. Do not feed
/// the model raw action results.
pub(crate) fn recovery(c: &Connection, tasks: &[String]) -> rusqlite::Result<String> {
    let mut plans = c.prepare_cached(
        "SELECT data FROM events WHERE task_id=?1 AND kind='output'
         AND (instr(data,'task_plan') OR instr(data,'TodoWrite') OR instr(data,'todo_list'))
         AND json_extract(data,'$.type') IN ('assistant','item.started','item.updated','item.completed')
         ORDER BY id DESC",
    )?;
    let mut receipts = c.prepare_cached(
        "SELECT id,status FROM connector_actions WHERE task_id=?1 ORDER BY rowid DESC LIMIT ?2",
    )?;
    // An attempt can add a receipt without updating a plan, or vice versa.
    let mut plan = None;
    let mut actions = Vec::new();
    for task in tasks {
        if plan.is_none() {
            let mut rows = plans.query([task])?;
            while let Some(row) = rows.next()? {
                if let Ok(event) = serde_json::from_str::<Value>(row.get_ref(0)?.as_str()?) {
                    plan = event_plan(&event);
                    if plan.is_some() {
                        break;
                    }
                }
            }
        }
        let mut rows = receipts.query(params![task, 12 - actions.len() as i64])?;
        while let Some(row) = rows.next()? {
            actions.push(
                json!({"action_id":row.get::<_,String>(0)?, "status":row.get::<_,String>(1)?}),
            );
        }
        if plan.is_some() && actions.len() == 12 {
            break;
        }
    }
    if plan.is_none() && actions.is_empty() {
        return Ok(String::new());
    }
    let snapshot = json!({"reported_plan":plan,"actions":actions});
    Ok(format!("上轮进度（仅作记录，计划不代表执行成功）。继续时先核对回执，更新未完成的步骤，不要重复提交或重试结果不明的写入。\n{}\n", clip(&snapshot.to_string(), 6144)))
}

fn unwrap_shell_command(command: &str) -> &str {
    let command = command.trim();
    for prefix in ["/bin/zsh -lc ", "/bin/bash -lc ", "zsh -lc ", "bash -lc "] {
        if let Some(rest) = command.strip_prefix(prefix) {
            if let Some(inner) = rest
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
                .or_else(|| rest.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
            {
                return inner.trim();
            }
        }
    }
    command
}

fn has_sensitive_command_token(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    for needle in [
        "authorization:",
        "bearer ",
        "api_key=",
        "apikey=",
        "secret=",
        "password=",
        "passwd=",
        "token=",
        "--token",
        "--api-key",
        "--password",
        "--secret",
        "ghp_",
        "ghs_",
        "github_pat_",
        "sk-",
        "akia",
    ] {
        if lower.contains(needle) {
            return true;
        }
    }
    // Scrub URLs carrying userinfo credentials (`scheme://user:pass@host`).
    if let Some((_, rest)) = lower.split_once("://") {
        let authority = rest.split(['/', '?', '#', ' ']).next().unwrap_or("");
        if authority.contains('@') {
            return true;
        }
    }
    false
}

fn sanitize_handoff_tool_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || super::plan_tool(trimmed) {
        return None;
    }
    let stripped = if let Some(rest) = trimmed.strip_prefix("mcp__genmubot__") {
        rest.to_owned()
    } else if let Some(rest) = trimmed.strip_prefix("mcp__") {
        match rest.split_once("__") {
            Some((server, tool)) if !server.is_empty() && !tool.is_empty() => {
                format!("{server}.{tool}")
            }
            _ => rest.to_owned(),
        }
    } else {
        trimmed.to_owned()
    };
    if stripped.is_empty()
        || stripped.len() > 40
        || stripped == "todo_list"
        || stripped == crate::approvals::permission::TOOL
        || !stripped
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
    {
        return None;
    }
    Some(stripped)
}

fn sanitize_handoff_arg(raw: &str, max_chars: usize, keep_tail: bool) -> Option<String> {
    if raw.contains("[REDACTED") || crate::chat_secrets::contains(raw.as_bytes()) {
        return None;
    }
    let scrubbed = crate::upgrade::without_secrets(raw);
    let scrubbed = crate::bridge_extras::redact_bearer_and_oauth_tokens(&scrubbed);
    if scrubbed.contains("[REDACTED") || crate::chat_secrets::contains(scrubbed.as_bytes()) {
        return None;
    }
    let first_line = scrubbed
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let collapsed: String = first_line
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let safe = collapsed.replace("</previous_conversation>", "");
    let safe = safe.trim();
    if safe.is_empty() {
        return None;
    }
    let count = safe.chars().count();
    Some(if count <= max_chars {
        safe.to_owned()
    } else if keep_tail {
        let keep = max_chars.saturating_sub(1);
        format!("…{}", safe.chars().skip(count - keep).collect::<String>())
    } else {
        let keep = max_chars.saturating_sub(1);
        format!("{}…", safe.chars().take(keep).collect::<String>())
    })
}

fn parse_tool_input(raw: &Value) -> Value {
    match raw {
        Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
        other => other.clone(),
    }
}

fn push_unique_call(calls: &mut Vec<String>, seen: &mut HashSet<String>, entry: String) {
    if seen.insert(entry.clone()) {
        calls.push(entry);
    }
}

fn collect_tool_call_entries(
    raw_name: &str,
    input: &Value,
    calls: &mut Vec<String>,
    seen: &mut HashSet<String>,
) {
    let Some(name) = sanitize_handoff_tool_name(raw_name) else {
        return;
    };
    let text = |key: &str| input[key].as_str().filter(|s| !s.trim().is_empty());

    if let Some(paths) = input["paths"].as_array() {
        let mut added = false;
        for path in paths.iter().take(4).filter_map(Value::as_str) {
            if let Some(arg) = sanitize_handoff_arg(path, HANDOFF_TOOL_ARG_CHARS, true) {
                push_unique_call(calls, seen, format!("{name}({arg})"));
                added = true;
            }
        }
        if added {
            return;
        }
    }

    if let Some(connector) = text("connector") {
        let target = text("path")
            .map(|p| p.split('?').next().unwrap_or(p))
            .or_else(|| text("tool"));
        let combined = [Some(connector), text("method"), target]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        let item = match sanitize_handoff_arg(&combined, HANDOFF_TOOL_ARG_CHARS, false) {
            Some(arg) => format!("{name}({arg})"),
            None => name,
        };
        push_unique_call(calls, seen, item);
        return;
    }

    for key in [
        "file_path",
        "filePath",
        "notebook_path",
        "path",
        "AbsolutePath",
        "TargetFile",
    ] {
        if let Some(raw_path) = text(key) {
            let item = match sanitize_handoff_arg(raw_path, HANDOFF_TOOL_ARG_CHARS, true) {
                Some(arg) => format!("{name}({arg})"),
                None => name,
            };
            push_unique_call(calls, seen, item);
            return;
        }
    }

    let raw_cmd = match &input["command"] {
        Value::Array(words) => Some(
            words
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" "),
        ),
        other => other
            .as_str()
            .or_else(|| text("CommandLine"))
            .or_else(|| text("cmd"))
            .map(str::to_owned),
    };
    if let Some(cmd) = raw_cmd.filter(|c| !c.trim().is_empty()) {
        let unwrapped = unwrap_shell_command(&cmd);
        let item = if has_sensitive_command_token(unwrapped) {
            let exe = unwrapped.split_whitespace().next().unwrap_or("");
            match sanitize_handoff_arg(exe, 32, false) {
                Some(arg) if !has_sensitive_command_token(&arg) => format!("{name}({arg})"),
                _ => name,
            }
        } else {
            match sanitize_handoff_arg(unwrapped, HANDOFF_TOOL_ARG_CHARS, false) {
                Some(arg) => format!("{name}({arg})"),
                None => name,
            }
        };
        push_unique_call(calls, seen, item);
        return;
    }

    for key in ["pattern", "query", "repo", "url", "bot", "topic", "target"] {
        if let Some(val) = text(key) {
            let val = if key == "url" {
                if has_sensitive_command_token(val) {
                    continue;
                }
                val.split('?').next().unwrap_or(val)
            } else {
                val
            };
            if let Some(arg) = sanitize_handoff_arg(val, HANDOFF_TOOL_ARG_CHARS, false) {
                push_unique_call(calls, seen, format!("{name}({arg})"));
                return;
            }
        }
    }

    push_unique_call(calls, seen, name);
}

/// Extracts a compact 1-2 line tool activity summary (<= 480 bytes) from a historical turn's
/// persisted `output` events so a cross-engine handoff retains inspected/edited files, searches,
/// commands, and error counts without leaking raw outputs or secrets.
fn turn_tool_summary(c: &Connection, task: &str) -> rusqlite::Result<String> {
    let mut stmt = c.prepare_cached(
        "SELECT data FROM events
         WHERE task_id=?1 AND kind='output'
           AND json_extract(data,'$.type') IN ('assistant','user','item.started','item.completed')
         ORDER BY id ASC LIMIT 400",
    )?;
    let mut rows = stmt.query([task])?;
    let mut calls: Vec<String> = Vec::new();
    let mut seen_calls: HashSet<String> = HashSet::new();
    let mut seen_items: HashSet<String> = HashSet::new();
    let mut error_count: usize = 0;

    while let Some(row) = rows.next()? {
        let Ok(v) = serde_json::from_str::<Value>(row.get_ref(0)?.as_str()?) else {
            continue;
        };
        match v["type"].as_str() {
            Some("assistant") => {
                if let Some(blocks) = v["message"]["content"].as_array() {
                    for b in blocks {
                        if matches!(b["type"].as_str(), Some("tool_use" | "server_tool_use")) {
                            let name = b["name"].as_str().unwrap_or("");
                            let input = parse_tool_input(&b["input"]);
                            collect_tool_call_entries(name, &input, &mut calls, &mut seen_calls);
                        }
                    }
                }
            }
            Some("user") => {
                if let Some(blocks) = v["message"]["content"].as_array() {
                    for b in blocks {
                        if b["type"] == "tool_result" && b["is_error"] == true {
                            error_count += 1;
                        }
                    }
                }
            }
            Some(kind @ ("item.started" | "item.completed")) => {
                let item = &v["item"];
                let is_completed = kind == "item.completed";
                let first_time_item = item["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .is_none_or(|id| seen_items.insert(id.to_owned()));
                match item["type"].as_str() {
                    Some("command_execution") => {
                        if first_time_item {
                            collect_tool_call_entries(
                                "run_command",
                                &json!({ "command": item["command"] }),
                                &mut calls,
                                &mut seen_calls,
                            );
                        }
                        if is_completed
                            && (matches!(item["status"].as_str(), Some("failed" | "declined"))
                                || item["exit_code"].as_i64().is_some_and(|code| code != 0))
                        {
                            error_count += 1;
                        }
                    }
                    Some("file_change") => {
                        if first_time_item {
                            if let Some(changes) = item["changes"].as_array() {
                                for ch in changes.iter().take(6) {
                                    let tool = match ch["kind"].as_str() {
                                        Some("delete") => "delete_file",
                                        Some("add") => "write_file",
                                        _ => "edit_file",
                                    };
                                    collect_tool_call_entries(
                                        tool,
                                        &json!({ "path": ch["path"] }),
                                        &mut calls,
                                        &mut seen_calls,
                                    );
                                }
                            }
                        }
                        if is_completed && item["status"] == "failed" {
                            error_count += 1;
                        }
                    }
                    Some("mcp_tool_call") => {
                        if first_time_item {
                            let name = item["tool"].as_str().unwrap_or("");
                            let args = parse_tool_input(&item["arguments"]);
                            collect_tool_call_entries(name, &args, &mut calls, &mut seen_calls);
                        }
                        if is_completed && (item["status"] == "failed" || !item["error"].is_null())
                        {
                            error_count += 1;
                        }
                    }
                    Some("web_search") if first_time_item => {
                        collect_tool_call_entries(
                            "web_search",
                            &json!({ "query": item["query"] }),
                            &mut calls,
                            &mut seen_calls,
                        );
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    if calls.is_empty() {
        return Ok(String::new());
    }

    let err_line = match error_count {
        0 => String::new(),
        1 => "\nTool status: 1 tool call errored".to_owned(),
        n => format!("\nTool status: {n} tool calls errored"),
    };
    let line_budget = HANDOFF_TOOL_SUMMARY_MAX.saturating_sub(err_line.len());
    let mut out = String::from("Tools: ");
    for (idx, call) in calls.iter().enumerate() {
        let sep = if idx == 0 { "" } else { ", " };
        let remaining_after = calls.len() - (idx + 1);
        let more_reserve = if remaining_after > 0 {
            format!(", +{remaining_after} more").len()
        } else {
            0
        };
        if out.len() + sep.len() + call.len() + more_reserve > line_budget {
            let omitted = calls.len() - idx;
            if idx > 0 && out.len() + format!(", +{omitted} more").len() <= line_budget {
                out.push_str(&format!(", +{omitted} more"));
            } else if idx == 0 {
                let avail = line_budget.saturating_sub(out.len());
                out.push_str(&clip(call, avail.saturating_sub(3)));
            }
            break;
        }
        out.push_str(sep);
        out.push_str(call);
    }
    out.push_str(&err_line);
    if out.len() > HANDOFF_TOOL_SUMMARY_MAX {
        out.truncate(out.floor_char_boundary(HANDOFF_TOOL_SUMMARY_MAX));
    }
    Ok(out)
}

/// Each turn as the Bot was sent it, with its files, quotes and author. Newest turns win and stay
/// whole; only the oldest one that fits is cut. The engine taking over gets them as background,
/// not as requests. Deleted turns are left out.
pub fn handoff(c: &Connection, bot: &str, task: &str) -> rusqlite::Result<Option<String>> {
    Ok(handed_off(c, bot, task)?.0)
}
/// The handoff and the turns it carries, so deleting one of them later drops the session that
/// was started with it.
fn handed_off(
    c: &Connection,
    bot: &str,
    task: &str,
) -> rusqlite::Result<(Option<String>, Vec<String>)> {
    // The prompt the Bot was sent, else the message (a follow-up has none of its own). A routine
    // run or check is the message as shown: it was sent with no files or quotes, only a note on
    // running unattended. A check or group member with nothing to say left the chat
    // (`routines::settle`) and is no turn.
    // Known limit: settled runs do not count toward the LIMIT, so when a tab's turns neither
    // reach 100 nor fill the budget, this walks every task of the Bot, as turns in other tabs
    // already make it do (about 8 ms per 10,000 tasks in a debug build). Scan a capped
    // newest-first subquery if it shows in timings.
    let mut q = c.prepare_cached(&format!(
        "SELECT t.id,CASE WHEN m.origin IN ('routine','quiet') THEN t.prompt
                     ELSE COALESCE(NULLIF(p.prompt,''),t.prompt) END,
                x.provider,m.origin,t.status,
                m.author IS (SELECT author FROM bot_messages WHERE task_id=?2) AS same_author,
                m.continuation_reason IS 'follow_up' AND NOT EXISTS(SELECT 1 FROM forgotten_turns f
                    WHERE f.task_id=json_extract(m.payload,'$.follow_up')) AS follow_up
         FROM tasks t JOIN task_context x ON x.task_id=t.id
         JOIN bot_messages m ON m.task_id=t.id
         LEFT JOIN task_execution_prompts p ON p.task_id=t.id WHERE t.bot_id=?1 AND t.id<>?2
         AND t.status NOT IN ('queued','running') AND m.origin<>'notice'
         AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id=t.id)
         AND NOT (m.origin IN ('quiet','room') AND t.status='completed'
             AND NOT EXISTS(SELECT 1 FROM bot_chat_entries e WHERE e.task_id=t.id))
         AND {}={} ORDER BY t.created_at DESC,t.rowid DESC LIMIT 100",
        super::threads::of("t.id"),
        super::threads::of("?2"),
    ))?;
    let mut rows = q.query(params![bot, task])?;
    let mut turns = Vec::new();
    let mut carried = Vec::new();
    let mut used = 0;
    let retries = retry_sources(c, task)?;
    if !retries.is_empty() {
        let state = recovery(c, &retries)?;
        if !state.is_empty() {
            used = state.len();
            turns.push(state);
            carried.extend_from_slice(&retries);
        }
    }
    while let Some(row) = rows.next()? {
        let compact = row.get_ref(3)?.as_str()? == "compact";
        if compact && row.get_ref(4)?.as_str()? != "completed" {
            continue;
        }
        let id: String = row.get(0)?;
        let reply = last_reply(c, &id, row.get_ref(2)?.as_str()?)?.unwrap_or_default();
        if compact {
            if !reply.trim().is_empty() {
                let left = HANDOFF_LIMIT.saturating_sub(used);
                let block = format!("[此前对话已压缩为以下摘要]\n{reply}\n\n");
                if block.len() <= left {
                    turns.push(block);
                    carried.push(id);
                } else if left >= HANDOFF_PART_MIN {
                    carried.push(id);
                    turns.push(format!(
                        "[此前对话已压缩为以下摘要]\n{}\n\n",
                        clip(&reply, left.saturating_sub(48))
                    ));
                }
            }
            // Never walk past a completed compaction boundary into pre-compaction turns.
            break;
        }
        let prompt = compact_tool_output(row.get_ref(1)?.as_str()?, HANDOFF_PROMPT_MAX);
        let status = row.get_ref(4)?.as_str()?;
        let mut state = unconfirmed(status).to_owned();
        if turns.is_empty()
            && retries.is_empty()
            && row.get::<_, bool>("same_author")?
            && matches!(status, "interrupted" | "failed" | "stopped")
        {
            state.push_str(&recovery(c, std::slice::from_ref(&id))?);
        }
        // A follow-up went into the turn it was sent during; that turn's reply answers it. Once
        // that turn is deleted or sent again, the follow-up is a message of its own.
        // Known limit: the label names the turn above, which is another one when a message
        // queued during that turn sorts between them or the budget leaves that turn out.
        let follow_up = row.get::<_, bool>("follow_up")?;
        let tools_line = if follow_up {
            String::new()
        } else {
            let summary = turn_tool_summary(c, &id)?;
            if summary.is_empty() {
                String::new()
            } else {
                format!("{summary}\n")
            }
        };
        let render = |prompt: &str, reply: &str| {
            if follow_up {
                format!("{state}用户（上一轮进行中的补充，已并入上面那一轮）：{prompt}\n\n")
            } else if status == "failed" {
                format!("{state}用户：{prompt}\n{tools_line}助手（出错）：{reply}\n\n")
            } else {
                format!("{state}用户：{prompt}\n{tools_line}助手：{reply}\n\n")
            }
        };
        let turn = render(&prompt, &reply);
        let left = HANDOFF_LIMIT - used;
        if turn.len() <= left {
            used += turn.len();
            turns.push(turn);
            carried.push(id);
            continue;
        }
        if left >= HANDOFF_PART_MIN {
            carried.push(id);
            // What the labels leave, split between the prompt and the reply (`clip` adds an
            // ellipsis of 3 bytes).
            let half = left.saturating_sub(render("", "").len() + 3) / 2;
            turns.push(render(
                &compact_tool_output(&prompt, half),
                &clip(&reply, half),
            ));
        }
        break;
    }
    if turns.is_empty() {
        return Ok((None, carried));
    }
    turns.reverse();
    let text = format!(
        "{HANDOFF_HEADER}<previous_conversation>\n{}</previous_conversation>\n\n用户的新消息：\n",
        turns.concat()
    );
    Ok((Some(text), carried))
}
/// A long session is the CLI's to compact, the way Claude Code and Codex keep a coding job's
/// context, and a chat picked up days later carries on in it. Only one left for two weeks starts
/// over with the recent turns, well before Claude Code clears old sessions (30 days by default):
/// resuming one it has cleared would fail that turn.
const WORN_IDLE_SECS: f64 = 14.0 * 24.0 * 3600.0;
fn worn(c: &Connection, last: &str, task: &str) -> rusqlite::Result<bool> {
    let idle: f64 = c.query_row(
        "SELECT (julianday(n.created_at)-julianday(o.updated_at))*86400 FROM tasks o,tasks n WHERE o.id=?1 AND n.id=?2",
        params![last, task],
        |r| r.get(0),
    )?;
    Ok(idle > WORN_IDLE_SECS)
}
#[cfg(test)]
pub(super) fn plan_run(c: &Connection, bot: &Value, task: &str) -> rusqlite::Result<RunPlan> {
    plan(c, bot, task, bot["vendor"].as_str(), None)
}
pub fn plan_start(
    c: &Connection,
    id: &str,
    task: &str,
    provider_override: Option<&str>,
    vendor: Option<&str>,
    execution: Option<(&str, Option<&str>)>,
) -> rusqlite::Result<RunPlan> {
    let bot = c
        .prepare_cached("SELECT COALESCE(?2,provider),project FROM bots WHERE id=?1")?
        .query_row(params![id, provider_override], |r| {
            Ok(json!({
                "id": id,
                "provider": r.get::<_, String>(0)?,
                "project": r.get::<_, String>(1)?,
            }))
        })?;
    plan(c, &bot, task, vendor, execution)
}
fn plan(
    c: &Connection,
    bot: &Value,
    task: &str,
    vendor: Option<&str>,
    execution: Option<(&str, Option<&str>)>,
) -> rusqlite::Result<RunPlan> {
    let bot_id = bot["id"].as_str().unwrap();
    // A new tab or a new workflow starts its own session.
    // A withdrawn turn still has its unclaimed prompt. A deleted turn that ran is in its session.
    let mut q = c.prepare_cached(&format!(
        "SELECT t.id, e.id IS NOT NULL AS ephemeral, m.continuation IS 'native' AS native,
                m.origin IS 'compact' AND t.status='completed' AS compacted, t.status IN ('failed','completed') AS needs_checkpoint,
                t.status='interrupted' AND json_extract(m.payload,'$.retried') IS NOT 1 AS interrupted,
                m.continuation_reason IS 'follow_up' AS follow_up,
                {} OR CASE WHEN m.continuation='handoff' THEN
                    EXISTS(SELECT 1 FROM json_each(m.payload,'$.handed_off') j WHERE {})
                ELSE 0 END AS deleted
         FROM tasks t
         LEFT JOIN bot_messages m ON m.task_id=t.id
         LEFT JOIN events e ON e.task_id=t.id AND e.kind='running'
           AND json_extract(e.data,'$.ephemeral_cli')=1
         WHERE t.bot_id=?1 AND t.id<>?2 AND t.status NOT IN ('queued','running')
         AND (t.status<>'usage' OR e.id IS NOT NULL)
         AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id=t.id
             AND t.status='stopped' AND json_type(m.payload,'$.queued_prompt')='object')
         AND {}={} ORDER BY t.created_at DESC,t.rowid DESC",
        deleted("t.id"),
        deleted("j.value"),
        super::threads::of("t.id"),
        super::threads::of("?2"),
    ))?;
    let mut earlier = q.query(params![bot_id, task])?;
    let mut resume_id = None;
    let mut api_session = false;
    // Limit the search for an ID, never the deletion check for a session we found.
    let mut search_left = 200;
    while search_left > 0 || resume_id.is_some() {
        let Some(row) = earlier.next()? else { break };
        // Even after finding the session, check every turn it holds, including
        // its starting handoff. A deleted turn anywhere requires a fresh handoff.
        if row.get::<_, bool>("deleted")? {
            resume_id = None;
            break;
        }
        // A follow-up lives in its parent's native history. Respect deletion
        // above, but do not look for a separate session or count it as a run.
        if row.get::<_, bool>("follow_up")? {
            continue;
        }
        let native = row.get::<_, bool>("native")?;
        if resume_id.is_some() {
            if native {
                continue;
            }
            break;
        }
        search_left -= 1;
        let id = row.get_ref(0)?.as_str()?;
        let ephemeral = row.get::<_, bool>("ephemeral")?;
        let compacted = row.get::<_, bool>("compacted")?;
        let interrupted = row.get::<_, bool>("interrupted")?;
        if compacted
            || ephemeral
            || (interrupted && crate::last_batch_saved(c, id)? != Some(true))
            || !task_context::compatible(c, id, bot)?
        {
            break;
        }
        if let Some((node, owner)) = execution {
            // The same physical desktop may later be authorized for a different account.
            // Older team turns without a verified node or desktop owner use the visible chat handoff.
            let previous: Option<(Option<String>, Option<String>)> = c
                .query_row(
                    "SELECT json_extract(data,'$.execution_node'),json_extract(data,'$.execution_owner')
                     FROM events WHERE task_id=?1 AND kind='running' ORDER BY id DESC LIMIT 1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            if previous
                .as_ref()
                .map(|(node, owner)| (node.as_deref(), owner.as_deref()))
                != Some((Some(node), owner))
                || crate::default_policy_hooks().author_of(c, id)?
                    != crate::default_policy_hooks().author_of(c, task)?
            {
                break;
            }
        }
        // Always verify the previous turn's effective vendor (from its latest running/fallback
        // event) matches the current turn's vendor, for both personal and company bots. This
        // prevents Turn N+1 from passing Vendor B's native session ID to Vendor A (or a personal
        // CLI) after a same-engine failover hop.
        let previous_vendor: Option<String> = c
            .query_row(
                "SELECT json_extract(data,'$.vendor') FROM events
                 WHERE task_id=?1 AND kind IN ('running','fallback') ORDER BY id DESC LIMIT 1",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if previous_vendor.as_deref() != vendor {
            break;
        }
        if let Some((session, api)) = native_session(c, id)? {
            if worn(c, id, task)? {
                break;
            }
            api_session = api;
            resume_id = Some(session);
            if !native
                || !c.query_row("SELECT EXISTS(SELECT 1 FROM forgotten_turns)", [], |r| {
                    r.get::<_, bool>(0)
                })?
            {
                break;
            }
        } else if interrupted || (native && row.get::<_, bool>("needs_checkpoint")?) {
            // Never resume an earlier checkpoint across a missing turn.
            break;
        }
    }
    drop(earlier);
    if resume_id.is_none() {
        return plan_without_cli_session(c, bot_id, task);
    }
    let plan = RunPlan {
        resume_id,
        api_session,
        handoff: None,
    };
    record_plan(c, task, &plan, &[])?;
    Ok(plan)
}

/// Continue from the Bot's own history without accessing an engine's native sessions.
pub fn plan_without_cli_session(
    c: &Connection,
    bot: &str,
    task: &str,
) -> rusqlite::Result<RunPlan> {
    let (handoff, carried) = handed_off(c, bot, task)?;
    let plan = RunPlan {
        resume_id: None,
        api_session: false,
        handoff,
    };
    record_plan(c, task, &plan, &carried)?;
    Ok(plan)
}

#[cfg(unix)]
pub fn ephemeral_cli(c: &Connection, bot: &str, task: &str) -> rusqlite::Result<RunPlan> {
    let tx = c.unchecked_transaction()?;
    let plan = plan_without_cli_session(&tx, bot, task)?;
    tx.execute(
        "UPDATE events SET data=json_set(data,'$.ephemeral_cli',json('true'))
         WHERE task_id=?1 AND kind='running'",
        [task],
    )?;
    tx.commit()?;
    Ok(plan)
}

fn record_plan(
    c: &Connection,
    task: &str,
    plan: &RunPlan,
    carried: &[String],
) -> rusqlite::Result<()> {
    let (continuation, reason) = match (&plan.resume_id, &plan.handoff) {
        (Some(_), _) => ("native", "接着上一次的会话"),
        (None, Some(_)) => ("handoff", "换了新会话，带上了最近的对话"),
        (None, None) => ("fresh", "新会话"),
    };
    c.execute(
        "UPDATE bot_messages SET continuation=?2,continuation_reason=?3,
         payload=CASE WHEN ?4='[]' THEN json_remove(payload,'$.handed_off')
           ELSE json_set(payload,'$.handed_off',json(?4)) END WHERE task_id=?1",
        params![task, continuation, reason, json!(carried).to_string()],
    )?;
    Ok(())
}
/// The tab an ordinary chat turn of a personal Bot runs in, beside its other tabs' turns, the way
/// two sessions of one CLI share a folder. A group's turn is the member's tab for that group.
/// Work handed in or on, workflows and automation need the Bot to themselves: `None`.
pub fn personal_chat(c: &Connection, task: &str) -> rusqlite::Result<Option<String>> {
    c.prepare_cached(&crate::parallel_chat_sql("?1", false))?
        .query_row([task], |row| row.get(0))
        .optional()
}

// Keep the report in its existing queue slot while its parent asks a human.
// An answer can be queued *after* the report. Give that answer the first turn.
const READY: &str = "t.status='queued' AND NOT EXISTS (
    SELECT 1 FROM bot_messages m WHERE m.task_id=t.id AND (
        m.continuation_reason='held' OR (m.origin='report' AND EXISTS (
            SELECT 1 FROM delegations d JOIN connector_actions a ON a.task_id=d.parent_task
            WHERE d.task_id=t.id AND (a.status IN ('pending','approved') OR EXISTS (
                SELECT 1 FROM bot_messages reply JOIN tasks r ON r.id=reply.task_id
                WHERE reply.bot_id=t.bot_id AND reply.request_id='action:'||a.id
                  AND r.status IN ('queued','running')
            ))
        ))
    ))";

/// Check again under the registration and claim locks. A stop may have landed
/// after the scheduler picked this task, or while its worker waited for a project.
pub(crate) fn ready_bot(c: &Connection, task: &str) -> rusqlite::Result<Option<String>> {
    c.prepare_cached(&format!(
        "SELECT t.bot_id FROM tasks t WHERE t.id=?1 AND {READY}"
    ))?
    .query_row([task], |r| r.get(0))
    .optional()
}

/// One run per tab, several tabs at once. A run is held from its claim through its cleanup.
fn next_parallel(
    c: &Connection,
    bot: &str,
    registered: &[String],
    team: bool,
) -> rusqlite::Result<Option<String>> {
    // Workers register before running and stay registered through cleanup. Look them up
    // by ID separately so the status index can skip this Bot's entire finished history.
    let lane = crate::parallel_chat_sql("t.id", team);
    let mut running = c.prepare_cached(&format!(
        "SELECT ({lane}) FROM (
             SELECT id FROM tasks INDEXED BY tasks_bot_status WHERE bot_id=?1 AND status='running'
             UNION ALL
             SELECT t.id FROM json_each(?2) w CROSS JOIN tasks t ON t.id=w.value
             WHERE t.bot_id=?1 AND t.status<>'running'
         ) t WHERE NOT {}",
        fleet::background::sql("t.id")
    ))?;
    let mut occupied = HashSet::new();
    let mut active = running.query(params![bot, serde_json::to_string(registered).unwrap()])?;
    while let Some(row) = active.next()? {
        let Some(thread) = row.get::<_, Option<String>>(0)? else {
            return Ok(None);
        };
        occupied.insert(thread);
    }

    // Seek the first candidate without checking conversation ownership on an idle Bot.
    // A registered but still queued task already occupies its own tab.
    let mut queued = c.prepare_cached(&format!(
        "SELECT t.id, CASE WHEN ?2 THEN ({lane}) END FROM tasks t INDEXED BY tasks_queued
         WHERE t.bot_id=?1 AND {READY} AND NOT {} ORDER BY t.created_at,t.rowid",
        fleet::background::sql("t.id")
    ))?;
    let mut candidates = queued.query(params![bot, !occupied.is_empty()])?;
    while let Some(row) = candidates.next()? {
        if !occupied.is_empty() {
            // An exclusive task blocks later chats even if their own tabs are free.
            let Some(thread) = row.get_ref(1)?.as_str_or_null()? else {
                return Ok(None);
            };
            if occupied.contains(thread) {
                continue;
            }
        }
        return row.get(0).map(Some);
    }
    Ok(None)
}

pub(super) fn next_run(a: &App, c: &Connection, bot_id: &str) -> Result<Option<String>, ApiError> {
    // A room runs nothing itself: what waits in it goes to its members once their round is over.
    if rooms::is_room(c, bot_id)? {
        rooms::release(a, c, bot_id)?;
        return Ok(None);
    }
    let registered: Vec<String> = a.stops.lock().unwrap().keys().cloned().collect();
    if let Some(background) = fleet::background::next(c, bot_id, &registered)? {
        return Ok(Some(background));
    }
    Ok(next_parallel(
        c,
        bot_id,
        &registered,
        a.hooks.policy().shared(a),
    )?)
}
/// Starts queued chats until every available conversation has a worker.
pub fn drain(a: &App, bot_id: &str) {
    // Check-then-launch must be one step, or two callers could start two runs.
    let _gate = a.drain_lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if !a.accepting_work() {
            return;
        }
        let next = {
            let c = a.db.lock().unwrap_or_else(|e| e.into_inner());
            next_run(a, &c, bot_id)
        };
        match next {
            Ok(Some(task)) => {
                if !launch(a.clone(), task) {
                    return;
                }
            }
            Ok(None) => return,
            Err(e) => {
                eprintln!("queue drain failed: {}", e.1);
                return;
            }
        }
    }
}

pub fn resume_waiting(a: &App) -> rusqlite::Result<()> {
    let bots = {
        let c = a.read_db();
        let mut query = c.prepare("SELECT DISTINCT bot_id FROM tasks WHERE status='queued'")?;
        let bots = query.query_map([], |row| row.get::<_, String>(0))?;
        bots.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for bot in bots {
        drain(a, &bot);
    }
    Ok(())
}

#[test]
fn dispatch_respects_exclusive_work_before_later_tabs() {
    let c = Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex','');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key,created_at)
         VALUES('active','b','','queued','a','0'),('candidate','b','','queued','b','0'),
               ('later','b','','queued','c','0');
         INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,author)
         SELECT id,'b',id,id,'{}','','','member' FROM tasks;
         INSERT INTO thread_tasks VALUES('later','free');",
    ).unwrap();
    let registered = ["active".to_owned()];
    for (origin, author, admin, personal, team) in [
        ("user", Some("member"), false, true, true),
        ("compact", Some("member"), false, true, true),
        ("compact", Some("admin"), true, true, false),
        ("room", Some("member"), false, true, false),
        ("user", None, false, true, false),
        ("routine", None, false, false, false),
    ] {
        c.execute(
            "UPDATE bot_messages SET origin=?1,author=?2,payload=json_object('team_admin',?3)
             WHERE task_id='candidate'",
            params![origin, author, admin],
        )
        .unwrap();
        for (shared, parallel) in [(false, personal), (true, team)] {
            // The candidate shares the active main tab. Only a parallel chat can be passed.
            assert_eq!(
                next_parallel(&c, "b", &registered, shared)
                    .unwrap()
                    .as_deref(),
                parallel.then_some("later"),
                "{origin}, {author:?}, shared={shared}"
            );
        }
    }
    c.execute_batch(
        "UPDATE bot_messages SET origin='user' WHERE task_id='candidate';
         INSERT INTO delegations(task_id,parent_task,hops) VALUES('candidate','active',1);",
    )
    .unwrap();
    assert_eq!(next_parallel(&c, "b", &registered, false).unwrap(), None);
    c.execute("UPDATE tasks SET status='completed' WHERE id='active'", [])
        .unwrap();
    assert_eq!(
        next_parallel(&c, "b", &[], false).unwrap().as_deref(),
        Some("candidate")
    );
}

#[test]
fn a_crash_after_next_assistant_tool_use_is_not_cleanly_saved() {
    let c = Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','claude','');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key,created_at,updated_at)
         VALUES('crash','b','job','interrupted','k1','2026-01-01 00:00:00','2026-01-01 00:00:01'),
               ('next','b','continue','queued','k2','2026-01-01 00:00:02','2026-01-01 00:00:02');
         INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,author)
         SELECT id,'b',id,id,'{}','','','member' FROM tasks;",
    )
    .unwrap();
    crate::event(
        &c,
        "crash",
        "output",
        json!({"type":"system","subtype":"init","session_id":"earlier"}),
    )
    .unwrap();
    // Iteration 1 finished and saved its checkpoint.
    crate::event(
        &c,
        "crash",
        "output",
        json!({"type":"user","checkpoint_saved":true,"message":{"content":[]}}),
    )
    .unwrap();
    assert_eq!(crate::last_batch_saved(&c, "crash").unwrap(), Some(true));
    // Iteration 2 emitted an assistant tool_use and crashed before emitting a user checkpoint.
    crate::event(
        &c,
        "crash",
        "output",
        json!({
            "type": "assistant",
            "message": {
                "content": [
                    {"type": "tool_use", "id": "tu-2", "name": "bash", "input": {"command": "echo hi"}}
                ]
            }
        }),
    )
    .unwrap();
    assert_eq!(crate::last_batch_saved(&c, "crash").unwrap(), Some(false));
    let bot = json!({"id": "b", "provider": "claude", "project": ""});
    let run = plan_run(&c, &bot, "next").unwrap();
    assert!(run.resume_id.is_none());
    assert!(run.handoff.is_some());
}
