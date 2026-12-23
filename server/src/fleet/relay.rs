//! Jobs between a member's own workbench and the team Bots': the job is a real turn on the other
//! side, for the same member and only in that member's private conversation with the team Bot,
//! and its last reply comes back as a report to the turn that asked. Only text crosses; each side
//! keeps its own tools, keys and approvals.
// The team server is Unix only: elsewhere nothing hands a job across.
#![cfg_attr(not(unix), allow(dead_code))]
use super::delegation::{
    active_descendants, hops, outcome, quote, report, stopped, ANCESTORS, MAX_HOPS,
};
use super::*;

pub(super) fn init(c: &Connection) -> rusqlite::Result<()> {
    // `workbench`, `bot` and `source`: the turn that asked, in the other workbench. `hops`: how
    // many hands the job has passed through there, so the ceiling counts both sides.
    c.execute_batch("CREATE TABLE IF NOT EXISTS team_relays(task_id TEXT PRIMARY KEY REFERENCES tasks(id),workbench TEXT NOT NULL,bot TEXT NOT NULL,source TEXT NOT NULL,job TEXT NOT NULL,hops INTEGER NOT NULL DEFAULT 0);")
}

/// A job from the other workbench still reports there after an approval card, an answer typed
/// in the chat or a local report continues it in the new turn `task`.
pub fn continue_in(c: &Connection, previous: &str, task: &str) -> rusqlite::Result<()> {
    c.execute("INSERT OR IGNORE INTO team_relays(task_id,workbench,bot,source,job,hops) SELECT ?2,workbench,bot,source,job,hops FROM team_relays WHERE task_id=?1", params![previous, task])?;
    Ok(())
}

/// The turn that asked, in the other workbench.
#[derive(Clone, Debug)]
pub struct Asker {
    pub workbench: String,
    pub bot: String,
    pub task: String,
}

/// Whether `task` came from the other workbench, or from a turn here that did. Such a turn hands
/// nothing back across, so two sides never keep asking each other.
pub fn relayed(c: &Connection, task: &str) -> rusqlite::Result<bool> {
    c.query_row(
        &format!("{ANCESTORS} SELECT EXISTS(SELECT 1 FROM ancestors a JOIN team_relays r ON r.task_id=a.task_id)"),
        [task],
        |r| r.get(0),
    )
}

/// Whether the running turn `task` of `bot` may hand a job across: the Bot's name, and the hops
/// the job carries over.
pub fn sender(c: &Connection, bot: &str, task: &str) -> Result<(String, i64), String> {
    let fail = |_| "Could not check the task".to_owned();
    let running: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND bot_id=?2 AND status='running')",
            params![task, bot],
            |r| r.get(0),
        )
        .map_err(fail)?;
    if !running || stopped(c, task).map_err(fail)? {
        return Err("The source task is no longer running".into());
    }
    if relayed(c, task).map_err(fail)? {
        return Err("这件活是从另一边派来的，不能再派回去。自己做完，或者告诉用户。".into());
    }
    let hops = hops(c, task) + 1;
    if hops >= MAX_HOPS {
        return Err("这件事已经转了太多手，自己做完或者告诉用户。".into());
    }
    let name = c.query_row("SELECT name FROM bots WHERE id=?1", [bot], |r| r.get(0));
    Ok((name.map_err(fail)?, hops))
}

/// What a job across says and where it goes in the other workbench.
pub struct Job<'a> {
    /// The Bot that does it there.
    pub to: &'a str,
    /// A member's private conversation with a team Bot, and the member as its author.
    pub private: Option<(&'a str, &'a (String, String))>,
    /// What the chat shows, and what the Bot is told.
    pub job: &'a str,
    pub prompt: &'a str,
    /// The asking Bot's name, for the chat, and the hops from `sender`.
    pub sender: &'a str,
    pub hops: i64,
}

