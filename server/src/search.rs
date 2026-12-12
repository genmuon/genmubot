//! Finding words across past chats, Space files, Bot memory/persona/skills, and widgets.
use crate::attachments::workspace_files as workspace_fs;
use crate::{bot_config, quota, runner, space, ApiError, ApiResult, App, StatusCode};
use axum::{
    extract::{Query, State},
    http::HeaderMap,
    Json,
};
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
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

const INDEX_TOKEN_CAP: usize = 64_000;
const ASCII_WORD_CAP: usize = 256;
const QUERY_TOKEN_CAP: usize = 32;
const SYNC_BATCH_SIZE: usize = 500;
const SYNC_MAX_BATCHES_PER_CALL: usize = 4;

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
}

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS chat_search_fts USING fts5(tokens, tokenize='unicode61 remove_diacritics 0');
         CREATE TABLE IF NOT EXISTS chat_search_state(
             id INTEGER PRIMARY KEY CHECK(id=1),
             last_entry_id INTEGER NOT NULL DEFAULT 0,
             last_message_rowid INTEGER NOT NULL DEFAULT 0
         );
         INSERT OR IGNORE INTO chat_search_state(id, last_entry_id, last_message_rowid) VALUES(1, 0, 0);",
    )
}

/// Tokenize text for the FTS5 chat index:
/// - Lowercased ASCII alphanumeric words
/// - 2-char sliding bigrams across contiguous non-ASCII alphanumeric runs (plus trailing char so
///   single-char prefix queries match the tail; single-char runs emit the char itself)
/// - Deduplicates adjacent identical tokens and caps total emitted chars at `INDEX_TOKEN_CAP`.
pub fn tokenize_for_index(text: &str) -> String {
    let mut out = String::new();
    let mut out_chars = 0usize;
    let mut prev = String::new();
    let mut push_token = |tok: &str| -> bool {
        if tok.is_empty() || tok == prev {
            return true;
        }
        let tok_chars = tok.chars().count();
        let needed = if out.is_empty() {
            tok_chars
        } else {
            tok_chars + 1
        };
        if out_chars + needed > INDEX_TOKEN_CAP {
            return false;
        }
        if !out.is_empty() {
            out.push(' ');
            out_chars += 1;
        }
        out.push_str(tok);
        out_chars += tok_chars;
        prev.clear();
        prev.push_str(tok);
        true
    };

    let mut chars = text.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_ascii_alphanumeric() {
            let mut word = String::new();
            while let Some(&c) = chars.peek() {
                if !c.is_ascii_alphanumeric() {
                    break;
                }
                if word.len() < ASCII_WORD_CAP {
                    word.push(c.to_ascii_lowercase());
                }
                chars.next();
            }
            if !push_token(&word) {
                break;
            }
        } else if ch.is_alphanumeric() {
            let mut run = Vec::new();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_alphanumeric() || !c.is_alphanumeric() {
                    break;
                }
                for lc in c.to_lowercase() {
                    run.push(lc);
                }
                chars.next();
            }
            if run.len() == 1 {
                let s: String = run.into_iter().collect();
                if !push_token(&s) {
                    break;
                }
            } else if run.len() >= 2 {
                let mut buf = String::with_capacity(8);
                let mut capped = false;
                for w in run.windows(2) {
                    buf.clear();
                    buf.push(w[0]);
                    buf.push(w[1]);
                    if !push_token(&buf) {
                        capped = true;
                        break;
                    }
                }
                if capped {
                    break;
                }
                if let Some(&last) = run.last() {
                    buf.clear();
                    buf.push(last);
                    if !push_token(&buf) {
                        break;
                    }
                }
            }
        } else {
            chars.next();
        }
    }
    out
}

/// Build an FTS5 `MATCH` expression from `q`, or `None` if `q` has no indexable tokens (e.g. pure
/// punctuation or emoji) so callers fall back to the exact `LIKE` scan.
fn fts_query(q: &str) -> Option<String> {
    let mut terms: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push_term = |term: String| {
        if terms.len() < QUERY_TOKEN_CAP && seen.insert(term.clone()) {
            terms.push(term);
        }
    };

    let mut chars = q.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_ascii_alphanumeric() {
            let mut word = String::new();
            while let Some(&c) = chars.peek() {
                if !c.is_ascii_alphanumeric() {
                    break;
                }
                if word.len() < ASCII_WORD_CAP {
                    word.push(c.to_ascii_lowercase());
                }
                chars.next();
            }
            if !word.is_empty() {
                push_term(format!("\"{word}\"*"));
            }
        } else if ch.is_alphanumeric() {
            let mut run = Vec::new();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_alphanumeric() || !c.is_alphanumeric() {
                    break;
                }
                for lc in c.to_lowercase() {
                    run.push(lc);
                }
                chars.next();
            }
            if run.len() == 1 {
                let s: String = run.into_iter().collect();
                push_term(format!("\"{s}\"*"));
            } else if run.len() >= 2 {
                for w in run.windows(2) {
                    let mut bg = String::with_capacity(8);
                    bg.push(w[0]);
                    bg.push(w[1]);
                    push_term(format!("\"{bg}\""));
                }
            }
        } else {
            chars.next();
        }
    }

    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

