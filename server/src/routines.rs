//! Routines: a bot's repeating tasks, on a five-field cron in the host's local time.
use super::*;
use rusqlite::OptionalExtension;

mod cron;
mod scheduler;

pub use cron::next_after;
pub use scheduler::{finish, settle, spawn_scheduler};
use scheduler::{fire, fire_in};

/// A check with nothing to report answers with this. The client knows it too (client-rune/src/presentation.rs).
pub const SILENT: &str = "[[nothing-to-report]]";

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS routines(id TEXT PRIMARY KEY,bot_id TEXT NOT NULL REFERENCES bots(id),name TEXT NOT NULL,schedule TEXT NOT NULL,prompt TEXT NOT NULL,enabled INTEGER NOT NULL DEFAULT 1,next_run_at INTEGER NOT NULL,last_run_at INTEGER,created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),quiet INTEGER NOT NULL DEFAULT 0,failure_count INTEGER NOT NULL DEFAULT 0,last_error TEXT);
CREATE INDEX IF NOT EXISTS routines_due ON routines(enabled,next_run_at);
CREATE TABLE IF NOT EXISTS routine_watch(routine_id TEXT PRIMARY KEY,path TEXT NOT NULL,pending TEXT);
CREATE TABLE IF NOT EXISTS routine_threads(routine_id TEXT PRIMARY KEY REFERENCES routines(id) ON DELETE CASCADE,thread_id TEXT NOT NULL REFERENCES bot_threads(id));")?;
    Ok(())
}

const REPLY_SHOWN: usize = 600;

fn row(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "bot_id": r.get::<_, String>(1)?,
        "name": r.get::<_, String>(2)?,
        "schedule": r.get::<_, String>(3)?,
        "prompt": r.get::<_, String>(4)?,
        "enabled": r.get::<_, bool>(5)?,
        "next_run_at": r.get::<_, i64>(6)?,
        "last_run_at": r.get::<_, Option<i64>>(7)?,
        "quiet": r.get::<_, bool>(8)?,
        "failure_count": r.get::<_, i64>(9)?,
        "last_error": r.get::<_, Option<String>>(10)?,
        "watch": r.get::<_, Option<String>>(11)?
    }))
}
const COLUMNS: &str = "r.id,r.bot_id,r.name,r.schedule,r.prompt,r.enabled,r.next_run_at,r.last_run_at,r.quiet,r.failure_count,r.last_error,(SELECT path FROM routine_watch w WHERE w.routine_id=r.id)";

/// A routine that watches the space instead of the clock waits here until something changes
/// (`scheduler::notice`). Its own table, so older releases still open the data.
const IDLE: i64 = i64::MAX;

/// When a routine runs next: its schedule's next slot, or never until a change for one that watches.
/// The schedule of a routine that runs once, at its `next_run_at`, then turns itself off.
pub const ONCE: &str = "@once";
const ONCE_RAN: &str = "一次 · 已运行";

fn once_ran(routine: &Value) -> bool {
    routine["schedule"] == ONCE && routine["last_run_at"].is_i64()
}

fn next_of(routine: &Value, at: i64) -> Result<i64, String> {
    if routine["watch"].is_string() {
        return Ok(IDLE);
    }
    if routine["schedule"] == ONCE {
        if once_ran(routine) {
            return Err(ONCE_RAN.into());
        }
        return routine["next_run_at"]
            .as_i64()
            .filter(|next| *next > at)
            .ok_or_else(|| "这个一次性的定时任务已经到过点了".into());
    }
    next_after(routine["schedule"].as_str().unwrap_or(""), at)
}
pub fn list(c: &Connection, bot: &str) -> rusqlite::Result<Value> {
    let mut q = c.prepare(&format!(
        "SELECT {COLUMNS} FROM routines r WHERE r.bot_id=?1 ORDER BY r.created_at,r.rowid"
    ))?;
    let routines = q.query_map([bot], row)?.collect::<Result<Vec<_>, _>>()?;
    Ok(json!({"routines":routines}))
}