/// Queues `job` in `target` for `asker`, and starts it. The caller holds no database: the other
/// workbench may be reporting to it at the same moment.
pub fn queue(target: &App, job: Job, asker: &Asker) -> Result<String, String> {
    if crate::chat_secrets::contains(job.job.as_bytes()) {
        return Err(crate::chat_secrets::REJECTED.into());
    }
    let fail = |e: rusqlite::Error| e.to_string();
    let task = {
        let mut c = target.db.lock().unwrap();
        let tx = c.transaction().map_err(fail)?;
        let task = bot_workbench::insert_from_as(
            target,
            &tx,
            job.to,
            &format!("relay:{}", Uuid::new_v4()),
            job.job,
            job.prompt,
            &json!({ "from": job.sender }).to_string(),
            "delegate",
            job.private.map(|(_, author)| author),
        )
        .map_err(|e| e.1)?;
        if let Some((thread, _)) = job.private {
            tx.execute(
                "INSERT OR IGNORE INTO bot_threads(id,bot_id) VALUES(?1,?2)",
                params![thread, job.to],
            )
            .map_err(fail)?;
            tx.execute(
                "INSERT INTO thread_tasks(task_id,thread_id) VALUES(?1,?2)",
                params![task, thread],
            )
            .map_err(fail)?;
        }
        tx.execute(
            "INSERT INTO team_relays(task_id,workbench,bot,source,job,hops) VALUES(?1,?2,?3,?4,?5,?6)",
            params![task, asker.workbench, asker.bot, asker.task, job.job, job.hops],
        )
        .map_err(fail)?;
        tx.commit().map_err(fail)?;
        task
    };
    bot_workbench::drain(target, job.to);
    Ok(task)
}

/// What goes back across once a job from there ends, read in its terminal transaction.
#[derive(Debug)]
pub struct Report {
    asker: Asker,
    task: String,
    worker: String,
    outcome: String,
    content: String,
    prompt: String,
}

pub fn finished(c: &Connection, task: &str, status: &str) -> rusqlite::Result<Option<Report>> {
    let row: Option<(String, String, String, String)> = c
        .query_row(
            "SELECT workbench,bot,source,job FROM team_relays WHERE task_id=?1",
            [task],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((workbench, bot, source, job)) = row else {
        return Ok(None);
    };
    if stopped(c, task)? {
        return Ok(None);
    }
    if status == "completed" && active_descendants(c, task)? > 0 {
        return Ok(None);
    }
    let worker: String = c.query_row(
        "SELECT b.name FROM tasks t JOIN bots b ON b.id=t.bot_id WHERE t.id=?1",
        [task],
        |r| r.get(0),
    )?;
    // A job stopped before it started has no engine and no reply.
    let provider = crate::task_context::get(c, task)
        .map(|(provider, _, _)| provider)
        .optional()?
        .unwrap_or_default();
    let (outcome, content, prompt) =
        outcome(c, task, status, &provider, &worker, "接收派工的 Bot 对话")?;
    // The prompt carries the reply as written, with what the readable note leaves out.
    let secret = |text: &str| crate::chat_secrets::contains(text.as_bytes());
    let (content, prompt) = if secret(&content) || secret(&prompt) {
        (
            "结果里有密钥，没有交回".to_owned(),
            format!(
                "（{worker} 的结果里有密钥，没有交回。不要当作完成；自己接着做，或者告诉用户。）"
            ),
        )
    } else {
        (content, prompt)
    };
    Ok(Some(Report {
        asker: Asker {
            workbench,
            bot,
            task: source,
        },
        task: task.to_owned(),
        worker,
        outcome: outcome.to_owned(),
        content: format!("{}{content}", quote(&job)),
        prompt,
    }))
}

/// Hands `report` to the workbench that asked, once this one's terminal transaction is over and
/// without holding its database: that one may be reporting back here at the same moment.
pub fn send_back(a: &App, report: Report) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let a = a.clone();
    runtime.spawn(async move {
        if let Err(error) = deliver(&a, &report) {
            let _ = event(
                &a.db(),
                &report.task,
                "relay_report_failed",
                json!({ "message": error }),
            );
        }
    });
}