fn entry_spoken_text(
    kind: &str,
    user_content: Option<String>,
    event_kind: Option<&str>,
    event_data: Option<&str>,
) -> Option<String> {
    if kind == "user_message" {
        user_content
    } else if event_kind == Some("output") {
        event_data.and_then(spoken)
    } else {
        None
    }
}

fn upsert_fts(c: &Connection, entry_id: i64, text: Option<&str>) -> rusqlite::Result<()> {
    c.prepare_cached("DELETE FROM chat_search_fts WHERE rowid=?1")?
        .execute([entry_id])?;
    if let Some(tokens) = text
        .map(tokenize_for_index)
        .filter(|tokens| !tokens.is_empty())
    {
        c.prepare_cached("INSERT INTO chat_search_fts(rowid,tokens) VALUES(?1,?2)")?
            .execute(rusqlite::params![entry_id, tokens])?;
    }
    Ok(())
}

/// Index (or re-index) one `bot_chat_entries` row into `chat_search_fts`.
pub fn index_entry(c: &Connection, entry_id: i64) -> rusqlite::Result<()> {
    let row: Option<(Option<String>, Option<i64>)> = c
        .prepare_cached(
            "SELECT ce.kind,
                    CASE WHEN json_extract(bm.payload,'$.hidden') IS NULL
                         THEN COALESCE(json_extract(bm.payload,'$.display_content'), ce.content)
                         ELSE NULL END,
                    e.kind,
                    e.data,
                    bm.rowid
             FROM bot_chat_entries ce
             LEFT JOIN bot_messages bm ON bm.task_id=ce.task_id AND ce.kind='user_message'
             LEFT JOIN events e ON e.id=ce.event_id
             WHERE ce.id=?1",
        )?
        .query_row([entry_id], |r| {
            let kind: String = r.get(0)?;
            let content: Option<String> = r.get(1)?;
            let event_kind: Option<String> = r.get(2)?;
            let event_data: Option<String> = r.get(3)?;
            let msg_rowid: Option<i64> = r.get(4)?;
            Ok((
                entry_spoken_text(&kind, content, event_kind.as_deref(), event_data.as_deref()),
                msg_rowid,
            ))
        })
        .optional()?;
    let (text, msg_rowid) = row.unwrap_or((None, None));
    upsert_fts(c, entry_id, text.as_deref())?;
    // Advance high-water marks only when there are no unindexed earlier rows.
    c.prepare_cached(
        "UPDATE chat_search_state
         SET last_entry_id=?1
         WHERE id=1
           AND last_entry_id<?1
           AND NOT EXISTS (
               SELECT 1 FROM bot_chat_entries
               WHERE id>last_entry_id AND id<?1
           )",
    )?
    .execute([entry_id])?;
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

/// Process at most `limit` unindexed `bot_chat_entries` / `bot_messages` rows in one short
/// transaction. Returns `true` when `chat_search_fts` is fully caught up.
pub fn sync_index_step(c: &Connection, limit: usize) -> rusqlite::Result<bool> {
    if limit == 0 {
        return Ok(false);
    }
    let (last_entry_id, last_message_rowid): (i64, i64) = c.query_row(
        "SELECT last_entry_id, last_message_rowid FROM chat_search_state WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let max_entry_id: i64 = c.query_row(
        "SELECT COALESCE(MAX(id), 0) FROM bot_chat_entries",
        [],
        |r| r.get(0),
    )?;
    let max_message_rowid: i64 = c.query_row(
        "SELECT COALESCE(MAX(rowid), 0) FROM bot_messages",
        [],
        |r| r.get(0),
    )?;
    if max_entry_id <= last_entry_id && max_message_rowid <= last_message_rowid {
        return Ok(true);
    }
    let tx = c.unchecked_transaction()?;
    let mut new_entry_id = last_entry_id;
    let mut new_message_rowid = last_message_rowid;
    let mut used = 0usize;

    if max_entry_id > last_entry_id {
        let mut stmt = tx.prepare(
            "SELECT ce.id,
                    ce.kind,
                    CASE WHEN json_extract(bm.payload,'$.hidden') IS NULL
                         THEN COALESCE(json_extract(bm.payload,'$.display_content'), ce.content)
                         ELSE NULL END,
                    e.kind,
                    e.data
             FROM bot_chat_entries ce
             LEFT JOIN bot_messages bm ON bm.task_id=ce.task_id AND ce.kind='user_message'
             LEFT JOIN events e ON e.id=ce.event_id
             WHERE ce.id>?1
             ORDER BY ce.id ASC
             LIMIT ?2",
        )?;
        let mut rows = stmt.query(rusqlite::params![last_entry_id, limit as i64])?;
        let mut cursor = last_entry_id;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let kind: String = r.get(1)?;
            let content: Option<String> = r.get(2)?;
            let event_kind: Option<String> = r.get(3)?;
            let event_data: Option<String> = r.get(4)?;
            let text =
                entry_spoken_text(&kind, content, event_kind.as_deref(), event_data.as_deref());
            upsert_fts(&tx, id, text.as_deref())?;
            cursor = id;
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
                    ce.id,
                    CASE WHEN json_extract(bm.payload,'$.hidden') IS NULL
                         THEN COALESCE(json_extract(bm.payload,'$.display_content'), ce.content)
                         ELSE NULL END,
                    (json_extract(bm.payload,'$.display_content') IS NOT NULL
                     OR json_extract(bm.payload,'$.hidden') IS NOT NULL)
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
            let entry_id: Option<i64> = r.get(1)?;
            let content: Option<String> = r.get(2)?;
            let needs_reindex: bool = r.get(3)?;
            if let Some(id) = entry_id.filter(|&id| id <= last_entry_id && needs_reindex) {
                upsert_fts(&tx, id, content.as_deref())?;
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
    let (last_entry_id, last_message_rowid): (i64, i64) = c.query_row(
        "SELECT last_entry_id, last_message_rowid FROM chat_search_state WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let max_entry_id: i64 = c.query_row(
        "SELECT COALESCE(MAX(id), 0) FROM bot_chat_entries",
        [],
        |r| r.get(0),
    )?;
    let max_message_rowid: i64 = c.query_row(
        "SELECT COALESCE(MAX(rowid), 0) FROM bot_messages",
        [],
        |r| r.get(0),
    )?;
    Ok(max_entry_id <= last_entry_id && max_message_rowid <= last_message_rowid)
}

/// Catch up `chat_search_fts` in bounded lock/yield chunks so cold-start backfill on a large DB
/// never holds `a.db.lock()` across the whole table. Returns `true` when caught up.
fn sync_index_chunked(a: &App) -> rusqlite::Result<bool> {
    if is_index_caught_up(&a.read_db())? {
        return Ok(true);
    }
    for batch in 0..SYNC_MAX_BATCHES_PER_CALL {
        let done = {
            let c = a.db.lock().unwrap();
            sync_index_step(&c, SYNC_BATCH_SIZE)?
        };
        if done {
            return Ok(true);
        }
        if batch + 1 < SYNC_MAX_BATCHES_PER_CALL {
            std::thread::yield_now();
        }
    }
    Ok(false)
}

fn pattern(text: &str) -> String {
    let text = text
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{text}%")
}

/// What the chat shows for an event, or None for tool calls and the like.
pub fn spoken(data: &str) -> Option<String> {
    let v: Value = serde_json::from_str(data).ok()?;
    // `type == "result"` is a terminal summary (not an incremental spoken message); callers
    // like `export` and `bookmarks` handle non-error `result` events explicitly as fallbacks.
    if v["type"] == "result" {
        return None;
    }
    runner::final_reply("codex", &v)
        .or_else(|| (v["type"] == "assistant").then(|| bot_config::display_text(&v))?)
}

/// Find the char index of `q_lower` (already lowercased) in `text` using full Unicode
/// case-folding, returning a char offset into `text` even when case-folding changes byte length.
fn find_char_index_case_insensitive(text: &str, q_lower: &str) -> Option<usize> {
    let lower = text.to_lowercase();
    let byte_at = lower.find(q_lower)?;
    let mut lower_bytes = 0usize;
    for (char_idx, ch) in text.chars().enumerate() {
        if lower_bytes >= byte_at {
            return Some(char_idx);
        }
        lower_bytes += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
    }
    Some(text.chars().count())
}

/// Extract a single-line snippet around the first Unicode case-insensitive occurrence of `q`.
fn snippet(text: &str, q: &str, window: &Window) -> Option<String> {
    let before = find_char_index_case_insensitive(text, &q.to_lowercase())?;
    let start_char = before.saturating_sub(window.before);
    let shown: String = text.chars().skip(start_char).take(window.shown).collect();
    let line = bot_config::plain(&shown);
    Some(if start_char > 0 {
        format!("…{line}")
    } else {
        line
    })
}

/// Compact single-line snippet for Space and memory files (full Unicode case-insensitive match).
fn document_snippet(text: &str, q: &str) -> Option<String> {
    let words = q.to_lowercase();
    let by_line = text.lines().find_map(|line| {
        let lower = line.to_lowercase();
        let at = lower.find(&words)?;
        let before = lower[..at].chars().count();
        let chars: Vec<char> = line.trim_end().chars().collect();
        let start = before.saturating_sub(LISTED.before).min(chars.len());
        let end = (start + LISTED.shown).min(chars.len());
        let shown: String = chars[start..end].iter().collect();
        let plain = bot_config::plain(&shown);
        let mut out = if start > 0 {
            format!("…{plain}")
        } else {
            plain
        };
        if end < chars.len() {
            out.push('…');
        }
        Some(out)
    });
    by_line.or_else(|| snippet(text, q, &LISTED))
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
fn find(a: &crate::App, c: &Connection, q: &str) -> rusqlite::Result<Vec<Value>> {
    scan(a, c, q, &Scope::default(), &LISTED)
}

/// Which chats a search reads: one Bot's only, without one run, and without the special Bots'.
#[derive(Default)]
struct Scope<'a> {
    bot: Option<&'a str>,
    task: Option<&'a str>,
    thread: Option<&'a str>,
    unspecial: bool,
}

/// The `chat_search` tool: what the owner said before with any of their Bots, in any tab or
/// session, so a new chat finds what another Bot did. A Bot from the market and a special Bot
/// read only their own, and no other Bot reads a special Bot's. The run that asks is left out, or
/// its own question would be the first hit.
pub fn recall(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    task: &str,
    q: &str,
) -> Result<Value, String> {
    let q = q.trim();
    if q.is_empty() || q.len() > 200 {
        return Err("Give one word or short phrase to search for".into());
    }
    let failed = |_| "Could not search chats".to_string();
    // The team Bots' workbench holds Bots shared with different scopes and members' private chats.
    let shared = a.hooks.policy().shared(a);
    let alone = shared
        || crate::market::traded(c, bot).is_some()
        || crate::special::is(c, bot).map_err(failed)?;
    let thread = shared
        .then(|| crate::bot_workbench::thread_of(c, task).map_err(failed))
        .transpose()?;
    let scope = Scope {
        bot: alone.then_some(bot),
        task: Some(task),
        thread: thread.as_deref(),
        unspecial: true,
    };
    let hits = scan(a, c, q, &scope, &RECALLED).map_err(failed)?;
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

#[allow(clippy::too_many_arguments)]
fn collect_hits(
    c: &Connection,
    mut rows: rusqlite::Rows<'_>,
    q: &str,
    sleeping: &[String],
    scope: &Scope,
    window: &Window,
    hits: &mut Vec<Value>,
    seen: &mut HashSet<i64>,
) -> rusqlite::Result<()> {
    if hits.len() >= window.hits {
        return Ok(());
    }
    while let Some(r) = rows.next()? {
        let entry_id: i64 = r.get(0)?;
        if seen.contains(&entry_id) {
            continue;
        }
        let bot: String = r.get(1)?;
        if sleeping.contains(&bot)
            || (scope.unspecial && scope.bot != Some(&bot) && crate::special::is(c, &bot)?)
        {
            continue;
        }
        let event: Option<String> = r.get(5)?;
        let text = match (&event, r.get::<_, Option<String>>(6)?) {
            (Some(kind), Some(data)) if kind == "output" => spoken(&data),
            (Some(_), _) => None,
            (None, _) => r.get(3)?,
        };
        let Some(text) = text.and_then(|text| snippet(&text, q, window)) else {
            continue;
        };
        let user = r.get::<_, String>(2)? == "user_message";
        seen.insert(entry_id);
        hits.push(json!({
            "entry_id": entry_id,
            "bot_id": bot,
            "bot": r.get::<_, String>(8)?,
            "from": if user { "user" } else { "bot" },
            "text": text,
            "created_at": r.get::<_, String>(4)?,
            // The tab to open it in. A group has only one; its member's turn ran in another.
            "thread": if crate::rooms::is_room(c, &bot)? {
                String::new()
            } else {
                crate::bot_workbench::thread_of(c, &r.get::<_, String>(7)?)?
            },
        }));
        if hits.len() >= window.hits {
            break;
        }
    }
    Ok(())
}

fn scan_like(
    c: &Connection,
    q: &str,
    sleeping: &[String],
    scope: &Scope,
    window: &Window,
    hits: &mut Vec<Value>,
    seen: &mut HashSet<i64>,
) -> rusqlite::Result<()> {
    let content = "COALESCE(json_extract(bm.payload,'$.display_content'),ce.content)";
    let thread_expr = crate::bot_workbench::thread_sql("ce.task_id");
    let encoded = serde_json::to_string(q).expect("A string serializes");
    let mut query = c.prepare(&format!(
        "SELECT ce.id,ce.bot_id,ce.kind,{content},ce.created_at,e.kind,e.data,ce.task_id,b.name
         FROM bot_chat_entries ce
         JOIN bots b ON b.id=ce.bot_id
         LEFT JOIN bot_messages bm ON bm.task_id=ce.task_id AND ce.kind='user_message'
         LEFT JOIN events e ON e.id=ce.event_id
         LEFT JOIN bot_metadata m ON m.bot_id=ce.bot_id
         WHERE m.deleted_at IS NULL
           AND (ce.kind<>'user_message' OR json_extract(bm.payload,'$.hidden') IS NULL)
           AND (?3 IS NULL OR ce.bot_id=?3)
           AND (?4 IS NULL OR ce.task_id<>?4)
           AND (?5 IS NULL OR {thread_expr}=?5)
           AND ((ce.kind='user_message' AND {content} LIKE ?1 ESCAPE '\\')
             OR (e.kind='output' AND e.data LIKE ?2 ESCAPE '\\'))
         ORDER BY ce.id DESC"
    ))?;
    let rows = query.query(rusqlite::params![
        pattern(q),
        pattern(&encoded[1..encoded.len() - 1]),
        scope.bot,
        scope.task,
        scope.thread,
    ])?;
    collect_hits(c, rows, q, sleeping, scope, window, hits, seen)
}

fn scan_with_sync(
    a: &crate::App,
    c: &Connection,
    q: &str,
    scope: &Scope,
    window: &Window,
    fts_ready: bool,
) -> rusqlite::Result<Vec<Value>> {
    let sleeping = quota::sleeping(a, c)?;
    let content = "COALESCE(json_extract(bm.payload,'$.display_content'),ce.content)";
    let thread_expr = crate::bot_workbench::thread_sql("ce.task_id");
    let mut hits = Vec::new();
    let mut seen = HashSet::new();
    if let Some(match_expr) = fts_ready.then(|| fts_query(q)).flatten() {
        let mut query = c.prepare(&format!(
            "SELECT ce.id,ce.bot_id,ce.kind,{content},ce.created_at,e.kind,e.data,ce.task_id,b.name
             FROM chat_search_fts
             JOIN bot_chat_entries ce ON ce.id=chat_search_fts.rowid
             JOIN bots b ON b.id=ce.bot_id
             LEFT JOIN bot_messages bm ON bm.task_id=ce.task_id AND ce.kind='user_message'
             LEFT JOIN events e ON e.id=ce.event_id
             LEFT JOIN bot_metadata m ON m.bot_id=ce.bot_id
             WHERE chat_search_fts MATCH ?1
               AND m.deleted_at IS NULL
               AND (ce.kind<>'user_message' OR json_extract(bm.payload,'$.hidden') IS NULL)
               AND (?2 IS NULL OR ce.bot_id=?2)
               AND (?3 IS NULL OR ce.task_id<>?3)
               AND (?4 IS NULL OR {thread_expr}=?4)
             ORDER BY chat_search_fts.rowid DESC"
        ))?;
        let rows = query.query(rusqlite::params![
            match_expr,
            scope.bot,
            scope.task,
            scope.thread,
        ])?;
        collect_hits(c, rows, q, &sleeping, scope, window, &mut hits, &mut seen)?;
        // FTS ASCII terms are prefix-only; supplement with LIKE when ASCII infix matches could fill remaining slots.
        if hits.len() < window.hits && q.chars().any(|ch| ch.is_ascii_alphanumeric()) {
            let before = hits.len();
            scan_like(c, q, &sleeping, scope, window, &mut hits, &mut seen)?;
            if hits.len() > before {
                hits.sort_by(|a, b| b["entry_id"].as_i64().cmp(&a["entry_id"].as_i64()));
            }
        }
        return Ok(hits);
    }
    // Cold-start backfill still in progress or queries with no indexable tokens fall back to LIKE.
    scan_like(c, q, &sleeping, scope, window, &mut hits, &mut seen)?;
    Ok(hits)
}

fn scan(
    a: &crate::App,
    c: &Connection,
    q: &str,
    scope: &Scope,
    window: &Window,
) -> rusqlite::Result<Vec<Value>> {
    let fts_ready = sync_index_step(c, SYNC_BATCH_SIZE)?;
    scan_with_sync(a, c, q, scope, window, fts_ready)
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

struct SpaceWalker<'a> {
    q: &'a str,
    q_lower: String,
    hits: Vec<Value>,
    looks: usize,
}

impl<'a> SpaceWalker<'a> {
    fn new(q: &'a str) -> Self {
        Self {
            q,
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
        let name_or_path_match = name.to_lowercase().contains(&self.q_lower)
            || match_path.to_lowercase().contains(&self.q_lower);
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
                if let Some(snip) = document_snippet(&text, self.q) {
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

fn collect_bot_outputs_target(
    a: &App,
    c: &Connection,
    bot_id: &str,
) -> rusqlite::Result<Option<PathBuf>> {
    let active: bool = c.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM bots b
             LEFT JOIN bot_metadata m ON m.bot_id=b.id
             WHERE b.id=?1 AND m.deleted_at IS NULL
         )",
        [bot_id],
        |r| r.get(0),
    )?;
    if !active
        || crate::special::is(c, bot_id)?
        || quota::sleeping(a, c)?.iter().any(|id| id == bot_id)
    {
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
    a: &App,
    c: &Connection,
    bot_id: Option<&str>,
) -> rusqlite::Result<(Option<String>, Vec<MemoryBot>)> {
    let shared = if bot_id.is_none() {
        Some(crate::memory::shared_text(c)?)
    } else {
        None
    };
    let sleeping = quota::sleeping(a, c)?;
    let mut stmt = c.prepare(
        "SELECT b.id, b.name
         FROM bots b
         JOIN managed_bot_workspaces w ON w.bot_id=b.id
         LEFT JOIN bot_metadata m ON m.bot_id=b.id
         WHERE m.deleted_at IS NULL AND (?1 IS NULL OR b.id=?1)
         ORDER BY b.created_at, b.id",
    )?;
    let rows = stmt
        .query_map([bot_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut bots = Vec::new();
    for (id, name) in rows {
        if sleeping.contains(&id) || crate::special::is(c, &id)? {
            continue;
        }
        let memory_path = crate::memory::hidden(c, &id, false).ok();
        let persona_path = crate::memory::hidden(c, &id, true).ok();
        let skills_dir = if crate::market::traded(c, &id).is_none() {
            crate::memory::file(c, &id, "skills").ok()
        } else {
            None
        };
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
        if let Some(snip) = document_snippet(&shared_text, q) {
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
            if let Some(snip) = document_snippet(&text, q) {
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
            if let Some(snip) = document_snippet(&text, q) {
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
                let matched_snip = document_snippet(&text, q).or_else(|| {
                    name.to_lowercase()
                        .contains(&q_lower)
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

fn search_widgets(
    a: &App,
    c: &Connection,
    q: &str,
    bot_id: Option<&str>,
) -> rusqlite::Result<Vec<Value>> {
    let frozen = quota::inactive(a, c, quota::Kind::Island)?;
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
        if frozen.contains(&id) {
            continue;
        }
        let name: String = r.get(1)?;
        let emoji: Option<String> = r.get(2)?;
        let kind: Option<String> = r.get(3)?;
        let bot: String = r.get(4)?;
        if !bot.is_empty() && crate::special::is(c, &bot)? {
            continue;
        }
        let matches = name.to_lowercase().contains(&q_lower)
            || kind
                .as_deref()
                .is_some_and(|k| k.to_lowercase().contains(&q_lower));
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
    let want_chat = matches!(scope_name, "all" | "chat");
    let want_space = matches!(scope_name, "all" | "space");
    let want_memory = matches!(scope_name, "all" | "memory");
    let want_widgets = matches!(scope_name, "all" | "widgets");
    let mut bot_id = s
        .bot_id
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    if a.hooks.policy().shared(&a) {
        if let Some(id) = bot_id.as_deref() {
            if !a.hooks.policy().central_bot_allowed(&headers, id) {
                return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into()));
            }
        } else if let Some(pinned) = a.hooks.policy().central_bot_header(&headers) {
            bot_id = Some(pinned.to_owned());
        }
    }

    let app_bg = a.clone();
    let (hits, space_hits, memory_hits, widgets) =
        tokio::task::spawn_blocking(move || -> rusqlite::Result<_> {
            let fts_ready = if want_chat {
                sync_index_chunked(&app_bg)?
            } else {
                true
            };
            let (hits, widgets, memory_targets, bot_outputs_dir) = {
                let c = app_bg.read_db();
                let hits = if want_chat {
                    let scope = Scope {
                        bot: bot_id.as_deref(),
                        ..Default::default()
                    };
                    scan_with_sync(&app_bg, &c, &q, &scope, &LISTED, fts_ready)?
                } else {
                    Vec::new()
                };
                let widgets = if want_widgets {
                    search_widgets(&app_bg, &c, &q, bot_id.as_deref())?
                } else {
                    Vec::new()
                };
                let memory_targets = if want_memory {
                    Some(collect_memory_targets(&app_bg, &c, bot_id.as_deref())?)
                } else {
                    None
                };
                let bot_outputs_dir = if want_space {
                    bot_id
                        .as_deref()
                        .map(|id| collect_bot_outputs_target(&app_bg, &c, id))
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
    fn finds_what_the_chat_shows_and_nothing_else() {
        let a = crate::solo_app();
        let c = fixture();
        let hits = find(&a, &c, "天气").unwrap();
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
    fn a_short_display_label_is_searchable_without_the_template_instructions() {
        let a = crate::solo_app();
        let c = fixture();
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
             VALUES('m','b','m','t',?1,'fresh','')",
            [json!({"display_content":"用「比赛」模板做一个挂件"}).to_string()],
        )
        .unwrap();
        assert_eq!(
            find(&a, &c, "比赛").unwrap()[0]["text"],
            "用「比赛」模板做一个挂件"
        );
        assert!(find(&a, &c, "查一下").unwrap().is_empty());
    }

    #[test]
    fn wildcards_quotes_and_ascii_case_are_taken_literally() {
        let a = crate::solo_app();
        let c = fixture();
        assert_eq!(find(&a, &c, "%_").unwrap().len(), 1);
        assert_eq!(find(&a, &c, "a%b").unwrap().len(), 0);
        assert_eq!(find(&a, &c, "\"引号\"").unwrap().len(), 1);
        assert_eq!(find(&a, &c, "HELLO").unwrap().len(), 1);
        // A word only in the JSON around the text is not a hit.
        assert_eq!(find(&a, &c, "agent_message").unwrap().len(), 0);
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

        let huge = "天气预报".repeat(25_000);
        let capped = tokenize_for_index(&huge);
        assert!(capped.chars().count() <= INDEX_TOKEN_CAP);
    }

    #[test]
    fn fts_bigram_index_handles_mixed_single_char_fts_keywords_and_deletion() {
        let a = crate::solo_app();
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
        assert_eq!(find(&a, &c, "OR NOT AND").unwrap().len(), 1);
        // Mixed English + CJK bigram query.
        assert_eq!(find(&a, &c, "Rust编程").unwrap().len(), 1);
        // Single CJK char at head or tail of a run.
        assert!(!find(&a, &c, "晴").unwrap().is_empty());
        assert!(!find(&a, &c, "气").unwrap().is_empty());
        // Prefix English match.
        assert_eq!(find(&a, &c, "Clau").unwrap().len(), 1);

        // Verify FTS table actually holds indexed rows and delete_task removes them.
        let before: i64 = c
            .query_row("SELECT count(*) FROM chat_search_fts", [], |r| r.get(0))
            .unwrap();
        assert!(before > 0);
        delete_task(&c, "m1").unwrap();
        c.execute("DELETE FROM bot_chat_entries WHERE task_id='m1'", [])
            .unwrap();
        assert!(find(&a, &c, "Rust编程").unwrap().is_empty());
        let after: i64 = c
            .query_row("SELECT count(*) FROM chat_search_fts", [], |r| r.get(0))
            .unwrap();
        assert!(after < before);
    }

    #[test]
    fn sync_index_backfills_unindexed_entries_and_late_display_content() {
        let a = crate::solo_app();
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
        assert_eq!(find(&a, &c, "原始").unwrap().len(), 1);

        // Late bot_messages display_content replaces the indexed tokens cleanly.
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
             VALUES('m1','b','r1','t1',?1,'fresh','')",
            [json!({"display_content":"周报汇总"}).to_string()],
        )
        .unwrap();
        assert_eq!(find(&a, &c, "周报").unwrap()[0]["text"], "周报汇总");
        assert!(find(&a, &c, "原始").unwrap().is_empty());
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
        let a = crate::solo_app();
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
        let fallback =
            scan_with_sync(&a, &c, "批次消息", &Scope::default(), &LISTED, false).unwrap();
        assert_eq!(fallback.len(), 5);

        assert!(!sync_index_step(&c, 2).unwrap());
        assert!(sync_index_step(&c, 2).unwrap());
        let indexed_all: i64 = c
            .query_row("SELECT count(*) FROM chat_search_fts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(indexed_all, 5);
        let fts_hits =
            scan_with_sync(&a, &c, "批次消息", &Scope::default(), &LISTED, true).unwrap();
        assert_eq!(fts_hits.len(), 5);
    }

    #[test]
    fn traded_bot_packaged_skills_are_not_searched() {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("traded_ws");
        std::fs::create_dir_all(ws.join("skills")).unwrap();
        std::fs::write(ws.join("MEMORY.md"), "User notes about CobaltToken").unwrap();
        std::fs::write(ws.join("AGENTS.md"), "Secret persona CobaltToken").unwrap();
        std::fs::write(
            ws.join("skills/secret-skill.md"),
            "Packaged skill CobaltToken",
        )
        .unwrap();

        c.execute_batch(&format!(
            "INSERT INTO bots(id,name,provider,project) VALUES('traded','Traded','codex','{}');
             INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('traded','{}');
             INSERT INTO market_bots(bot_id,listing_id,version,files) VALUES('traded','l1','1','[]');",
            ws.display(),
            ws.display(),
        ))
        .unwrap();

        let app = crate::solo_app();
        let (shared, bots) = collect_memory_targets(&app, &c, None).unwrap();
        let hits = search_memory_files("CobaltToken", shared, bots);
        let paths: Vec<&str> = hits.iter().map(|h| h["path"].as_str().unwrap()).collect();
        assert_eq!(paths, ["bots/traded/memory"]);
    }

    #[test]
    fn hidden_messages_unicode_case_long_cjk_tail_and_ascii_infix_search() {
        let a = crate::solo_app();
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
        assert!(find(&a, &c, "绝密隐藏令牌").unwrap().is_empty());
        assert!(
            scan_with_sync(&a, &c, "绝密隐藏令牌", &Scope::default(), &LISTED, false)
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
        assert_eq!(find(&a, &c, "延迟隐藏词").unwrap().len(), 1);
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
             VALUES('mh2','b','rh2','h2','{\"hidden\":1}','fresh','')",
            [],
        )
        .unwrap();
        assert!(find(&a, &c, "延迟隐藏词").unwrap().is_empty());

        // 3. Unicode case-folding in snippet + FTS (café/Café, привет/Привет).
        c.execute_batch(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('u1','b','Café latte Привет мир','completed','ku1');
             INSERT INTO events(id,task_id,kind,data) VALUES(3,'u1','output','{}');",
        )
        .unwrap();
        bot_workbench::record(&c, "u1", 3).unwrap();
        assert_eq!(find(&a, &c, "café").unwrap().len(), 1);
        assert_eq!(find(&a, &c, "ПРИВЕТ").unwrap().len(), 1);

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
        let cjk_hits = find(&a, &c, "深海潜艇尾词").unwrap();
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
        let bot_hits = find(&a, &c, "bot").unwrap();
        assert_eq!(bot_hits.len(), 1);
        assert!(bot_hits[0]["text"].as_str().unwrap().contains("Genmubot"));
        let bar_hits = find(&a, &c, "bar").unwrap();
        assert_eq!(bar_hits.len(), 2);
        assert!(
            bar_hits[0]["entry_id"].as_i64().unwrap() > bar_hits[1]["entry_id"].as_i64().unwrap()
        );
    }

    #[test]
    fn search_widgets_excludes_deleted_and_special_bots() {
        let a = crate::solo_app();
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
        let found = search_widgets(&a, &c, "emerald", None).unwrap();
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
}
