//! Choose native continuation, a cut of the session, or a handoff when the next queued run starts.
//!
//! No turn the owner deleted reaches a run: not in the session it resumes, not in the part of a
//! session it forks, not among the turns it carries, and not inside a summary or an interruption
//! note made from it before it was deleted. Group conversations, files a Bot wrote and text the
//! owner quoted are outside this. A cut plan's session ID never leaves without its cut point. A
//! turn sent again after it failed is deleted with the message sent in its place.
//! Known limit: a turn deleted after a run was planned (when it left the queue), or after a
//! message that interrupted it was sent, still reaches that one run.
//! Known limit: a reply carried as background can quote a deleted turn.
//! Known limit: only the newest turns can be cut away; deleting an older one, or a newest kept
//! turn that failed, was interrupted or stopped, still hands off.
//! Known limit: Claude Code versions newer than the one tested are trusted to keep the public
//! `resumeSessionAt` and `forkSession` contract (`runner::CLAUDE_CUT_MIN`).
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

/// SQL predicate excluding settled quiet/room turns with no visible chat entry.
pub(super) fn settled_empty_sql(t: &str, m: &str) -> String {
    format!("NOT ({m}.origin IN ('quiet','room') AND {t}.status='completed' AND NOT EXISTS(SELECT 1 FROM bot_chat_entries e WHERE e.task_id={t}.id))")
}
/// SQL predicate for a live follow-up whose parent turn has not been forgotten.
pub(super) fn active_follow_up_sql(m: &str) -> String {
    format!("COALESCE({m}.continuation_reason,'')='follow_up' AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id=json_extract({m}.payload,'$.follow_up'))")
}
/// SQL expression returning a turn's `display_content` override when non-empty, else `prompt`.
pub(super) fn display_prompt_sql(t: &str, m: &str) -> String {
    format!("COALESCE(NULLIF(TRIM(json_extract({m}.payload,'$.display_content')),''),{t}.prompt)")
}
/// Shared SQL predicate filtering hidden and blank-notice user entries in chat views.
pub(super) const VISIBLE_USER_ENTRY_SQL: &str = "(ce.kind <> 'user_message'
    OR ((COALESCE(bm.origin, 'user') <> 'notice' OR COALESCE(ce.content, '') <> '')
        AND (bm.payload IS NULL OR json_extract(bm.payload, '$.hidden') IS NULL)))";

pub(super) fn output_is_visible(v: &Value) -> bool {
    !super::output_failed(v) && v["truncated"] != true
}