pub fn all(a: &App, c: &Connection) -> rusqlite::Result<Value> {
    let sleeping: std::collections::HashSet<String> = quota::sleeping(a, c)?.into_iter().collect();
    let mut q = c.prepare(&format!(
        "SELECT {COLUMNS},b.name
         FROM routines r
         JOIN bots b ON b.id=r.bot_id
         LEFT JOIN bot_metadata m ON m.bot_id=b.id
         WHERE m.deleted_at IS NULL AND b.provider<>?1
         ORDER BY (r.failure_count > 0) DESC, r.enabled DESC, r.created_at, r.rowid"
    ))?;
    let mut routines = Vec::new();
    let mut enabled_count = 0usize;
    let mut failing_count = 0usize;
    let mut paused_count = 0usize;
    let rows = q.query_map([rooms::PROVIDER], |r| {
        Ok((row(r)?, r.get::<_, String>(12)?))
    })?;
    for entry in rows {
        let (mut item, bot_name) = entry?;
        if item["bot_id"]
            .as_str()
            .is_some_and(|id| special::is(c, id).unwrap_or(false))
        {
            continue;
        }
        let bot_sleeping = item["bot_id"]
            .as_str()
            .is_some_and(|id| sleeping.contains(id));
        let enabled = item["enabled"] == true;
        let failures = item["failure_count"].as_i64().unwrap_or(0);
        if enabled {
            enabled_count += 1;
        }
        if failures > 0 {
            failing_count += 1;
        }
        if !enabled && failures >= 3 {
            paused_count += 1;
        }
        item["bot_name"] = json!(bot_name);
        item["bot_sleeping"] = json!(bot_sleeping);
        routines.push(item);
    }
    let total = routines.len();
    Ok(json!({
        "routines": routines,
        "summary": {
            "total": total,
            "enabled": enabled_count,
            "failing": failing_count,
            "paused": paused_count,
        },
    }))
}
pub fn create(
    c: &Connection,
    bot: &str,
    name: &str,
    schedule: &str,
    prompt: &str,
    quiet: bool,
) -> Result<Value, String> {
    // An empty schedule is a watching routine's alone (create_watch).
    if schedule.trim().is_empty() {
        return Err("A routine needs a schedule or a watch".into());
    }
    let next = next_after(schedule, approvals::now())?;
    create_shared(c, bot, name, schedule, next, prompt, quiet)
}

/// A routine that runs once, at `at` (`YYYY-MM-DD HH:MM` local), such as checking back tomorrow.
pub fn create_once(
    c: &Connection,
    bot: &str,
    name: &str,
    at: &str,
    prompt: &str,
    quiet: bool,
) -> Result<Value, String> {
    let next = cron::at(at)?;
    let now = approvals::now();
    if next <= now || next > now + 366 * 86400 {
        return Err("The time must be in the coming year, after now".into());
    }
    create_shared(c, bot, name, ONCE, next, prompt, quiet)
}

/// A routine that runs when something at `path` in My files changes (a `mine/…` key, a file or
/// a folder), by anyone but this Bot.
pub fn create_watch(
    a: &App,
    c: &Connection,
    bot: &str,
    name: &str,
    path: &str,
    prompt: &str,
    quiet: bool,
) -> Result<Value, String> {
    let tx = c
        .unchecked_transaction()
        .map_err(|_| "Could not save the routine".to_owned())?;
    let made = create_watch_in(a, &tx, bot, name, path, prompt, quiet).map_err(|e| e.1)?;
    tx.commit()
        .map_err(|_| "Could not save the routine".to_owned())?;
    Ok(made)
}

fn validate_name(name: &str) -> Result<&str, ApiError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || name.len() > 100 {
        return Err(bad("定时任务名称不能为空，且不能超过 100 字节"));
    }
    Ok(trimmed)
}

fn validate_prompt(prompt: &str) -> Result<(), ApiError> {
    if prompt.trim().is_empty() || prompt.len() > 8000 {
        return Err(bad("定时任务指令不能为空，且不能超过 8000 字节"));
    }
    Ok(())
}

fn validate_cron(schedule: &str, now: i64) -> Result<(&str, i64), ApiError> {
    let trimmed = schedule.trim();
    if trimmed.is_empty() {
        return Err(bad("定时规则格式不正确，请使用 5 段 Cron 表达式"));
    }
    let next =
        next_after(trimmed, now).map_err(|_| bad("定时规则格式不正确，请使用 5 段 Cron 表达式"))?;
    Ok((trimmed, next))
}

fn validate_once(at: &str, now: i64) -> Result<i64, ApiError> {
    let next = cron::at(at).map_err(|_| bad("时间格式不正确，请使用 YYYY-MM-DD HH:MM"))?;
    if next <= now || next > now + 366 * 86400 {
        return Err(bad("单次运行时间必须在未来一年内"));
    }
    Ok(next)
}

