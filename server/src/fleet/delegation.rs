//! Keep delegated runs within their source scope and return their results.
use super::*;

/// Same ceiling as a room: a chain of bots asking bots stops here.
pub(super) const MAX_HOPS: i64 = 8;

fn name(c: &Connection, bot: &str) -> String {
    c.query_row("SELECT name FROM bots WHERE id=?1", [bot], |r| r.get(0))
        .unwrap_or_default()
}

/// How many hands a job has passed through, counting both sides of a job across workbenches.
pub(super) fn hops(c: &Connection, task: &str) -> i64 {
    c.query_row(
        "SELECT coalesce((SELECT hops FROM delegations WHERE task_id=?1),
                         (SELECT hops FROM team_relays WHERE task_id=?1),0)",
        [task],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

/// The source's actual run scope is the ceiling, even if either bot's settings later change.
pub fn scope(
    c: &Connection,
    task: &str,
    access: runner::Access,
    connectors: Option<Vec<String>>,
    computer_use: bool,
) -> rusqlite::Result<(runner::Access, Option<Vec<String>>, bool)> {
    let parent: Option<String> = c
        .query_row(
            "SELECT parent_task FROM delegations WHERE task_id=?1",
            [task],
            |r| r.get(0),
        )
        .optional()?;
    let Some(parent) = parent else {
        return Ok((access, connectors, computer_use));
    };
    let (level, allowed, computer): (String, Option<String>, bool) = c.query_row(
        "SELECT access,connectors,computer_use FROM task_access WHERE task_id=?1",
        [parent],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let ceiling = runner::Access::parse(&level).ok_or(rusqlite::Error::InvalidQuery)?;
    let allowed: Option<Vec<String>> = allowed
        .map(|raw| serde_json::from_str(&raw))
        .transpose()
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
    let connectors = match (connectors, allowed) {
        (Some(ids), Some(allowed)) => {
            Some(ids.into_iter().filter(|id| allowed.contains(id)).collect())
        }
        (ids, None) | (None, ids) => ids,
    };
    Ok((access.min(ceiling), connectors, computer_use && computer))
}

pub(super) const ANCESTORS: &str = "WITH RECURSIVE ancestors(task_id) AS (SELECT ?1 UNION SELECT d.parent_task FROM delegations d JOIN ancestors a ON d.task_id=a.task_id)";

/// Current task first-party ancestry, including itself; useful for per-app delegation grants.
pub fn lineage(c: &Connection, task: &str) -> rusqlite::Result<Vec<(String, String)>> {
    let mut q = c.prepare(&format!(
        "{ANCESTORS} SELECT a.task_id,t.bot_id FROM ancestors a JOIN tasks t ON t.id=a.task_id"
    ))?;
    let rows = q
        .query_map([task], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect();
    rows
}

/// Explicitly stopping a finished source must also prevent a late approval from restarting it.
/// A background run is not part of the turn that asked for it: stopping or interrupting that turn
/// leaves it going, so the climb ends there.
pub fn stopped(c: &Connection, task: &str) -> rusqlite::Result<bool> {
    c.query_row(&format!("WITH RECURSIVE ancestors(task_id) AS (SELECT ?1 UNION SELECT d.parent_task FROM delegations d JOIN ancestors a ON d.task_id=a.task_id WHERE NOT {STARTS_RUN}) SELECT EXISTS(SELECT 1 FROM ancestors a JOIN tasks t ON t.id=a.task_id WHERE t.status='stopped' OR EXISTS(SELECT 1 FROM events e WHERE e.task_id=t.id AND e.kind='delegation_stopped'))"), [task], |r| r.get(0))
}

pub fn source(c: &Connection, task: &str) -> rusqlite::Result<Option<Value>> {
    c.query_row(&format!("{ANCESTORS} SELECT t.id,b.id,b.name FROM ancestors a JOIN tasks t ON t.id=a.task_id JOIN bots b ON b.id=t.bot_id WHERE t.id<>?1 AND NOT EXISTS(SELECT 1 FROM delegations d WHERE d.task_id=t.id)"), [task], |r| Ok(json!({"task_id":r.get::<_,String>(0)?,"bot_id":r.get::<_,String>(1)?,"name":r.get::<_,String>(2)?}))).optional()
}

/// SQL: whether the delegation `d` starts a background run. The later turns of that run are in
/// `background_runs` too, but their parent is an earlier turn of it.
const STARTS_RUN: &str = "EXISTS(SELECT 1 FROM background_runs b WHERE b.task_id=d.task_id AND b.parent_task=d.parent_task)";

/// The work a turn handed out, which stops with it. Its background runs go on by themselves.
fn children() -> String {
    format!("WITH RECURSIVE children(task_id) AS (SELECT d.task_id FROM delegations d WHERE d.parent_task=?1 AND NOT {STARTS_RUN} UNION SELECT d.task_id FROM delegations d JOIN children c ON d.parent_task=c.task_id WHERE NOT {STARTS_RUN})")
}

/// The job the turn `?1` works on, from the turn that was handed it (`root`): that turn, the ones
/// that go on from it (`own`: reports, answers, approvals) and everything handed out on the way.
pub(super) const JOB: &str = "WITH RECURSIVE
    up(id,depth) AS (SELECT ?1,0 UNION ALL SELECT d.parent_task,up.depth+1 FROM up
        JOIN delegations d ON d.task_id=up.id WHERE up.depth<64 AND NOT EXISTS(SELECT 1 FROM bot_messages m
            WHERE m.task_id=up.id AND m.origin IN ('delegate','background'))),
    root(id) AS (SELECT id FROM up ORDER BY depth DESC LIMIT 1),
    job(id,own) AS (SELECT id,1 FROM root UNION SELECT d.task_id,job.own AND NOT EXISTS(SELECT 1 FROM bot_messages m
            WHERE m.task_id=d.task_id AND m.origin IN ('delegate','background'))
        FROM job JOIN delegations d ON d.parent_task=job.id)";

const ROOT_SQL: &str = "WITH RECURSIVE
    up(id,depth) AS (SELECT ?1,0 UNION ALL SELECT d.parent_task,up.depth+1 FROM up
        JOIN delegations d ON d.task_id=up.id WHERE up.depth<64 AND NOT EXISTS(SELECT 1 FROM bot_messages m
            WHERE m.task_id=up.id AND m.origin IN ('delegate','background'))),
    root(id) AS (SELECT id FROM up ORDER BY depth DESC LIMIT 1)
    SELECT id FROM root";

pub(super) fn root(c: &Connection, task: &str) -> rusqlite::Result<String> {
    c.prepare_cached(ROOT_SQL)?.query_row([task], |r| r.get(0))
}

/// The original delegated or background turn this job started from, if `task` belongs to one.
pub(crate) fn handed(c: &Connection, task: &str) -> rusqlite::Result<Option<String>> {
    let root = root(c, task)?;
    let is_job: bool = c.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM bot_messages WHERE task_id=?1 AND origin IN ('delegate','background'))",
    )?
    .query_row([&root], |r| r.get(0))?;
    Ok(is_job.then_some(root))
}

/// Whether anything in the job of the finished turn `task` is still to come: another turn, an
/// approval, or a job handed out whose own report is held.
pub(super) fn busy(c: &Connection, task: &str) -> rusqlite::Result<bool> {
    c.query_row(
        &format!(
            "{JOB} SELECT EXISTS(SELECT 1 FROM job JOIN tasks t ON t.id=job.id WHERE t.id<>?1
               AND (t.status IN ('queued','running')
                    OR EXISTS(SELECT 1 FROM connector_actions a WHERE a.task_id=t.id AND a.status IN ('pending','approved'))
                    OR (NOT job.own AND t.id IN (SELECT task_id FROM events WHERE kind='{HELD}'))))"
        ),
        [task],
        |r| r.get(0),
    )
}