/// Extract plain text from an assistant message `content` field (string or `text` blocks).
pub(super) fn assistant_text_content(content: &Value, trim_blocks: bool) -> String {
    match content {
        Value::String(s) if trim_blocks => s.trim().to_owned(),
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .map(|t| if trim_blocks { t.trim() } else { t })
            .filter(|t| !trim_blocks || !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

pub(super) enum OutputText {
    Spoken(String),
    ResultFallback(String),
}

impl OutputText {
    pub(super) fn into_text(self) -> String {
        match self {
            Self::Spoken(t) | Self::ResultFallback(t) => t,
        }
    }
}

/// Extract readable bot output text, distinguishing spoken replies from terminal `result`
/// fallbacks so callers like Markdown export can deduplicate per task.
pub(super) fn extract_output_text(data: &str) -> Option<OutputText> {
    // A reply holding only hidden blocks is blank: skip it, so the task's result can still show.
    if let Some(spoken) = crate::search::spoken(data) {
        return (!spoken.trim().is_empty()).then_some(OutputText::Spoken(spoken));
    }
    let v: Value = serde_json::from_str(data).ok()?;
    if v["type"] == "assistant" {
        let text = v.pointer("/message/content").and_then(Value::as_str)?;
        return (!text.trim().is_empty())
            .then(|| OutputText::Spoken(genmubot_widget::reply::readable(text).into_owned()));
    }
    if v["type"] == "result" && !super::output_failed(&v) {
        let text = crate::runner::final_reply("claude", &v)?;
        return (!text.trim().is_empty())
            .then(|| OutputText::ResultFallback(crate::search::readable_reply(text)));
    }
    None
}

/// Resolve a user chat entry's display text from its payload override or fallback content.
pub(super) fn user_message_text(payload: Option<&str>, content: Option<String>) -> String {
    payload
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v["display_content"].as_str().map(str::to_owned))
        .filter(|s| !s.trim().is_empty())
        .or(content)
        .unwrap_or_default()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SummaryKind {
    Normal,
    Compact,
    Handoff,
}

pub(super) fn classify_summary_kind(origin: &str, status: &str) -> Option<SummaryKind> {
    match origin {
        "compact" => (status == "completed").then_some(SummaryKind::Compact),
        "handoff" => (status == "completed").then_some(SummaryKind::Handoff),
        _ => Some(SummaryKind::Normal),
    }
}

pub(super) fn scrub_trimmed(text: &str) -> String {
    crate::upgrade::without_secrets(text.trim())
        .trim()
        .to_owned()
}

/// A turn its owner deleted, which the Bot is to forget. One sent again after it failed only left
/// the chat (`messages::retried`): the Bot goes on in the session that holds it, until the turn
/// sent in its place is deleted too (`super::unretry`).
fn deleted(task: &str) -> String {
    format!(
        "EXISTS(SELECT 1 FROM forgotten_turns f LEFT JOIN bot_messages r ON r.task_id=f.task_id
         WHERE f.task_id={task} AND json_extract(r.payload,'$.retried') IS NULL)"
    )
}
/// A summary of earlier turns: a completed compaction, or the seed a forked tab starts with
/// (`threads::fork_thread`, the only `handoff` origin).
fn derived(t: &str, m: &str) -> String {
    format!("(({m}.origin IS 'compact' AND {t}.status IS 'completed') OR {m}.origin IS 'handoff')")
}
/// A turn's claim: its `running` event, one per claim. Event ids only grow, so claims give the
/// order turns ran in.
fn claimed(task: &str) -> String {
    format!(
        "(SELECT id FROM events INDEXED BY events_task_cursor WHERE task_id={task} AND kind='running'
          ORDER BY id LIMIT 1)"
    )
}
/// When a turn ran: its claim, else the claim of the run a follow-up joined; 0 if it never ran.
fn ran(t: &str, m: &str) -> String {
    format!(
        "COALESCE({},{},0)",
        claimed(&format!("{t}.id")),
        claimed(&format!("json_extract({m}.payload,'$.follow_up')"))
    )
}
/// A queued message stopped and then deleted or taken back: no engine saw it.
fn withdrawn(t: &str, m: &str) -> String {
    format!(
        "EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id={t}.id
            AND {t}.status='stopped' AND json_type({m}.payload,'$.queued_prompt')='object')"
    )
}
/// Whether a summary was made before a turn it covers was deleted. A compaction covers the turns
/// of its tab sent before it, those that ran before it and those its own handoff carried; a fork's
/// seed covers its source tab up to the turn it was forked at. `$.mark` is the newest deletion
/// (`forgotten_turns` rowids only grow) when the summary was made; a turn sent again is deleted
/// as of its `$.forgotten_at`. A seed is built from the chat, so a turn sent again before it was
/// made is not in it; a compaction's session can still hold one. A summary inside it counts against
/// the same mark: one already gone then was left out of it.
/// Known limit: the candidates read the payload of each of the Bot's turns (only the `bot_id`
/// prefix of its index applies). Fine at a Bot's size; index `$.forgotten_at` if plans slow down.
pub(super) fn derived_gone(c: &Connection, summary: &str) -> rusqlite::Result<bool> {
    let Some((bot, mark)) = c
        .prepare_cached(
            "SELECT bot_id,COALESCE(json_extract(payload,'$.mark'),0) FROM bot_messages
             WHERE task_id=?1",
        )?
        .query_row([summary], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .optional()?
    else {
        return Ok(true);
    };
    if !c
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM forgotten_turns WHERE bot_id=?1 AND rowid>?2)",
        )?
        .query_row(params![bot, mark], |r| r.get::<_, bool>(0))?
    {
        return Ok(false);
    }
    // Only turns deleted since, and summaries, can make it gone. A seed whose source cannot be
    // found any more counts as gone.
    let mut covered = c.prepare_cached(&format!(
        "WITH n AS (
             SELECT t.id,
                    CASE WHEN m.origin IS 'compact' THEN {} ELSE json_extract(m.payload,'$.source_thread') END AS tab,
                    CASE WHEN m.origin IS 'compact' THEN t.created_at ELSE a.created_at END AS at,
                    CASE WHEN m.origin IS 'compact' THEN t.rowid ELSE a.rowid+1 END AS below,
                    CASE WHEN m.origin IS 'compact' THEN COALESCE({},0) ELSE 0 END AS claim,
                    CASE WHEN m.origin IS 'compact' THEN json_extract(m.payload,'$.handed_off') END AS carried,
                    CASE WHEN m.origin IS 'compact' THEN 0 ELSE COALESCE(json_extract(m.payload,'$.mark'),0) END AS built
             FROM tasks t JOIN bot_messages m ON m.task_id=t.id
             LEFT JOIN tasks a ON a.id=json_extract(m.payload,'$.forked_from_task') WHERE t.id=?3)
         SELECT d.id,EXISTS(SELECT 1 FROM forgotten_turns f LEFT JOIN bot_messages r ON r.task_id=f.task_id
                    WHERE f.task_id=d.id AND COALESCE(json_extract(r.payload,'$.forgotten_at'),f.rowid)>?2
                      AND f.rowid>n.built AND json_extract(r.payload,'$.retried') IS NULL),
                {}
         FROM n,tasks d LEFT JOIN bot_messages dm ON dm.task_id=d.id
         WHERE d.id IN (SELECT task_id FROM forgotten_turns WHERE bot_id=?1 AND rowid>?2
                 UNION ALL SELECT task_id FROM bot_messages WHERE bot_id=?1
                     AND (origin IN ('compact','handoff') OR json_extract(payload,'$.forgotten_at')>?2))
           AND d.id<>n.id AND {}=n.tab
           AND (d.created_at<n.at OR (d.created_at=n.at AND d.rowid<n.below)
                OR {} BETWEEN 1 AND n.claim-1 OR d.id IN (SELECT value FROM json_each(n.carried)))
         UNION ALL SELECT NULL,1,0 FROM n WHERE n.tab IS NULL OR n.at IS NULL",
        super::threads::of("t.id"),
        claimed("t.id"),
        derived("d", "dm"),
        super::threads::of("d.id"),
        ran("d", "dm"),
    ))?;
    let mut seen = HashSet::from([summary.to_owned()]);
    let mut level = vec![summary.to_owned()];
    // Known limit: summaries nested deeper than this count as gone.
    for _ in 0..8 {
        let mut inner = Vec::new();
        for id in &level {
            let mut rows = covered.query(params![bot, mark, id])?;
            while let Some(row) = rows.next()? {
                if row.get::<_, bool>(1)? {
                    return Ok(true);
                }
                if row.get::<_, bool>(2)? {
                    let id: String = row.get(0)?;
                    if seen.insert(id.clone()) {
                        inner.push(id);
                    }
                }
            }
        }
        if inner.is_empty() {
            return Ok(false);
        }
        level = inner;
    }
    Ok(true)
}
/// Whether a turn's handoff carried a turn deleted since, or a summary made before a turn it
/// covers was deleted. A turn whose interruption note it carried counts as carried (`handed_off`).
fn lost(c: &Connection, task: &str) -> rusqlite::Result<bool> {
    let mut q = c.prepare_cached(&format!(
        "SELECT j.value,{},{} FROM bot_messages m JOIN json_each(m.payload,'$.handed_off') j
         LEFT JOIN tasks t ON t.id=j.value LEFT JOIN bot_messages d ON d.task_id=j.value
         WHERE m.task_id=?1",
        deleted("j.value"),
        derived("t", "d"),
    ))?;
    let mut rows = q.query([task])?;
    while let Some(row) = rows.next()? {
        if row.get::<_, bool>(1)?
            || row.get::<_, bool>(2)? && derived_gone(c, row.get_ref(0)?.as_str()?)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}
/// The turns whose words a message's interruption note holds (`messages::noted`).
fn notes(c: &Connection, task: &str) -> rusqlite::Result<Vec<String>> {
    c.prepare_cached(
        "SELECT h.value FROM bot_messages m JOIN json_each(m.payload,'$.halted') h
         WHERE m.task_id=?1",
    )?
    .query_map([task], |r| r.get(0))?
    .collect()
}
/// Whether the note message `m` was sent with names a deleted turn: from then on the message
/// goes on as shown, without its note.
pub(super) fn note_gone(m: &str) -> String {
    format!(
        "EXISTS(SELECT 1 FROM json_each({m}.payload,'$.halted') h WHERE {})",
        deleted("h.value")
    )
}

pub fn clip(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    format!("{}…", &text[..text.floor_char_boundary(limit)])
}
pub fn last_reply(c: &Connection, task: &str, provider: &str) -> rusqlite::Result<Option<String>> {
    last_reply_filtered(c, task, Some(provider), false)
}

fn last_reply_filtered(
    c: &Connection,
    task: &str,
    provider: Option<&str>,
    skip_failed: bool,
) -> rusqlite::Result<Option<String>> {
    let mut q = c.prepare_cached(
        "SELECT kind, data FROM events
         WHERE task_id=?1
           AND (kind='fallback'
                OR (kind='output' AND json_extract(data,'$.type') IN ('result','item.completed')))
         ORDER BY id DESC LIMIT 400",
    )?;
    let mut rows = q.query([task])?;
    while let Some(row) = rows.next()? {
        if row.get_ref(0)?.as_str()? == "fallback" {
            break;
        }
        if let Ok(v) = serde_json::from_str::<Value>(row.get_ref(1)?.as_str()?) {
            if skip_failed
                && (super::output_failed(&v)
                    || (v["type"] == "result"
                        && v.get("subtype")
                            .and_then(Value::as_str)
                            .is_some_and(|s| s != "success")))
            {
                continue;
            }
            if let Some(reply) = runner::final_reply(provider.unwrap_or("codex"), &v) {
                return Ok(Some(reply));
            }
        }
    }
    Ok(None)
}

fn is_ask_user_call(name: &str, input: &Value) -> bool {
    name == "ask_user"
        || name.ends_with("__ask_user")
        || (name == "call_mcp_tool"
            && input["ToolName"]
                .as_str()
                .is_some_and(|tool| tool == "ask_user" || tool.ends_with("__ask_user")))
}

/// Preserves pre-`ask_user` deliverables across engines whose final `result` event only contains a
/// short closing line emitted after `ask_user` returned, resets state across `fallback` boundaries,
/// and recovers non-Codex `assistant` text when a turn stopped without a `result` event.
fn handoff_reply(c: &Connection, task: &str, provider: &str) -> rusqlite::Result<Option<String>> {
    handoff_reply_inner(c, task, Some(provider), false)
}

/// Reply extraction for fork and compaction fallback summaries: shares `handoff_reply` semantics
/// while filtering out failed output events so error traces are never presented as good replies.
pub(super) fn summary_reply(
    c: &Connection,
    task: &str,
    provider: Option<&str>,
) -> rusqlite::Result<Option<String>> {
    handoff_reply_inner(c, task, provider, true)
}

const UNFINISHED_REPLY_MAX: usize = 4_000;

fn handoff_reply_inner(
    c: &Connection,
    task: &str,
    provider: Option<&str>,
    skip_failed: bool,
) -> rusqlite::Result<Option<String>> {
    let mut q = c.prepare_cached(
        "SELECT kind, data FROM events
         WHERE task_id=?1
           AND (kind='fallback'
                OR (kind='output'
                    AND json_extract(data,'$.type') IN ('assistant','item.started','item.updated','item.completed')))
         ORDER BY id ASC",
    )?;
    let mut rows = q.query([task])?;
    let mut pre_ask = Vec::<String>::new();
    let mut assistant_text = Vec::<String>::new();
    let mut saw_ask = false;
    while let Some(row) = rows.next()? {
        if row.get_ref(0)?.as_str()? == "fallback" {
            pre_ask.clear();
            assistant_text.clear();
            saw_ask = false;
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(row.get_ref(1)?.as_str()?) else {
            continue;
        };
        match v["type"].as_str() {
            // A sub-agent's words are not the Bot's reply.
            Some("assistant") if output_is_visible(&v) && v["parent_tool_use_id"].is_null() => {
                if let Some(content) = v.pointer("/message/content") {
                    let text = assistant_text_content(content, true);
                    if !text.is_empty() {
                        if !saw_ask {
                            pre_ask.push(text.clone());
                        }
                        assistant_text.push(text);
                    }
                    if let Some(blocks) = content.as_array() {
                        if blocks.iter().any(|b| {
                            b["type"] == "tool_use"
                                && b["name"]
                                    .as_str()
                                    .is_some_and(|name| is_ask_user_call(name, &b["input"]))
                        }) {
                            saw_ask = true;
                        }
                    }
                }
            }
            Some("item.started" | "item.updated" | "item.completed")
                if !super::output_failed(&v) =>
            {
                let item = &v["item"];
                if v["type"] == "item.completed" && item["type"] == "agent_message" {
                    if let Some(text) = item["text"]
                        .as_str()
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                    {
                        if !saw_ask {
                            pre_ask.push(text.to_owned());
                        }
                        assistant_text.push(text.to_owned());
                    }
                }
                if item["type"] == "mcp_tool_call"
                    && item["tool"]
                        .as_str()
                        .is_some_and(|name| is_ask_user_call(name, &Value::Null))
                {
                    saw_ask = true;
                }
            }
            _ => {}
        }
    }
    if saw_ask && !pre_ask.is_empty() {
        return Ok(Some(pre_ask.join("\n\n")));
    }
    if let Some(reply) = last_reply_filtered(c, task, provider, skip_failed)? {
        return Ok(Some(reply));
    }
    if !assistant_text.is_empty() {
        // No reply came: this is all the run said on its way, which must not crowd out other turns.
        return Ok(Some(compact_tool_output(
            &assistant_text.join("\n\n"),
            UNFINISHED_REPLY_MAX,
        )));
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
    if let Some((name, args)) = run_results::unwrap_mcp_call(raw_name, input) {
        return collect_tool_call_entries(&name, &args, calls, seen);
    }
    let Some(name) = sanitize_handoff_tool_name(raw_name) else {
        return;
    };
    let text = |key: &str| input[key].as_str().filter(|s| !s.trim().is_empty());
    let format_arg = |raw: &str, max: usize, tail: bool| match sanitize_handoff_arg(raw, max, tail)
    {
        Some(arg) => format!("{name}({arg})"),
        None => name.clone(),
    };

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
        push_unique_call(
            calls,
            seen,
            format_arg(&combined, HANDOFF_TOOL_ARG_CHARS, false),
        );
        return;
    }

    if let Some(raw_path) = run_results::input_path(input) {
        push_unique_call(
            calls,
            seen,
            format_arg(raw_path, HANDOFF_TOOL_ARG_CHARS, true),
        );
        return;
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
            format_arg(unwrapped, HANDOFF_TOOL_ARG_CHARS, false)
        };
        push_unique_call(calls, seen, item);
        return;
    }

    for key in [
        "pattern", "query", "Query", "repo", "url", "Url", "bot", "topic", "target",
    ] {
        if let Some(val) = text(key) {
            let val = if key.eq_ignore_ascii_case("url") {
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
/// not as requests. Deleted turns are left out, and so are summaries made before a turn they cover
/// was deleted; a message that interrupted a deleted turn goes in as shown.
pub fn handoff(c: &Connection, bot: &str, task: &str) -> rusqlite::Result<Option<String>> {
    Ok(handed_off(c, bot, task, None)?.0)
}
/// The handoff and the turns it carries, so deleting one of them later drops the session that
/// was started with it. A fork carries `only` the turns it cut away.
fn handed_off(
    c: &Connection,
    bot: &str,
    task: &str,
    only: Option<&HashSet<String>>,
) -> rusqlite::Result<(Option<String>, Vec<String>)> {
    // The prompt the Bot was sent, else the message (a follow-up has none of its own). A routine
    // run or check is the message as shown: it was sent with no files or quotes, only a note on
    // running unattended. A check or group member with nothing to say left the chat
    // (`routines::settle`) and is no turn.
    // Known limit: settled runs do not count toward the LIMIT, so when a tab's turns neither
    // reach 100 nor fill the budget, this walks every task of the Bot, as turns in other tabs
    // already make it do (about 8 ms per 10,000 tasks in a debug build). Scan a capped
    // newest-first subquery if it shows in timings.
    // A message that interrupted a turn was sent with a note on what that turn was doing
    // (`messages::noted`): once a turn the note names is deleted, it is the message as shown.
    let note_gone = note_gone("m");
    let mut q = c.prepare_cached(&format!(
        "SELECT t.id,CASE WHEN m.origin IN ('routine','quiet') OR {note_gone} THEN t.prompt
                     ELSE COALESCE(NULLIF(p.prompt,''),t.prompt) END,
                x.provider,m.origin,t.status,
                m.author IS (SELECT author FROM bot_messages WHERE task_id=?2) AS same_author,
                {} AS follow_up,
                {} AS derived,
                json_type(m.payload,'$.halted') IS NOT NULL AND NOT {note_gone} AS noted
         FROM tasks t JOIN task_context x ON x.task_id=t.id
         JOIN bot_messages m ON m.task_id=t.id
         LEFT JOIN task_execution_prompts p ON p.task_id=t.id WHERE t.bot_id=?1 AND t.id<>?2
         AND t.status NOT IN ('queued','running') AND m.origin<>'notice'
         AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id=t.id)
         AND {}
         AND {}={} ORDER BY t.created_at DESC,t.rowid DESC LIMIT 100",
        active_follow_up_sql("m"),
        derived("t", "m"),
        settled_empty_sql("t", "m"),
        super::threads::of("t.id"),
        super::threads::of("?2"),
    ))?;
    let mut rows = q.query(params![bot, task])?;
    let mut turns = Vec::new();
    // This turn's own note goes into the session it starts, even once a turn it names is deleted.
    let mut carried = notes(c, task)?;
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
        if only.is_some_and(|only| !only.contains(&id)) {
            continue;
        }
        // A summary made before a turn it covers was deleted is left out, and the turns before it
        // go in instead.
        if row.get::<_, bool>("derived")? && derived_gone(c, &id)? {
            continue;
        }
        let noted = if row.get::<_, bool>("noted")? {
            notes(c, &id)?
        } else {
            Vec::new()
        };
        let provider = row.get_ref(2)?.as_str()?;
        let reply = if compact {
            last_reply(c, &id, provider)?
        } else {
            handoff_reply(c, &id, provider)?
        }
        .unwrap_or_default();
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
            carried.extend(noted);
            continue;
        }
        if left >= HANDOFF_PART_MIN {
            carried.push(id);
            carried.extend(noted);
            // Dynamically split remaining budget between prompt and reply so short prompts
            // leave more room for long replies (and vice versa), preserving head and tail.
            let avail = left.saturating_sub(render("", "").len() + 6);
            let half = avail / 2;
            let (prompt_budget, reply_budget) = if follow_up {
                (avail, 0)
            } else if prompt.len() <= half {
                (prompt.len(), avail - prompt.len())
            } else if reply.len() <= half {
                (avail - reply.len(), reply.len())
            } else {
                (half, avail - half)
            };
            turns.push(render(
                &compact_tool_output(&prompt, prompt_budget),
                &compact_tool_output(&reply, reply_budget),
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
/// A turn of the tab, newest first, as `plan` walks it.
struct Turn {
    id: String,
    ephemeral: bool,
    native: bool,
    compacted: bool,
    needs_checkpoint: bool,
    interrupted: bool,
    follow_up: bool,
    deleted: bool,
    derived: bool,
    carries: bool,
    /// The turn a follow-up joined.
    parent: Option<String>,
    /// The fork its session was cut from (`$.cut`) as written; one that does not parse hands off.
    cut: Option<String>,
    claimed: Option<i64>,
}
impl Turn {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Turn {
            id: row.get("id")?,
            ephemeral: row.get("ephemeral")?,
            native: row.get("native")?,
            compacted: row.get("compacted")?,
            needs_checkpoint: row.get("needs_checkpoint")?,
            interrupted: row.get("interrupted")?,
            follow_up: row.get("follow_up")?,
            deleted: row.get("deleted")?,
            derived: row.get("derived")?,
            carries: row.get("carries")?,
            parent: row.get("parent")?,
            cut: row.get("cut")?,
            claimed: row.get("claimed")?,
        })
    }
    /// Deleted, or a summary made before a turn it covers was deleted.
    fn gone(&self, c: &Connection) -> rusqlite::Result<bool> {
        Ok(self.deleted || self.derived && derived_gone(c, &self.id)?)
    }
    fn lost(&self, c: &Connection) -> rusqlite::Result<bool> {
        Ok(self.carries && lost(c, &self.id)?)
    }
}
/// A turn a backup engine answered after its first attempt ran on this engine and vendor, in this
/// folder and workspace generation: that attempt is in the session, the answer is not.
fn took_over(
    c: &Connection,
    task: &str,
    bot: &Value,
    vendor: Option<&str>,
) -> rusqlite::Result<bool> {
    let (_, project, generation) = task_context::get(c, task)?;
    if bot["project"] != project
        || generation != task_context::generation(c, bot["id"].as_str().unwrap())?
    {
        return Ok(false);
    }
    Ok(c.prepare_cached(
        "SELECT json_extract(data,'$.provider') IS ?2 AND json_extract(data,'$.vendor') IS ?3
                AND EXISTS(SELECT 1 FROM events WHERE task_id=?1 AND kind='fallback')
         FROM events INDEXED BY events_task_cursor WHERE task_id=?1 AND kind='running'
         ORDER BY id LIMIT 1",
    )?
    .query_row(params![task, bot["provider"].as_str(), vendor], |r| {
        r.get(0)
    })
    .optional()?
    .unwrap_or(false))
}
/// The Bot's last reply in `head`'s run, which a fork of `session` keeps up to: only a reply that
/// ended the run cleanly in that session, was saved whole and leaves no tool call open.
fn cut_point(c: &Connection, head: &str, session: &str) -> rusqlite::Result<Option<String>> {
    // What the run's own engine said: after a takeover, from the last one on. Over its output
    // budget (`runner::stream`), later lines were not saved.
    let Some(since) = c
        .prepare_cached(
            "SELECT s.id FROM tasks t,(SELECT COALESCE(MAX(id),0) AS id FROM events
                 WHERE task_id=?1 AND kind='fallback') s
             WHERE t.id=?1 AND t.status='completed' AND NOT EXISTS(SELECT 1 FROM events
                 INDEXED BY events_task_cursor WHERE task_id=?1 AND id>s.id AND kind='warning')",
        )?
        .query_row([head], |r| r.get::<_, i64>(0))
        .optional()?
    else {
        return Ok(None);
    };
    let ended = c
        .prepare_cached(
            "SELECT json_extract(data,'$.subtype') IS 'success'
                    AND json_extract(data,'$.is_error') IS NOT 1
                    AND json_extract(data,'$.session_id') IS ?3
             FROM events INDEXED BY events_task_cursor WHERE task_id=?1 AND id>?2
               AND kind='output' AND json_extract(data,'$.type')='result'
             ORDER BY id DESC LIMIT 1",
        )?
        .query_row(params![head, since, session], |r| r.get::<_, bool>(0))
        .optional()?;
    if ended != Some(true) {
        return Ok(None);
    }
    let Some((line, reply)) = c
        .prepare_cached(
            "SELECT id,data FROM events INDEXED BY events_task_cursor WHERE task_id=?1 AND id>?2
               AND kind='output' AND json_extract(data,'$.type')='assistant'
             ORDER BY id DESC LIMIT 1",
        )?
        .query_row(params![head, since], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })
        .optional()?
    else {
        return Ok(None);
    };
    let reply: Value = serde_json::from_str(&reply).unwrap_or_default();
    // A sub-agent's line, an error the CLI wrote, or a tool call whose result would be cut away.
    let tool_call = reply["message"]["content"]
        .as_array()
        .is_some_and(|blocks| {
            blocks
                .iter()
                .any(|b| b["type"].as_str().is_some_and(|t| t.ends_with("tool_use")))
        });
    let Some(at) = reply["uuid"]
        .as_str()
        .filter(|at| uuid::Uuid::parse_str(at).is_ok_and(|u| u.hyphenated().to_string() == *at))
    else {
        return Ok(None);
    };
    if !reply["parent_tool_use_id"].is_null()
        || reply["session_id"] != session
        || !reply["error"].is_null()
        || tool_call
        || c.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM events INDEXED BY events_task_cursor
                 WHERE task_id=?1 AND id>?2 AND kind='output'
                   AND (json_extract(data,'$.type')='user' OR json_extract(data,'$.truncated') IS 1))",
        )?
        .query_row(params![head, line], |r| r.get::<_, bool>(0))?
    {
        return Ok(None);
    }
    Ok(Some(at.to_owned()))
}
fn plan(
    c: &Connection,
    bot: &Value,
    task: &str,
    vendor: Option<&str>,
    execution: Option<(&str, Option<&str>)>,
) -> rusqlite::Result<RunPlan> {
    let bot_id = bot["id"].as_str().unwrap();
    // Only a personal Bot's own chat on Claude Code can cut its session; a group's turn hears the
    // room instead of the turns a cut leaves out.
    let cut_ok = execution.is_none()
        && bot["provider"] == "claude"
        && crate::rooms::room_of(c, task).is_none();
    // A new tab or a new workflow starts its own session.
    // A withdrawn turn still has its unclaimed prompt. A deleted turn that ran is in its session.
    let mut q = c.prepare_cached(&format!(
        "SELECT t.id, e.id IS NOT NULL AS ephemeral, m.continuation IS 'native' AS native,
                m.origin IS 'compact' AND t.status='completed' AS compacted, t.status IN ('failed','completed') AS needs_checkpoint,
                t.status='interrupted' AND json_extract(m.payload,'$.retried') IS NOT 1 AS interrupted,
                m.continuation_reason IS 'follow_up' AS follow_up, {} AS deleted, {} AS derived,
                json_type(m.payload,'$.handed_off') IS NOT NULL AS carries,
                CAST(json_extract(m.payload,'$.follow_up') AS TEXT) AS parent,
                CASE WHEN json_type(m.payload,'$.cut') IS NOT NULL
                     THEN COALESCE(CAST(json_extract(m.payload,'$.cut') AS TEXT),'null') END AS cut,
                {} AS claimed
         FROM tasks t
         LEFT JOIN bot_messages m ON m.task_id=t.id
         LEFT JOIN events e ON e.task_id=t.id AND e.kind='running'
           AND json_extract(e.data,'$.ephemeral_cli')=1
         WHERE t.bot_id=?1 AND t.id<>?2 AND t.status NOT IN ('queued','running')
         AND (t.status<>'usage' OR e.id IS NOT NULL)
         AND COALESCE(m.origin,'')<>'notice' AND NOT {}
         AND {}={} ORDER BY t.created_at DESC,t.rowid DESC",
        deleted("t.id"),
        derived("t", "m"),
        claimed("t.id"),
        withdrawn("t", "m"),
        super::threads::of("t.id"),
        super::threads::of("?2"),
    ))?;
    let mut turns = q.query_map(params![bot_id, task], Turn::read)?;
    let resumed = 'resume: {
        // The newest turn holding a session. Above it, a deleted turn, or one whose handoff
        // carried a turn deleted since, starts over; on Claude Code the session is cut before
        // deleted turns instead, and before turns a backup answered.
        let mut head = None;
        // The turns above it, which a cut leaves out; follow-ups go with the turn they joined.
        let mut passed = Vec::new();
        let mut late = Vec::new();
        let mut must_cut = false;
        // Limit the search for an ID, never the deletion check for a session we found.
        let mut search_left = 200;
        while search_left > 0 {
            let Some(turn) = turns.next().transpose()? else {
                break;
            };
            let gone = turn.gone(c)?;
            // An earlier answer is shown again in its place. Whether the session found below ever
            // held this one is checked with it.
            if turn.deleted && super::answers::earlier_shown(c, &turn.id)? {
                passed.push(turn);
                continue;
            }
            if !cut_ok && (gone || turn.lost(c)?) {
                break 'resume None;
            }
            // A follow-up lives in its parent's native history. Respect deletion
            // above, but do not look for a separate session or count it as a run.
            if turn.follow_up {
                if cut_ok {
                    late.push(turn);
                }
                continue;
            }
            search_left -= 1;
            if gone {
                must_cut = true;
                passed.push(turn);
                continue;
            }
            let id = turn.id.as_str();
            if turn.compacted || turn.ephemeral {
                break 'resume None;
            }
            if turn.claimed.is_none()
                && !turn.interrupted
                && native_session(c, id)?.is_none()
                && !(turn.native && turn.needs_checkpoint)
            {
                // A task stopped before it was ever claimed never ran on any engine or vendor,
                // so it has no `running` event and never entered the native session.
                passed.push(turn);
                continue;
            }
            // Always verify the previous turn's effective vendor (from its latest running/fallback
            // event) matches the current turn's vendor, for both personal and company bots. This
            // prevents Turn N+1 from passing Vendor B's native session ID to Vendor A (or a
            // personal CLI) after a same-engine failover hop.
            let off = !task_context::compatible(c, id, bot)?
                || c.query_row(
                    "SELECT json_extract(data,'$.vendor') FROM events
                     WHERE task_id=?1 AND kind IN ('running','fallback') ORDER BY id DESC LIMIT 1",
                    [id],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()?
                .flatten()
                .as_deref()
                    != vendor;
            if off && cut_ok && took_over(c, id, bot, vendor)? {
                must_cut = true;
                passed.push(turn);
                continue;
            }
            if off || (turn.interrupted && crate::last_batch_saved(c, id)? != Some(true)) {
                break 'resume None;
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
                    break 'resume None;
                }
            }
            if let Some((session, api)) = native_session(c, id)? {
                if worn(c, id, task)? {
                    break 'resume None;
                }
                head = Some((turn, session, api));
                break;
            }
            if turn.interrupted || (turn.native && turn.needs_checkpoint) {
                // Never resume an earlier checkpoint across a missing turn.
                break 'resume None;
            }
            passed.push(turn);
        }
        let Some((head, session, api)) = head else {
            break 'resume None;
        };
        // One that joined a kept turn is checked with it below.
        for turn in late {
            if passed.iter().any(|p| turn.parent.as_ref() == Some(&p.id)) {
                passed.push(turn);
            }
        }
        // Cut after the head's last reply, where every turn left out ran after it and every turn
        // kept ran before it: a turn run out of order could be on the wrong side of the cut.
        let fork = if must_cut {
            let Some(claim) = head.claimed.filter(|_| !api) else {
                break 'resume None;
            };
            let Some(at) = cut_point(c, &head.id, &session)? else {
                break 'resume None;
            };
            let left_out = json!(passed.iter().map(|p| &p.id).collect::<Vec<_>>()).to_string();
            if passed
                .iter()
                .any(|p| p.claimed.is_some_and(|ran| ran < claim))
                || c.prepare_cached(&format!(
                    "SELECT EXISTS(SELECT 1 FROM tasks t WHERE t.bot_id=?1 AND t.id<>?2
                         AND t.id NOT IN (SELECT value FROM json_each(?3)) AND {}={} AND {}>?4)",
                    super::threads::of("t.id"),
                    super::threads::of("?2"),
                    claimed("t.id"),
                ))?
                .query_row(params![bot_id, task, left_out, claim], |r| {
                    r.get::<_, bool>(0)
                })?
            {
                break 'resume None;
            }
            Some(at)
        } else {
            None
        };
        if fork.is_none()
            && !c.query_row("SELECT EXISTS(SELECT 1 FROM forgotten_turns)", [], |r| {
                r.get::<_, bool>(0)
            })?
        {
            break 'resume Some((session, api, None, passed));
        }
        // The session holds every turn that ran since the turn that started it, found by its
        // session ID. A turn that never got it (stopped in the queue, failed before its engine
        // started, answered by a backup) or holds another one never ends the search. A fork holds
        // its source session up to its cut, without the turns it left out.
        let mut skip: HashSet<String> = HashSet::new();
        if fork.is_some() {
            skip.extend(passed.iter().map(|p| p.id.clone()));
        }
        let mut target = session.clone();
        let mut lineage = vec![session.clone()];
        let mut since = 0;
        for turn in std::iter::once(Ok(head)).chain(turns.by_ref()) {
            let turn = turn?;
            if skip.contains(&turn.id)
                || turn.follow_up
                || turn.native && turn.cut.is_none()
                || native_session(c, &turn.id)?.is_none_or(|(id, _)| id != target)
            {
                continue;
            }
            if turn.lost(c)? {
                break 'resume None;
            }
            let Some(cut) = &turn.cut else {
                since = turn.claimed.unwrap_or(0);
                break;
            };
            // Only the fork it asked for: a CLI that ignored the cut resumed another session.
            let cut: Value = serde_json::from_str(cut).unwrap_or_default();
            let left_out = cut["left_out"].as_array().and_then(|ids| {
                ids.iter()
                    .map(|id| id.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
            });
            let (Some(from), Some(left_out)) = (cut["from"].as_str(), left_out) else {
                break 'resume None;
            };
            if cut["id"] != target.as_str() {
                break 'resume None;
            }
            target = from.to_owned();
            lineage.push(target.clone());
            skip.extend(left_out);
        }
        // In the order turns ran, not the order they were sent: a held turn or a report can run
        // in a session started after it was sent. With no start found, every turn counts. A
        // message's note goes in with it, whether or not the turn it names ran in the session.
        // Known limit: as in `derived_gone`, the candidates read every payload of the Bot once
        // anything is deleted; index `$.halted` if plans slow down.
        let mut ran_since = c.prepare_cached(&format!(
            "SELECT t.id,{} AS deleted,{} AS derived,{} AS note_gone
             FROM tasks t LEFT JOIN bot_messages m ON m.task_id=t.id
             WHERE t.id IN (SELECT task_id FROM forgotten_turns WHERE bot_id=?1
                 UNION ALL SELECT task_id FROM bot_messages WHERE bot_id=?1
                     AND (origin IN ('compact','handoff') OR json_type(payload,'$.halted') IS NOT NULL))
             AND t.id<>?2 AND NOT {} AND {}={} AND {}>=?3
             AND t.id NOT IN (SELECT value FROM json_each(?4))
             AND NOT (m.continuation_reason IS 'follow_up'
                 AND json_extract(m.payload,'$.follow_up') IN (SELECT value FROM json_each(?4)))",
            deleted("t.id"),
            derived("t", "m"),
            note_gone("m"),
            withdrawn("t", "m"),
            super::threads::of("t.id"),
            super::threads::of("?2"),
            ran("t", "m"),
        ))?;
        let skipped = json!(skip.iter().collect::<Vec<_>>()).to_string();
        let mut rows = ran_since.query(params![bot_id, task, since, skipped])?;
        while let Some(row) = rows.next()? {
            let id = row.get_ref(0)?.as_str()?;
            // Swapped for an earlier answer: it ran in a session of its own, unless the CLI
            // ignored the cut it was given.
            let elsewhere = || -> rusqlite::Result<bool> {
                Ok(super::answers::earlier_shown(c, id)?
                    && native_session(c, id)?.is_some_and(|(id, _)| !lineage.contains(&id)))
            };
            if row.get::<_, bool>("deleted")? && !elsewhere()?
                || row.get::<_, bool>("note_gone")?
                || row.get::<_, bool>("derived")? && derived_gone(c, id)?
            {
                break 'resume None;
            }
        }
        Some((session, api, fork, passed))
    };
    drop(turns);
    let Some((session, api_session, fork, passed)) = resumed else {
        return plan_without_cli_session(c, bot_id, task);
    };
    let Some(at) = fork else {
        let plan = RunPlan {
            resume_id: Some(session),
            api_session,
            ..Default::default()
        };
        record_plan(c, task, &plan, &[], None)?;
        return Ok(plan);
    };
    // Turns a backup answered go in as background, as in a handoff; deleted ones do not.
    let left_out: Vec<String> = passed.into_iter().map(|p| p.id).collect();
    let (handoff, carried) =
        handed_off(c, bot_id, task, Some(&left_out.iter().cloned().collect()))?;
    let id = uuid::Uuid::new_v4().to_string();
    let cut = json!({"from": session, "at": at, "id": id, "left_out": left_out});
    let plan = RunPlan {
        resume_id: Some(session),
        api_session: false,
        handoff,
        fork: Some((at, id)),
    };
    record_plan(c, task, &plan, &carried, Some(&cut))?;
    Ok(plan)
}

