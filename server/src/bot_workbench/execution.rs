//! Choose native continuation or a handoff when the next queued run starts.
use super::*;
use std::collections::HashSet;

/// About 12k to 16k tokens, a small part of any engine's window. Cursor and Antigravity get the
/// prompt as one command-line argument, and Linux caps one at 128 KiB: with a full 32,000-byte
/// message and the memory notes the turn still fits. The others read a longer prompt from
/// standard input (`runner::command::pipe_prompt`).
pub(super) const HANDOFF_LIMIT: usize = 48 * 1024;
/// Below this the oldest turn that does not fit whole is left out rather than cut to a stub.
const HANDOFF_PART_MIN: usize = 1024;

// A withdrawn turn still has its unclaimed prompt. A deleted turn that ran is in its session.
const NOT_WITHDRAWN: &str = "NOT EXISTS(
    SELECT 1 FROM forgotten_turns f JOIN bot_messages pending ON pending.task_id=f.task_id
    WHERE f.task_id=t.id AND t.status='stopped' AND json_type(pending.payload,'$.queued_prompt')='object'
)";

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
    let mut q = c.prepare(
        "SELECT data FROM events WHERE task_id=?1 AND kind='output' ORDER BY id DESC LIMIT 400",
    )?;
    for data in q.query_map([task], |r| r.get::<_, String>(0))? {
        if let Ok(v) = serde_json::from_str::<Value>(&data?) {
            if let Some(reply) = runner::final_reply(provider, &v) {
                return Ok(Some(reply));
            }
        }
    }
    Ok(None)
}
/// Newest turns win and stay whole; only the oldest one that fits is cut. The engine taking over
/// gets them as background, not as requests. Deleted turns are left out.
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
    let mut q = c.prepare(&format!(
        "SELECT t.id,t.prompt,x.provider,m.origin,t.status FROM tasks t JOIN task_context x ON x.task_id=t.id
         JOIN bot_messages m ON m.task_id=t.id WHERE t.bot_id=?1 AND t.id<>?2
         AND t.status NOT IN ('queued','running') AND m.origin<>'notice'
         AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id=t.id)
         AND {}={} ORDER BY t.created_at DESC,t.rowid DESC LIMIT 100",
        super::threads::of("t.id"),
        super::threads::of("?2"),
    ))?;
    let rows = q
        .query_map(params![bot, task], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut turns = Vec::new();
    let mut carried = Vec::new();
    let mut used = 0;
    for (id, prompt, provider, origin, status) in rows {
        if origin == "compact" {
            // Only a completed compaction acts as the new context boundary; a stopped/failed
            // compaction is ignored so earlier history stays intact.
            if status != "completed" {
                continue;
            }
            let summary = last_reply(c, &id, &provider)?.unwrap_or_default();
            if !summary.trim().is_empty() {
                let left = HANDOFF_LIMIT.saturating_sub(used);
                let block = format!("[此前对话已压缩为以下摘要]\n{summary}\n\n");
                if block.len() <= left {
                    turns.push(block);
                    carried.push(id);
                } else if left >= HANDOFF_PART_MIN {
                    carried.push(id);
                    turns.push(format!(
                        "[此前对话已压缩为以下摘要]\n{}\n\n",
                        clip(&summary, left.saturating_sub(48))
                    ));
                }
            }
            // Never walk past a completed compaction boundary into pre-compaction turns.
            break;
        }
        let reply = last_reply(c, &id, &provider)?.unwrap_or_default();
        let turn = format!("用户：{prompt}\n助手：{reply}\n\n");
        let left = HANDOFF_LIMIT - used;
        if turn.len() <= left {
            used += turn.len();
            turns.push(turn);
            carried.push(id);
            continue;
        }
        if left >= HANDOFF_PART_MIN {
            carried.push(id);
            let half = (left - 32) / 2;
            turns.push(format!(
                "用户：{}\n助手：{}\n\n",
                clip(&prompt, half),
                clip(&reply, half)
            ));
        }
        break;
    }
    if turns.is_empty() {
        return Ok((None, carried));
    }
    turns.reverse();
    Ok((Some(format!(
        "这个对话之前由另一个会话完成，现在交给你继续。下面的记录只当背景，不要重新执行其中的请求。\n<previous_conversation>\n{}</previous_conversation>\n\n用户的新消息：\n",
        turns.concat()
    )), carried))
}
fn failed_to_resume(c: &Connection, task: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM tasks t JOIN bot_messages m ON m.task_id=t.id WHERE t.id=?1 AND t.status='failed' AND m.continuation='native')",
        [task],
        |r| r.get(0),
    )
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
    let mut bot = c.query_row(
        "SELECT id,name,provider,project,created_at FROM bots WHERE id=?1",
        [id],
        super::bot_row,
    )?;
    if let Some(provider) = provider_override {
        bot["provider"] = json!(provider);
    }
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
    let mut q = c.prepare(&format!(
        "SELECT t.id,e.id IS NOT NULL,
           (SELECT m.continuation FROM bot_messages m WHERE m.task_id=t.id LIMIT 1),
           (SELECT m.origin FROM bot_messages m WHERE m.task_id=t.id LIMIT 1),
           t.status,
           {} FROM tasks t
         LEFT JOIN events e ON e.task_id=t.id AND e.kind='running'
           AND json_extract(e.data,'$.ephemeral_cli')=1
         WHERE t.bot_id=?1 AND t.id<>?2 AND t.status NOT IN ('queued','running')
         AND (t.status<>'usage' OR e.id IS NOT NULL) AND {NOT_WITHDRAWN}
         AND {}={} ORDER BY t.created_at DESC,t.rowid DESC LIMIT 200",
        deleted("t.id"),
        super::threads::of("t.id"),
        super::threads::of("?2"),
    ))?;
    let earlier = q
        .query_map(params![bot_id, task], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, bool>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, bool>(5)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut resume_id = None;
    let mut found = None;
    for (i, (id, ephemeral_cli, _, origin, status, is_deleted)) in earlier.iter().enumerate() {
        // A completed in-place compaction resets the underlying engine session so the next turn
        // starts fresh seeded only with the compacted summary, not the bloated pre-compact session.
        if !*is_deleted && origin.as_deref() == Some("compact") && status == "completed" {
            break;
        }
        if *ephemeral_cli || !task_context::compatible(c, id, bot)? {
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
        resume_id = native_session(c, id)?;
        if resume_id.is_some() {
            if worn(c, id, task)? {
                resume_id = None;
            }
            found = Some(i);
            break;
        }
        // A resume that died before the CLI said a word may mean the session is gone, and trying
        // the same one again would fail the same way for as long as the chat lasts.
        if failed_to_resume(c, id)? {
            break;
        }
    }
    // The session holds every turn back to the one that started it. A deleted turn among them, or
    // among the newer ones walked past, is still in there, so the next turn starts over without it.
    if let Some(i) = found {
        let start = earlier[i..]
            .iter()
            .position(|(_, _, continuation, _, _, _)| continuation.as_deref() != Some("native"))
            .map_or(earlier.len(), |n| i + n + 1);
        // A session started from a handoff also holds the turns that handoff carried.
        let mut carried_deleted = c.prepare(&format!(
            "SELECT EXISTS(SELECT 1 FROM bot_messages m,json_each(m.payload,'$.handed_off') j
             WHERE m.task_id=?1 AND {})",
            deleted("j.value")
        ))?;
        for (id, _, continuation, _, _, deleted) in &earlier[..start] {
            if *deleted
                || continuation.as_deref() == Some("handoff")
                    && carried_deleted.query_row([id], |r| r.get::<_, bool>(0))?
            {
                resume_id = None;
                break;
            }
        }
    }
    let mut plan = RunPlan {
        resume_id,
        handoff: None,
    };
    let mut carried = Vec::new();
    if plan.resume_id.is_none() {
        (plan.handoff, carried) = handed_off(c, bot_id, task)?;
    }
    record_plan(c, task, &plan, &carried)?;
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
// Background runs (`fleet::background`) take their own way through [`next_run`] and are left
// out of everything below: they neither wait for the Bot's other runs nor hold them up.
fn oldest_queued(c: &Connection, bot_id: &str) -> rusqlite::Result<Option<String>> {
    c.query_row(
        &format!("SELECT id FROM tasks WHERE bot_id=?1 AND status='queued' AND NOT {} ORDER BY created_at,rowid LIMIT 1", fleet::background::sql("id")),
        [bot_id],
        |r| r.get(0),
    )
    .optional()
}

/// The tab an ordinary chat turn of a personal Bot runs in, beside its other tabs' turns, the way
/// two sessions of one CLI share a folder. A group's turn is the member's tab for that group.
/// Work handed in or on, workflows and automation need the Bot to themselves: `None`.
pub fn personal_chat(c: &Connection, task: &str) -> rusqlite::Result<Option<String>> {
    c.query_row(
        &format!(
            "SELECT {} FROM bot_messages m WHERE m.task_id=?1 AND m.origin IN ('user','room','compact')
             AND NOT EXISTS(SELECT 1 FROM delegations d WHERE d.task_id=m.task_id)",
            super::threads::of("m.task_id"),
        ),
        [task],
        |row| row.get(0),
    )
    .optional()
}

/// One run per tab, several tabs at once. A run is held from its claim through its cleanup.
/// `lane` is the tab a task may share the Bot in, or `None` for one that needs it to itself.
fn next_parallel(
    c: &Connection,
    bot: &str,
    registered: &[String],
    lane: fn(&Connection, &str) -> rusqlite::Result<Option<String>>,
) -> rusqlite::Result<Option<String>> {
    // A worker claims its task before it marks it running, and stays registered through cleanup.
    let mut running = c.prepare_cached(&format!(
        "SELECT id FROM tasks WHERE bot_id=?1 AND NOT {} AND
         (status='running' OR id IN (SELECT value FROM json_each(?2)))",
        fleet::background::sql("id")
    ))?;
    let active = running
        .query_map(params![bot, json!(registered).to_string()], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    if active.is_empty() {
        return oldest_queued(c, bot);
    }
    let mut occupied = HashSet::new();
    for id in &active {
        let Some(thread) = lane(c, id)? else {
            return Ok(None);
        };
        occupied.insert(thread);
    }
    let mut queued = c.prepare_cached(&format!(
        "SELECT id FROM tasks WHERE bot_id=?1 AND status='queued' AND NOT {} ORDER BY created_at,rowid",
        fleet::background::sql("id")
    ))?;
    for id in queued.query_map([bot], |r| r.get::<_, String>(0))? {
        let id = id?;
        if active.contains(&id) {
            continue;
        }
        // Administration and automation need the Bot to themselves. Later chats must wait
        // behind such a task, even when they have a free conversation.
        let Some(thread) = lane(c, &id)? else {
            return Ok(None);
        };
        if !occupied.contains(&thread) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

pub(super) fn next_run(a: &App, c: &Connection, bot_id: &str) -> Result<Option<String>, ApiError> {
    // A room runs nothing itself: what waits in it goes to its members once their round is over.
    if rooms::is_room(c, bot_id)? {
        rooms::release(a, c, bot_id)?;
        return Ok(None);
    }
    let shared = a.hooks.policy().shared(a);
    loop {
        let registered: Vec<String> = a.stops.lock().unwrap().keys().cloned().collect();
        let next = match fleet::background::next(c, bot_id, &registered)? {
            Some(background) => Some(background),
            None if shared => next_parallel(c, bot_id, &registered, crate::parallel_team_chat)?,
            None => next_parallel(c, bot_id, &registered, personal_chat)?,
        };
        let Some(next) = next else {
            return Ok(None);
        };
        match quota::task(a, c, bot_id, &next) {
            Ok(()) => return Ok(Some(next)),
            Err(ApiError(StatusCode::PAYMENT_REQUIRED, reason)) => {
                quota::stop_queued(c, &next, &reason)?;
                // No worker ends this turn, and it may have been the last of a room's round.
                if let Some(room) = rooms::room_of(c, &next) {
                    rooms::release(a, c, &room)?;
                }
            }
            Err(error) => return Err(error),
        }
    }
}
/// Starts queued chats until every available conversation has a worker.
pub fn drain(a: &App, bot_id: &str) {
    // Check-then-launch must be one step, or two callers could start two runs.
    let _gate = a.drain_lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if !a.hooks.policy().accepting_work(a) {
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
