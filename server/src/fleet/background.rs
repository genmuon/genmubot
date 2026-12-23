//! Long work a Bot hands to a separate run of itself, so its conversation stays free to talk.
//! It is a delegation to the same Bot ([`super::ask`]): the same scope ceiling, author and daily
//! cap, and its last reply comes back to the conversation through [`super::back`]. It runs in a
//! tab of its own that no list shows, beside the Bot's other runs, and nothing said or stopped in
//! the conversation reaches it; only its own card's Stop does, or the Bot itself, asked in that
//! conversation, through `background_stop` and `background_add` ([`stop`], [`add`]).
use super::*;

/// How many a Bot keeps going at once. Each is a whole CLI run on the same machine and workspace
/// and spends the same daily allowance; more would mostly fight over files and tokens.
pub const LIMIT: i64 = 3;
/// Its tab: no tab a person opens has a `:` (`threads::validate`).
pub const THREAD_PREFIX: &str = "bg:";
const TITLE_CHARS: usize = 40;

pub(super) fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS background_runs(task_id TEXT PRIMARY KEY REFERENCES tasks(id),parent_task TEXT NOT NULL REFERENCES tasks(id),title TEXT NOT NULL);")
}

/// SQL: whether the task in `column` is a background run.
pub fn sql(column: &str) -> String {
    format!("{column} IN (SELECT task_id FROM background_runs)")
}

pub fn title(c: &Connection, task: &str) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT title FROM background_runs WHERE task_id=?1",
        [task],
        |r| r.get(0),
    )
    .optional()
}

/// Queues `job` as a background run of `bot`, asked from its running turn `task`.
pub fn start(
    a: &crate::App,
    c: &mut Connection,
    bot: &str,
    task: &str,
    job: &str,
    title: &str,
) -> Result<String, String> {
    let tx = c.transaction().map_err(|e| e.to_string())?;
    let queued = start_in(a, &tx, bot, task, job, None, title)?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(queued)
}

fn is_run_active(c: &Connection, task_id: &str, status: &str) -> rusqlite::Result<bool> {
    if matches!(status, "queued" | "running") {
        return Ok(true);
    }
    if delegation::stopped(c, task_id)? {
        return Ok(false);
    }
    let has_newer_bg: bool = c.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM delegations d
             JOIN background_runs b ON b.task_id=d.task_id
             JOIN tasks t ON t.id=b.task_id
             WHERE d.parent_task=?1
               AND (t.status IN ('queued','running')
                    OR EXISTS(SELECT 1 FROM connector_actions a WHERE a.task_id=t.id AND a.status IN ('pending','approved'))
                    OR EXISTS(SELECT 1 FROM delegations d2 WHERE d2.parent_task=t.id))
         )",
        [task_id],
        |r| r.get(0),
    )?;
    if has_newer_bg {
        return Ok(false);
    }
    let waiting_action: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM connector_actions WHERE task_id=?1 AND status IN ('pending','approved'))",
        [task_id],
        |r| r.get(0),
    )?;
    if waiting_action {
        return Ok(true);
    }
    Ok(delegation::active_descendants(c, task_id)? > 0)
}

