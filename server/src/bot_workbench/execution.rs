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
    let mut q = c.prepare_cached(&format!(
        "SELECT t.id,t.prompt,x.provider,m.origin,t.status FROM tasks t JOIN task_context x ON x.task_id=t.id
         JOIN bot_messages m ON m.task_id=t.id WHERE t.bot_id=?1 AND t.id<>?2
         AND t.status NOT IN ('queued','running') AND m.origin<>'notice'
         AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id=t.id)
         AND {}={} ORDER BY t.created_at DESC,t.rowid DESC LIMIT 100",
        super::threads::of("t.id"),
        super::threads::of("?2"),
    ))?;
    let mut rows = q.query(params![bot, task])?;
    let mut turns = Vec::new();
    let mut carried = Vec::new();
    let mut used = 0;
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
        let prompt = row.get_ref(1)?.as_str()?;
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
                clip(prompt, half),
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
                m.origin IS 'compact' AND t.status='completed' AS compacted, t.status='failed' AS failed,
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
        if compacted || ephemeral || !task_context::compatible(c, id, bot)? {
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
        if let Some(session) = native_session(c, id)? {
            if worn(c, id, task)? {
                break;
            }
            resume_id = Some(session);
            if !native
                || !c.query_row("SELECT EXISTS(SELECT 1 FROM forgotten_turns)", [], |r| {
                    r.get::<_, bool>(0)
                })?
            {
                break;
            }
        } else if native && row.get::<_, bool>("failed")? {
            // A failed resume without a session ID must not retry the same session forever.
            break;
        }
    }
    drop(earlier);
    if resume_id.is_none() {
        return plan_without_cli_session(c, bot_id, task);
    }
    let plan = RunPlan {
        resume_id,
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
    c.prepare_cached(&format!(
        "SELECT {} FROM bot_messages m WHERE m.task_id=?1 AND m.origin IN ('user','room','compact')
         AND NOT EXISTS(SELECT 1 FROM delegations d WHERE d.task_id=m.task_id)",
        super::threads::of("m.task_id"),
    ))?
    .query_row([task], |row| row.get(0))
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
    // Workers register before running and stay registered through cleanup. Look them up
    // by ID separately so the status index can skip this Bot's entire finished history.
    let mut running = c.prepare_cached(&format!(
        "SELECT id FROM (
             SELECT id FROM tasks INDEXED BY tasks_bot_status WHERE bot_id=?1 AND status='running'
             UNION ALL
             SELECT t.id FROM json_each(?2) w CROSS JOIN tasks t ON t.id=w.value WHERE t.bot_id=?1
         ) WHERE NOT {}",
        fleet::background::sql("id")
    ))?;
    let active = running
        .query_map(
            params![bot, serde_json::to_string(registered).unwrap()],
            |r| r.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    let mut occupied = HashSet::new();
    for id in &active {
        let Some(thread) = lane(c, id)? else {
            return Ok(None);
        };
        occupied.insert(thread);
    }
    let mut queued = c.prepare_cached(&format!(
        "SELECT id FROM tasks INDEXED BY tasks_queued
         WHERE bot_id=?1 AND status='queued' AND NOT {} ORDER BY created_at,rowid",
        fleet::background::sql("id")
    ))?;
    for id in queued.query_map([bot], |r| r.get::<_, String>(0))? {
        let id = id?;
        if active.is_empty() {
            return Ok(Some(id));
        }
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
    let registered: Vec<String> = a.stops.lock().unwrap().keys().cloned().collect();
    if let Some(background) = fleet::background::next(c, bot_id, &registered)? {
        return Ok(Some(background));
    }
    let lane = if a.hooks.policy().shared(a) {
        crate::parallel_team_chat
    } else {
        personal_chat
    };
    Ok(next_parallel(c, bot_id, &registered, lane)?)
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
