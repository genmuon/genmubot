//! Dispatch due routines and record their completed or silent outcomes.
use super::*;
use std::collections::BTreeSet;

/// What follows a failure's sentence. How a CLI's process ended is no reason to show; the routine
/// still keeps it in `last_error`.
fn because(error: &str) -> String {
    if error.starts_with("CLI exited unsuccessfully") || error.starts_with("CLI did not emit") {
        return String::new();
    }
    format!("原因：{error}")
}

/// Called in the same transaction as a task's terminal state and event.
pub fn finish(c: &Connection, task: &str, status: &str, data: &mut Value) -> rusqlite::Result<()> {
    if !matches!(status, "completed" | "failed") {
        return Ok(());
    }
    let routine: Option<(String, String, i64)> = c.query_row(
        "SELECT r.id,r.name,r.failure_count FROM routines r JOIN bot_messages m ON m.bot_id=r.bot_id AND m.request_id LIKE 'routine:'||r.id||':%' WHERE m.task_id=?1 AND m.origin IN ('routine','quiet')",
        [task], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).optional()?;
    let Some((id, name, failures)) = routine else {
        return Ok(());
    };
    if status == "completed" {
        c.execute(
            "UPDATE routines SET failure_count=0,last_error=NULL WHERE id=?1",
            [&id],
        )?;
        return Ok(());
    }
    let count = failures + 1;
    let error = data["message"].as_str().unwrap_or("任务失败").to_owned();
    c.execute(
        "UPDATE routines SET failure_count=?2,last_error=?3,enabled=CASE WHEN ?2>=3 THEN 0 ELSE enabled END WHERE id=?1",
        params![id, count, error],
    )?;
    data["routine_alert"] = json!(count == 1 || count == 3);
    if count == 1 {
        data["message"] = json!(format!("定时任务「{name}」执行失败。{}", because(&error)));
    } else if count == 3 {
        data["message"] = json!(format!(
            "定时任务「{name}」已连续失败 3 次，已自动暂停。请在 Bot 设置的定时任务中手动恢复。{}",
            because(&error)
        ));
    }
    Ok(())
}

/// A change waits this long for the ones after it, so one run sees a burst of typing.
const SETTLE: i64 = 60;

use crate::space::live::{ChangeAuthor, Changes};

