//! Regenerate keeps the answer it replaces. The turns that answer one message are its versions:
//! one is in the chat, the others are out of it like deleted turns (`forgotten_turns`) with
//! everything they said still stored. Which one is shown only changes while it is the tab's newest
//! turn, so each version was planned while the others were out of the chat (`execution::plan`):
//! none runs in a session that holds another.
use super::*;

pub(super) fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS answer_versions(task_id TEXT PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,question TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS answers_to_question ON answer_versions(question);",
    )
}

/// The versions `task` can be exchanged for and itself, oldest first; empty when it is the only
/// one. A version that failed or was stopped is listed only while it is the one shown.
pub(super) fn versions(c: &Connection, task: &str) -> rusqlite::Result<Vec<String>> {
    let ids: Vec<String> = c
        .prepare_cached(
            "SELECT t.id FROM answer_versions mine
             JOIN answer_versions v ON v.question=mine.question
             JOIN tasks t ON t.id=v.task_id
             WHERE mine.task_id=?1 AND (t.id=?1 OR t.status='completed')
             ORDER BY t.created_at,t.rowid",
        )?
        .query_map([task], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(if ids.len() > 1 { ids } else { Vec::new() })
}

/// Whether the deleted turn `task` gave way to a version answered before it. A later version is
/// no reason to pass over `task`: that one can still be in the session before both.
pub(super) fn earlier_shown(c: &Connection, task: &str) -> rusqlite::Result<bool> {
    c.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM answer_versions mine JOIN tasks t ON t.id=mine.task_id
             JOIN answer_versions v ON v.question=mine.question
             JOIN tasks other ON other.id=v.task_id
             WHERE mine.task_id=?1 AND (other.created_at,other.rowid)<(t.created_at,t.rowid)
               AND other.id NOT IN (SELECT task_id FROM forgotten_turns))",
    )?
    .query_row([task], |r| r.get(0))
}

/// Tells the app which versions a message has. The list is right when the entry is read: a new
/// version, or another one shown, comes with new entries.
pub(super) fn attach(c: &Connection, entries: &mut [Value]) -> rusqlite::Result<()> {
    for entry in entries {
        if entry["kind"] == "user_message" && entry["event"].is_null() {
            let found = versions(c, entry["task_id"].as_str().unwrap_or_default())?;
            if !found.is_empty() {
                entry["answers"] = json!(found);
            }
        }
    }
    Ok(())
}

/// The newest turn of a tab, as the app counts it; `besides` leaves out one just sent.
fn newest(
    c: &Connection,
    bot: &str,
    thread: &str,
    besides: &str,
) -> rusqlite::Result<Option<String>> {
    c.prepare_cached(&format!(
        "SELECT t.id FROM tasks t WHERE t.bot_id=?1 AND t.id<>?3 AND t.status<>'usage' AND {}=?2
         AND NOT EXISTS(SELECT 1 FROM bot_messages m WHERE m.task_id=t.id
                 AND t.status='queued' AND json_extract(m.payload,'$.queue')=1)
         AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id=t.id)
         ORDER BY t.created_at DESC,t.rowid DESC LIMIT 1",
        threads::of("t.id")
    ))?
    .query_row(params![bot, thread, besides], |r| r.get(0))
    .optional()
}

/// `new` was just sent to answer again what `old`, the tab's newest turn, answered: `old` leaves
/// the chat in the same transaction and stays a version of the message.
pub(super) fn replace(
    c: &Connection,
    bot: &str,
    thread: &str,
    old: &str,
    new: &str,
) -> Result<(), ApiError> {
    let answered: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_messages m JOIN tasks t ON t.id=m.task_id
             WHERE m.task_id=?1 AND m.bot_id=?2 AND m.origin='user' AND t.status='completed')",
        params![old, bot],
        |r| r.get(0),
    )?;
    if !answered || newest(c, bot, thread, new)?.as_deref() != Some(old) {
        return Err(conflict("要重试的原消息已变更或不可用。"));
    }
    c.execute(
        "INSERT OR IGNORE INTO answer_versions(task_id,question) VALUES(?1,?1)",
        [old],
    )?;
    join(c, old, new)?;
    step_aside(c, bot, old)?;
    Ok(())
}