/// Marks a finished turn whose report waits for the rest of its job.
const HELD: &str = "delegation_held";

/// A job reports once, when all of it is done. Until then the turn `task` is held, and
/// [`super::release`] reports it if the rest ends without a turn to report instead.
pub(super) fn hold(c: &Connection, task: &str) -> rusqlite::Result<bool> {
    let busy = busy(c, task)?;
    c.execute(
        &format!("{JOB} DELETE FROM events WHERE kind='{HELD}' AND +task_id IN (SELECT id FROM job WHERE own AND (id=?1 OR NOT ?2))"),
        params![task, busy],
    )?;
    if busy {
        store_event(c, task, HELD, json!({}))?;
    }
    Ok(busy)
}

/// Takes the latest held turn whose job has nothing left to wait for, with its status, leaving
/// out those in `failed`. One whose job went on in a turn that was then stopped reports nothing.
pub(super) fn take_held(
    c: &Connection,
    failed: &[String],
) -> rusqlite::Result<Option<(String, String)>> {
    let held = c
        .prepare_cached(&format!(
            "SELECT t.id,t.status,e.id FROM events e JOIN tasks t ON t.id=e.task_id
             WHERE e.kind='{HELD}' ORDER BY e.id DESC"
        ))?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<Vec<(String, String, i64)>>>()?;
    for (task, status, since) in held {
        if !failed.contains(&task) && !busy(c, &task)? {
            c.execute(
                &format!("DELETE FROM events WHERE kind='{HELD}' AND +task_id=?1"),
                [&task],
            )?;
            if stopped_since(c, &task, since)? {
                // It may have been what another held turn waited for.
                return take_held(c, failed);
            }
            return Ok(Some((task, status)));
        }
    }
    Ok(None)
}

