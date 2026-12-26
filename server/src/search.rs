//! Finding words across past chats, Space files, Bot memory/persona/skills, and widgets.
use crate::attachments::workspace_files as workspace_fs;
use crate::{bot_config, runner, space, ApiError, ApiResult, App, StatusCode};
use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    Json,
};
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path as FsPath, PathBuf};

/// How many hits, and how much of each: characters before the word, then in all.
struct Window {
    hits: usize,
    before: usize,
    shown: usize,
}
/// The owner's search box lists one line per hit.
const LISTED: Window = Window {
    hits: 30,
    before: 24,
    shown: 120,
};
/// A bot recalling a past chat reads the passage, not a line of it.
const RECALLED: Window = Window {
    hits: 8,
    before: 120,
    shown: 600,
};

/// Finding inside one conversation steps through matches up to a bounded cap.
const FOUND: Window = Window {
    hits: 1000,
    before: 0,
    shown: 0,
};

const INDEX_TOKEN_CAP: usize = 64_000;
// Keep very long entries in the candidate set and verify their full visible text in collect_hits.
const UNINDEXED_TAIL: &str = "genmubotindexlimit";
const ASCII_WORD_CAP: usize = 256;
const QUERY_TOKEN_CAP: usize = 32;
const SYNC_BATCH_SIZE: usize = 500;

const SPACE_HITS: usize = 15;
const SPACE_DEPTH: usize = 32;
const SPACE_LOOKS: usize = 5000;
const SPACE_TEXT_LIMIT: u64 = 256 * 1024;
const MEMORY_HITS: usize = 15;
const WIDGET_HITS: usize = 10;

#[derive(Deserialize)]
pub struct Search {
    q: String,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    bot_id: Option<String>,
    /// Set by [`in_chat`] only.
    #[serde(skip)]
    thread: Option<String>,
}

#[derive(Deserialize)]
pub struct InChat {
    q: String,
    /// The conversation as its reader names it; none is the Bot's first.
    #[serde(default)]
    thread: String,
}

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    // We already split and lowercase words. Keep non-ASCII bytes intact so
    // SQLite does not drop combining vowels from the bigrams.
    c.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS chat_search_fts USING fts5(tokens, tokenize='ascii');
         CREATE TABLE IF NOT EXISTS chat_search_state(
             id INTEGER PRIMARY KEY CHECK(id=1),
             last_entry_id INTEGER NOT NULL DEFAULT 0,
             last_message_rowid INTEGER NOT NULL DEFAULT 0
         );
         INSERT OR IGNORE INTO chat_search_state(id, last_entry_id, last_message_rowid) VALUES(1, 0, 0);",
    )
}

/// Share word boundaries between the FTS index and MATCH. An index also needs the last
/// character of each bigram run so a one-character prefix search can find the tail.
fn tokens(text: &str, index_tail: bool, mut emit: impl FnMut(&str, bool) -> bool) {
    let mut chars = text.chars().peekable();
    let mut token = String::new();
    while let Some(&ch) = chars.peek() {
        token.clear();
        if ch.is_ascii_alphanumeric() {
            while let Some(c) = chars.next_if(char::is_ascii_alphanumeric) {
                if token.len() < ASCII_WORD_CAP {
                    token.push(c.to_ascii_lowercase());
                }
            }
            if !emit(&token, true) {
                break;
            }
        } else if ch.is_alphanumeric() {
            let mut previous = None;
            while let Some(c) = chars.next_if(|c| !c.is_ascii() && c.is_alphanumeric()) {
                for current in c.to_lowercase() {
                    if let Some(first) = previous {
                        token.clear();
                        token.push(first);
                        token.push(current);
                        if !emit(&token, false) {
                            return;
                        }
                    }
                    previous = Some(current);
                }
            }
            if let Some(last) = previous.filter(|_| index_tail || token.is_empty()) {
                if !emit(last.encode_utf8(&mut [0; 4]), true) {
                    return;
                }
            }
        } else {
            chars.next();
        }
    }
}

/// Lowercase ASCII words and overlapping non-ASCII bigrams, skipping adjacent duplicates.
pub fn tokenize_for_index(text: &str) -> String {
    let mut out = String::new();
    let mut prev = String::new();
    let mut length = 0;
    tokens(text, true, |token, _| {
        if token == prev {
            return true;
        }
        length += token.chars().count() + usize::from(!out.is_empty());
        if length > INDEX_TOKEN_CAP {
            out.clear();
            out.push_str(UNINDEXED_TAIL);
            return false;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(token);
        prev.clear();
        prev.push_str(token);
        true
    });
    out
}

/// Use exact LIKE for punctuation or emoji-only searches.
fn fts_query(q: &str) -> Option<String> {
    let mut terms = Vec::new();
    let mut seen = HashSet::new();
    tokens(q, false, |token, prefix| {
        if seen.insert((token.to_owned(), prefix)) {
            let suffix = if prefix { "*" } else { "" };
            terms.push(format!("\"{token}\"{suffix}"));
        }
        terms.len() < QUERY_TOKEN_CAP
    });
    (!terms.is_empty()).then(|| terms.join(" "))
}

fn entry_spoken_text(
    kind: &str,
    user_content: Option<String>,
    event_kind: Option<&str>,
    event_data: Option<&str>,
    origin: Option<&str>,
) -> Option<String> {
    if kind == "user_message" {
        user_content
    } else if event_kind == Some("output") {
        searchable_output(&serde_json::from_str(event_data?).ok()?, origin)
    } else {
        None
    }
}

fn upsert_fts(c: &Connection, entry_id: i64, text: Option<&str>) -> rusqlite::Result<()> {
    if let Some(tokens) = text
        .map(tokenize_for_index)
        .filter(|tokens| !tokens.is_empty())
    {
        c.prepare_cached("INSERT OR REPLACE INTO chat_search_fts(rowid,tokens) VALUES(?1,?2)")?
            .execute(rusqlite::params![entry_id, tokens])?;
    } else {
        c.prepare_cached("DELETE FROM chat_search_fts WHERE rowid=?1")?
            .execute([entry_id])?;
    }
    Ok(())
}

// A single write and a backfill must index exactly the same visible text.
const INDEX_ROWS: &str = "SELECT ce.id, ce.kind, CASE WHEN ce.kind='user_message' THEN
         COALESCE(json_extract(bm.payload,'$.display_content'), ce.content) END,
         e.kind, e.data, bm.origin, CASE WHEN ce.kind='user_message' THEN bm.rowid END,
         (ce.kind='user_message' AND json_extract(bm.payload,'$.hidden') IS NOT NULL)
             OR COALESCE(tt.thread_id,'') LIKE 'bg:%'
     FROM bot_chat_entries ce
     LEFT JOIN bot_messages bm ON bm.task_id=ce.task_id
     LEFT JOIN thread_tasks tt ON tt.task_id=ce.task_id
     LEFT JOIN events e ON e.id=ce.event_id
     WHERE ce.id BETWEEN ?1 AND ?2 ORDER BY ce.id LIMIT ?3";

fn indexed_text(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<String>> {
    if row.get::<_, bool>(7)? {
        return Ok(None);
    }
    Ok(entry_spoken_text(
        row.get_ref(1)?.as_str()?,
        row.get(2)?,
        row.get_ref(3)?.as_str_or_null()?,
        row.get_ref(4)?.as_str_or_null()?,
        row.get_ref(5)?.as_str_or_null()?,
    ))
}

/// Index (or re-index) one `bot_chat_entries` row into `chat_search_fts`.
pub fn index_entry(c: &Connection, entry_id: i64) -> rusqlite::Result<()> {
    let (text, msg_rowid): (_, Option<i64>) = c
        .prepare_cached(INDEX_ROWS)?
        .query_row([entry_id, entry_id, 1], |r| {
            Ok((indexed_text(r)?, r.get(6)?))
        })
        .optional()?
        .unwrap_or_default();
    upsert_fts(c, entry_id, text.as_deref())?;
    // Advance high-water marks only when there are no unindexed earlier rows.
    advance_entry_watermark(c, entry_id, entry_id)?;
    if let Some(msg_rowid) = msg_rowid {
        c.prepare_cached(
            "UPDATE chat_search_state
             SET last_message_rowid=?1
             WHERE id=1
               AND last_message_rowid<?1
               AND NOT EXISTS (
                   SELECT 1 FROM bot_messages
                   WHERE rowid>last_message_rowid AND rowid<?1
               )",
        )?
        .execute([msg_rowid])?;
    }
    Ok(())
}

/// Advance `chat_search_state.last_entry_id` past a contiguous range of already-handled entries
/// `[first_entry_id, last_entry_id]` (e.g. skipped `stream_event` deltas that never enter FTS5)
/// as long as no earlier unindexed rows precede `first_entry_id`.
pub fn advance_entry_watermark(
    c: &Connection,
    first_entry_id: i64,
    last_entry_id: i64,
) -> rusqlite::Result<()> {
    c.prepare_cached(
        "UPDATE chat_search_state
         SET last_entry_id=?2
         WHERE id=1
           AND last_entry_id<?2
           AND NOT EXISTS (
               SELECT 1 FROM bot_chat_entries
               WHERE id>last_entry_id AND id<?1
           )",
    )?
    .execute(rusqlite::params![first_entry_id, last_entry_id])?;
    Ok(())
}

/// Remove a task's chat entries from `chat_search_fts`. Call before deleting from `bot_chat_entries`.
pub fn delete_task(c: &Connection, task_id: &str) -> rusqlite::Result<()> {
    c.prepare_cached(
        "DELETE FROM chat_search_fts WHERE rowid IN (SELECT id FROM bot_chat_entries WHERE task_id=?1)",
    )?
    .execute([task_id])?;
    Ok(())
}

fn index_range(c: &Connection) -> rusqlite::Result<(i64, i64, i64, i64)> {
    c.prepare_cached(
        "SELECT last_entry_id, last_message_rowid,
                COALESCE((SELECT MAX(id) FROM bot_chat_entries), 0),
                COALESCE((SELECT MAX(rowid) FROM bot_messages), 0)
         FROM chat_search_state WHERE id=1",
    )?
    .query_row([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
}

/// Process at most `limit` unindexed `bot_chat_entries` / `bot_messages` rows in one short
/// transaction. Returns `true` when `chat_search_fts` is fully caught up.
pub fn sync_index_step(c: &Connection, limit: usize) -> rusqlite::Result<bool> {
    if limit == 0 {
        return Ok(false);
    }
    let (last_entry_id, last_message_rowid, max_entry_id, max_message_rowid) = index_range(c)?;
    if max_entry_id <= last_entry_id && max_message_rowid <= last_message_rowid {
        return Ok(true);
    }
    let tx = c.unchecked_transaction()?;
    let mut new_entry_id = last_entry_id;
    let mut new_message_rowid = last_message_rowid;
    let mut used = 0usize;

    if max_entry_id > last_entry_id {
        let mut stmt = tx.prepare_cached(INDEX_ROWS)?;
        let mut rows = stmt.query([last_entry_id + 1, max_entry_id, limit as i64])?;
        let mut cursor = last_entry_id;
        while let Some(r) = rows.next()? {
            cursor = r.get(0)?;
            upsert_fts(&tx, cursor, indexed_text(r)?.as_deref())?;
            used += 1;
        }
        new_entry_id = if used < limit {
            max_entry_id.max(last_entry_id)
        } else {
            cursor.max(last_entry_id)
        };
    }

    if new_entry_id >= max_entry_id && max_message_rowid > last_message_rowid && used < limit {
        let rem = limit - used;
        let mut stmt = tx.prepare(
            "SELECT bm.rowid,
                    bm.task_id,
                    ce.id,
                    COALESCE(json_extract(bm.payload,'$.display_content'), ce.content),
                    json_extract(bm.payload,'$.display_content') IS NOT NULL,
                    json_extract(bm.payload,'$.hidden') IS NOT NULL,
                    COALESCE((SELECT tt.thread_id FROM thread_tasks tt WHERE tt.task_id=bm.task_id),'') LIKE 'bg:%'
             FROM bot_messages bm
             LEFT JOIN bot_chat_entries ce ON ce.task_id=bm.task_id AND ce.kind='user_message'
             WHERE bm.rowid>?1
             ORDER BY bm.rowid ASC
             LIMIT ?2",
        )?;
        let mut rows = stmt.query(rusqlite::params![last_message_rowid, rem as i64])?;
        let mut msg_seen = 0usize;
        let mut msg_cursor = last_message_rowid;
        while let Some(r) = rows.next()? {
            let rowid: i64 = r.get(0)?;
            let task_id: String = r.get(1)?;
            let entry_id: Option<i64> = r.get(2)?;
            let content: Option<String> = r.get(3)?;
            let has_display: bool = r.get(4)?;
            let hidden: bool = r.get(5)?;
            let background: bool = r.get(6)?;
            if background {
                tx.prepare_cached(
                    "DELETE FROM chat_search_fts WHERE rowid IN (
                         SELECT id FROM bot_chat_entries WHERE task_id=?1 AND id<=?2
                     )",
                )?
                .execute(rusqlite::params![task_id, last_entry_id])?;
            } else if let Some(id) =
                entry_id.filter(|&id| id <= last_entry_id && (has_display || hidden))
            {
                // Only the owner's side of a hidden turn is hidden; the chat shows the reply.
                upsert_fts(&tx, id, content.as_deref().filter(|_| !hidden))?;
            }
            msg_cursor = rowid;
            msg_seen += 1;
        }
        new_message_rowid = if msg_seen < rem {
            max_message_rowid.max(last_message_rowid)
        } else {
            msg_cursor.max(last_message_rowid)
        };
    }

    tx.execute(
        "UPDATE chat_search_state SET last_entry_id=?1, last_message_rowid=?2 WHERE id=1",
        rusqlite::params![new_entry_id, new_message_rowid],
    )?;
    tx.commit()?;
    Ok(new_entry_id >= max_entry_id && new_message_rowid >= max_message_rowid)
}

fn is_index_caught_up(c: &Connection) -> rusqlite::Result<bool> {
    let (last_entry_id, last_message_rowid, max_entry_id, max_message_rowid) = index_range(c)?;
    Ok(max_entry_id <= last_entry_id && max_message_rowid <= last_message_rowid)
}

// A matching phrase must contain this run even when its other words are ASCII
// infixes or depend on contextual case conversion. Verify the full phrase below.
fn bigram_literal(q: &str) -> Option<&str> {
    q.split(|c: char| c.is_ascii() || !c.is_alphanumeric() || c.is_lowercase() || c.is_uppercase())
        .filter(|part| !part.is_empty())
        .max_by_key(|part| part.len())
}

/// Resume a rebuild on the startup worker. Commit the cursor with each batch,
/// then let a foreground turn use the writer. No search is needed to make progress.
pub(super) fn backfill(a: &App) -> rusqlite::Result<()> {
    while !a.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
        if sync_index_step(&a.db(), SYNC_BATCH_SIZE)? {
            break;
        }
        std::thread::yield_now();
    }
    Ok(())
}

fn index_ready(a: &App, q: &str) -> rusqlite::Result<bool> {
    if bigram_literal(q).is_none() {
        return Ok(false);
    }
    if is_index_caught_up(&a.read_db())? {
        return Ok(true);
    }
    // Late display overrides may arrive after startup. Fix at most one batch
    // on demand and scan committed text if a reply already owns the writer.
    match a.db.try_lock() {
        Ok(c) => sync_index_step(&c, SYNC_BATCH_SIZE),
        Err(_) => Ok(false),
    }
}

fn pattern(text: &str) -> String {
    let mut text = text
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
        .replace('k', "_");
    // Dotted capital I expands to i and a combining dot. Only a trailing i
    // can match its first half at the end of the literal.
    if text.ends_with('i') {
        text.pop();
        text.push('_');
    }
    format!("%{text}%")
}

/// What the chat shows for an event, or None for tool calls and the like.
pub fn spoken(data: &str) -> Option<String> {
    spoken_event(&serde_json::from_str(data).ok()?)
}

fn spoken_event(v: &Value) -> Option<String> {
    if v["type"] == "result" {
        return None;
    }
    runner::final_reply("codex", v)
        .or_else(|| (v["type"] == "assistant").then(|| bot_config::display_text(v))?)
        .map(readable_reply)
}

/// Fork seeds and compaction fallbacks have no separate assistant event.
/// Other results repeat the last message or describe a failure.
fn searchable_output(v: &Value, origin: Option<&str>) -> Option<String> {
    if v["type"] != "result" {
        return spoken_event(v);
    }
    if (origin != Some("handoff") && v["compact_fallback"] != true)
        || crate::bot_workbench::output_failed(v)
    {
        return None;
    }
    runner::final_reply("claude", v).map(readable_reply)
}

pub(crate) fn readable_reply(text: String) -> String {
    let stripped = bot_config::strip_cat_actions(&text);
    match genmubot_widget::reply::readable(&stripped) {
        std::borrow::Cow::Borrowed(_) => match stripped {
            std::borrow::Cow::Borrowed(_) => text,
            std::borrow::Cow::Owned(owned) => owned,
        },
        std::borrow::Cow::Owned(plain) => plain,
    }
}

/// Return a byte offset in the original string. Lowercasing can change both
/// byte and character counts (e.g. İ becomes i plus a combining dot).
fn match_start(text: &str, lower: &str) -> Option<usize> {
    if !lower.chars().any(|c| c.is_lowercase() || c == '\u{307}') {
        return text.find(lower);
    }
    // ASCII substrings can be checked in place unless a non-ASCII spelling
    // can fold into the query (the Kelvin sign or dotted capital I).
    if lower.is_ascii()
        && !(lower.contains('k') && text.contains('K') || lower.contains('i') && text.contains('İ'))
    {
        let first = lower.as_bytes()[0] as char;
        return text
            .match_indices([first, first.to_ascii_uppercase()])
            .map(|(i, _)| i)
            .find(|&i| {
                text.as_bytes()[i..]
                    .get(..lower.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(lower.as_bytes()))
            });
    }
    let mut at = text.to_lowercase().find(lower)?;
    for (i, ch) in text.char_indices() {
        let size = ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        if at < size {
            return Some(i);
        }
        at -= size;
    }
    Some(text.len())
}

fn excerpt(text: &str, at: usize, window: &Window, single_line: bool) -> String {
    let before = &text[..at];
    let left = if single_line {
        before.rsplit('\n').next().unwrap()
    } else {
        before
    };
    let start = left
        .char_indices()
        .rev()
        .nth(window.before)
        .map_or(0, |(i, ch)| i + ch.len_utf8());
    let rest = &text[at - left.len() + start..];
    let rest = if single_line {
        rest.split('\n').next().unwrap().trim_end()
    } else {
        rest
    };
    let end = rest
        .char_indices()
        .nth(window.shown)
        .map_or(rest.len(), |(i, _)| i);
    let mut line = bot_config::plain(&rest[..end]);
    if start > 0 {
        line.insert(0, '…');
    }
    if single_line && end < rest.len() {
        line.push('…');
    }
    line
}

fn snippet(text: &str, lower: &str, window: &Window) -> Option<String> {
    let at = match_start(text, lower)?;
    Some(excerpt(text, at, window, false))
}

fn document_snippet(text: &str, lower: &str) -> Option<String> {
    let at = match_start(text, lower)?;
    Some(excerpt(text, at, &LISTED, !lower.contains('\n')))
}

fn first_line_preview(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| {
            let shown: String = line.chars().take(LISTED.shown).collect();
            bot_config::plain(&shown)
        })
        .unwrap_or_default()
}

#[cfg(test)]
fn find(c: &Connection, q: &str) -> rusqlite::Result<Vec<Value>> {
    let fts_ready = sync_index_step(c, SYNC_BATCH_SIZE)?;
    scan_with_sync(c, q, &Scope::default(), &LISTED, fts_ready)
}

/// Which chats a search reads: one Bot's only, without one run, and without the special Bots'.
#[derive(Default)]
struct Scope<'a> {
    bot: Option<&'a str>,
    task: Option<&'a str>,
    thread: Option<&'a str>,
    viewer: Option<(&'a App, &'a HeaderMap)>,
    /// Only the conversation the reader sees under this name.
    shown: Option<&'a str>,
}