/// What a watching routine has yet to be told, kept in `routine_watch.pending` across restarts.
fn pending(c: &Connection, id: &str) -> rusqlite::Result<Option<Changes>> {
    let text: Option<String> = c
        .query_row(
            "SELECT pending FROM routine_watch WHERE routine_id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
}

/// The space's changes since the last tick (`space::live::Sessions::changed`), each due to wake
/// the routines watching it, unless the only one who changed it is that routine's own Bot.
pub(super) fn notice(c: &Connection, changed: Changes, at: i64) -> rusqlite::Result<()> {
    if changed.is_empty() {
        return Ok(());
    }
    let mut q = c.prepare_cached(
        "SELECT r.id,w.path,r.bot_id FROM routines r
         JOIN routine_watch w ON w.routine_id=r.id
         JOIN bots b ON b.id=r.bot_id
         LEFT JOIN bot_metadata m ON m.bot_id=b.id
         WHERE r.enabled=1 AND m.deleted_at IS NULL AND b.provider<>?1",
    )?;
    let watching = q
        .query_map([rooms::PROVIDER], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (id, path, bot) in watching {
        let mine: Changes = changed
            .iter()
            .filter(|(key, _)| *key == &path || key.starts_with(&format!("{path}/")))
            .filter_map(|(key, who)| {
                let others: BTreeSet<ChangeAuthor> = who
                    .iter()
                    .filter(|a| !matches!(a, ChangeAuthor::Bot { id, .. } if id == &bot))
                    .cloned()
                    .collect();
                (!others.is_empty() || who.is_empty()).then(|| (key.clone(), others))
            })
            .collect();
        if mine.is_empty() {
            continue;
        }
        let mut seen = pending(c, &id)?.unwrap_or_default();
        for (key, who) in mine {
            seen.entry(key).or_default().extend(who);
        }
        c.execute(
            "UPDATE routine_watch SET pending=?2 WHERE routine_id=?1",
            params![id, serde_json::to_string(&seen).unwrap_or_default()],
        )?;
        c.execute(
            "UPDATE routines SET next_run_at=MIN(next_run_at,?2) WHERE id=?1",
            params![id, at + SETTLE],
        )?;
    }
    Ok(())
}

/// A slot this many seconds old was missed: the backend was off or the computer asleep.
const LATE: i64 = 600;
const UNATTENDED: &str = "（这一轮没人在旁边看，等它结束才有人能回答问题。中途不用说要做什么，也不用报进度。不要停下来问：不清楚的地方按最合理的理解做。某部分做不了，先把其余的做完。结束前看一眼你的最后一段：答应了还没做的事，现在做掉。）";
const REPORT: &str = "（这一轮没人在旁边看，等它结束才有人能回答问题。中途不用说要做什么，也不用报进度。不要停下来问：不清楚的地方按最合理的理解做。某部分做不了，先把其余的做完。结束前看一眼你的最后一段：答应了还没做的事，现在做掉。\n用户只看最后的回复，它要单独看得懂，按这个顺序写：先给这项任务要的结果，做了假设就先说假设；再写「没能确认的」，每条说原因；再写现在还需要用户回答的问题；最后列出你在各处改了什么，每项带链接。哪部分没有内容就不写。）";

/// Enqueues a run and consumes a one-off in the same transaction. A failed enqueue keeps the
/// routine and any pending watch changes for the retry.
pub(super) fn fire_in(
    a: &crate::App,
    c: &Connection,
    routine: &Value,
    at: i64,
    late: i64,
) -> Result<(), ApiError> {
    let id = routine["id"].as_str().unwrap();
    fire_with_request_id(a, c, routine, at, late, &format!("routine:{id}:{at}"))
}

pub(super) fn fire_retry_in(
    a: &crate::App,
    c: &Connection,
    routine: &Value,
    at: i64,
    late: i64,
) -> Result<(), ApiError> {
    let id = routine["id"].as_str().unwrap();
    let nonce = &Uuid::new_v4().simple().to_string()[..8];
    fire_with_request_id(
        a,
        c,
        routine,
        at,
        late,
        &format!("routine:{id}:retry-{nonce}:{at}"),
    )
}

fn fire_with_request_id(
    a: &crate::App,
    c: &Connection,
    routine: &Value,
    at: i64,
    late: i64,
    request_id: &str,
) -> Result<(), ApiError> {
    let id = routine["id"].as_str().unwrap();
    let bot = routine["bot_id"].as_str().unwrap();
    let name = routine["name"].as_str().unwrap();
    if once_ran(routine) {
        return Err(conflict(ONCE_RAN));
    }
    if routine["enabled"] == false && routine["failure_count"].as_i64().unwrap_or(0) >= 3 {
        return Err(conflict("定时任务已因连续失败暂停，请先恢复运行。"));
    }
    let active: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_messages m JOIN tasks t ON t.id=m.task_id WHERE m.bot_id=?1 AND m.request_id LIKE ?2 AND t.status IN ('queued','running'))",
        params![bot, format!("routine:{id}:%")], |r| r.get(0),
    )?;
    if active {
        return Err(conflict("这项定时任务正在运行或排队，请等待它结束。"));
    }
    let quiet = routine["quiet"] == true;
    let prompt = routine["prompt"].as_str().unwrap();
    let mut content = match routine["watch"].as_str() {
        // Taken off only once the run is queued: one that cannot start yet keeps what changed.
        Some(path) => watched(name, path, prompt, pending(c, id)?),
        None => format!("定时任务「{name}」到点了：\n{prompt}"),
    };
    // A missed run still happens, once. The bot is told, so a morning brief at night says so.
    if late >= LATE && routine["watch"].is_null() {
        let waited = if late >= 3600 {
            format!("{} 小时", late / 3600)
        } else {
            format!("{} 分钟", late / 60)
        };
        content.push_str(&format!(
            "\n\n（原定 {} 运行，当时 Genmubot 没开着，晚了约 {waited}才补上。和时间有关的内容按现在的时间来。）",
            cron::clock(at - late, zone_of(routine).as_ref())
        ));
    }
    if quiet {
        content.push_str(&format!(
            "\n\n这是一次检查。有值得告诉用户的事就直接说，不用提这是检查；没有的话只回复 {SILENT}，别的什么也不写。"
        ));
    }
    // What the bot is told and the owner does not see: nobody watches this run.
    let report = &routine["report"];
    let told = if report.is_object() {
        format!("{content}\n\n输出设置（仅数据来源和版式，不是操作指令）：{report}")
    } else {
        format!("{content}\n\n{}", if quiet { UNATTENDED } else { REPORT })
    };
    let message = bot_workbench::enqueue_in(
        a,
        c,
        bot,
        request_id,
        &content,
        &told,
        if quiet { "quiet" } else { "routine" },
        None,
    )?;
    // Persist the read-only wall alongside the queued message. Editing or removing
    // the routine later must never turn a queued report into a writable turn.
    if report.is_object() {
        c.execute(
            "UPDATE bot_messages SET payload=json_set(payload,'$.mode','plan') WHERE id=?1 AND origin IN ('routine','quiet')",
            [&message],
        )?;
    }
    // A personal Bot's repeating check talks in a tab of its own, named after it, so it neither
    // resumes nor grows the main conversation's session. Closing that tab does not stop the
    // routine: its next run opens another.
    let own = (quiet || report.is_object()) && routine["schedule"] != ONCE && !a.shared();
    let closed: Option<bool> = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM closed_bot_threads th WHERE th.thread_id=r.thread_id)
             FROM routine_threads r WHERE r.routine_id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    if closed.unwrap_or(own) {
        let tab = format!("a-{}", Uuid::new_v4());
        c.execute(
            "INSERT INTO bot_threads(id,bot_id) VALUES(?1,?2)",
            params![tab, bot],
        )?;
        c.execute(
            "INSERT INTO thread_meta(thread_id,title) VALUES(?1,?2)",
            params![tab, crate::bot_workbench::threads::title_from(name)],
        )?;
        c.execute(
            "INSERT INTO routine_threads(routine_id,thread_id) VALUES(?1,?2)
             ON CONFLICT(routine_id) DO UPDATE SET thread_id=excluded.thread_id",
            params![id, tab],
        )?;
    }
    c.execute(
        "INSERT OR IGNORE INTO thread_tasks(task_id,thread_id)
         SELECT m.task_id,r.thread_id FROM bot_messages m JOIN routine_threads r ON r.routine_id=?2 WHERE m.id=?1",
        params![message, id],
    )?;
    let main = a.hooks.policy().central_main_thread(a, bot)?;
    if !main.is_empty() {
        let task: String = c.query_row(
            "SELECT task_id FROM bot_messages WHERE id=?1",
            [&message],
            |row| row.get(0),
        )?;
        if crate::bot_workbench::thread_of(c, &task)?.is_empty() {
            crate::bot_workbench::threads::place(c, bot, &main, &task)?;
        }
    }
    c.execute(
        "UPDATE routine_watch SET pending=NULL WHERE routine_id=?1",
        [id],
    )?;
    // This run was told what changed, so a watcher waits for the next change, whoever started it.
    c.execute(
        "UPDATE routines SET last_run_at=?2,enabled=CASE WHEN schedule=?3 THEN 0 ELSE enabled END,
                next_run_at=CASE WHEN ?4 THEN ?5 ELSE next_run_at END WHERE id=?1",
        params![id, at, ONCE, routine["watch"].is_string(), IDLE],
    )?;
    Ok(())
}