fn check_watch_target(a: &App, c: &Connection, bot: &str, path: &str) -> Result<String, ApiError> {
    if market::traded(c, bot).is_some() {
        return Err(bad("从市场获取的 Bot 不能盯资料空间"));
    }
    if rooms::is_room(c, bot)? {
        return Err(bad("群聊不能盯资料空间"));
    }
    if special::is(c, bot)? {
        return Err(bad("特殊 Bot 不能设置定时任务"));
    }
    let parts = space::parts(path).map_err(|_| bad("只能盯我的资料里的内容"))?;
    let ["mine", rest @ ..] = parts.as_slice() else {
        return Err(bad("只能盯我的资料里的内容"));
    };
    if rest.first().is_some_and(|top| {
        top.trim_end_matches(['.', ' '])
            .eq_ignore_ascii_case("bots")
    }) {
        return Err(bad("只能盯我的资料里的内容"));
    }
    let normalized = parts.join("/");
    match space::place(a, c, &normalized) {
        Ok(space::Place::Mine(..)) => Ok(normalized),
        _ => Err(bad("只能盯我的资料里的内容")),
    }
}

fn create_watch_in(
    a: &App,
    c: &Connection,
    bot: &str,
    name: &str,
    path: &str,
    prompt: &str,
    quiet: bool,
) -> Result<Value, ApiError> {
    let path = check_watch_target(a, c, bot, path)?;
    let made = create_shared(c, bot, name, "", IDLE, prompt, quiet).map_err(bad)?;
    c.execute(
        "INSERT INTO routine_watch(routine_id,path) VALUES(?1,?2)",
        params![made["id"].as_str(), path],
    )?;
    Ok(made)
}

fn create_shared(
    c: &Connection,
    bot: &str,
    name: &str,
    schedule: &str,
    next: i64,
    prompt: &str,
    quiet: bool,
) -> Result<Value, String> {
    if name.trim().is_empty() || name.len() > 100 || prompt.trim().is_empty() || prompt.len() > 8000
    {
        return Err(
            "A routine needs a name (up to 100 bytes) and a prompt (up to 8000 bytes)".into(),
        );
    }
    if special::is(c, bot).unwrap_or(false) {
        return Err("A special bot doesn't do schedules".into());
    }
    if rooms::is_room(c, bot).unwrap_or(false) {
        return Err("A group chat doesn't do schedules".into());
    }
    let id = Uuid::new_v4().to_string();
    // A bot from the market doesn't get to run by itself until its owner says so.
    let enabled = market::traded(c, bot).is_none();
    c.execute(
        "INSERT INTO routines(id,bot_id,name,schedule,prompt,enabled,next_run_at,quiet) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![id, bot, name.trim(), schedule.trim(), prompt, enabled, next, quiet],
    )
    .map_err(|_| "Could not save the routine")?;
    Ok(json!({"id":id,"next_run_at":next,"enabled":enabled}))
}
pub fn remove(c: &Connection, bot: &str, id: &str) -> Result<Value, ApiError> {
    let deleted = c.execute(
        "DELETE FROM routines WHERE id=?1 AND bot_id=?2",
        params![id, bot],
    )?;
    c.execute(
        "DELETE FROM routine_watch WHERE routine_id=?1 AND ?2",
        params![id, deleted == 1],
    )?;
    Ok(json!({"deleted":deleted == 1}))
}