/// `task` gives way to another version: it leaves the chat like a deleted turn, with the turns it
/// was sent again for, but can come back.
fn step_aside(c: &Connection, bot: &str, task: &str) -> rusqlite::Result<()> {
    unretry(c, &execution::retry_sources(c, task)?)?;
    set_aside(c, bot, task)?;
    crate::memory::withhold(c, task)
}

/// A turn sent in place of a version (`messages::retried`) answers the same message.
pub(super) fn join(c: &Connection, old: &str, new: &str) -> rusqlite::Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO answer_versions(task_id,question)
         SELECT ?2,question FROM answer_versions WHERE task_id=?1",
        [old, new],
    )?;
    Ok(())
}

/// The shown version is deleted, and the others with it: none can be reached any more.
pub(super) fn delete(c: &Connection, task: &str) -> rusqlite::Result<()> {
    for id in versions(c, task)? {
        crate::memory::drop_shared(c, &id)?;
    }
    c.execute(
        "DELETE FROM answer_versions WHERE question=(SELECT question FROM answer_versions WHERE task_id=?1)",
        [task],
    )?;
    Ok(())
}

fn bring_back(c: &Connection, task: &str) -> rusqlite::Result<()> {
    c.execute("DELETE FROM forgotten_turns WHERE task_id=?1", [task])?;
    let events: Vec<i64> = c
        .prepare_cached("SELECT id FROM events WHERE task_id=?1 ORDER BY id")?
        .query_map([task], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for event in events {
        record(c, task, event)?;
    }
    crate::memory::share_again(c, task)
}

/// `task`, already in `forgotten_turns`, was withdrawn before it ran: the newest answer it was to
/// replace comes back, unless the tab went on meanwhile.
pub(super) fn withdrawn(
    c: &Connection,
    bot: &str,
    thread: &str,
    task: &str,
) -> rusqlite::Result<()> {
    let Some(last) = versions(c, task)?.into_iter().rev().find(|id| id != task) else {
        return Ok(());
    };
    let moved_on = match newest(c, bot, thread, task)? {
        Some(newest) => c.query_row(
            "SELECT (n.created_at,n.rowid)>(t.created_at,t.rowid) FROM tasks n,tasks t
             WHERE n.id=?1 AND t.id=?2",
            [&newest, &last],
            |r| r.get(0),
        )?,
        None => false,
    };
    c.execute("DELETE FROM answer_versions WHERE task_id=?1", [task])?;
    if !moved_on {
        bring_back(c, &last)?;
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pick {
    answer: String,
}

/// Shows another version in place of `task`. The Bot goes on from the one shown.
pub async fn show(
    State(a): State<App>,
    Path((bot, task)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
    Json(pick): Json<Pick>,
) -> ApiResult {
    let c = a.db.lock().unwrap();
    changeable(&a, &c, &headers, &bot, &task)?;
    let thread = threads::thread_of(&c, &task)?;
    if pick.answer == task
        || !versions(&c, &task)?.contains(&pick.answer)
        || newest(&c, &bot, &thread, "")?.as_deref() != Some(&task)
    {
        return Err(conflict("要重试的原消息已变更或不可用。"));
    }
    let tx = c.unchecked_transaction()?;
    // First out, then in: `forgotten_turns` rowids date deletions and must only grow.
    step_aside(&tx, &bot, &task)?;
    bring_back(&tx, &pick.answer)?;
    tx.commit()?;
    crate::sync_hub::bump_chat_for_thread(&a, &bot, &thread);
    a.sync.bump_bots();
    Ok(Json(json!({ "task_id": pick.answer })))
}