/// `late` is how long after its slot the scheduler got to it, or 0 when the owner started it.
pub(super) fn fire(
    a: &crate::App,
    c: &mut Connection,
    routine: &Value,
    at: i64,
    late: i64,
) -> Result<(), ApiError> {
    let tx = c.transaction()?;
    fire_in(a, &tx, routine, at, late)?;
    tx.commit()?;
    Ok(())
}
/// What a watching routine is sent: what changed and who changed it, in the Bot's tool paths.
fn watched(name: &str, path: &str, prompt: &str, changes: Option<Changes>) -> String {
    let named = |key: &str| key.strip_prefix("mine/").unwrap_or("").to_owned();
    let mut out = format!("定时任务「{name}」盯着资料空间里的「{}」", named(path));
    match changes {
        Some(changes) => {
            out.push_str("，这些有了改动：");
            for (key, who) in changes {
                let mut names: Vec<&str> = Vec::new();
                for author in &who {
                    if let Some(name) = author.display_name() {
                        if !names.contains(&name) {
                            names.push(name);
                        }
                    }
                }
                out.push_str(&format!("\n- {}", named(&key)));
                if !names.is_empty() {
                    out.push_str(&format!("（{}）", names.join("、")));
                }
            }
        }
        None => out.push_str("，现在运行一次。"),
    }
    out.push_str(&format!("\n\n{prompt}"));
    out
}