/// Whether the job of the turn `task`, held by the event `since`, went on in a turn that was
/// stopped after that. A part stopped before the turn ended leaves its result standing.
fn stopped_since(c: &Connection, task: &str, since: i64) -> rusqlite::Result<bool> {
    c.query_row(
        &format!(
            "{JOB} SELECT EXISTS(SELECT 1 FROM job JOIN tasks t ON t.id=job.id
               WHERE job.own AND t.rowid>(SELECT rowid FROM tasks WHERE id=?1)
               AND EXISTS(SELECT 1 FROM events e WHERE e.task_id=t.id AND e.id>?2
                          AND e.kind IN ('stopped','delegation_stopped')))"
        ),
        params![task, since],
        |r| r.get(0),
    )
}

pub fn descendants(c: &Connection, task: &str) -> rusqlite::Result<Vec<String>> {
    let mut q = c.prepare(&format!("{} SELECT task_id FROM children", children()))?;
    let rows = q.query_map([task], |r| r.get(0))?.collect();
    rows
}

/// Ancestors whose live counts may have changed on a forward chat page.
/// Follow the same edges as active_descendants, without crossing into another chat.
pub(crate) fn chat_parents(
    c: &Connection,
    bot: &str,
    thread: &str,
    turns: &std::collections::BTreeSet<&str>,
) -> rusqlite::Result<Vec<String>> {
    let sql = format!(
        "WITH RECURSIVE parents(id) AS (
            SELECT d.parent_task FROM json_each(?1) i
            CROSS JOIN delegations d ON d.task_id=i.value
            CROSS JOIN tasks t ON t.id=d.task_id
            WHERE t.status NOT IN ('queued','running') AND NOT {STARTS_RUN}
            UNION SELECT d.parent_task FROM parents p CROSS JOIN delegations d ON d.task_id=p.id
            WHERE NOT {STARTS_RUN}
         )
         SELECT p.id FROM parents p
         WHERE EXISTS(SELECT 1 FROM bot_chat_entries e INDEXED BY bot_chat_task WHERE e.task_id=p.id AND e.bot_id=?2)
           AND {}=?3 AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id=p.id)",
        bot_workbench::threads::entry_shown("p.id", "?2")
    );
    let mut stmt = c.prepare_cached(&sql)?;
    let rows = stmt.query_map(params![json!(turns).to_string(), bot, thread], |row| {
        row.get(0)
    })?;
    rows.collect()
}

pub fn active_descendants(c: &Connection, task: &str) -> rusqlite::Result<i64> {
    c.query_row(&format!("{} SELECT count(*) FROM children c JOIN tasks t ON t.id=c.task_id WHERE t.status IN ('queued','running') OR EXISTS(SELECT 1 FROM connector_actions a WHERE a.task_id=t.id AND a.status IN ('pending','approved'))", children()), [task], |r| r.get(0))
}