/// The `chat_search` tool: what the owner said before with any of their Bots, in any tab or
/// session, so a new chat finds what another Bot did. A special Bot reads only its own, and no
/// other Bot reads a special Bot's. The run that asks is left out, or its own question would be
/// the first hit. It locks for itself, so the caller must not hold the database: a scan of a long
/// history must not keep every other run from writing.
pub fn recall(a: &crate::App, bot: &str, task: &str, q: &str) -> Result<Value, String> {
    let q = q.trim();
    if q.is_empty() || q.len() > 200 {
        return Err("Give one word or short phrase to search for".into());
    }
    let failed = |_| "Could not search chats".to_string();
    let fts_ready = index_ready(a, q).map_err(failed)?;
    let c = &a.read_db();
    // The team Bots' workbench holds Bots shared with different scopes and members' private chats.
    let shared = a.hooks.policy().shared(a);
    let alone = shared || crate::special::is(c, bot).map_err(failed)?;
    let thread = shared
        .then(|| crate::bot_workbench::thread_of(c, task).map_err(failed))
        .transpose()?;
    let scope = Scope {
        bot: alone.then_some(bot),
        task: Some(task),
        thread: thread.as_deref(),
        ..Scope::default()
    };
    let hits = scan_with_sync(c, q, &scope, &RECALLED, fts_ready).map_err(failed)?;
    let hits: Vec<Value> = hits
        .iter()
        .map(|hit| {
            let mut hit = json!({"from":hit["from"],"at":hit["created_at"],"text":hit["text"],"bot":hit["bot"]});
            if alone {
                hit.as_object_mut().unwrap().remove("bot");
            }
            hit
        })
        .collect();
    Ok(json!({"hits":hits}))
}

fn collect_hits(
    mut rows: rusqlite::Rows<'_>,
    lower: &str,
    window: &Window,
    scope: &Scope,
) -> rusqlite::Result<Vec<Value>> {
    let mut hits = Vec::new();
    let mut main_cache = HashMap::new();
    let mut replies = HashSet::new();
    let shared_viewer = scope.viewer.filter(|(a, _)| a.hooks.policy().shared(a));
    while let Some(r) = rows.next()? {
        let entry_id: i64 = r.get(0)?;
        let bot: String = r.get(1)?;
        let raw_thread: String = r.get(7)?;
        let shown_thread = if let Some((app, headers)) = shared_viewer {
            let policy = app.hooks.policy();
            if !policy.central_can_see_thread(app, headers, &raw_thread)
                || !crate::bot_pulls::thread_visible_for_pulls(app, headers, &bot, &raw_thread)
            {
                continue;
            }
            let main = main_cache.entry(bot.clone()).or_insert_with(|| {
                crate::bot_workbench::bookmarks::effective_main(app, &bot, headers)
                    .unwrap_or_default()
            });
            crate::bot_workbench::bookmarks::display_thread_for_bot(
                app, headers, &bot, main, raw_thread,
            )
        } else {
            raw_thread
        };
        if scope.shown.is_some_and(|shown| shown != shown_thread) {
            continue;
        }
        let user = r.get_ref(2)?.as_str()? == "user_message";
        let task = r.get_ref(9)?.as_str()?;
        let text = if user {
            r.get_ref(3)?
                .as_str_or_null()?
                .and_then(|text| snippet(text, lower, window))
        } else if r.get_ref(5)?.as_str_or_null()? == Some("output") {
            let Some(event) = r
                .get_ref(6)?
                .as_str_or_null()?
                .and_then(|data| serde_json::from_str::<Value>(data).ok())
            else {
                continue;
            };
            let origin = r.get_ref(10)?.as_str_or_null()?;
            let text =
                searchable_output(&event, origin).and_then(|text| snippet(&text, lower, window));
            // Rows are newest first. Repeated snapshots of a growing reply occupy one slot.
            if let Some(id) = event["message"]["id"].as_str().filter(|_| text.is_some()) {
                if !replies.insert((task.to_owned(), id.to_owned())) {
                    continue;
                }
            }
            text
        } else {
            None
        };
        let Some(text) = text else { continue };
        let mut hit = json!({
            "entry_id": entry_id,
            "bot_id": bot,
            "bot": r.get::<_, String>(8)?,
            "from": if user { "user" } else { "bot" },
            "text": text,
            "created_at": r.get::<_, String>(4)?,
            "thread": shown_thread,
        });
        if scope.shown.is_some() {
            hit["task_id"] = task.into();
        }
        hits.push(hit);
        if hits.len() >= window.hits {
            break;
        }
    }
    Ok(hits)
}

/// CROSS keeps the match outermost. For one Bot SQLite would otherwise run it again for each of
/// its entries.
const MATCHED: &str =
    "chat_search_fts CROSS JOIN bot_chat_entries ce ON ce.id=chat_search_fts.rowid";