fn get(c: &Connection, id: &str) -> Result<Value, ApiError> {
    c.query_row(
        &format!(
            "SELECT {COLUMNS} FROM routines r
             JOIN bots b ON b.id=r.bot_id
             LEFT JOIN bot_metadata m ON m.bot_id=b.id
             WHERE r.id=?1 AND m.deleted_at IS NULL"
        ),
        [id],
        row,
    )
    .map_err(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => {
            ApiError(StatusCode::NOT_FOUND, "找不到这个定时任务".into())
        }
        other => other.into(),
    })
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Watch {
    name: String,
    watch: String,
    prompt: String,
    #[serde(default)]
    quiet: bool,
    /// Run once now too, as for a table column it is to fill.
    #[serde(default)]
    now: bool,
}
pub async fn watch_route(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: HeaderMap,
    Json(w): Json<Watch>,
) -> ApiResult {
    if a.hooks.policy().shared(&a) && !a.hooks.policy().central_bot_allowed(&headers, &bot) {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into()));
    }
    let made = {
        let mut c = a.db.lock().unwrap();
        let tx = c.transaction()?;
        bot_workbench::bot(&a, &tx, &bot)?;
        let made = create_watch_in(&a, &tx, &bot, &w.name, &w.watch, &w.prompt, w.quiet)?;
        if w.now {
            let id = made["id"].as_str().unwrap();
            let routine = get(&tx, id)?;
            // Atomic with creation: a failed first run rolls back both routines and routine_watch.
            fire_in(&a, &tx, &routine, approvals::now(), 0)?;
        }
        tx.commit()?;
        made
    };
    if w.now {
        bot_workbench::drain(&a, &bot);
    }
    Ok(Json(made))
}
pub async fn all_route(State(a): State<App>, headers: HeaderMap) -> ApiResult {
    let c = a.db.lock().unwrap();
    let mut listed = all(&a, &c)?;
    if a.hooks.policy().shared(&a) {
        if let Some(routines) = listed["routines"].as_array_mut() {
            routines.retain(|r| {
                r["bot_id"]
                    .as_str()
                    .is_some_and(|bot| a.hooks.policy().central_bot_allowed(&headers, bot))
            });
        }
    }
    Ok(Json(listed))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRoutine {
    bot_id: String,
    name: String,
    #[serde(default)]
    schedule: Option<String>,
    #[serde(default)]
    at: Option<String>,
    #[serde(default)]
    watch: Option<String>,
    prompt: String,
    #[serde(default)]
    quiet: bool,
    #[serde(default)]
    now: bool,
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

pub async fn create_route(
    State(a): State<App>,
    headers: HeaderMap,
    Json(req): Json<CreateRoutine>,
) -> ApiResult {
    if a.hooks.policy().shared(&a) && !a.hooks.policy().central_bot_allowed(&headers, &req.bot_id) {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into()));
    }
    validate_name(&req.name)?;
    validate_prompt(&req.prompt)?;
    let now = approvals::now();
    enum Trigger<'a> {
        Schedule(&'a str, i64),
        Once(i64),
        Watch(&'a str),
    }
    let trigger = match (
        non_empty(req.schedule.as_deref()),
        non_empty(req.at.as_deref()),
        non_empty(req.watch.as_deref()),
    ) {
        (Some(expr), None, None) => {
            let (expr, next) = validate_cron(expr, now)?;
            Trigger::Schedule(expr, next)
        }
        (None, Some(when), None) => Trigger::Once(validate_once(when, now)?),
        (None, None, Some(path)) => Trigger::Watch(path),
        _ => return Err(bad("定时规则、单次时间和监听路径必须且只能填写一项")),
    };
    let created = {
        let mut c = a.db.lock().unwrap();
        let tx = c.transaction()?;
        bot_workbench::bot(&a, &tx, &req.bot_id)?;
        if special::is(&tx, &req.bot_id)? {
            return Err(bad("特殊 Bot 不能设置定时任务"));
        }
        if rooms::is_room(&tx, &req.bot_id)? {
            return Err(bad(if matches!(trigger, Trigger::Watch(_)) {
                "群聊不能盯资料空间"
            } else {
                "定时任务无效"
            }));
        }
        let id = match trigger {
            Trigger::Schedule(expr, next) => {
                let made = create_shared(
                    &tx,
                    &req.bot_id,
                    &req.name,
                    expr,
                    next,
                    &req.prompt,
                    req.quiet,
                )
                .map_err(bad)?;
                made["id"].as_str().unwrap().to_owned()
            }
            Trigger::Once(next) => {
                let made = create_shared(
                    &tx,
                    &req.bot_id,
                    &req.name,
                    ONCE,
                    next,
                    &req.prompt,
                    req.quiet,
                )
                .map_err(bad)?;
                made["id"].as_str().unwrap().to_owned()
            }
            Trigger::Watch(path) => {
                let made = create_watch_in(
                    &a,
                    &tx,
                    &req.bot_id,
                    &req.name,
                    path,
                    &req.prompt,
                    req.quiet,
                )?;
                made["id"].as_str().unwrap().to_owned()
            }
        };
        if req.now {
            a.hooks.policy().require_admission(&a)?;
            let routine = get(&tx, &id)?;
            fire_in(&a, &tx, &routine, now, 0)?;
        }
        let created = get(&tx, &id)?;
        tx.commit()?;
        created
    };
    if req.now {
        bot_workbench::drain(&a, &req.bot_id);
    }
    Ok(Json(created))
}

pub async fn list_route(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    if a.hooks.policy().shared(&a) && !a.hooks.policy().central_bot_allowed(&headers, &bot) {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into()));
    }
    let c = a.db.lock().unwrap();
    bot_workbench::bot(&a, &c, &bot)?;
    Ok(Json(list(&c, &bot)?))
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    quiet: Option<bool>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    schedule: Option<String>,
    #[serde(default)]
    at: Option<String>,
    #[serde(default)]
    watch: Option<String>,
}
pub async fn set_enabled(
    State(a): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(change): Json<Change>,
) -> ApiResult {
    let name = change.name.as_deref().map(validate_name).transpose()?;
    if let Some(ref prompt) = change.prompt {
        validate_prompt(prompt)?;
    }
    let now = approvals::now();
    enum TriggerUpdate<'a> {
        None,
        Schedule(&'a str, i64),
        Once(i64),
        Watch(&'a str),
    }
    let trigger = match (
        non_empty(change.schedule.as_deref()),
        non_empty(change.at.as_deref()),
        non_empty(change.watch.as_deref()),
    ) {
        (None, None, None) => TriggerUpdate::None,
        (Some(expr), None, None) => {
            let (expr, next) = validate_cron(expr, now)?;
            TriggerUpdate::Schedule(expr, next)
        }
        (None, Some(when), None) => TriggerUpdate::Once(validate_once(when, now)?),
        (None, None, Some(path)) => TriggerUpdate::Watch(path),
        _ => return Err(bad("定时规则、单次时间和监听路径只能设置一项")),
    };
    let c = a.db.lock().unwrap();
    let routine = get(&c, &id)?;
    let bot = routine["bot_id"].as_str().unwrap().to_owned();
    if a.hooks.policy().shared(&a) && !a.hooks.policy().central_bot_allowed(&headers, &bot) {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个定时任务".into()));
    }
    if a.hooks.execution().purging(&a, &bot) {
        return Err(ApiError(
            StatusCode::CONFLICT,
            crate::hooks::WORK_PURGING.into(),
        ));
    }
    if special::is(&c, &bot)? {
        return Err(bad("特殊 Bot 不能设置定时任务"));
    }
    if rooms::is_room(&c, &bot)? {
        return Err(bad("定时任务无效"));
    }
    let tx = c.unchecked_transaction()?;
    if let Some(trimmed) = name {
        tx.execute(
            "UPDATE routines SET name=?2 WHERE id=?1",
            params![id, trimmed],
        )?;
    }
    if let Some(ref prompt) = change.prompt {
        tx.execute(
            "UPDATE routines SET prompt=?2 WHERE id=?1",
            params![id, prompt],
        )?;
    }
    match trigger {
        TriggerUpdate::None => {}
        TriggerUpdate::Schedule(trimmed, next) => {
            tx.execute("DELETE FROM routine_watch WHERE routine_id=?1", [&id])?;
            tx.execute(
                "UPDATE routines SET schedule=?2,next_run_at=?3 WHERE id=?1",
                params![id, trimmed, next],
            )?;
        }
        TriggerUpdate::Once(next) => {
            tx.execute("DELETE FROM routine_watch WHERE routine_id=?1", [&id])?;
            tx.execute(
                "UPDATE routines SET schedule=?2,next_run_at=?3,last_run_at=NULL WHERE id=?1",
                params![id, ONCE, next],
            )?;
        }
        TriggerUpdate::Watch(watch) => {
            let path = check_watch_target(&a, &tx, &bot, watch)?;
            let same_watch = routine["watch"].as_str() == Some(path.as_str());
            if !same_watch {
                tx.execute(
                    "UPDATE routines SET schedule='',next_run_at=?2 WHERE id=?1",
                    params![id, IDLE],
                )?;
            }
            tx.execute(
                "INSERT INTO routine_watch(routine_id,path,pending) VALUES(?1,?2,NULL)
                 ON CONFLICT(routine_id) DO UPDATE SET path=excluded.path,pending=CASE WHEN routine_watch.path=excluded.path THEN routine_watch.pending ELSE NULL END",
                params![id, path],
            )?;
        }
    }
    if let Some(enabled) = change.enabled {
        let resuming = enabled && routine["enabled"] != true;
        // A resumed routine waits for its next slot instead of firing for the time it was paused.
        let next = if resuming {
            let current = get(&tx, &id)?;
            Some(next_of(&current, now).map_err(bad)?)
        } else {
            None
        };
        tx.execute(
            "UPDATE routines SET enabled=?2,next_run_at=coalesce(?3,next_run_at),failure_count=CASE WHEN ?2 THEN 0 ELSE failure_count END,last_error=CASE WHEN ?2 THEN NULL ELSE last_error END WHERE id=?1",
            params![id, enabled, next],
        )?;
        if !enabled {
            tx.execute(
                "UPDATE routine_watch SET pending=NULL WHERE routine_id=?1",
                [&id],
            )?;
        }
    }
    if let Some(quiet) = change.quiet {
        tx.execute(
            "UPDATE routines SET quiet=?2 WHERE id=?1",
            params![id, quiet],
        )?;
    }
    tx.commit()?;
    Ok(Json(get(&c, &id)?))
}
pub async fn delete_route(
    State(a): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let c = a.db.lock().unwrap();
    let routine = get(&c, &id)?;
    let bot = routine["bot_id"].as_str().unwrap();
    if a.hooks.policy().shared(&a) && !a.hooks.policy().central_bot_allowed(&headers, bot) {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个定时任务".into()));
    }
    if a.hooks.execution().purging(&a, bot) {
        return Err(ApiError(
            StatusCode::CONFLICT,
            crate::hooks::WORK_PURGING.into(),
        ));
    }
    Ok(Json(remove(&c, bot, &id)?))
}
pub async fn run_now(
    State(a): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let bot = {
        let mut c = a.db.lock().unwrap();
        a.hooks.policy().require_admission(&a)?;
        let routine = get(&c, &id)?;
        let bot = routine["bot_id"].as_str().unwrap().to_owned();
        if a.hooks.policy().shared(&a) && !a.hooks.policy().central_bot_allowed(&headers, &bot) {
            return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个定时任务".into()));
        }
        if a.hooks.execution().purging(&a, &bot) {
            return Err(ApiError(
                StatusCode::CONFLICT,
                crate::hooks::WORK_PURGING.into(),
            ));
        }
        if rooms::is_room(&c, &bot)? {
            return Err(bad("定时任务无效"));
        }
        fire(&a, &mut c, &routine, approvals::now(), 0)?;
        bot
    };
    bot_workbench::drain(&a, &bot);
    Ok(Json(json!({"started":true})))
}

/// Atomically clears failure state (and re-enables an auto-paused or failed one-off routine)
/// and triggers an immediate retry run.
pub async fn retry_now(
    State(a): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let (bot, updated) = {
        let c = a.db.lock().unwrap();
        a.hooks.policy().require_admission(&a)?;
        let tx = c.unchecked_transaction()?;
        let routine = get(&tx, &id)?;
        let bot = routine["bot_id"].as_str().unwrap().to_owned();
        if a.hooks.policy().shared(&a) && !a.hooks.policy().central_bot_allowed(&headers, &bot) {
            return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个定时任务".into()));
        }
        if a.hooks.execution().purging(&a, &bot) {
            return Err(ApiError(
                StatusCode::CONFLICT,
                crate::hooks::WORK_PURGING.into(),
            ));
        }
        if special::is(&tx, &bot)? {
            return Err(bad("特殊 Bot 不能设置定时任务"));
        }
        if rooms::is_room(&tx, &bot)? {
            return Err(bad("定时任务无效"));
        }
        let enabled = routine["enabled"] == true;
        let failures = routine["failure_count"].as_i64().unwrap_or(0);
        let is_once = routine["schedule"].as_str() == Some(ONCE);
        if is_once && routine["last_run_at"].is_i64() && failures == 0 {
            return Err(conflict(ONCE_RAN));
        }
        let should_reenable = (!is_once && !enabled && failures >= 3) || (is_once && failures > 0);
        if !enabled && !should_reenable {
            return Err(conflict("这项定时任务已停用，请先启用后再试。"));
        }
        let now = approvals::now();
        let next_recomputed = if should_reenable && !is_once {
            Some(next_of(&routine, now).map_err(bad)?)
        } else {
            None
        };
        if is_once && failures > 0 {
            tx.execute(
                "UPDATE routines SET enabled=1,last_run_at=NULL,failure_count=0,last_error=NULL WHERE id=?1",
                [&id],
            )?;
        } else {
            tx.execute(
                "UPDATE routines SET enabled=CASE WHEN ?2 THEN 1 ELSE enabled END,next_run_at=coalesce(?3,next_run_at),failure_count=0,last_error=NULL WHERE id=?1",
                params![id, should_reenable, next_recomputed],
            )?;
        }
        let refreshed = get(&tx, &id)?;
        scheduler::fire_retry_in(&a, &tx, &refreshed, now, 0)?;
        let updated = get(&tx, &id)?;
        tx.commit()?;
        (bot, updated)
    };
    bot_workbench::drain(&a, &bot);
    Ok(Json(json!({"started": true, "routine": updated})))
}

pub async fn runs(State(a): State<App>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    let c = a.db.lock().unwrap();
    let routine = get(&c, &id)?;
    let bot_id = routine["bot_id"].as_str().unwrap();
    if a.hooks.policy().shared(&a) && !a.hooks.policy().central_bot_allowed(&headers, bot_id) {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个定时任务".into()));
    }
    quota::execution(&a, &c, bot_id, None)?;
    let main = if a.hooks.policy().shared(&a) {
        let from_entry = a.hooks.policy().central_main_thread(&a, bot_id)?;
        if from_entry.is_empty() {
            a.hooks.policy().central_main_header(&headers).to_owned()
        } else {
            from_entry
        }
    } else {
        String::new()
    };
    let mut q = c.prepare(
        "SELECT t.id,t.status,m.request_id,x.provider,m.origin,
                CAST(strftime('%s', t.updated_at) AS INTEGER),
                CAST(ROUND((julianday(t.updated_at) - julianday(t.created_at)) * 86400000.0) AS INTEGER)
         FROM bot_messages m
         JOIN tasks t ON t.id=m.task_id
         JOIN task_context x ON x.task_id=t.id
         WHERE m.bot_id=?1 AND m.request_id LIKE ?2 ORDER BY t.created_at DESC,t.rowid DESC LIMIT 20",
    )?;
    let rows = q
        .query_map(params![bot_id, format!("routine:{id}:%")], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<i64>>(5)?,
                r.get::<_, Option<i64>>(6)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut runs = Vec::new();
    for (task, status, request, provider, origin, updated_sec, elapsed_ms) in rows {
        let reply = bot_workbench::last_reply(&c, &task, &provider)?;
        let raw_thread = crate::bot_workbench::thread_of(&c, &task)?;
        let thread = if !main.is_empty() {
            if raw_thread == main {
                String::new()
            } else if raw_thread.is_empty() {
                crate::hooks::CENTRAL_ORIGINAL_MAIN.to_owned()
            } else {
                raw_thread
            }
        } else {
            raw_thread
        };
        let silent = origin == "quiet"
            && status == "completed"
            && reply.as_ref().is_some_and(|text| text.trim() == SILENT);
        let terminal = matches!(
            status.as_str(),
            "completed" | "failed" | "stopped" | "interrupted"
        );
        let (finished_at, duration_ms) = if terminal {
            (updated_sec, elapsed_ms.map(|ms| ms.max(0)))
        } else {
            (None, None)
        };
        let error = if status == "failed" {
            c.query_row(
                "SELECT data FROM events WHERE task_id=?1 AND kind='failed' ORDER BY id DESC LIMIT 1",
                [&task],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|v| {
                v["message"]
                    .as_str()
                    .or_else(|| v["error"].as_str())
                    .map(|msg| bot_workbench::clip(msg, REPLY_SHOWN))
            })
        } else {
            None
        };
        runs.push(json!({
            "task_id": task,
            "thread": thread,
            "status":if silent { "silent" } else { status.as_str() },
            "at":request.rsplit(':').next().and_then(|at| at.parse::<i64>().ok()),
            "finished_at": finished_at,
            "duration_ms": duration_ms,
            "error": error,
            "reply":reply
                .filter(|_| !silent)
                .map(|text| bot_workbench::clip(&bot_config::plain(&text), REPLY_SHOWN)),
        }));
    }
    Ok(Json(json!({"runs":runs})))
}

#[cfg(test)]
mod tests;