pub fn active_descendants_batch(
    c: &Connection,
    tasks: &[&str],
) -> rusqlite::Result<HashMap<String, i64>> {
    if tasks.is_empty() {
        return Ok(HashMap::new());
    }
    let sql = format!(
        "WITH RECURSIVE children(root_id,task_id) AS (
           SELECT d.parent_task,d.task_id FROM delegations d
           WHERE d.parent_task IN (SELECT value FROM json_each(?1)) AND NOT {STARTS_RUN}
           UNION
           SELECT c.root_id,d.task_id FROM delegations d
           JOIN children c ON d.parent_task=c.task_id
           WHERE NOT {STARTS_RUN}
         )
         SELECT c.root_id, count(*) FROM children c
         JOIN tasks t ON t.id=c.task_id
         WHERE t.status IN ('queued','running')
            OR EXISTS(SELECT 1 FROM connector_actions a WHERE a.task_id=t.id AND a.status IN ('pending','approved'))
         GROUP BY c.root_id"
    );
    let mut stmt = c.prepare_cached(&sql)?;
    let mut out = HashMap::new();
    let mut rows = stmt.query([json!(tasks).to_string()])?;
    while let Some(r) = rows.next()? {
        out.insert(r.get::<_, String>(0)?, r.get::<_, i64>(1)?);
    }
    Ok(out)
}

/// An approval answer/result keeps the lineage of a delegated job or a PR follow-up.
pub fn continue_in(c: &Connection, previous: &str, message: &str) -> rusqlite::Result<()> {
    // A direct PR follow-up has no handoff. Its continuation still has the PR turn as parent.
    c.execute(
        "INSERT OR IGNORE INTO delegations(task_id,parent_task,from_bot,hops)
         SELECT m.task_id,?1,d.from_bot,coalesce(d.hops,0)
         FROM bot_messages m LEFT JOIN delegations d ON d.task_id=?1
         WHERE m.id=?2 AND (d.task_id IS NOT NULL OR EXISTS(
             SELECT 1 FROM bot_messages WHERE task_id=?1 AND origin=?3
         ))",
        params![previous, message, crate::bot_pulls::follow::ORIGIN],
    )?;
    // A background run's goes on in the background, for the same conversation.
    c.execute("INSERT OR IGNORE INTO background_runs(task_id,parent_task,title) SELECT m.task_id,b.parent_task,b.title FROM bot_messages m JOIN background_runs b ON b.task_id=?1 WHERE m.id=?2", params![previous, message])?;
    // And in the same tab of the chat.
    c.execute("INSERT OR IGNORE INTO thread_tasks(task_id,thread_id) SELECT m.task_id,x.thread_id FROM bot_messages m JOIN thread_tasks x ON x.task_id=?1 WHERE m.id=?2", params![previous,message])?;
    let task: String = c.query_row(
        "SELECT task_id FROM bot_messages WHERE id=?1",
        [message],
        |r| r.get(0),
    )?;
    crate::bot_resources::continue_in(c, previous, &task)?;
    inherit_author(c, previous, &task)?;
    super::relay::continue_in(c, previous, &task)
}

/// A team Bot's turn stays its author's through approvals, answers, delegated jobs and the
/// reports they send back, so each card on the way is only theirs to decide, and an admin's keeps
/// an admin's tools (`team::central::member_turn`).
pub(super) fn inherit_author(
    c: &Connection,
    previous: &str,
    task: &str,
) -> rusqlite::Result<usize> {
    let source = bot_workbench::workbench_guest_for_task(c, previous)?;
    let current = bot_workbench::workbench_guest_for_task(c, task)?;
    let keep = if current == Some(true) {
        current
    } else {
        source
    };
    if keep != current {
        if let Some(guest) = keep {
            c.execute(
                "UPDATE bot_messages SET payload=json_set(payload,'$.workbench_guest',json(?2))
                 WHERE task_id=?1",
                params![task, if guest { "true" } else { "false" }],
            )?;
        } else {
            c.execute(
                "UPDATE bot_messages SET payload=json_remove(payload,'$.workbench_guest')
                 WHERE task_id=?1",
                [task],
            )?;
        }
    }
    c.execute("UPDATE bot_messages SET author=p.author,author_name=p.author_name,payload=CASE WHEN json_extract(p.payload,'$.team_admin') IS 1 THEN json_set(coalesce(bot_messages.payload,'{}'),'$.team_admin',json('true')) ELSE bot_messages.payload END FROM bot_messages p WHERE bot_messages.task_id=?2 AND bot_messages.author IS NULL AND p.task_id=?1 AND p.author IS NOT NULL", params![previous,task])
}