fn scan_with_sync(
    c: &Connection,
    q: &str,
    scope: &Scope,
    window: &Window,
    fts_ready: bool,
) -> rusqlite::Result<Vec<Value>> {
    let content = crate::bot_workbench::DISPLAY_ENTRY;
    let thread = "COALESCE(tt.thread_id,'')";
    // Keep scoped reads (including Help's own history) on bot_chat_cursor. In global
    // searches exclude Help once in SQL, before either search path fills its page.
    let excluded;
    let (bot_filter, target) = if let Some(bot) = scope.bot {
        ("AND ce.bot_id=?2", Some(bot))
    } else {
        excluded = crate::cat::id(c)?;
        ("AND ce.bot_id IS NOT ?2", excluded.as_deref())
    };
    // A prefix-only page can crowd out newer substrings. Use one newest-first
    // cursor: bigrams for indexed scripts, literal candidates for ASCII infixes.
    let lower = q.to_lowercase();
    let index = fts_ready
        .then(|| bigram_literal(q))
        .flatten()
        .and_then(fts_query);
    let (source, order, predicate, term) = if let Some(expr) = index {
        (
            MATCHED,
            "chat_search_fts.rowid",
            "chat_search_fts MATCH ?1".to_owned(),
            format!("({expr}) OR {UNINDEXED_TAIL}"),
        )
    } else {
        // Match one part stable across JSON escaping, block joins and SQLite's ASCII
        // case folding. Escaped Unicode and computed cards still need full decoding.
        let literal = lower
            .split(|c: char| {
                c.is_control()
                    || matches!(c, '"' | '\\' | '/')
                    || !c.is_ascii() && (c.is_lowercase() || c == '\u{307}')
            })
            .max_by_key(|s| s.len())
            .unwrap_or_default();
        (
            "bot_chat_entries ce", "ce.id",
            format!("((ce.kind='user_message' AND {content} LIKE ?1 ESCAPE '\\')
                OR (e.kind='output' AND (e.data LIKE ?1 ESCAPE '\\' OR instr(e.data,'genmubot-card')>0 OR instr(e.data,'\\u')>0)))"),
            pattern(literal),
        )
    };
    // A room shows a member's reply in its only tab, even when the task ran in another.
    let mut query = c.prepare_cached(&format!(
        "SELECT ce.id,ce.bot_id,ce.kind,{content},ce.created_at,e.kind,e.data,
                CASE WHEN b.provider=?5 THEN '' ELSE {thread} END,b.name,ce.task_id,bm.origin
         FROM {source}
         LEFT JOIN bot_messages bm ON bm.task_id=ce.task_id
         LEFT JOIN events e ON e.id=ce.event_id
         CROSS JOIN bots b ON b.id=ce.bot_id
         LEFT JOIN thread_tasks tt ON tt.task_id=ce.task_id
         LEFT JOIN bot_metadata m ON m.bot_id=ce.bot_id
         WHERE {predicate} {bot_filter}
           AND m.deleted_at IS NULL
           AND (ce.kind<>'user_message' OR json_extract(bm.payload,'$.hidden') IS NULL)
           AND {thread} NOT LIKE 'bg:%'
           AND (?3 IS NULL OR ce.task_id<>?3)
           AND (?4 IS NULL OR {thread}=?4)
         ORDER BY {order} DESC"
    ))?;
    let rows = query.query(rusqlite::params![
        term,
        target,
        scope.task,
        scope.thread,
        crate::rooms::PROVIDER,
    ])?;
    collect_hits(rows, &lower, window, scope)
}

fn is_searchable_text_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains('.')
        && matches!(
            lower.rsplit('.').next(),
            Some("md" | "markdown" | "txt" | "json" | "csv" | "toml" | "yaml" | "yml")
        )
}

fn is_skill_markdown(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".markdown")
}

fn searchable_space_path<'a>(virtual_path: &'a str, name: &'a str) -> &'a str {
    virtual_path
        .strip_prefix("mine/")
        .or_else(|| virtual_path.strip_prefix("files/"))
        .or_else(|| {
            virtual_path
                .strip_prefix("bots/")
                .and_then(|rest| rest.split_once('/'))
                .and_then(|(_, after_bot)| after_bot.strip_prefix("outputs/"))
        })
        .unwrap_or(name)
}

struct SpaceWalker {
    q_lower: String,
    hits: Vec<Value>,
    looks: usize,
}

impl SpaceWalker {
    fn new(q: &str) -> Self {
        Self {
            q_lower: q.to_lowercase(),
            hits: Vec::new(),
            looks: 0,
        }
    }

    fn full(&self) -> bool {
        self.hits.len() >= SPACE_HITS || self.looks >= SPACE_LOOKS
    }

    fn check_entry(
        &mut self,
        full_path: &FsPath,
        virtual_path: &str,
        name: &str,
        metadata: &std::fs::Metadata,
        scope: &str,
    ) {
        if self.full() {
            return;
        }
        self.looks += 1;
        let is_dir = metadata.is_dir();
        let match_path = searchable_space_path(virtual_path, name);
        let name_or_path_match = match_start(name, &self.q_lower).is_some()
            || (match_path != name && match_start(match_path, &self.q_lower).is_some());
        if is_dir {
            if name_or_path_match {
                self.hits.push(json!({
                    "path": virtual_path,
                    "name": name,
                    "kind": "folder",
                    "scope": scope,
                    "snippet": Value::Null,
                }));
            }
            return;
        }
        if name_or_path_match {
            self.hits.push(json!({
                "path": virtual_path,
                "name": name,
                "kind": "file",
                "scope": scope,
                "snippet": Value::Null,
            }));
            return;
        }
        if metadata.is_file() && metadata.len() <= SPACE_TEXT_LIMIT && is_searchable_text_file(name)
        {
            if let Some(text) = crate::attachments::read_text_no_follow(full_path, SPACE_TEXT_LIMIT)
            {
                if let Some(snip) = document_snippet(&text, &self.q_lower) {
                    self.hits.push(json!({
                        "path": virtual_path,
                        "name": name,
                        "kind": "file",
                        "scope": scope,
                        "snippet": snip,
                    }));
                }
            }
        }
    }

    fn walk(&mut self, dir: &FsPath, prefix: &str, depth: usize, scope: &str, skip_bots: bool) {
        if depth >= SPACE_DEPTH || self.full() {
            return;
        }
        let Ok(pinned) = workspace_fs::PinnedPath::directory(dir) else {
            return;
        };
        let mut entries: Vec<(String, std::fs::Metadata)> = std::fs::read_dir(pinned.as_path())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let metadata = std::fs::symlink_metadata(entry.path()).ok()?;
                (space::segment(&name)
                    && !workspace_fs::is_link(&metadata)
                    && !(skip_bots && depth == 0 && space::root::is_bots(&name)))
                .then_some((name, metadata))
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, metadata) in entries {
            if self.full() {
                return;
            }
            let virtual_path = space::join(prefix, &name);
            let full_path = dir.join(&name);
            self.check_entry(&full_path, &virtual_path, &name, &metadata, scope);
            if metadata.is_dir() {
                self.walk(&full_path, &virtual_path, depth + 1, scope, skip_bots);
            }
        }
    }
}

fn search_space(a: &App, q: &str) -> Vec<Value> {
    let mut walker = SpaceWalker::new(q);
    walker.walk(&a.space.root, "mine", 0, "mine", true);
    if !walker.full() {
        let company = space::company_folders(a);
        if let Ok(files_root) = a.space.files.canonicalize() {
            for name in company {
                if walker.full() {
                    break;
                }
                let dir = files_root.join(&name);
                let Ok(metadata) = std::fs::symlink_metadata(&dir) else {
                    continue;
                };
                if workspace_fs::is_link(&metadata) || !metadata.is_dir() {
                    continue;
                }
                let virtual_path = format!("files/{name}");
                walker.check_entry(&dir, &virtual_path, &name, &metadata, "company");
                walker.walk(&dir, &virtual_path, 1, "company", false);
            }
        }
    }
    walker.hits
}

fn collect_bot_outputs_target(c: &Connection, bot_id: &str) -> rusqlite::Result<Option<PathBuf>> {
    let active: bool = c.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM bots b
             LEFT JOIN bot_metadata m ON m.bot_id=b.id
             WHERE b.id=?1 AND m.deleted_at IS NULL
         )",
        [bot_id],
        |r| r.get(0),
    )?;
    if !active || crate::special::is(c, bot_id)? {
        return Ok(None);
    }
    Ok(crate::memory::file(c, bot_id, "outputs").ok())
}

fn search_bot_outputs(q: &str, bot_id: &str, dir: &FsPath) -> Vec<Value> {
    let is_real_dir =
        std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && !workspace_fs::is_link(&m));
    if !is_real_dir {
        return Vec::new();
    }
    let mut walker = SpaceWalker::new(q);
    let prefix = format!("bots/{bot_id}/outputs");
    walker.walk(dir, &prefix, 0, "outputs", false);
    walker.hits
}

struct MemoryBot {
    id: String,
    name: String,
    memory_path: Option<PathBuf>,
    persona_path: Option<PathBuf>,
    skills_dir: Option<PathBuf>,
}

fn collect_memory_targets(
    c: &Connection,
    bot_id: Option<&str>,
) -> Result<(Option<String>, Vec<MemoryBot>), ApiError> {
    let shared = if bot_id.is_none() {
        Some(crate::memory::shared_text(c)?)
    } else {
        None
    };
    let mut bots = Vec::new();
    for (id, name) in space::visible_bots(c, bot_id)? {
        let memory_path = crate::memory::hidden(c, &id, false).ok();
        let persona_path = crate::memory::hidden(c, &id, true).ok();
        let skills_dir = crate::memory::file(c, &id, "skills").ok();
        bots.push(MemoryBot {
            id,
            name,
            memory_path,
            persona_path,
            skills_dir,
        });
    }
    Ok((shared, bots))
}

fn search_memory_files(q: &str, shared: Option<String>, bots: Vec<MemoryBot>) -> Vec<Value> {
    let mut hits = Vec::new();
    let q_lower = q.to_lowercase();
    if let Some(shared_text) = shared {
        if let Some(snip) = document_snippet(&shared_text, &q_lower) {
            hits.push(json!({
                "kind": "shared_memory",
                "bot_id": Value::Null,
                "bot": Value::Null,
                "name": "共享记忆",
                "path": "shared",
                "snippet": snip,
            }));
        }
    }
    for bot in bots {
        if hits.len() >= MEMORY_HITS {
            break;
        }
        if let Some(path) = &bot.memory_path {
            let text = crate::memory::read(path);
            if let Some(snip) = document_snippet(&text, &q_lower) {
                hits.push(json!({
                    "kind": "memory",
                    "bot_id": bot.id,
                    "bot": bot.name,
                    "name": "MEMORY.md",
                    "path": format!("bots/{}/memory", bot.id),
                    "snippet": snip,
                }));
                if hits.len() >= MEMORY_HITS {
                    break;
                }
            }
        }
        if let Some(path) = &bot.persona_path {
            let text = crate::memory::read(path);
            if let Some(snip) = document_snippet(&text, &q_lower) {
                hits.push(json!({
                    "kind": "persona",
                    "bot_id": bot.id,
                    "bot": bot.name,
                    "name": "AGENTS.md",
                    "path": format!("bots/{}/persona", bot.id),
                    "snippet": snip,
                }));
                if hits.len() >= MEMORY_HITS {
                    break;
                }
            }
        }
        if let Some(skills_dir) = &bot.skills_dir {
            let is_real_dir = std::fs::symlink_metadata(skills_dir)
                .is_ok_and(|m| m.is_dir() && !workspace_fs::is_link(&m));
            if !is_real_dir {
                continue;
            }
            let Ok(pinned) = workspace_fs::PinnedPath::directory(skills_dir) else {
                continue;
            };
            let mut files: Vec<String> = std::fs::read_dir(pinned.as_path())
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().into_string().ok()?;
                    let meta = std::fs::symlink_metadata(entry.path()).ok()?;
                    (space::segment(&name)
                        && !workspace_fs::is_link(&meta)
                        && meta.is_file()
                        && is_skill_markdown(&name))
                    .then_some(name)
                })
                .collect();
            files.sort();
            for name in files {
                if hits.len() >= MEMORY_HITS {
                    break;
                }
                let file_path = skills_dir.join(&name);
                let text = crate::memory::read(&file_path);
                let matched_snip = document_snippet(&text, &q_lower).or_else(|| {
                    match_start(&name, &q_lower)
                        .is_some()
                        .then(|| first_line_preview(&text))
                });
                if let Some(snip) = matched_snip {
                    hits.push(json!({
                        "kind": "skill",
                        "bot_id": bot.id,
                        "bot": bot.name,
                        "name": name,
                        "path": format!("bots/{}/skills/{name}", bot.id),
                        "snippet": snip,
                    }));
                }
            }
        }
    }
    hits
}