fn deliver(a: &App, report: &Report) -> Result<(), String> {
    let source = asker(a, report)?;
    let fail = |e: rusqlite::Error| e.to_string();
    let asker = &report.asker;
    {
        let c = source.db();
        // The turn that asked may have been stopped, or its Bot deleted, since.
        let alive: bool = c
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM tasks t JOIN bot_metadata m ON m.bot_id=t.bot_id
                 WHERE t.id=?1 AND t.bot_id=?2 AND m.deleted_at IS NULL)",
                params![asker.task, asker.bot],
                |r| r.get(0),
            )
            .map_err(fail)?;
        if !alive || stopped(&c, &asker.task).map_err(fail)? {
            return Ok(());
        }
        // Nothing waits there for a closed conversation: its outgoing jobs are not this
        // workbench's, so closing it did not wait for them.
        let thread = bot_workbench::thread_of(&c, &asker.task).map_err(fail)?;
        if !thread.is_empty()
            && bot_workbench::threads::owned_open(&c, &asker.bot, &thread).map_err(fail)?
                == Some(false)
        {
            return Err("发起的那段对话已经关闭。".into());
        }
        let hops = hops(&c, &asker.task) + 1;
        let tx = c.unchecked_transaction().map_err(fail)?;
        let payload = json!({"from":report.worker,"task_id":report.task,"status":report.outcome});
        report_to(&source, &tx, report, payload, hops).map_err(fail)?;
        tx.commit().map_err(fail)?;
    }
    bot_workbench::drain(&source, &asker.bot);
    Ok(())
}

fn report_to(
    source: &App,
    c: &Connection,
    r: &Report,
    payload: Value,
    hops: i64,
) -> rusqlite::Result<()> {
    let key = format!("report:{}", r.task);
    let sent: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_messages WHERE bot_id=?1 AND request_id=?2)",
        params![r.asker.bot, key],
        |r| r.get(0),
    )?;
    if !sent {
        let text = (r.content.as_str(), r.prompt.as_str());
        report(
            source,
            c,
            &r.asker.task,
            &r.asker.bot,
            &r.task,
            &r.outcome,
            text,
            payload,
            hops,
        )?;
    }
    Ok(())
}

/// The workbench that asked, if the member may still get this report there: still in the team,
/// still seeing the team Bot and its private conversation.
#[cfg(unix)]
fn asker(a: &App, report: &Report) -> Result<App, String> {
    let gone = || "发起的那一边已不能接收结果。".to_owned();
    if a.hooks.execution().has_personal_workbenches(a) {
        // A team Bot did the job for the member whose workbench asked.
        let (bot, author, thread) = {
            let c = a.db();
            let bot: String = c
                .query_row(
                    "SELECT bot_id FROM tasks WHERE id=?1",
                    [&report.task],
                    |r| r.get(0),
                )
                .map_err(|_| gone())?;
            let author = a
                .hooks
                .policy()
                .author_of(&c, &report.task)
                .map_err(|_| gone())?
                .ok_or_else(gone)?;
            let thread = a
                .hooks
                .policy()
                .central_task_thread(&c, &report.task)
                .map_err(|_| gone())?;
            (bot, author, thread)
        };
        if author != report.asker.workbench {
            return Err(gone());
        }
        a.hooks
            .execution()
            .check_private_actor(a, &bot, &author, &thread)
            .ok_or_else(gone)??;
        return a.hooks.execution().loaded_personal_workbench(a, &author);
    }
    // A member's personal Bot did the job for a team Bot's private turn of theirs.
    let central = a
        .hooks
        .execution()
        .team_bots_central(a)
        .ok_or_else(gone)??;
    let user = a
        .hooks
        .policy()
        .team_user(a)
        .map(str::to_owned)
        .ok_or_else(gone)?;
    let (author, thread) = {
        let c = central.db();
        let author = central
            .hooks
            .policy()
            .author_of(&c, &report.asker.task)
            .map_err(|_| gone())?;
        let thread = central
            .hooks
            .policy()
            .central_task_thread(&c, &report.asker.task);
        (author, thread.map_err(|_| gone())?)
    };
    if author.as_deref() != Some(user.as_str()) {
        return Err(gone());
    }
    central
        .hooks
        .execution()
        .check_private_actor(&central, &report.asker.bot, &user, &thread)
        .ok_or_else(gone)??;
    Ok(central)
}

#[cfg(not(unix))]
fn asker(_: &App, _: &Report) -> Result<App, String> {
    Err("发起的那一边已不能接收结果。".into())
}