/// Queues `content` on `to` on behalf of the run `source`.
#[allow(clippy::too_many_arguments)]
pub(super) fn send(
    a: &crate::App,
    c: &Connection,
    source: &str,
    to: &str,
    request: &str,
    content: &str,
    prompt: &str,
    origin: &str,
    payload: Value,
) -> Result<String, ApiError> {
    let task = bot_workbench::insert_from(
        a,
        c,
        to,
        request,
        content,
        prompt,
        &payload.to_string(),
        origin,
    )?;
    inherit_author(c, source, &task)?;
    Ok(task)
}

/// Queues the job on the other bot. Its last reply comes back through [`back`].
pub fn ask(
    a: &crate::App,
    c: &mut Connection,
    bot: &str,
    task: &str,
    to: &str,
    job: &str,
) -> Result<(String, String), String> {
    if crate::rooms::is_coordinated_turn(c, task).map_err(|e| e.to_string())? {
        return Err("Only the confirmed plan can dispatch work in this room.".into());
    }
    let job = job.trim();
    if job.is_empty() {
        return Err("Say what the other bot should do".into());
    }
    let current: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM tasks t JOIN task_access a ON a.task_id=t.id WHERE t.id=?1 AND t.bot_id=?2 AND t.status='running')", params![task,bot], |r| r.get(0)).map_err(|e| e.to_string())?;
    if !current || stopped(c, task).map_err(|e| e.to_string())? {
        return Err("The source task is no longer running".into());
    }
    let others = others_names(c, bot).map_err(|_| "Could not read the bots".to_string())?;
    let target = target(&others, to)?;
    let hops = hops(c, task) + 1;
    if hops >= MAX_HOPS {
        return Err("这件事已经转了太多手，自己做完或者告诉用户。".into());
    }
    let target_id = target["id"].as_str().unwrap().to_owned();
    let target_name = target["name"].as_str().unwrap().to_owned();
    let from = name(c, bot);
    let prompt = format!(
        "（{from} 派给你的活。你这一轮最后的回复会自动交给 {from}，不用再联系它。）\n\n{job}"
    );
    let tx = c.transaction().map_err(|e| e.to_string())?;
    let queued = send(
        a,
        &tx,
        task,
        &target_id,
        &format!("delegate:{}", Uuid::new_v4()),
        job,
        &prompt,
        "delegate",
        json!({"from":from}),
    )
    .map_err(|e| e.1)?;
    tx.execute(
        "INSERT INTO delegations(task_id,parent_task,from_bot,hops) VALUES(?1,?2,?3,?4)",
        params![queued, task, bot, hops],
    )
    .map_err(|e| e.to_string())?;
    event(
        &tx,
        task,
        "delegated",
        json!({"task_id":queued,"bot_id":target_id,"name":target_name}),
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok((target_id, target_name))
}

