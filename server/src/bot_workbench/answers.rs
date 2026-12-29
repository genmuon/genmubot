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

/// The versions the tab's newest turn can be exchanged for and itself, as the app is told them.
pub(super) fn offered(c: &Connection, bot: &str, thread: &str) -> rusqlite::Result<Vec<String>> {
    let Some(task) = newest(c, bot, thread, "", false)? else {
        return Ok(Vec::new());
    };
    let mut ids = Vec::new();
    for id in versions(c, &task)? {
        if id == task || !moved_on(c, bot, thread, &task, &id)? {
            ids.push(id);
        }
    }
    Ok(if ids.len() > 1 { ids } else { Vec::new() })
}

/// The newest turn of a tab, or the newest one the owner sent. `besides` leaves out one just sent,
/// and a remark is no turn: the Bot never hears of it.
fn newest(
    c: &Connection,
    bot: &str,
    thread: &str,
    besides: &str,
    sent: bool,
) -> rusqlite::Result<Option<String>> {
    c.prepare_cached(&format!(
        "SELECT t.id FROM tasks t LEFT JOIN bot_messages m ON m.task_id=t.id
         WHERE t.bot_id=?1 AND t.id<>?3 AND t.status<>'usage' AND {}=?2
         AND m.origin IS NOT 'notice' AND (m.origin IS 'user' OR NOT ?4)
         AND NOT (t.status='queued' AND json_extract(m.payload,'$.queue') IS 1)
         AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id=t.id)
         ORDER BY t.created_at DESC,t.rowid DESC LIMIT 1",
        threads::of("t.id")
    ))?
    .query_row(params![bot, thread, besides, sent], |r| r.get(0))
    .optional()
}

/// Whether the tab went on after `version`, other than with `task`: `version` was not planned with
/// those turns in the chat, so it cannot take the place of `task`.
fn moved_on(
    c: &Connection,
    bot: &str,
    thread: &str,
    task: &str,
    version: &str,
) -> rusqlite::Result<bool> {
    let Some(newest) = newest(c, bot, thread, task, false)? else {
        return Ok(false);
    };
    c.query_row(
        "SELECT (n.created_at,n.rowid)>(t.created_at,t.rowid) FROM tasks n,tasks t
         WHERE n.id=?1 AND t.id=?2",
        [&newest, version],
        |r| r.get(0),
    )
}

/// `new` was just sent to answer again what `old` answered, the newest turn sent in the tab and by
/// the same person: `old` leaves the chat in the same transaction and stays a version of the
/// message. After a later turn of the Bot's own (a compaction, a routine) it could not come back,
/// so it is deleted.
pub(super) fn replace(
    c: &Connection,
    bot: &str,
    thread: &str,
    old: &str,
    new: &str,
) -> Result<bool, ApiError> {
    let answered: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_messages m JOIN tasks t ON t.id=m.task_id
             JOIN bot_messages n ON n.task_id=?3 AND n.author IS m.author
             WHERE m.task_id=?1 AND m.bot_id=?2 AND m.origin='user' AND t.status='completed')",
        params![old, bot, new],
        |r| r.get(0),
    )?;
    if !answered || newest(c, bot, thread, new, true)?.as_deref() != Some(old) {
        return Err(conflict("要重试的原消息已变更或不可用。"));
    }
    if newest(c, bot, thread, new, false)?.as_deref() != Some(old) {
        let cancelled = delete_turn(c, bot, old)?;
        delete(c, old)?;
        return Ok(cancelled);
    }
    c.execute(
        "INSERT OR IGNORE INTO answer_versions(task_id,question) VALUES(?1,?1)",
        [old],
    )?;
    join(c, old, new)?;
    Ok(step_aside(c, bot, old)?)
}

/// `task` gives way to another version: it leaves the chat like a deleted turn, with the turns it
/// was sent again for, but can come back. Its approval cards do not wait for that: the new answer
/// asks on cards of its own (`approvals::submit_prepared` hands on those of a retry only).
/// Returns whether one was cancelled.
fn step_aside(c: &Connection, bot: &str, task: &str) -> rusqlite::Result<bool> {
    let mut cancelled = crate::approvals::cancel_leaving(c, &[task.to_owned()], false)?;
    cancelled |= unretry(c, &execution::retry_sources(c, task)?)?;
    set_aside(c, bot, task)?;
    crate::memory::withhold(c, task)?;
    Ok(cancelled)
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
    let all: Vec<String> = c
        .prepare_cached(
            "DELETE FROM answer_versions
             WHERE question=(SELECT question FROM answer_versions WHERE task_id=?1)
             RETURNING task_id",
        )?
        .query_map([task], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in all {
        crate::memory::drop_shared(c, &id)?;
    }
    Ok(())
}

/// Puts a hidden version back in the chat; false, and nothing changes, when it is not out of it.
fn bring_back(c: &Connection, task: &str) -> rusqlite::Result<bool> {
    if c.execute("DELETE FROM forgotten_turns WHERE task_id=?1", [task])? == 0 {
        return Ok(false);
    }
    let events: Vec<i64> = c
        .prepare_cached("SELECT id FROM events WHERE task_id=?1 ORDER BY id")?
        .query_map([task], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for event in events {
        record(c, task, event)?;
    }
    crate::memory::share_again(c, task)?;
    Ok(true)
}

/// `task`, already in `forgotten_turns`, was deleted or withdrawn. If it never answered, the newest
/// answer it was to replace comes back, unless the tab went on meanwhile. Otherwise all go.
pub(super) fn gone(c: &Connection, bot: &str, thread: &str, task: &str) -> rusqlite::Result<()> {
    let answered: bool = c.query_row(
        "SELECT status='completed' FROM tasks WHERE id=?1",
        [task],
        |r| r.get(0),
    )?;
    let last = versions(c, task)?.into_iter().rev().find(|id| id != task);
    match last {
        Some(last) if !answered && !moved_on(c, bot, thread, task, &last)? => {
            c.execute("DELETE FROM answer_versions WHERE task_id=?1", [task])?;
            bring_back(c, &last)?;
            Ok(())
        }
        _ => delete(c, task),
    }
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
    let changed = || conflict("要重试的原消息已变更或不可用。");
    let running: bool = c.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM tasks t WHERE t.bot_id=?1 AND t.status='running' AND {}=?2)",
            threads::of("t.id")
        ),
        [&bot, &thread],
        |r| r.get(0),
    )?;
    let offered = offered(&c, &bot, &thread)?;
    if running
        || pick.answer == task
        || ![&task, &pick.answer].iter().all(|id| offered.contains(id))
    {
        return Err(changed());
    }
    let tx = c.unchecked_transaction()?;
    // First out, then in: `forgotten_turns` rowids date deletions and must only grow.
    let cancelled = step_aside(&tx, &bot, &task)?;
    if !bring_back(&tx, &pick.answer)? {
        return Err(changed());
    }
    tx.commit()?;
    crate::sync_hub::bump_chat_for_thread(&a, &bot, &thread);
    a.sync.bump_bots();
    if cancelled {
        a.sync.bump_waiting();
    }
    Ok(Json(json!({ "task_id": pick.answer })))
}