fn active_count(c: &Connection, bot: &str) -> rusqlite::Result<i64> {
    let mut q = c.prepare_cached(
        "SELECT b.task_id, t.status
         FROM background_runs b
         JOIN tasks t ON t.id=b.task_id
         WHERE t.bot_id=?1
           AND (t.status IN ('queued','running')
                OR EXISTS(SELECT 1 FROM connector_actions a WHERE a.task_id=t.id AND a.status IN ('pending','approved'))
                OR EXISTS(SELECT 1 FROM delegations d WHERE d.parent_task=t.id AND d.task_id NOT IN (SELECT task_id FROM background_runs)))",
    )?;
    let rows = q
        .query_map([bot], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut count = 0i64;
    for (id, status) in rows {
        if is_run_active(c, &id, &status)? {
            count += 1;
        }
    }
    Ok(count)
}

fn start_in(
    a: &crate::App,
    tx: &Connection,
    bot: &str,
    task: &str,
    job: &str,
    supplement: Option<(&str, &str)>,
    title: &str,
) -> Result<String, String> {
    let c = tx;
    let job = job.trim();
    if job.is_empty() || job.len() > 32000 {
        return Err("task 要写清楚要做的事（1–32000 字节）。".into());
    }
    let title = match title.split_whitespace().collect::<Vec<_>>().join(" ") {
        title if title.is_empty() => job.split_whitespace().collect::<Vec<_>>().join(" "),
        title => title,
    };
    let title: String = title.chars().take(TITLE_CHARS).collect();
    let current: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM tasks t JOIN task_access a ON a.task_id=t.id WHERE t.id=?1 AND t.bot_id=?2 AND t.status='running')", params![task,bot], |r| r.get(0)).map_err(|e| e.to_string())?;
    if !current || stopped(c, task).map_err(|e| e.to_string())? {
        return Err("The source task is no longer running".into());
    }
    let thread = bot_workbench::thread_of(c, task).map_err(|e| e.to_string())?;
    if thread.starts_with(THREAD_PREFIX) {
        return Err("你已经在后台了，直接做完。".into());
    }
    let in_room: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM room_runs WHERE task_id=?1)",
            [task],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if in_room {
        return Err("协作里不能交给后台，直接做或者告诉用户。".into());
    }
    if let Some(reason) = over_cap(c, bot, a.hooks.policy().shared(a)) {
        return Err(reason);
    }
    let going = active_count(c, bot).map_err(|e| e.to_string())?;
    if going >= LIMIT {
        return Err(format!(
            "后台已经有 {LIMIT} 件在做了。等其中一件做完再交，或者这件自己接着做。"
        ));
    }
    let hops = delegation::hops(c, task) + 1;
    if hops >= delegation::MAX_HOPS {
        return Err("这件事已经转了太多手，自己做完或者告诉用户。".into());
    }
    let body = match supplement {
        Some((prior, more)) => format!(
            "{prior}\n\n（补充：{more}\n上一轮做这件事时为了这条补充停了下来，已经做的改动还在。先看看做到哪了，再按补充接着做完。）"
        ),
        None => job.to_owned(),
    };
    let prompt = format!(
        "（这是你在一段对话里交给后台的活「{title}」。你看不到那段对话，用户也看不到这里；这一轮最后的回复会自动送回那段对话，所以最后写清楚结果。不要再交给后台。）\n\n{body}"
    );
    let queued = delegation::send(
        a,
        tx,
        task,
        bot,
        &format!("background:{}", Uuid::new_v4()),
        job,
        &prompt,
        "background",
        json!({"title":title}),
    )
    .map_err(|e| e.1)?;
    tx.execute(
        "INSERT INTO delegations(task_id,parent_task,from_bot,hops) VALUES(?1,?2,?3,?4)",
        params![queued, task, bot, hops],
    )
    .and_then(|_| {
        tx.execute(
            "INSERT INTO background_runs(task_id,parent_task,title) VALUES(?1,?2,?3)",
            params![queued, task, title],
        )
    })
    .and_then(|_| {
        tx.execute(
            "INSERT INTO thread_tasks(task_id,thread_id) VALUES(?1,?2)",
            params![queued, format!("{THREAD_PREFIX}{queued}")],
        )
    })
    .map_err(|e| e.to_string())?;
    Ok(queued)
}