/// Called in the task's terminal transaction. A sleeping source keeps the outcome without
/// queuing a follow-up run for it.
pub fn back(
    a: &crate::App,
    c: &Connection,
    task: &str,
    status: &str,
    provider: &str,
) -> rusqlite::Result<Option<String>> {
    let origin: Option<(String,String,i64)> = c.query_row("SELECT from_bot,parent_task,hops FROM delegations WHERE task_id=?1 AND from_bot IS NOT NULL", [task], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    let Some((from, parent, hops)) = origin else {
        return Ok(None);
    };
    // A background run, or the run that goes on from its approval (`continue_in` records it in
    // `background_runs`), answers the conversation that asked for it, not its own hidden tab.
    // A sub-delegated Bot inside a background run keeps its own worker name.
    let background = background::title(c, task)?;
    if stopped(c, task)? {
        return Ok(None);
    }
    if hold(c, task)? {
        return Ok(None);
    }
    let alive: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_metadata WHERE bot_id=?1 AND deleted_at IS NULL)",
        [&from],
        |r| r.get(0),
    )?;
    if !alive {
        return Ok(None);
    }
    let key = format!("report:{task}");
    let exists: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_messages WHERE bot_id=?1 AND request_id=?2)",
        params![from, key],
        |r| r.get(0),
    )?;
    if exists {
        return Ok(Some(from));
    }
    // A continuation's immediate parent is the worker's previous turn. The original handoff
    // records both the job to quote and the source conversation it can be quoted in.
    let handed = root(c, task)?;
    let (parent, asked) = match &background {
        Some(_) => (parent, String::new()),
        None => job(c, &handed)?
            .map(|(source, text)| (source, quote(&text)))
            .unwrap_or((parent, String::new())),
    };
    let parent = if background.is_some() {
        c.query_row(
            "SELECT parent_task FROM background_runs WHERE task_id=?1",
            [task],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(parent)
    } else {
        parent
    };
    let worker: String = match &background {
        Some(title) => format!("后台任务「{title}」"),
        None => c.query_row(
            "SELECT b.name FROM tasks t JOIN bots b ON b.id=t.bot_id WHERE t.id=?1",
            [task],
            |r| r.get(0),
        )?,
    };
    let (outcome, content, prompt) = outcome(c, task, status, provider, &worker, "来源对话")?;
    let content = format!("{asked}{content}");
    let payload =
        json!({"from":background.as_deref().unwrap_or(&worker),"task_id":task,"status":outcome});
    let Some(queued) = report(
        a,
        c,
        &parent,
        &from,
        &key,
        &handed,
        outcome,
        (&content, &prompt),
        payload,
        hops,
    )?
    else {
        if background.is_some() && outcome != "waiting" {
            forward_background_files(c, task, &parent)?;
        }
        return Ok(None);
    };
    if background.is_some() && outcome != "waiting" {
        forward_background_files(c, task, &queued)?;
    }
    Ok(Some(from))
}

/// Every turn of the run sends its files on, once: a run may report again after a "waiting" or a
/// pull request follow-up.
fn forward_background_files(
    c: &Connection,
    background_task: &str,
    target_task: &str,
) -> rusqlite::Result<()> {
    let mut q = c.prepare(&format!(
        "{JOB}
         SELECT e.data, COALESCE(json_extract(e.data,'$.file.id'),'')
         FROM events e
         JOIN job ON job.id=e.task_id AND job.own
         WHERE e.kind='bot_file' AND NOT EXISTS(
             SELECT 1 FROM events sent WHERE sent.kind='bot_file'
             AND json_extract(sent.data,'$.file.id')=json_extract(e.data,'$.file.id')
             AND sent.task_id NOT IN (SELECT id FROM job))
         ORDER BY e.id"
    ))?;
    let rows = q
        .query_map([background_task], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut seen = std::collections::HashSet::new();
    for (raw, file_id) in rows {
        if !file_id.is_empty() && !seen.insert(file_id) {
            continue;
        }
        if let Ok(data) = serde_json::from_str::<Value>(&raw) {
            event(c, target_task, "bot_file", data)?;
        }
    }
    Ok(())
}

/// What a finished job says back: its status as a report shows it, the report's text and the
/// prompt the asking Bot's next turn gets.
pub(super) fn outcome<'s>(
    c: &Connection,
    task: &str,
    status: &'s str,
    provider: &str,
    worker: &str,
    approval_location: &str,
) -> rusqlite::Result<(&'s str, String, String)> {
    let reply = bot_workbench::last_reply(c, task, provider)?;
    let waiting: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM connector_actions WHERE task_id=?1 AND status IN ('pending','approved'))", [task], |r| r.get(0))?;
    Ok(if waiting && status == "completed" {
        ("waiting", "等待用户处理".to_owned(), format!("（{worker} 的派工还未完成，正在等待用户回答或批准。审批卡会显示在{approval_location}中；不要把等待当成成功，也不要替用户批准。）"))
    } else if status == "completed" {
        match reply {
            // The note the owner reads draws no cards; the asking Bot gets the reply as written.
            Some(reply) => ("completed", genmubot_widget::reply::noted(&reply).into_owned(), format!("（{worker} 做完了你派的活，下面是它的回复。接着做你的事，该告诉用户的告诉用户。）\n\n{reply}")),
            None => ("failed", "没有交回结果".into(), format!("（{worker} 这一轮结束了，但没有交回结果。不要当作完成；自己接着做，或者告诉用户。）")),
        }
    } else {
        let reason: Option<String> = c.query_row("SELECT json_extract(data,'$.message') FROM events WHERE task_id=?1 AND kind IN ('failed','interrupted','stopped') ORDER BY id DESC LIMIT 1", [task], |r| r.get(0)).optional()?.flatten();
        let reason = reason.unwrap_or_else(|| status.to_owned());
        (status, format!("未完成：{reason}"), format!("（{worker} 派工失败，状态是 {status}。原因：{reason}。不要当作完成；自己接着做，或者告诉用户。）"))
    })
}