fn search_widgets(c: &Connection, q: &str, bot_id: Option<&str>) -> rusqlite::Result<Vec<Value>> {
    let q_lower = q.to_lowercase();
    let mut stmt = c.prepare(
        "SELECT i.id, i.name, i.emoji, i.kind, i.bot_id
         FROM islands i
         LEFT JOIN bot_metadata m ON m.bot_id=i.bot_id
         WHERE m.deleted_at IS NULL AND (?1 IS NULL OR i.bot_id=?1)
         ORDER BY i.pinned DESC, i.created_at, i.rowid",
    )?;
    let mut rows = stmt.query([bot_id])?;
    let mut widgets = Vec::new();
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        let name: String = r.get(1)?;
        let emoji: Option<String> = r.get(2)?;
        let kind: Option<String> = r.get(3)?;
        let bot: String = r.get(4)?;
        if !bot.is_empty() && crate::special::is(c, &bot)? {
            continue;
        }
        let matches = match_start(&name, &q_lower).is_some()
            || kind
                .as_deref()
                .is_some_and(|k| match_start(k, &q_lower).is_some());
        if !matches {
            continue;
        }
        widgets.push(json!({
            "id": id,
            "name": name,
            "emoji": emoji,
            "kind": kind,
            "bot_id": bot,
        }));
        if widgets.len() == WIDGET_HITS {
            break;
        }
    }
    Ok(widgets)
}

/// Every message of one conversation that holds the words, oldest first.
pub async fn in_chat(
    app: State<App>,
    Path(bot): Path<String>,
    headers: HeaderMap,
    Query(find): Query<InChat>,
) -> ApiResult {
    let find = Search {
        q: find.q,
        scope: Some("chat".into()),
        bot_id: Some(bot),
        thread: Some(find.thread),
    };
    let Json(mut found) = search(app, headers, Query(find)).await?;
    if let Some(hits) = found["hits"].as_array_mut() {
        hits.reverse();
    }
    Ok(Json(json!({ "hits": found["hits"].take() })))
}