/// Continue from the Bot's own history without accessing an engine's native sessions.
pub fn plan_without_cli_session(
    c: &Connection,
    bot: &str,
    task: &str,
) -> rusqlite::Result<RunPlan> {
    let (handoff, carried) = handed_off(c, bot, task, None)?;
    let plan = RunPlan {
        handoff,
        ..Default::default()
    };
    record_plan(c, task, &plan, &carried, None)?;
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

/// `cut` goes with a fork's plan only: any later plan of the turn, a takeover or a handoff after
/// the CLI refused the fork, takes it away.
fn record_plan(
    c: &Connection,
    task: &str,
    plan: &RunPlan,
    carried: &[String],
    cut: Option<&Value>,
) -> rusqlite::Result<()> {
    let (continuation, reason) = match (&plan.resume_id, &plan.handoff) {
        (Some(_), _) if plan.fork.is_some() => {
            ("native", "接着上一次的会话，从删掉或换引擎之前的那一轮接上")
        }
        (Some(_), _) => ("native", "接着上一次的会话"),
        (None, Some(_)) => ("handoff", "换了新会话，带上了最近的对话"),
        (None, None) => ("fresh", "新会话"),
    };
    let patch = json!({"handed_off": (!carried.is_empty()).then_some(carried), "cut": cut});
    c.execute(
        "UPDATE bot_messages SET continuation=?2,continuation_reason=?3,
         payload=json_patch(json_remove(payload,'$.cut'),?4) WHERE task_id=?1",
        params![task, continuation, reason, patch.to_string()],
    )?;
    // How far deletions had got when a compaction was planned (`derived_gone`). The first plan's
    // mark stands: a later handoff in the same turn carries no more than it could.
    c.execute(
        "UPDATE bot_messages SET payload=json_set(payload,'$.mark',COALESCE(
             json_extract(payload,'$.mark'),(SELECT COALESCE(MAX(rowid),0) FROM forgotten_turns)))
         WHERE task_id=?1 AND origin='compact'",
        [task],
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
/// Ends the processes of turns stopped in a transaction that has since been committed
/// (`messages::steer_as`).
fn signal_stopped(a: &App) -> rusqlite::Result<()> {
    let registered: Vec<String> = a.stops.lock().unwrap().keys().cloned().collect();
    if registered.is_empty() {
        return Ok(());
    }
    let c = a.db();
    let mut stopped = c.prepare_cached(
        "SELECT id FROM tasks WHERE id IN (SELECT value FROM json_each(?1)) AND status='stopped'",
    )?;
    let mut rows = stopped.query([json!(registered).to_string()])?;
    while let Some(row) = rows.next()? {
        crate::signal_stop(a, row.get_ref(0)?.as_str()?);
    }
    Ok(())
}
/// Starts queued chats until every available conversation has a worker.
pub fn drain(a: &App, bot_id: &str) {
    if let Err(e) = signal_stopped(a) {
        eprintln!("could not signal stopped turns: {e}");
    }
    // Whatever just ended may be the last thing a held report waited for.
    fleet::release(a);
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
    bot_config::resume_purges(a)?;
    rooms::recover(a)?;
    fleet::release(a);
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
fn a_handoff_names_what_antigravitys_wrapped_tools_worked_on() {
    let c = Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','antigravity','');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','','completed','t');",
    )
    .unwrap();
    for (name, input) in [
        (
            "call_mcp_tool",
            json!({"ServerName":"genmubot","ToolName":"connector_get",
                "Arguments":"{\"connector\":\"github\",\"path\":\"/user/repos?page=2\"}"}),
        ),
        ("list_dir", json!({"DirectoryPath":"/work/src"})),
        ("search_web", json!({"Query":"tokio watch"})),
    ] {
        let block = json!([{"type":"tool_use","name":name,"input":input}]);
        event(
            &c,
            "t",
            "output",
            json!({"type":"assistant","message":{"content":block}}),
        )
        .unwrap();
    }
    let summary = turn_tool_summary(&c, "t").unwrap();
    for shown in [
        "connector_get(github /user/repos)",
        "list_dir(/work/src)",
        "search_web(tokio watch)",
    ] {
        assert!(summary.contains(shown), "{summary}");
    }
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

#[test]
fn a_reply_with_only_hidden_blocks_has_no_output_text() {
    let hidden = "```genmubot-cat-actions\n[]\n```";
    let line = |content| json!({"type": "assistant", "message": {"content": content}}).to_string();
    assert!(extract_output_text(&line(json!(hidden))).is_none());
    assert!(matches!(
        extract_output_text(&line(json!("hello"))),
        Some(OutputText::Spoken(text)) if text == "hello"
    ));
}