/// The request key identifies the final turn, but the result answers the job
/// originally handed out. Queue it on `from` as part of the turn
/// `parent`, in that turn's tab. `None` when the asking Bot is out of tokens: the outcome is
/// recorded on `parent` without a turn.
#[allow(clippy::too_many_arguments)]
pub(super) fn report(
    a: &crate::App,
    c: &Connection,
    parent: &str,
    from: &str,
    key: &str,
    handed: &str,
    outcome: &str,
    (content, prompt): (&str, &str),
    payload: Value,
    hops: i64,
) -> rusqlite::Result<Option<String>> {
    // If the asking turn belonged to a group chat, keep the follow-up report in that room.
    let room: Option<String> = c
        .query_row(
            "SELECT room_id FROM room_runs WHERE task_id=?1",
            [parent],
            |r| r.get(0),
        )
        .optional()?;
    let queued = match bot_workbench::insert_from_room(
        a,
        c,
        from,
        key,
        content,
        prompt,
        &payload.to_string(),
        "report",
        None,
        room.as_deref(),
    ) {
        Ok(queued) => {
            inherit_author(c, parent, &queued)?;
            queued
        }
        Err(ApiError(StatusCode::PAYMENT_REQUIRED, _)) => {
            event(
                c,
                parent,
                "delegation_result",
                json!({"task_id":handed,"status":outcome,"report_paused":true}),
            )?;
            return Ok(None);
        }
        Err(_) => return Err(rusqlite::Error::InvalidQuery),
    };
    c.execute(
        "INSERT INTO delegations(task_id,parent_task,from_bot,hops)
         VALUES(?1,?2,(SELECT from_bot FROM delegations WHERE task_id=?2),?3)",
        params![queued, parent, hops],
    )?;
    c.execute(
        "INSERT OR IGNORE INTO background_runs(task_id,parent_task,title)
         SELECT ?1,parent_task,title FROM background_runs WHERE task_id=?2",
        params![queued, parent],
    )?;
    // The answer comes back in the tab that asked for the work.
    c.execute(
        "INSERT OR IGNORE INTO thread_tasks(task_id,thread_id) SELECT ?1,thread_id FROM thread_tasks WHERE task_id=?2",
        params![queued, parent],
    )?;
    super::relay::continue_in(c, parent, &queued)?;
    event(
        c,
        parent,
        "delegation_result",
        json!({"task_id":handed,"status":outcome,"report_task_id":queued}),
    )?;
    Ok(Some(queued))
}

/// The source turn and original request of the nearest job handed out by a Bot.
fn job(c: &Connection, task: &str) -> rusqlite::Result<Option<(String, String)>> {
    c.query_row(
        "SELECT d.parent_task,t.prompt FROM delegations d
         JOIN bot_messages m ON m.task_id=d.task_id JOIN tasks t ON t.id=d.task_id
         WHERE d.task_id=?1 AND m.origin='delegate' AND d.from_bot IS NOT NULL",
        [task],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

/// `job` as a Markdown quote of at most 600 characters, then a blank line; nothing for none.
pub(super) fn quote(job: &str) -> String {
    if job.trim().is_empty() {
        return String::new();
    }
    let mut short: String = job.trim().chars().take(600).collect();
    if short.len() < job.trim().len() {
        short.push('…');
    }
    let lines = short
        .lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("{lines}\n\n")
}

/// Whether this run was handed out by another bot, so the owner isn't told twice.
pub fn delegated(c: &Connection, task: &str) -> bool {
    c.query_row(
        "SELECT count(*) FROM delegations WHERE task_id=?1 AND from_bot IS NOT NULL",
        [task],
        |r| r.get(0),
    )
    .unwrap_or(false)
}