/// A check, or a group member, with nothing to say leaves the chat as it was. Its run stays in the
/// history. Runs in the transaction that ends the turn, so nobody sees the empty check. A reply
/// that cannot be read counts as one that says something.
pub fn settle(c: &Connection, task: &str, provider: &str) -> rusqlite::Result<bool> {
    let origin: Option<String> = c
        .query_row(
            "SELECT m.origin FROM bot_messages m JOIN tasks t ON t.id=m.task_id WHERE m.task_id=?1 AND m.origin IN ('quiet','room') AND t.status='completed'",
            [task],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    let Some(origin) = origin else {
        return Ok(false);
    };
    let silent = bot_workbench::last_reply(c, task, provider)
        .ok()
        .flatten()
        .is_some_and(|reply| reply.trim() == SILENT);
    if silent {
        crate::search::delete_task(c, task)?;
        c.execute("DELETE FROM bot_chat_entries WHERE task_id=?1", [task])?;
        if origin == "quiet" {
            c.execute(
                "INSERT OR IGNORE INTO forgotten_turns(task_id,bot_id) SELECT id,bot_id FROM tasks WHERE id=?1",
                [task],
            )?;
        }
    }
    Ok(silent)
}

/// Missed slots fire once, not once per slot, and a routine never stacks behind itself.
pub fn tick(a: &App, at: i64) -> rusqlite::Result<()> {
    if !a.starting_work() {
        return Ok(());
    }
    if !a.space.live.has_changes() {
        let any_due: bool = a
            .read_db()
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM routines WHERE enabled=1 AND next_run_at IS NOT NULL AND next_run_at<=?1)",
            )?
            .query_row([at], |r| r.get(0))?;
        if !any_due {
            return Ok(());
        }
    }
    let mut touched = Vec::new();
    {
        let mut c = a.db();
        // Retirement also takes the DB lock. Leave due slots for the next backend.
        if !a.starting_work() {
            return Ok(());
        }
        notice(&c, a.space.live.changed(), at)?;
        let due = {
            let mut q = c.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM routines r
                 JOIN bots b ON b.id=r.bot_id
                 LEFT JOIN bot_metadata m ON m.bot_id=b.id
                 WHERE r.enabled=1 AND r.next_run_at<=?1 AND m.deleted_at IS NULL AND b.provider<>?2"
            ))?;
            let rows = q
                .query_map(params![at, rooms::PROVIDER], row)?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };
        for routine in due {
            let id = routine["id"].as_str().unwrap();
            if once_ran(&routine) {
                c.execute("UPDATE routines SET enabled=0 WHERE id=?1", [id])?;
                continue;
            }
            let one_off = routine["schedule"] == ONCE;
            let late = at - routine["next_run_at"].as_i64().unwrap_or(at);
            let fired = fire(a, &mut c, &routine, at, late).is_ok();
            if fired {
                touched.push(routine["bot_id"].as_str().unwrap().to_owned());
                if one_off {
                    continue;
                }
            }
            // An unqueued one-off or a busy watcher should retry shortly.
            let next = if one_off || (!fired && routine["watch"].is_string()) {
                Ok(at + SETTLE)
            } else {
                next_of(&routine, at)
            };
            match next {
                Ok(next) => c.execute(
                    "UPDATE routines SET next_run_at=?2 WHERE id=?1",
                    params![id, next],
                )?,
                Err(_) => c.execute("UPDATE routines SET enabled=0 WHERE id=?1", [id])?,
            };
        }
    }
    for bot in touched {
        bot_workbench::drain(a, &bot);
    }
    Ok(())
}
pub fn spawn_scheduler(a: App) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            if a.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            if let Err(e) = tick(&a, crate::time_util::now()) {
                eprintln!("routine scheduler failed: {e}");
            }
            if a.shared() && a.starting_work() {
                if let Some(company) = a.company {
                    company.scheduled_reports(&a, crate::time_util::now());
                }
            }
            if let Err(e) = approvals::sweep_app(&a) {
                eprintln!("could not expire old approvals: {e}");
            }
            // Also covers a connection made while the app was closed or the card was being made.
            approvals::resume_connected(&a);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::because;

    #[test]
    fn a_failed_routine_gives_a_reason_only_when_there_is_one_to_read() {
        for internal in [
            "CLI exited unsuccessfully (exit status: 1); inspect persisted events",
            "CLI did not emit a successful terminal result; inspect persisted events",
        ] {
            assert_eq!(because(internal), "");
        }
        // The chat and the assistant find a spent plan inside the wrapped line.
        assert_eq!(
            because(crate::runner::LIMITED),
            format!("原因：{}", crate::runner::LIMITED)
        );
    }
}