/// The run still going in the background for the conversation of `task` whose card says `title`:
/// the same title, or else the only one containing it.
fn pick(c: &Connection, bot: &str, task: &str, title: &str) -> Result<(String, String), String> {
    let thread = bot_workbench::thread_of(c, task).map_err(|e| e.to_string())?;
    let author: Option<String> = c
        .query_row(
            "SELECT author FROM bot_messages WHERE task_id=?1",
            [task],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .flatten();
    let runs = going(c, bot, &thread, author.as_deref()).map_err(|e| e.to_string())?;
    let titles = runs
        .iter()
        .filter_map(|run| run["title"].as_str())
        .collect::<Vec<_>>();
    if titles.is_empty() {
        return Err("这段对话没有还在后台做的活。".into());
    }
    let wanted = title.trim().to_lowercase();
    let exact = runs
        .iter()
        .filter(|run| {
            run["title"]
                .as_str()
                .is_some_and(|t| t.to_lowercase() == wanted)
        })
        .collect::<Vec<_>>();
    let found = if exact.is_empty() {
        runs.iter()
            .filter(|run| {
                !wanted.is_empty()
                    && run["title"]
                        .as_str()
                        .is_some_and(|t| t.to_lowercase().contains(&wanted))
            })
            .collect()
    } else {
        exact
    };
    match found[..] {
        [run] => Ok((
            run["task_id"].as_str().unwrap_or_default().to_owned(),
            run["title"].as_str().unwrap_or_default().to_owned(),
        )),
        _ => Err(format!(
            "title 要对上后台卡片上的一件：{}",
            titles.join("、")
        )),
    }
}

fn finish_stop(
    a: &crate::App,
    owner_bot: &str,
    stopped_tasks: Vec<String>,
    mut stopped_bots: Vec<String>,
) {
    for task in stopped_tasks {
        crate::signal_stop(a, &task);
    }
    stopped_bots.retain(|b| b != owner_bot);
    stopped_bots.sort();
    stopped_bots.dedup();
    if !stopped_bots.is_empty() {
        a.sync.bump_bots();
        a.sync.bump_waiting();
        for b in &stopped_bots {
            a.sync.bump_chat(b);
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let a = a.clone();
            runtime.spawn(async move {
                for b in stopped_bots {
                    bot_workbench::drain(&a, &b);
                }
            });
        }
    }
}

pub fn stop(
    a: &crate::App,
    c: &mut Connection,
    bot: &str,
    task: &str,
    title: &str,
) -> Result<String, String> {
    let tx = c.transaction().map_err(|e| e.to_string())?;
    let (id, title) = pick(&tx, bot, task, title)?;
    let mut stopped_tasks = Vec::new();
    let stopped_bots = crate::halt_tasks(&tx, &id, crate::STOP_REQUESTED, |t| {
        stopped_tasks.push(t.to_owned());
    })
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    finish_stop(a, bot, stopped_tasks, stopped_bots);
    Ok(title)
}

/// Adds to a background run of the conversation `task` is in. A CLI takes nothing mid-run, so
/// the run stops and a new one under the same title goes on with the old job and this on top.
pub fn add(
    a: &crate::App,
    c: &mut Connection,
    bot: &str,
    task: &str,
    title: &str,
    more: &str,
) -> Result<String, String> {
    let more = more.trim();
    if more.is_empty() || more.len() > 32000 {
        return Err(if more.is_empty() {
            "写清楚要补充什么。".into()
        } else {
            "task 要写清楚要做的事（1–32000 字节）。".into()
        });
    }
    let tx = c.transaction().map_err(|e| e.to_string())?;
    let (id, title) = pick(&tx, bot, task, title)?;
    let prior = instructions(&tx, &id).map_err(|e| e.to_string())?;
    let content = if prior.is_empty() {
        more.to_owned()
    } else {
        format!("{prior}\n\n{more}")
    };
    let mut stopped_tasks = Vec::new();
    let stopped_bots = crate::halt_tasks(&tx, &id, crate::STOP_REQUESTED, |t| {
        stopped_tasks.push(t.to_owned());
    })
    .map_err(|e| e.to_string())?;
    start_in(a, &tx, bot, task, &content, Some((&prior, more)), &title)?;
    tx.commit().map_err(|e| e.to_string())?;
    finish_stop(a, bot, stopped_tasks, stopped_bots);
    Ok(title)
}

/// A resumed job also needs its original instructions and earlier answers. Follow only its
/// background turns, stopping at the conversation that originally asked for the work.
fn instructions(c: &Connection, task: &str) -> rusqlite::Result<String> {
    let mut query = c.prepare(
        "WITH RECURSIVE previous(task_id) AS (
            SELECT ?1 UNION SELECT d.parent_task FROM previous p
            JOIN delegations d ON d.task_id=p.task_id
            JOIN background_runs b ON b.task_id=d.parent_task
         )
         SELECT t.prompt FROM previous p JOIN tasks t ON t.id=p.task_id
         JOIN bot_messages m ON m.task_id=t.id
         WHERE json_extract(m.payload,'$.hidden') IS NULL
           AND m.origin NOT IN ('system','report')
         ORDER BY t.rowid",
    )?;
    let prompts = query
        .query_map([task], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(prompts.join("\n\n"))
}

/// The background runs still going for `thread` of `bot`'s chat, for its "In the background"
/// cards. In the team Bots' workbench only the author's own: no one else may stop them.
pub fn going(
    c: &Connection,
    bot: &str,
    thread: &str,
    author: Option<&str>,
) -> rusqlite::Result<Vec<Value>> {
    let mut q = c.prepare_cached(&format!(
        "SELECT b.task_id, b.title, t.status
         FROM background_runs b
         JOIN tasks t ON t.id=b.task_id
         JOIN bot_messages m ON m.task_id=t.id
         WHERE t.bot_id=?1 AND m.author IS ?3 AND {}=?2
           AND (t.status IN ('queued','running')
                OR EXISTS(SELECT 1 FROM connector_actions a WHERE a.task_id=t.id AND a.status IN ('pending','approved'))
                OR EXISTS(SELECT 1 FROM delegations d WHERE d.parent_task=t.id AND d.task_id NOT IN (SELECT task_id FROM background_runs)))
         ORDER BY t.created_at,t.rowid",
        bot_workbench::threads::of("b.parent_task"),
    ))?;
    let rows = q
        .query_map(params![bot, thread, author], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for (id, title, status) in rows {
        if is_run_active(c, &id, &status)? {
            out.push(json!({"task_id": id, "title": title}));
        }
    }
    Ok(out)
}

/// The oldest queued background run of `bot` no worker has taken yet (`registered`).
pub fn next(c: &Connection, bot: &str, registered: &[String]) -> rusqlite::Result<Option<String>> {
    c.prepare_cached(
        "SELECT t.id FROM tasks t INDEXED BY tasks_queued
         CROSS JOIN background_runs b ON t.id=b.task_id
         WHERE t.bot_id=?1 AND t.status='queued' AND t.id NOT IN (SELECT value FROM json_each(?2))
         ORDER BY t.created_at,t.rowid LIMIT 1",
    )?
    .query_row(
        params![bot, serde_json::to_string(registered).unwrap()],
        |r| r.get(0),
    )
    .optional()
}

#[cfg(test)]
mod property_tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]

        /// A Bot accepts at most `LIMIT` (3) concurrent background runs, and any Unicode
        /// title (including CJK and emoji) is whitespace-collapsed and truncated to at most
        /// `TITLE_CHARS` (40) Unicode scalar values without panicking.
        #[test]
        fn background_runs_enforce_concurrent_cap_and_unicode_title_truncation(
            raw_title in "[\\s\\w测试🚀🔥]{0,90}",
            attempt_count in 1usize..=6usize,
        ) {
            let a = crate::solo_app();
            let mut c = a.db.lock().unwrap();
            crate::init_db(&c).unwrap();
            c.execute_batch(
                "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','claude','');
                 INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('parent','b','p','running','k');
                 INSERT INTO task_access(task_id,access,computer_use) VALUES('parent','workspace',0);",
            )
            .unwrap();

            let mut started = 0usize;
            for i in 0..attempt_count {
                let res = start(&a, &mut c, "b", "parent", &format!("job-{i} do work"), &raw_title);
                if started < LIMIT as usize {
                    let task_id = res.expect("under concurrent cap must succeed");
                    let saved_title = title(&c, &task_id).unwrap().expect("title stored");
                    prop_assert!(
                        saved_title.chars().count() <= TITLE_CHARS,
                        "title exceeded TITLE_CHARS: {saved_title:?}"
                    );
                    prop_assert!(!saved_title.is_empty());
                    started += 1;
                } else {
                    prop_assert!(res.is_err(), "exceeding LIMIT ({LIMIT}) must fail");
                }
            }
            prop_assert_eq!(started, attempt_count.min(LIMIT as usize));
        }
    }
}