pub async fn search(
    State(a): State<App>,
    headers: HeaderMap,
    Query(s): Query<Search>,
) -> ApiResult {
    let q = s.q.trim().to_owned();
    if q.is_empty() || q.len() > 200 {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "请填写搜索词（1–200 字节）".into(),
        ));
    }
    let scope_name = s
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or("all");
    let policy = a.hooks.policy();
    let shared = policy.shared(&a);
    let is_admin = policy.admin(&headers);
    let want_chat = matches!(scope_name, "all" | "chat");
    let want_space = matches!(scope_name, "all" | "space") && (!shared || is_admin);
    let want_memory = matches!(scope_name, "all" | "memory") && (!shared || is_admin);
    let want_widgets = matches!(scope_name, "all" | "widgets");
    let mut bot_id = s
        .bot_id
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    if shared {
        if let Some(id) = bot_id.as_deref() {
            if !policy.central_bot_allowed(&headers, id) {
                return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into()));
            }
        } else if let Some(pinned) = policy.central_bot_header(&headers) {
            bot_id = Some(pinned.to_owned());
        }
    }

    let app_bg = a.clone();
    let (hits, space_hits, memory_hits, widgets) =
        tokio::task::spawn_blocking(move || -> Result<_, ApiError> {
            let fts_ready = want_chat && index_ready(&app_bg, &q)?;
            let (hits, widgets, memory_targets, bot_outputs_dir) = {
                let c = app_bg.read_db();
                let hits = if want_chat {
                    let scope = Scope {
                        bot: bot_id.as_deref(),
                        viewer: Some((&app_bg, &headers)),
                        shown: s.thread.as_deref(),
                        ..Default::default()
                    };
                    let window = if s.thread.is_some() { &FOUND } else { &LISTED };
                    scan_with_sync(&c, &q, &scope, window, fts_ready)?
                } else {
                    Vec::new()
                };
                let widgets = if want_widgets {
                    search_widgets(&c, &q, bot_id.as_deref())?
                } else {
                    Vec::new()
                };
                let memory_targets = if want_memory {
                    Some(collect_memory_targets(&c, bot_id.as_deref())?)
                } else {
                    None
                };
                let bot_outputs_dir = if want_space {
                    bot_id
                        .as_deref()
                        .map(|id| collect_bot_outputs_target(&c, id))
                        .transpose()?
                        .flatten()
                } else {
                    None
                };
                (hits, widgets, memory_targets, bot_outputs_dir)
            };
            let space_hits = if want_space {
                match bot_id.as_deref() {
                    Some(id) => bot_outputs_dir
                        .map(|dir| search_bot_outputs(&q, id, &dir))
                        .unwrap_or_default(),
                    None => search_space(&app_bg, &q),
                }
            } else {
                Vec::new()
            };
            let memory_hits = match memory_targets {
                Some((shared, bots)) => search_memory_files(&q, shared, bots),
                None => Vec::new(),
            };
            Ok((hits, space_hits, memory_hits, widgets))
        })
        .await
        .map_err(|_| crate::bad("没能找"))??;

    Ok(Json(json!({
        "hits": hits,
        "space": space_hits,
        "memory": memory_hits,
        "widgets": widgets,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bot_workbench, init_db};
    use std::sync::Arc;

    fn fixture() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp'),('gone','old','codex','/tmp');
             INSERT INTO bot_metadata(bot_id,deleted_at) VALUES('gone','2026-01-01');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','查一下 100%_的天气','completed','k'),('g','gone','天气旧话','completed','g');",
        )
        .unwrap();
        for (id, task, data) in [
            (
                1,
                "t",
                json!({"type":"item.completed","item":{"type":"agent_message","text":"东京**天气**晴\n\"引号\" hello"}}),
            ),
            (
                2,
                "t",
                json!({"type":"item.completed","item":{"type":"command_execution","aggregated_output":"天气脚本"}}),
            ),
            (
                3,
                "t",
                json!({"type":"assistant","message":{"content":[{"type":"text","text":"Claude 也说天气"}]}}),
            ),
        ] {
            c.execute(
                "INSERT INTO events(id,task_id,kind,data) VALUES(?1,?2,'output',?3)",
                rusqlite::params![id, task, data.to_string()],
            )
            .unwrap();
            bot_workbench::record(&c, task, id).unwrap();
        }
        c.execute(
            "INSERT INTO events(id,task_id,kind,data) VALUES(4,'g','output','{}')",
            [],
        )
        .unwrap();
        bot_workbench::record(&c, "g", 4).unwrap();
        c
    }

    #[test]
    fn startup_resumes_a_partial_index_without_waiting_for_searches() {
        let c = fixture();
        let last = (SYNC_BATCH_SIZE * 3) as i64;
        c.execute(
            "WITH RECURSIVE pages(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM pages WHERE n<?1)
             INSERT INTO bot_chat_entries(bot_id,task_id,source_key,kind,content,created_at)
             SELECT 'b','t','old-'||n,'user_message','历史消息'||n,'2026-01-01' FROM pages",
            [last],
        )
        .unwrap();
        assert!(!sync_index_step(&c, SYNC_BATCH_SIZE).unwrap());
        let cursor = index_range(&c).unwrap();
        let a = crate::app(c);
        a.shutting_down
            .store(true, std::sync::atomic::Ordering::SeqCst);
        backfill(&a).unwrap();
        assert_eq!(index_range(&a.read_db()).unwrap(), cursor);
        a.shutting_down
            .store(false, std::sync::atomic::Ordering::SeqCst);
        backfill(&a).unwrap();
        let c = a.read_db();
        assert!(is_index_caught_up(&c).unwrap());
        assert_eq!(find(&c, &format!("历史消息{last}")).unwrap().len(), 1);
    }

    #[test]
    fn a_bots_search_reads_while_another_run_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chats.sqlite3");
        fixture()
            .execute("VACUUM INTO ?1", [path.to_str().unwrap()])
            .unwrap();
        let c = Connection::open(&path).unwrap();
        init_db(&c).unwrap();
        let a = crate::app(c);
        // An ASCII infix needs a literal scan, never the FTS writer.
        a.db()
            .execute("UPDATE chat_search_state SET last_entry_id=0", [])
            .unwrap();
        let find = |a: &App| recall(a, "b", "asking", "ello").unwrap()["hits"].take();
        assert_eq!(find(&a).as_array().unwrap().len(), 1);

        assert!(!is_index_caught_up(&a.read_db()).unwrap());
        let writing = a.db.lock().unwrap();
        let (found, waits) = std::sync::mpsc::channel();
        let reader = a.clone();
        std::thread::spawn(move || {
            let ascii = find(&reader);
            let cjk = recall(&reader, "b", "asking", "天气").unwrap();
            found.send((ascii, cjk))
        });
        let hits = waits.recv_timeout(std::time::Duration::from_secs(20));
        drop(writing);
        let (ascii, cjk) = hits.unwrap();
        assert_eq!(ascii.as_array().unwrap().len(), 1);
        assert_eq!(cjk["hits"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn reply_card_search_reads_both_event_shapes_and_finds_visible_calculated_text() {
        let c = fixture();
        let msg="```genmubot-card\n[{\"t\":\"slider\",\"p\":{\"key\":\"n\",\"value\":12}},{\"t\":\"stat\",\"p\":{\"label\":\"Elapsed\",\"value\":{\"field\":\"n\",\"mul\":5,\"suffix\":\" hours\"}}}]\n```";
        for (id, event) in [
            (
                5,
                json!({"type":"item.completed","item":{"type":"agent_message","text":msg}}),
            ),
            (
                6,
                json!({"type":"assistant","message":{"content":[{"type":"text","text":msg}]}}),
            ),
        ] {
            c.execute(
                "INSERT INTO events(id,task_id,kind,data) VALUES(?1,'t','output',?2)",
                rusqlite::params![id, event.to_string()],
            )
            .unwrap();
            bot_workbench::record(&c, "t", id).unwrap();
        }
        assert!(sync_index_step(&c, 100).unwrap());
        for fts in [false, true] {
            let hits = |query| scan_with_sync(&c, query, &Scope::default(), &LISTED, fts).unwrap();
            assert_eq!(hits("60 hours").len(), 2);
            assert!(hits("genmubot-card").is_empty());
            assert!(hits("slider").is_empty());
        }
        assert_eq!(
            entry_spoken_text("user_message", Some(msg.to_owned()), None, None, None).as_deref(),
            Some(msg)
        );
    }

    #[test]
    fn escaped_reply_text_is_searchable_before_and_after_indexing() {
        let c = fixture();
        c.execute(
            "INSERT INTO events(id,task_id,kind,data) VALUES(42,'t','output',?1)",
            [r#"{"type":"item.completed","item":{"type":"agent_message","text":"\u00e9\u0063ho \u6e2c\u8a66"}}"#],
        ).unwrap();
        bot_workbench::record(&c, "t", 42).unwrap();
        crate::event(
            &c,
            "t",
            "output",
            json!({"type":"assistant","message":{"content":[
                {"type":"text","text":"first block"},{"type":"text","text":"second block"}
            ]}}),
        )
        .unwrap();
        for ready in [false, true] {
            assert_eq!(
                scan_with_sync(&c, "block\nsecond", &Scope::default(), &LISTED, ready)
                    .unwrap()
                    .len(),
                1
            );
            for q in ["cho", "測試", "ho 測試"] {
                let hits = scan_with_sync(&c, q, &Scope::default(), &LISTED, ready).unwrap();
                assert_eq!(hits.len(), 1, "{q}, ready={ready}");
                assert_eq!(hits[0]["text"], "écho 測試");
            }
        }
    }

    #[test]
    fn finds_what_the_chat_shows_and_nothing_else() {
        let c = fixture();
        let hits = find(&c, "天气").unwrap();
        let texts: Vec<_> = hits.iter().map(|h| h["text"].as_str().unwrap()).collect();
        assert_eq!(
            texts,
            [
                "Claude 也说天气",
                "东京天气晴 \"引号\" hello",
                "查一下 100%_的天气"
            ]
        );
        assert_eq!(hits[2]["from"], "user");
        assert_eq!(hits[1]["from"], "bot");
        assert!(hits.iter().all(|h| h["bot_id"] == "b"));
    }

    #[test]
    fn global_search_skips_help_without_losing_its_history() {
        let c = fixture();
        crate::settings::set(&c, "cat_bot", "b").unwrap();
        assert!(sync_index_step(&c, SYNC_BATCH_SIZE).unwrap());
        let help = Scope {
            bot: Some("b"),
            ..Scope::default()
        };
        for indexed in [false, true] {
            assert!(
                scan_with_sync(&c, "天气", &Scope::default(), &LISTED, indexed)
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(
                scan_with_sync(&c, "天气", &help, &LISTED, indexed)
                    .unwrap()
                    .len(),
                3
            );
        }
    }

    #[test]
    fn scoped_search_keeps_thread_isolation_and_room_navigation_with_or_without_fts() {
        let c = fixture();
        c.execute_batch(
            "INSERT INTO thread_tasks(task_id,thread_id) VALUES('t','tab'),('g','other');
             UPDATE bot_metadata SET deleted_at=NULL WHERE bot_id='gone';",
        )
        .unwrap();
        c.execute(
            "UPDATE bots SET provider=?1 WHERE id='gone'",
            [crate::rooms::PROVIDER],
        )
        .unwrap();
        assert!(sync_index_step(&c, SYNC_BATCH_SIZE).unwrap());
        for fts in [false, true] {
            let search = |bot, thread| {
                let scope = Scope {
                    bot: Some(bot),
                    thread: Some(thread),
                    ..Scope::default()
                };
                scan_with_sync(&c, "天气", &scope, &LISTED, fts).unwrap()
            };
            let hits = search("b", "tab");
            assert_eq!(hits.len(), 3);
            assert!(hits.iter().all(|hit| hit["thread"] == "tab"));
            assert!(search("b", "other").is_empty());
            assert_eq!(search("gone", "other")[0]["thread"], "");
        }
    }

    #[test]
    fn a_short_display_label_is_searchable_without_the_template_instructions() {
        let c = fixture();
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
             VALUES('m','b','m','t',?1,'fresh','')",
            [json!({"display_content":"用「比赛」模板做一个挂件"}).to_string()],
        )
        .unwrap();
        assert_eq!(
            find(&c, "比赛").unwrap()[0]["text"],
            "用「比赛」模板做一个挂件"
        );
        assert!(find(&c, "查一下").unwrap().is_empty());
    }

    #[test]
    fn newest_substrings_win_even_when_the_prefix_page_is_full() {
        let c = fixture();
        for i in 0..LISTED.hits + 2 {
            let content = if i < LISTED.hits { "bar" } else { "foobar" };
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id,task_id,source_key,kind,content,created_at)
                 VALUES('b','t',?1,'user_message',?2,'2026-01-01')",
                [format!("row-{i}"), format!("{content} {i}")],
            )
            .unwrap();
        }
        let expected = scan_with_sync(&c, "bar", &Scope::default(), &LISTED, false).unwrap();
        assert_eq!(expected.len(), LISTED.hits);
        assert_eq!(expected[0]["text"], "foobar 31");
        assert_eq!(find(&c, "bar").unwrap(), expected);
    }

    #[test]
    fn vowel_signs_remain_searchable_when_the_index_catches_up() {
        let c = fixture();
        c.execute_batch(
            "INSERT INTO bot_chat_entries(bot_id,task_id,source_key,kind,content,created_at)
             VALUES('b','t','vowels','user_message','कान ગુજરાતી વિધાન','2026-01-01')",
        )
        .unwrap();
        for upgrade in [false, true] {
            if upgrade {
                c.execute_batch(
                    "PRAGMA user_version=17;
                     DROP TABLE chat_search_fts;
                     CREATE VIRTUAL TABLE chat_search_fts USING fts5(tokens, tokenize='unicode61 remove_diacritics 0');",
                )
                .unwrap();
                crate::schema::upgrade(&c, |_| Ok(())).unwrap();
            }
            for q in ["ा", "િ", "कान", "ગુજરાતી"] {
                let expected = scan_with_sync(&c, q, &Scope::default(), &LISTED, false).unwrap();
                assert_eq!(expected.len(), 1, "{q}");
                assert_eq!(find(&c, q).unwrap(), expected, "{q}, upgrade={upgrade}");
            }
        }
    }

    #[test]
    fn a_match_past_the_index_limit_is_found_in_a_long_message() {
        let c = fixture();
        let text = format!("{} 末尾标记", "天气预报".repeat(9000));
        c.execute(
            "INSERT INTO bot_chat_entries(bot_id,task_id,source_key,kind,content,created_at)
             VALUES('b','t','long','user_message',?1,'2026-01-01')",
            [&text],
        )
        .unwrap();
        let expected = scan_with_sync(&c, "末尾标记", &Scope::default(), &LISTED, false).unwrap();
        assert_eq!(expected.len(), 1);
        assert_eq!(find(&c, "末尾标记").unwrap(), expected);
        assert_eq!(find(&c, "天气预报天气预报").unwrap().len(), 1);
        assert!(find(&c, "其它词").unwrap().is_empty());

        // A pre-upgrade index contains only the beginning. A failed backup must not touch it.
        c.execute_batch("PRAGMA user_version=17;").unwrap();
        c.execute(
            "UPDATE chat_search_fts SET tokens='天气 气预 预报' WHERE rowid=?1",
            [expected[0]["entry_id"].as_i64().unwrap()],
        )
        .unwrap();
        assert!(crate::schema::upgrade(&c, |_| Err("no backup".into())).is_err());
        assert!(is_index_caught_up(&c).unwrap());
        assert!(find(&c, "末尾标记").unwrap().is_empty());
        crate::schema::upgrade(&c, |_| Ok(())).unwrap();
        assert!(!is_index_caught_up(&c).unwrap());
        assert_eq!(find(&c, "末尾标记").unwrap(), expected);
        crate::schema::upgrade(&c, |_| panic!("already upgraded")).unwrap();
        assert!(is_index_caught_up(&c).unwrap());
    }

    #[test]
    fn a_blank_display_override_never_reveals_the_underlying_prompt() {
        let c = fixture();
        c.execute_batch(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
             VALUES('m','b','m','t','{\"display_content\":\" \"}','fresh','');",
        ).unwrap();
        assert!(sync_index_step(&c, 100).unwrap());
        for ready in [true, false] {
            assert!(
                scan_with_sync(&c, "查一下", &Scope::default(), &LISTED, ready)
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[test]
    fn case_expansions_agree_with_chat() {
        let c = fixture();
        c.execute_batch(
            "INSERT INTO bot_chat_entries(bot_id,task_id,source_key,kind,content,created_at)
             VALUES('b','t','case','user_message','Original Ｘ 文本 ΟΣ Kelvin İSTANBUL K','2026-01-02');",
        ).unwrap();
        assert!(sync_index_step(&c, 100).unwrap());
        for q in ["Original", "文本", "ος", "K", "k", "i", "İstanbul", "ｘ"] {
            for ready in [true, false] {
                let hits = scan_with_sync(&c, q, &Scope::default(), &LISTED, ready).unwrap();
                assert!(
                    hits.iter()
                        .any(|hit| hit["text"].as_str().unwrap().contains("Original")),
                    "{q} ready={ready}"
                );
            }
        }
    }

    #[test]
    fn snippets_keep_the_hit_after_a_case_expansion() {
        let text = format!("{}Needle{}", "İ".repeat(60), "尾".repeat(120));
        let shown = document_snippet(&text, "needle").unwrap();
        assert!(shown.contains("Needle"), "{shown}");
        assert!(shown.starts_with('…') && shown.ends_with('…'));
        assert_eq!(shown.matches('İ').count(), LISTED.before);
        assert!(snippet(&text, "needle", &LISTED)
            .unwrap()
            .contains("Needle"));
    }

    #[test]
    fn wildcards_quotes_and_ascii_case_are_taken_literally() {
        let c = fixture();
        assert_eq!(find(&c, "%_").unwrap().len(), 1);
        assert_eq!(find(&c, "a%b").unwrap().len(), 0);
        assert_eq!(find(&c, "\"引号\"").unwrap().len(), 1);
        assert_eq!(find(&c, "HELLO").unwrap().len(), 1);
        // A word only in the JSON around the text is not a hit.
        assert_eq!(find(&c, "agent_message").unwrap().len(), 0);
    }

    #[test]
    fn a_long_reply_is_cut_around_the_words() {
        let text = format!("{}关键词{}", "前".repeat(50), "后".repeat(200));
        let shown = snippet(&text, "关键词", &LISTED).unwrap();
        assert!(shown.starts_with("…前"));
        assert_eq!(shown.chars().filter(|c| *c == '前').count(), LISTED.before);
        assert!(shown.contains("关键词"));
        // A bot recalling it is given the passage.
        let passage = snippet(&text, "关键词", &RECALLED).unwrap();
        assert!(passage.starts_with("前") && passage.chars().count() > LISTED.shown);
        assert_eq!(snippet("没有", "关键词", &LISTED), None);
    }

    #[test]
    fn tokenizer_handles_cjk_bigrams_ascii_dedup_and_cap() {
        let tokens = tokenize_for_index("Claude 查一下 天气 晴 哈哈哈哈哈哈");
        assert!(tokens.contains("claude"));
        assert!(tokens.contains("查一"));
        assert!(tokens.contains("一下"));
        assert!(tokens.contains("天气"));
        assert!(tokens.contains("晴"));
        // Adjacent duplicate bigrams are collapsed.
        assert_eq!(tokens.matches("哈哈").count(), 1);

        assert_eq!(tokenize_for_index("A東京B駅"), "a 東京 京 b 駅");
        assert_eq!(
            fts_query("A東京B駅").as_deref(),
            Some(r#""a"* "東京" "b"* "駅"*"#)
        );

        // Unicode lowercasing may produce the same letters as an ASCII prefix.
        assert_eq!(fts_query("kk KK").as_deref(), Some(r#""kk"* "kk""#));
        let huge = "天气预报".repeat(25_000);
        let capped = tokenize_for_index(&huge);
        assert!(capped.chars().count() <= INDEX_TOKEN_CAP);
    }

    #[test]
    fn fts_bigram_index_handles_mixed_single_char_fts_keywords_and_deletion() {
        let c = fixture();
        c.execute_batch(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
             VALUES('m1','b','OR NOT AND 晴天 Rust编程','completed','km1');",
        )
        .unwrap();
        c.execute(
            "INSERT INTO events(id,task_id,kind,data) VALUES(10,'m1','output','{}')",
            [],
        )
        .unwrap();
        bot_workbench::record(&c, "m1", 10).unwrap();

        // FTS5 reserved keywords must never cause a syntax error.
        assert_eq!(find(&c, "OR NOT AND").unwrap().len(), 1);
        // Mixed English + CJK bigram query.
        assert_eq!(find(&c, "Rust编程").unwrap().len(), 1);
        // Single CJK char at head or tail of a run.
        assert!(!find(&c, "晴").unwrap().is_empty());
        assert!(!find(&c, "气").unwrap().is_empty());
        // Prefix English match.
        assert_eq!(find(&c, "Clau").unwrap().len(), 1);

        // Verify FTS table actually holds indexed rows and delete_task removes them.
        let before: i64 = c
            .query_row("SELECT count(*) FROM chat_search_fts", [], |r| r.get(0))
            .unwrap();
        assert!(before > 0);
        delete_task(&c, "m1").unwrap();
        c.execute("DELETE FROM bot_chat_entries WHERE task_id='m1'", [])
            .unwrap();
        assert!(find(&c, "Rust编程").unwrap().is_empty());
        let after: i64 = c
            .query_row("SELECT count(*) FROM chat_search_fts", [], |r| r.get(0))
            .unwrap();
        assert!(after < before);
    }

    #[test]
    fn sync_index_backfills_unindexed_entries_and_late_display_content() {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t1','b','原始提示词','completed','k1');
             INSERT INTO bot_chat_entries(bot_id,task_id,source_key,kind,content,created_at)
             VALUES('b','t1','prompt:t1','user_message','原始提示词','2026-01-01T00:00:00Z');",
        )
        .unwrap();

        // Directly inserted row is backfilled automatically by sync_index during scan.
        assert_eq!(find(&c, "原始").unwrap().len(), 1);

        // Late bot_messages display_content replaces the indexed tokens cleanly.
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
             VALUES('m1','b','r1','t1',?1,'fresh','')",
            [json!({"display_content":"周报汇总"}).to_string()],
        )
        .unwrap();
        // An answer may arrive before the late prompt is refreshed.
        crate::event(
            &c,
            "t1",
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","text":"回复"}}),
        )
        .unwrap();
        assert_eq!(find(&c, "周报").unwrap().len(), 1);
        assert_eq!(find(&c, "周报").unwrap()[0]["text"], "周报汇总");
        assert!(find(&c, "原始").unwrap().is_empty());
    }

    #[test]
    fn space_walker_ignores_synthetic_mine_and_files_prefixes() {
        let dir = tempfile::tempdir().unwrap();
        let space_root = dir.path().join("Genmubot");
        let company_root = dir.path().join("company");
        std::fs::create_dir_all(space_root.join("notes")).unwrap();
        std::fs::create_dir_all(company_root.join("HR")).unwrap();
        std::fs::write(space_root.join("notes/alpha.txt"), "unrelated body").unwrap();
        std::fs::write(space_root.join("notes/mine-report.md"), "actual mine doc").unwrap();
        std::fs::write(company_root.join("HR/handbook.txt"), "policy body").unwrap();
        std::fs::write(company_root.join("HR/files-index.md"), "actual files doc").unwrap();

        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        let mut app = crate::app(c);
        app.space = Arc::new(space::Hub::new(space_root, company_root));

        let mine_hits: Vec<String> = search_space(&app, "mine")
            .into_iter()
            .map(|h| h["path"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(mine_hits, ["mine/notes/mine-report.md"]);

        let files_hits: Vec<String> = search_space(&app, "files")
            .into_iter()
            .map(|h| h["path"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(files_hits, ["files/HR/files-index.md"]);

        let m_hits: Vec<String> = search_space(&app, "m")
            .into_iter()
            .map(|h| h["path"].as_str().unwrap().to_owned())
            .collect();
        assert!(!m_hits.iter().any(|p| p == "mine/notes/alpha.txt"));
    }

    #[test]
    fn sync_index_step_backfills_in_bounded_chunks_and_falls_back_to_like() {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp')",
            [],
        )
        .unwrap();
        for i in 1..=5 {
            c.execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,'b',?2,'completed',?1)",
                rusqlite::params![format!("t{i}"), format!("批次消息{i}")],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id,task_id,source_key,kind,content,created_at)
                 VALUES('b',?1,?2,'user_message',?3,'2026-01-01T00:00:00Z')",
                rusqlite::params![
                    format!("t{i}"),
                    format!("prompt:t{i}"),
                    format!("批次消息{i}")
                ],
            )
            .unwrap();
        }

        assert!(!sync_index_step(&c, 2).unwrap());
        let indexed_1: i64 = c
            .query_row("SELECT count(*) FROM chat_search_fts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(indexed_1, 2);
        // Before backfill completes, LIKE fallback still returns all 5 matches.
        let fallback = scan_with_sync(&c, "批次消息", &Scope::default(), &LISTED, false).unwrap();
        assert_eq!(fallback.len(), 5);

        assert!(!sync_index_step(&c, 2).unwrap());
        assert!(sync_index_step(&c, 2).unwrap());
        let indexed_all: i64 = c
            .query_row("SELECT count(*) FROM chat_search_fts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(indexed_all, 5);
        let fts_hits = scan_with_sync(&c, "批次消息", &Scope::default(), &LISTED, true).unwrap();
        assert_eq!(fts_hits.len(), 5);
    }

    #[test]
    fn hidden_messages_unicode_case_long_cjk_tail_and_ascii_infix_search() {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp')",
            [],
        )
        .unwrap();

        // 1. Hidden message at creation time is never indexed or returned.
        c.execute_batch(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('h1','b','绝密隐藏令牌','completed','kh1');
             INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
               VALUES('mh1','b','rh1','h1','{\"hidden\":1}','fresh','');
             INSERT INTO events(id,task_id,kind,data) VALUES(1,'h1','output','{}');",
        )
        .unwrap();
        bot_workbench::record(&c, "h1", 1).unwrap();
        assert!(find(&c, "绝密隐藏令牌").unwrap().is_empty());
        assert!(
            scan_with_sync(&c, "绝密隐藏令牌", &Scope::default(), &LISTED, false)
                .unwrap()
                .is_empty()
        );

        // 2. Late hidden flag removes an already-indexed message on sync.
        c.execute_batch(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('h2','b','延迟隐藏词','completed','kh2');
             INSERT INTO events(id,task_id,kind,data) VALUES(2,'h2','output','{}');",
        )
        .unwrap();
        bot_workbench::record(&c, "h2", 2).unwrap();
        assert_eq!(find(&c, "延迟隐藏词").unwrap().len(), 1);
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
             VALUES('mh2','b','rh2','h2','{\"hidden\":1}','fresh','')",
            [],
        )
        .unwrap();
        assert!(find(&c, "延迟隐藏词").unwrap().is_empty());

        // 3. Unicode case-folding in snippet + FTS (café/Café, привет/Привет).
        c.execute_batch(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('u1','b','Café latte Привет мир','completed','ku1');
             INSERT INTO events(id,task_id,kind,data) VALUES(3,'u1','output','{}');",
        )
        .unwrap();
        bot_workbench::record(&c, "u1", 3).unwrap();
        assert_eq!(find(&c, "café").unwrap().len(), 1);
        assert_eq!(find(&c, "ПРИВЕТ").unwrap().len(), 1);

        // 4. Tail of a long CJK reply (> 2,666 chars) stays searchable.
        let long_cjk = format!("{}深海潜艇尾词", "记录内容".repeat(1000));
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('cjk','b','q','completed','kcjk')",
            [],
        )
        .unwrap();
        let long_event =
            json!({"type":"item.completed","item":{"type":"agent_message","text":long_cjk}});
        c.execute(
            "INSERT INTO events(id,task_id,kind,data) VALUES(4,'cjk','output',?1)",
            [long_event.to_string()],
        )
        .unwrap();
        bot_workbench::record(&c, "cjk", 4).unwrap();
        let cjk_hits = find(&c, "深海潜艇尾词").unwrap();
        assert_eq!(cjk_hits.len(), 1);
        assert!(cjk_hits[0]["text"]
            .as_str()
            .unwrap()
            .contains("深海潜艇尾词"));

        // 5. ASCII infix matches (e.g. "bot" -> "Genmubot", "bar" -> "foobar") work and dedup.
        c.execute_batch(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES
               ('in1','b','plain bar entry','completed','kin1'),
               ('in2','b','Running Genmubot and foobar service','completed','kin2');
             INSERT INTO events(id,task_id,kind,data) VALUES(5,'in1','output','{}'),(6,'in2','output','{}');",
        )
        .unwrap();
        bot_workbench::record(&c, "in1", 5).unwrap();
        bot_workbench::record(&c, "in2", 6).unwrap();
        let bot_hits = find(&c, "bot").unwrap();
        assert_eq!(bot_hits.len(), 1);
        assert!(bot_hits[0]["text"].as_str().unwrap().contains("Genmubot"));
        let bar_hits = find(&c, "bar").unwrap();
        assert_eq!(bar_hits.len(), 2);
        assert!(
            bar_hits[0]["entry_id"].as_i64().unwrap() > bar_hits[1]["entry_id"].as_i64().unwrap()
        );
    }

    #[test]
    fn search_widgets_excludes_deleted_and_special_bots() {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES
               ('a','Alpha','codex','/tmp'),
               ('gone','Gone','codex','/tmp'),
               ('cat','Cat','codex','/tmp');
             INSERT INTO bot_metadata(bot_id,deleted_at) VALUES('gone','2026-01-01');
             INSERT INTO app_settings(key,value) VALUES('cat_bot','cat');
             INSERT INTO islands(id,bot_id,name,code,version,created_at) VALUES
               ('w_ok','a','Emerald Active','','1','2026-01-01T00:00:01Z'),
               ('w_gone','gone','Emerald Deleted','','1','2026-01-01T00:00:02Z'),
               ('w_cat','cat','Emerald Cat','','1','2026-01-01T00:00:03Z');",
        )
        .unwrap();
        let found = search_widgets(&c, "emerald", None).unwrap();
        let ids: Vec<&str> = found.iter().map(|w| w["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["w_ok"]);
    }

    #[test]
    fn index_entry_advances_message_rowid_without_redundant_resync() {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t1','b','raw prompt','completed','k1');
             INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
               VALUES('m1','b','r1','t1','{\"display_content\":\"展示标题\"}','fresh','');
             INSERT INTO events(id,task_id,kind,data) VALUES(1,'t1','output','{}');",
        )
        .unwrap();
        bot_workbench::record(&c, "t1", 1).unwrap();
        let (last_entry_id, last_message_rowid): (i64, i64) = c
            .query_row(
                "SELECT last_entry_id, last_message_rowid FROM chat_search_state WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(last_entry_id > 0);
        assert_eq!(last_message_rowid, 1);
        assert!(sync_index_step(&c, SYNC_BATCH_SIZE).unwrap());
    }

    #[tokio::test]
    async fn space_search_with_bot_id_restricts_to_bot_outputs() {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let space_root = dir.path().join("Genmubot");
        let company_root = dir.path().join("company");
        let bot_ws = dir.path().join("ws_a");
        std::fs::create_dir_all(&space_root).unwrap();
        std::fs::create_dir_all(company_root.join("HR")).unwrap();
        std::fs::create_dir_all(bot_ws.join("outputs")).unwrap();
        std::fs::write(space_root.join("global.md"), "Topaz global file").unwrap();
        std::fs::write(company_root.join("HR/doc.md"), "Topaz company file").unwrap();
        std::fs::write(bot_ws.join("outputs/result.md"), "Topaz bot output").unwrap();

        c.execute_batch(&format!(
            "INSERT INTO bots(id,name,provider,project) VALUES('a','Alpha','codex','{}');
             INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('a','{}');",
            bot_ws.display(),
            bot_ws.display(),
        ))
        .unwrap();

        let mut app = crate::app(c);
        app.space = Arc::new(space::Hub::new(space_root, company_root));

        let Json(res) = search(
            State(app),
            HeaderMap::new(),
            Query(Search {
                q: "topaz".into(),
                scope: None,
                bot_id: Some("a".into()),
                thread: None,
            }),
        )
        .await
        .unwrap();
        let paths: Vec<&str> = res["space"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, ["bots/a/outputs/result.md"]);
    }

    #[test]
    fn hidden_messages_bg_threads_and_cat_actions_never_leak_into_search() {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp')",
            [],
        )
        .unwrap();

        // 1. A hidden message is excluded from both FTS and the LIKE fallback. The chat shows the
        // reply to it, so search finds that.
        let hid_reply = json!({"type":"item.completed","item":{"type":"agent_message","text":"已用保存的密钥完成部署"}});
        c.execute_batch(&format!(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('th','b','隐藏提问','completed','kh');
             INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
               VALUES('mh','b','rh','th','{{\"hidden\":true}}','fresh','');
             INSERT INTO events(id,task_id,kind,data) VALUES(1,'th','output','{}');",
            hid_reply.to_string().replace('\'', "''")
        ))
        .unwrap();
        bot_workbench::record(&c, "th", 1).unwrap();

        // 2. Background run thread `bg:*` user & assistant entries are excluded.
        let bg_reply = json!({"type":"item.completed","item":{"type":"agent_message","text":"后台线程内部日志"}});
        c.execute_batch(&format!(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('tbg','b','后台线程内部指令','completed','kbg');
             INSERT INTO thread_tasks(task_id,thread_id) VALUES('tbg','bg:run-1');
             INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
               VALUES('mbg','b','rbg','tbg','{{}}','fresh','');
             INSERT INTO events(id,task_id,kind,data) VALUES(2,'tbg','output','{}');",
            bg_reply.to_string().replace('\'', "''")
        ))
        .unwrap();
        bot_workbench::record(&c, "tbg", 2).unwrap();

        // 3. `genmubot-cat-actions` block is stripped from indexed tokens and snippets.
        let cat_reply = json!({
            "type": "item.completed",
            "item": {
                "type": "agent_message",
                "text": "喵，到设置页修改。\n\n```genmubot-cat-actions\n[{\"kind\":\"open\",\"target\":\"developer_mode\",\"label\":\"独特动作胶囊词\"}]\n```"
            }
        });
        c.execute_batch(&format!(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('tcat','b','怎么开','completed','kcat');
             INSERT INTO events(id,task_id,kind,data) VALUES(3,'tcat','output','{}');",
            cat_reply.to_string().replace('\'', "''")
        ))
        .unwrap();
        bot_workbench::record(&c, "tcat", 3).unwrap();

        assert!(sync_index_step(&c, SYNC_BATCH_SIZE).unwrap());
        for fts in [false, true] {
            let run = |q| scan_with_sync(&c, q, &Scope::default(), &LISTED, fts).unwrap();
            assert!(run("隐藏提问").is_empty(), "fts={fts}");
            assert_eq!(run("保存的密钥完成").len(), 1, "fts={fts}");
            assert!(run("后台线程内部").is_empty(), "fts={fts}");
            assert!(run("独特动作胶囊词").is_empty(), "fts={fts}");
            assert!(run("genmubot-cat-actions").is_empty(), "fts={fts}");
            let visible = run("设置页修改");
            assert_eq!(visible.len(), 1, "fts={fts}");
            assert_eq!(visible[0]["text"], "喵，到设置页修改。");
        }
    }

    #[test]
    fn finding_in_one_bot_matches_the_words_once() {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        let first: String = c
            .query_row(
                &format!(
                    "EXPLAIN QUERY PLAN SELECT ce.id FROM {MATCHED}
                     WHERE chat_search_fts MATCH ?1 AND ce.bot_id=?2 ORDER BY chat_search_fts.rowid DESC"
                ),
                ["a", "b"],
                |r| r.get("detail"),
            )
            .unwrap();
        assert!(first.contains("chat_search_fts"), "{first}");
    }

    #[tokio::test]
    async fn finding_in_a_chat_lists_every_visible_match_of_that_chat_oldest_first() {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp'),('other','bot','codex','/tmp');",
        )
        .unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('room','group',?1,'/tmp')",
            [crate::rooms::PROVIDER],
        )
        .unwrap();
        let mut event = 0;
        let mut turn = |bot: &str,
                        task: &str,
                        thread: &str,
                        payload: Value,
                        asked: &str,
                        said: &[Value]| {
            c.execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,?2,?3,'completed',?1)",
                [task, bot, asked],
            )
            .unwrap();
            if !thread.is_empty() {
                c.execute(
                    "INSERT INTO thread_tasks(task_id,thread_id) VALUES(?1,?2)",
                    [task, thread],
                )
                .unwrap();
            }
            c.execute(
                "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
                 VALUES(?1,?2,?1,?1,?3,'fresh','')",
                [task, bot, &payload.to_string()],
            )
            .unwrap();
            for data in said {
                event += 1;
                c.execute(
                    "INSERT INTO events(id,task_id,kind,data) VALUES(?1,?2,'output',?3)",
                    rusqlite::params![event, task, data.to_string()],
                )
                .unwrap();
                bot_workbench::record(&c, task, event).unwrap();
            }
        };
        let item = |text: &str| json!({"type":"item.completed","item":{"type":"agent_message","text":text}});
        let grown = |text: &str| json!({"type":"assistant","message":{"id":"m","content":[{"type":"text","text":text}]}});
        let none = || json!({});
        // More than the global list ever shows, and long before the newest page.
        for i in 0..40 {
            turn(
                "b",
                &format!("m{i}"),
                "",
                none(),
                "Quartz question",
                &[item("nothing")],
            );
        }
        turn(
            "b",
            "grown",
            "",
            none(),
            "plain",
            &[grown("Quartz"), grown("Quartz, longer")],
        );
        turn(
            "b",
            "hidden",
            "",
            json!({"hidden":true}),
            "Quartz hidden",
            &[item("plain")],
        );
        turn(
            "b",
            "bg",
            "bg:run",
            none(),
            "Quartz background",
            &[item("Quartz")],
        );
        turn("b", "gone", "", none(), "Quartz deleted", &[item("Quartz")]);
        turn(
            "b",
            "tab",
            "t-2",
            none(),
            "Quartz in a tab",
            &[item("石英 weather")],
        );
        turn(
            "other",
            "else",
            "",
            none(),
            "Quartz elsewhere",
            &[item("Quartz")],
        );
        turn(
            "room",
            "member",
            "t-9",
            none(),
            "plain",
            &[item("Quartz from a member")],
        );

        let app = crate::app(c);
        let find = |bot: &str, thread: &str, q: &str| {
            in_chat(
                State(app.clone()),
                Path(bot.into()),
                HeaderMap::new(),
                Query(InChat {
                    q: q.into(),
                    thread: thread.into(),
                }),
            )
        };
        let _ = bot_workbench::forget(
            State(app.clone()),
            Path(("b".into(), "gone".into())),
            Query(Default::default()),
            HeaderMap::new(),
        )
        .await
        .unwrap();
        let tasks = |found: &Value| -> Vec<String> {
            let hits = found["hits"].as_array().unwrap();
            assert!(hits
                .windows(2)
                .all(|pair| pair[0]["entry_id"].as_i64() < pair[1]["entry_id"].as_i64()));
            hits.iter()
                .map(|hit| hit["task_id"].as_str().unwrap().to_owned())
                .collect()
        };

        // Find both a prefix and the middle of a word.
        for q in ["quartz", "uartz"] {
            let Json(main) = find("b", "", q).await.unwrap();
            let mut expected: Vec<_> = (0..40).map(|i| format!("m{i}")).collect();
            expected.push("grown".into());
            assert_eq!(tasks(&main), expected, "{q}");
            let Json(tab) = find("b", "t-2", q).await.unwrap();
            assert_eq!(tasks(&tab), ["tab"], "{q}");
            assert_eq!(tab["hits"][0]["from"], "user");
            let Json(room) = find("room", "", q).await.unwrap();
            assert_eq!(tasks(&room), ["member"], "{q}");
            let Json(background) = find("b", "bg:run", q).await.unwrap();
            assert_eq!(background["hits"], json!([]), "{q}");
        }
        let Json(han) = find("b", "t-2", "石英").await.unwrap();
        assert_eq!(han["hits"][0]["from"], "bot");
        assert!(find("b", "", "  ").await.is_err());
    }

    #[tokio::test]
    async fn shared_team_search_isolates_private_threads_maps_display_thread_and_gates_memory_and_space(
    ) {
        struct TeamSearchHooks;
        impl crate::hooks::LifecycleHooks for TeamSearchHooks {}
        impl crate::hooks::EnrichmentHooks for TeamSearchHooks {}
        impl crate::hooks::ExecutionHooks for TeamSearchHooks {}
        impl crate::hooks::VaultHooks for TeamSearchHooks {}
        impl crate::hooks::PolicyHooks for TeamSearchHooks {
            fn shared(&self, _a: &App) -> bool {
                true
            }
            fn admin(&self, headers: &HeaderMap) -> bool {
                headers.get("x-test-admin").is_some()
            }
            fn author(&self, _a: &App, headers: &HeaderMap) -> Option<(String, String)> {
                let user = headers
                    .get(crate::hooks::TEAM_USER_HEADER)?
                    .to_str()
                    .ok()?
                    .to_owned();
                Some((user.clone(), user))
            }
            fn central_headers<'a>(
                &self,
                headers: &'a HeaderMap,
            ) -> Option<crate::hooks::CentralHeaders<'a>> {
                Some(crate::hooks::CentralHeaders {
                    bot: headers
                        .get(crate::hooks::CENTRAL_BOT_HEADER)
                        .and_then(|v| v.to_str().ok()),
                    main: "main-1",
                    private: true,
                    approver: false,
                })
            }
            fn central_private_thread(&self, user: &str, bot: &str) -> String {
                format!("u-{user}-{bot}")
            }
            fn central_own(&self, _a: &App, headers: &HeaderMap) -> Option<String> {
                if self.admin(headers) {
                    return None;
                }
                let user = headers.get(crate::hooks::TEAM_USER_HEADER)?.to_str().ok()?;
                let bot = headers
                    .get(crate::hooks::CENTRAL_BOT_HEADER)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("b");
                Some(format!("u-{user}-{bot}"))
            }
            fn central_thread_matches(
                &self,
                thread: &str,
                query: crate::hooks::CentralThreadQuery<'_>,
            ) -> bool {
                match query {
                    crate::hooks::CentralThreadQuery::CanSee { headers, .. } => {
                        if self.admin(headers) {
                            return true;
                        }
                        let Some(user) = headers
                            .get(crate::hooks::TEAM_USER_HEADER)
                            .and_then(|v| v.to_str().ok())
                        else {
                            return false;
                        };
                        thread == "main-1"
                            || thread == format!("u-{user}-b")
                            || thread.starts_with(&format!("u-{user}-b-"))
                    }
                    crate::hooks::CentralThreadQuery::MemberVisible {
                        user,
                        bot,
                        main,
                        private,
                    } => {
                        thread == main
                            || (private
                                && (thread == format!("u-{user}-{bot}")
                                    || thread.starts_with(&format!("u-{user}-{bot}-"))))
                    }
                    _ => false,
                }
            }
        }
        impl crate::hooks::ServerHooks for TeamSearchHooks {
            fn lifecycle(&self) -> &dyn crate::hooks::LifecycleHooks {
                self
            }
            fn enrichment(&self) -> &dyn crate::hooks::EnrichmentHooks {
                self
            }
            fn policy(&self) -> &dyn crate::hooks::PolicyHooks {
                self
            }
            fn execution(&self) -> &dyn crate::hooks::ExecutionHooks {
                self
            }
            fn vault(&self) -> &dyn crate::hooks::VaultHooks {
                self
            }
            fn fork_fresh(&self) -> Arc<dyn crate::hooks::ServerHooks> {
                Arc::new(TeamSearchHooks)
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let space_root = dir.path().join("Genmubot");
        let company_root = dir.path().join("company");
        let bot_ws = dir.path().join("ws_b");
        std::fs::create_dir_all(&space_root).unwrap();
        std::fs::create_dir_all(&company_root).unwrap();
        std::fs::create_dir_all(bot_ws.join("outputs")).unwrap();
        std::fs::write(space_root.join("secret.md"), "Quartz team space doc").unwrap();
        std::fs::write(bot_ws.join("outputs/report.md"), "Quartz output doc").unwrap();
        std::fs::write(bot_ws.join("MEMORY.md"), "Quartz bot memory secret").unwrap();
        std::fs::write(bot_ws.join("AGENTS.md"), "Quartz persona secret").unwrap();

        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        crate::settings::set(&c, crate::memory::SHARED, "Quartz shared memory").unwrap();
        c.execute_batch(&format!(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','TeamBot','codex','{}');
             INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b','{}');
             INSERT INTO bot_threads(id,bot_id) VALUES('main-1','b'),('u-alice-b','b'),('u-alice-b-2','b'),('u-bob-b','b');",
            bot_ws.display(),
            bot_ws.display(),
        ))
        .unwrap();

        let add_turn = |c: &Connection, ev_id: i64, tid: &str, thread: &str, text: &str| {
            c.execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,'b',?2,'completed',?1)",
                rusqlite::params![tid, text],
            )
            .unwrap();
            if !thread.is_empty() {
                c.execute(
                    "INSERT INTO thread_tasks(task_id,thread_id) VALUES(?1,?2)",
                    rusqlite::params![tid, thread],
                )
                .unwrap();
            }
            c.execute(
                "INSERT INTO events(id,task_id,kind,data) VALUES(?1,?2,'output','{}')",
                rusqlite::params![ev_id, tid],
            )
            .unwrap();
            bot_workbench::record(c, tid, ev_id).unwrap();
        };

        // Older visible hits for Alice: shared main, primary private `u-alice-b`, extra tab `u-alice-b-2`.
        add_turn(&c, 1, "t-shared", "main-1", "Quartz shared announcement");
        add_turn(&c, 2, "t-alice-own", "u-alice-b", "Quartz alice own note");
        add_turn(&c, 3, "t-alice-tab", "u-alice-b-2", "Quartz alice tab note");
        // 35 newer hits in Bob's private thread must NOT leak or starve Alice's 30-hit window.
        for i in 0..35 {
            add_turn(
                &c,
                10 + i,
                &format!("t-bob-{i}"),
                "u-bob-b",
                &format!("Quartz bob secret {i}"),
            );
        }

        let mut app = crate::app(c);
        app.space = Arc::new(space::Hub::new(space_root, company_root));
        app.hooks = Arc::new(TeamSearchHooks);

        let mut alice_headers = HeaderMap::new();
        alice_headers.insert(crate::hooks::TEAM_USER_HEADER, "alice".parse().unwrap());
        alice_headers.insert(crate::hooks::CENTRAL_BOT_HEADER, "b".parse().unwrap());

        let Json(alice_res) = search(
            State(app.clone()),
            alice_headers.clone(),
            Query(Search {
                q: "Quartz".into(),
                scope: Some("all".into()),
                bot_id: None,
                thread: None,
            }),
        )
        .await
        .unwrap();

        assert_eq!(alice_res["memory"], json!([]));
        assert_eq!(alice_res["space"], json!([]));
        let alice_hits = alice_res["hits"].as_array().unwrap();
        assert_eq!(alice_hits.len(), 3, "{alice_res}");
        assert!(alice_hits
            .iter()
            .all(|h| !h["text"].as_str().unwrap().contains("bob secret")));
        // Newest-first: extra tab -> `"u-alice-b-2"`, own private -> `""`, shared main -> `":shared"`.
        assert_eq!(alice_hits[0]["thread"], "u-alice-b-2");
        assert_eq!(alice_hits[1]["thread"], "");
        assert_eq!(alice_hits[2]["thread"], crate::hooks::CENTRAL_SHARED_THREAD);

        // Finding inside a chat takes the names Alice sees and never one that is not hers.
        for (thread, bot, expected) in [
            ("", "b", Some(vec!["t-alice-own"])),
            (
                crate::hooks::CENTRAL_SHARED_THREAD,
                "b",
                Some(vec!["t-shared"]),
            ),
            ("u-alice-b-2", "b", Some(vec!["t-alice-tab"])),
            ("u-bob-b", "b", Some(vec![])),
            ("", "another", None),
        ] {
            let found = in_chat(
                State(app.clone()),
                Path(bot.into()),
                alice_headers.clone(),
                Query(InChat {
                    q: "Quartz".into(),
                    thread: thread.into(),
                }),
            )
            .await;
            let tasks = found.ok().map(|Json(found)| {
                let hits = found["hits"].as_array().unwrap().clone();
                hits.iter()
                    .map(|hit| hit["task_id"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>()
            });
            assert_eq!(
                tasks,
                expected.map(|tasks| tasks.into_iter().map(str::to_owned).collect()),
                "{bot} {thread}"
            );
        }

        // Admin sees memory, space outputs, and Bob's private thread hits, with `main-1` mapped to `""`.
        let mut admin_headers = HeaderMap::new();
        admin_headers.insert("x-test-admin", "1".parse().unwrap());
        admin_headers.insert(crate::hooks::TEAM_USER_HEADER, "boss".parse().unwrap());
        admin_headers.insert(crate::hooks::CENTRAL_BOT_HEADER, "b".parse().unwrap());

        let Json(admin_res) = search(
            State(app),
            admin_headers,
            Query(Search {
                q: "Quartz".into(),
                scope: Some("all".into()),
                bot_id: None,
                thread: None,
            }),
        )
        .await
        .unwrap();
        assert!(!admin_res["memory"].as_array().unwrap().is_empty());
        assert!(!admin_res["space"].as_array().unwrap().is_empty());
        let admin_hits = admin_res["hits"].as_array().unwrap();
        assert_eq!(admin_hits.len(), LISTED.hits);
        assert!(admin_hits.iter().any(|h| h["thread"] == "u-bob-b"));
    }

    mod fts_properties {
        use super::*;
        use proptest::prelude::*;

        fn adversarial_query_strategy() -> impl Strategy<Value = String> {
            let token = prop_oneof![
                Just("AND".to_owned()),
                Just("OR".to_owned()),
                Just("NOT".to_owned()),
                Just("NEAR/3".to_owned()),
                Just("\"".to_owned()),
                Just("*".to_owned()),
                Just("^".to_owned()),
                Just("(".to_owned()),
                Just(")".to_owned()),
                Just(":".to_owned()),
                Just("-".to_owned()),
                Just("+".to_owned()),
                Just("tokens:".to_owned()),
                Just("🔍✨".to_owned()),
                Just("报销流程".to_owned()),
                "[a-zA-Z0-9_\"'*^():\\-\\s]{1,16}",
                any::<String>(),
            ];
            prop_oneof![
                any::<String>(),
                prop::collection::vec(token, 1..=8).prop_map(|parts| parts.join(" ")),
            ]
        }

        fn han_string(min_len: usize, max_len: usize) -> impl Strategy<Value = String> {
            prop::collection::vec(0x4E00u32..=0x9FFFu32, min_len..=max_len)
                .prop_map(|codes| codes.into_iter().filter_map(char::from_u32).collect())
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(64))]

            #[test]
            fn snippets_locate_the_original_character(
                prefix in "[İKΣς中国🌱aKi _ü𐐀]{0,64}",
                word in "[İKΣς中国🌱aKi _ü𐐀]{1,6}",
            ) {
                let text = format!("{prefix}{word}");
                let lower = word.to_lowercase();
                let expected = text.to_lowercase().find(&lower).map(|byte| {
                    text.char_indices()
                        .take_while(|(i, _)| text[..*i].to_lowercase().len() <= byte)
                        .last().unwrap().0
                });
                prop_assert_eq!(match_start(&text, &lower), expected);
            }

            #[test]
            fn fts_query_never_produces_fts5_syntax_errors(q in adversarial_query_strategy()) {
                let c = Connection::open_in_memory().unwrap();
                init(&c).unwrap();
                upsert_fts(&c, 1, Some("hello world 报销流程 AND OR NOT NEAR")).unwrap();
                if let Some(expr) = fts_query(&q) {
                    let mut stmt = c
                        .prepare("SELECT rowid FROM chat_search_fts WHERE chat_search_fts MATCH ?1")
                        .unwrap();
                    let result = stmt
                        .query_map([&expr], |r| r.get::<_, i64>(0))
                        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>());
                    prop_assert!(
                        result.is_ok(),
                        "FTS5 query failed for raw={q:?} expr={expr:?}: {:?}",
                        result.err()
                    );
                }
            }

            #[test]
            fn cjk_bigrams_always_find_embedded_han_substrings(
                prefix in ".{0,32}",
                han in han_string(2, 12),
                suffix in ".{0,32}",
                start_raw in 0usize..12,
                len_raw in 2usize..=12,
            ) {
                let chars: Vec<char> = han.chars().collect();
                let start = start_raw % (chars.len() - 1);
                let max_len = chars.len() - start;
                let sub_len = 2 + (len_raw - 2) % (max_len - 1).max(1);
                let sub: String = chars[start..start + sub_len].iter().collect();
                let doc = format!("{prefix}{han}{suffix}");

                let c = Connection::open_in_memory().unwrap();
                init(&c).unwrap();
                upsert_fts(&c, 42, Some(&doc)).unwrap();

                let expr = fts_query(&sub);
                prop_assert!(expr.is_some(), "expected FTS expression for CJK substring {sub:?}");
                let hits: Vec<i64> = c
                    .prepare("SELECT rowid FROM chat_search_fts WHERE chat_search_fts MATCH ?1")
                    .unwrap()
                    .query_map([expr.unwrap()], |r| r.get(0))
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap();
                prop_assert!(
                    hits.contains(&42),
                    "expected rowid 42 for sub={sub:?} in doc={doc:?}, got {hits:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn non_codex_fork_and_compact_fallback_summaries_are_searchable_without_duplicating_normal_turns(
    ) {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','ClaudeBot','claude','/tmp')",
            [],
        )
        .unwrap();

        let add_output = |c: &Connection,
                          ev_id: i64,
                          task: &str,
                          thread: &str,
                          origin: &str,
                          data: Value| {
            c.execute(
                "INSERT OR IGNORE INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,'b','prompt','completed',?1)",
                [task],
            )
            .unwrap();
            if !thread.is_empty() {
                c.execute(
                    "INSERT OR IGNORE INTO thread_tasks(task_id,thread_id) VALUES(?1,?2)",
                    [task, thread],
                )
                .unwrap();
            }
            c.execute(
                "INSERT OR IGNORE INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin)
                 VALUES(?1,'b',?1,?1,'{}','fresh','',?2)",
                [task, origin],
            )
            .unwrap();
            c.execute(
                "INSERT INTO events(id,task_id,kind,data) VALUES(?1,?2,'output',?3)",
                rusqlite::params![ev_id, task, data.to_string()],
            )
            .unwrap();
            bot_workbench::record(c, task, ev_id).unwrap();
        };

        // 1. Normal Claude turn emits both assistant and result events -> must match only ONCE.
        add_output(
            &c,
            1,
            "t-normal",
            "",
            "user",
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"UniqueNormalReply done"}]}}),
        );
        add_output(
            &c,
            2,
            "t-normal",
            "",
            "user",
            json!({"type":"result","subtype":"success","is_error":false,"result":"UniqueNormalReply done"}),
        );

        // 2. Non-Codex fork seed emits ONLY a result event with origin='handoff'.
        add_output(
            &c,
            3,
            "t-fork",
            "fork-1",
            "handoff",
            json!({"type":"result","subtype":"success","is_error":false,"result":"## Fork summary\nForkSeedMarker details"}),
        );

        // 3. Non-Codex compaction fallback emits ONLY a result event with compact_fallback=true.
        add_output(
            &c,
            4,
            "t-compact",
            "",
            "compact",
            json!({"type":"result","subtype":"success","is_error":false,"compact_fallback":true,"result":"## Compaction\nCompactFallbackMarker details"}),
        );

        // 4. Error result on handoff/compact must NOT be indexed or returned.
        add_output(
            &c,
            5,
            "t-err",
            "",
            "handoff",
            json!({"type":"result","subtype":"error","is_error":true,"result":"ErrorResultMarker"}),
        );

        assert!(sync_index_step(&c, SYNC_BATCH_SIZE).unwrap());
        for fts in [false, true] {
            let run = |q| scan_with_sync(&c, q, &Scope::default(), &LISTED, fts).unwrap();
            assert_eq!(run("UniqueNormalReply").len(), 1, "fts={fts}");
            assert_eq!(run("ForkSeedMarker").len(), 1, "fts={fts}");
            assert_eq!(run("CompactFallbackMarker").len(), 1, "fts={fts}");
            assert!(run("ErrorResultMarker").is_empty(), "fts={fts}");
        }

        let app = crate::app(c);
        let Json(fork_hits) = in_chat(
            State(app.clone()),
            Path("b".into()),
            HeaderMap::new(),
            Query(InChat {
                q: "ForkSeedMarker".into(),
                thread: "fork-1".into(),
            }),
        )
        .await
        .unwrap();
        assert_eq!(fork_hits["hits"].as_array().unwrap().len(), 1);
        assert_eq!(fork_hits["hits"][0]["task_id"], "t-fork");

        let Json(compact_hits) = in_chat(
            State(app),
            Path("b".into()),
            HeaderMap::new(),
            Query(InChat {
                q: "CompactFallbackMarker".into(),
                thread: String::new(),
            }),
        )
        .await
        .unwrap();
        assert_eq!(compact_hits["hits"].as_array().unwrap().len(), 1);
        assert_eq!(compact_hits["hits"][0]["task_id"], "t-compact");
    }

    #[tokio::test]
    async fn replies_dedup_by_newest_hit_and_in_chat_finds_infixes_beside_prefixes() {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','claude','/tmp')",
            [],
        )
        .unwrap();

        // 1. Same assistant reply (`message.id = "m-grow"`) stored twice:
        // the earlier snapshot matches a prefix, the newer one an infix.
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t-grow','b','ask','completed','kg')",
            [],
        )
        .unwrap();
        let snap1 = json!({"type":"assistant","message":{"id":"m-grow","content":[{"type":"text","text":"bar prefix"}]}});
        let snap2 = json!({"type":"assistant","message":{"id":"m-grow","content":[{"type":"text","text":"foobar infix"}]}});
        for (ev_id, data) in [(1, snap1), (2, snap2)] {
            c.execute(
                "INSERT INTO events(id,task_id,kind,data) VALUES(?1,'t-grow','output',?2)",
                rusqlite::params![ev_id, data.to_string()],
            )
            .unwrap();
            bot_workbench::record(&c, "t-grow", ev_id).unwrap();
        }
        assert!(sync_index_step(&c, SYNC_BATCH_SIZE).unwrap());
        let hits = scan_with_sync(&c, "bar", &Scope::default(), &LISTED, true).unwrap();
        assert_eq!(hits.len(), 1, "expected 1 deduped hit, got {hits:?}");
        assert_eq!(hits[0]["text"], "foobar infix");

        // 2. In-chat search lists every match: an indexed prefix does not hide a newer infix.
        c.execute_batch(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES
               ('t-idx','b','Quartz indexed 100%_ 石英','completed','ki'),
               ('t-unidx','b','Quartz unindexed','completed','ku');
             INSERT INTO events(id,task_id,kind,data) VALUES(3,'t-idx','output','{}'),(4,'t-unidx','output','{}');",
        )
        .unwrap();
        bot_workbench::record(&c, "t-idx", 3).unwrap();
        bot_workbench::record(&c, "t-unidx", 4).unwrap();
        // Out of FTS while `chat_search_state` is caught up, so only the literal scan can find it.
        delete_task(&c, "t-unidx").unwrap();

        let app = crate::app(c);
        let run_in_chat = |q: &str| {
            in_chat(
                State(app.clone()),
                Path("b".into()),
                HeaderMap::new(),
                Query(InChat {
                    q: q.into(),
                    thread: String::new(),
                }),
            )
        };
        // "indexed" is a word of one message and the end of a word in the other.
        for q in ["quartz", "indexed"] {
            let Json(found) = run_in_chat(q).await.unwrap();
            let tasks: Vec<&str> = found["hits"]
                .as_array()
                .unwrap()
                .iter()
                .map(|h| h["task_id"].as_str().unwrap())
                .collect();
            assert_eq!(tasks, ["t-idx", "t-unidx"], "{q}");
        }

        // The same holds when both matches are infixes.
        let Json(infix) = run_in_chat("uartz").await.unwrap();
        let infix_tasks: Vec<&str> = infix["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["task_id"].as_str().unwrap())
            .collect();
        assert_eq!(infix_tasks, ["t-idx", "t-unidx"]);

        // Punctuation and CJK queries keep working.
        let Json(punct) = run_in_chat("%_").await.unwrap();
        assert_eq!(punct["hits"].as_array().unwrap().len(), 1);
        let Json(cjk) = run_in_chat("石英").await.unwrap();
        assert_eq!(cjk["hits"].as_array().unwrap().len(), 1);
    }
}
