//! Routines: a bot's repeating tasks, on a five-field cron in the time zone they were made in. One
//! without a zone, stored before they had any or made by an older app, goes by the host's clock.
use super::*;
use jiff::tz::TimeZone;
use rusqlite::OptionalExtension;

mod cron;
mod scheduler;

pub use cron::{next_after, zone};
pub use scheduler::{finish, settle, spawn_scheduler, tick};
use scheduler::{fire, fire_in};

/// A check with nothing to report answers with this. The client knows it too (client-rune/src/presentation.rs).
pub const SILENT: &str = "[[nothing-to-report]]";

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS routines(id TEXT PRIMARY KEY,bot_id TEXT NOT NULL REFERENCES bots(id),name TEXT NOT NULL,schedule TEXT NOT NULL,prompt TEXT NOT NULL,enabled INTEGER NOT NULL DEFAULT 1,next_run_at INTEGER NOT NULL,last_run_at INTEGER,created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),quiet INTEGER NOT NULL DEFAULT 0,failure_count INTEGER NOT NULL DEFAULT 0,last_error TEXT);
CREATE INDEX IF NOT EXISTS routines_due ON routines(enabled,next_run_at);
CREATE TABLE IF NOT EXISTS routine_watch(routine_id TEXT PRIMARY KEY,path TEXT NOT NULL,pending TEXT);
CREATE TABLE IF NOT EXISTS routine_zones(routine_id TEXT PRIMARY KEY REFERENCES routines(id) ON DELETE CASCADE,time_zone TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS routine_reports(routine_id TEXT PRIMARY KEY REFERENCES routines(id) ON DELETE CASCADE,sources TEXT NOT NULL,layout TEXT NOT NULL);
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
        "watch": r.get::<_, Option<String>>(11)?,
        "report": r.get::<_, Option<String>>(12)?.map(|sources| {
            r.get::<_, String>(13).map(|layout| json!({"sources":sources,"layout":layout}))
        }).transpose()?,
        "time_zone": r.get::<_, Option<String>>(14)?
    }))
}
const COLUMNS: &str = "r.id,r.bot_id,r.name,r.schedule,r.prompt,r.enabled,r.next_run_at,r.last_run_at,r.quiet,r.failure_count,r.last_error,
    (SELECT path FROM routine_watch WHERE routine_id=r.id),
    (SELECT sources FROM routine_reports WHERE routine_id=r.id),
    (SELECT layout FROM routine_reports WHERE routine_id=r.id),
    (SELECT time_zone FROM routine_zones WHERE routine_id=r.id)";

/// A routine that watches the space instead of the clock waits here until something changes
/// (`scheduler::notice`). Its own table, so older releases still open the data.
const IDLE: i64 = i64::MAX;

/// The schedule of a routine that runs once, at its `next_run_at`, then turns itself off.
pub const ONCE: &str = "@once";
const ONCE_RAN: &str = "一次 · 已运行";

fn once_ran(routine: &Value) -> bool {
    routine["schedule"] == ONCE && routine["last_run_at"].is_i64()
}

/// The clock a routine goes by; none is this machine's.
fn zone_of(routine: &Value) -> Option<TimeZone> {
    zone(routine["time_zone"].as_str()?)
}

/// Where the time zone of whoever writes is kept, as their app last told it: one for a personal
/// workbench, and one for each tab of a shared one.
const SEEN_ZONE: &str = "time_zone";
fn seen_key(a: &App, bot: &str, thread: &str) -> String {
    if a.shared() {
        format!("{SEEN_ZONE}:{bot}#{thread}")
    } else {
        SEEN_ZONE.into()
    }
}
/// A name this server does not know is left out: it is no reason to refuse the message it came with.
pub fn see_zone(
    a: &App,
    c: &Connection,
    bot: &str,
    thread: &str,
    name: &str,
) -> rusqlite::Result<()> {
    if zone(name).is_some() {
        settings::set(c, &seen_key(a, bot, thread), name)?;
    }
    Ok(())
}
/// The zone a Bot's routines are in when it names none.
pub fn seen_zone(a: &App, c: &Connection, bot: &str, thread: &str) -> Option<TimeZone> {
    zone(&memory::setting(c, &seen_key(a, bot, thread)).ok()??)
}

/// When a routine runs next: its schedule's next slot, or never until a change for one that watches.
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
    next_after(
        routine["schedule"].as_str().unwrap_or(""),
        at,
        zone_of(routine).as_ref(),
    )
}
pub fn list(c: &Connection, bot: &str) -> rusqlite::Result<Value> {
    let mut q = c.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM routines r WHERE r.bot_id=?1 ORDER BY r.created_at,r.rowid"
    ))?;
    let routines = q.query_map([bot], row)?.collect::<Result<Vec<_>, _>>()?;
    Ok(json!({"routines":routines}))
}

pub fn all(_a: &App, c: &Connection) -> rusqlite::Result<Value> {
    let cat_id = cat::id(c).ok().flatten();
    let mut q = c.prepare_cached(&format!(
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
        Ok((row(r)?, r.get::<_, String>(15)?))
    })?;
    for entry in rows {
        let (mut item, bot_name) = entry?;
        if item["bot_id"]
            .as_str()
            .is_some_and(|id| cat_id.as_deref() == Some(id))
        {
            continue;
        }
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
        item["bot_sleeping"] = Value::Bool(false);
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
/// What a routine made here goes by: its rule or `ONCE`, when that is next due, and the zone both
/// are in.
struct When<'a> {
    schedule: &'a str,
    next: i64,
    zone: Option<&'a TimeZone>,
}

/// A repeating routine on this machine's clock.
#[cfg(any(test, feature = "test-support"))]
pub fn create(
    c: &Connection,
    bot: &str,
    name: &str,
    schedule: &str,
    prompt: &str,
    quiet: bool,
) -> Result<Value, String> {
    create_in(c, bot, name, schedule, prompt, quiet, None)
}

/// A repeating routine whose `schedule` is on the clock of `zone`.
pub fn create_in(
    c: &Connection,
    bot: &str,
    name: &str,
    schedule: &str,
    prompt: &str,
    quiet: bool,
    zone: Option<&TimeZone>,
) -> Result<Value, String> {
    // An empty schedule is a watching routine's alone (create_watch).
    if schedule.trim().is_empty() {
        return Err("A routine needs a schedule or a watch".into());
    }
    let next = next_after(schedule, crate::time_util::now(), zone)?;
    let when = When {
        schedule,
        next,
        zone,
    };
    create_shared(c, bot, name, when, prompt, quiet)
}

/// A routine that runs once, at `at` (`YYYY-MM-DD HH:MM` on the clock of `zone`), such as checking
/// back tomorrow.
pub fn create_once(
    c: &Connection,
    bot: &str,
    name: &str,
    at: &str,
    prompt: &str,
    quiet: bool,
    zone: Option<&TimeZone>,
) -> Result<Value, String> {
    let next = cron::at(at, zone)?;
    let now = crate::time_util::now();
    if next <= now || next > now + 366 * 86400 {
        // The Bot reads the time off this machine, whose clock may be in another zone.
        return Err(format!(
            "The time must be in the coming year, after now ({}{})",
            cron::clock(now, zone),
            zone.and_then(TimeZone::iana_name)
                .map(|zone| format!(" in {zone}"))
                .unwrap_or_default()
        ));
    }
    let when = When {
        schedule: ONCE,
        next,
        zone,
    };
    create_shared(c, bot, name, when, prompt, quiet)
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

/// `from`, a file or folder in My files, is at `to` now: what watches it, or something in it,
/// goes on watching it there. Moved out of My files, it can no longer be watched.
/// Known limit: a move that reports an error after the file arrived leaves the watch behind.
pub fn follow(a: &App, c: &Connection, from: &str, to: &str) -> rusqlite::Result<()> {
    if from == to || !from.starts_with("mine/") || !to.starts_with("mine/") {
        return Ok(());
    }
    a.space.live.follow(from, to);
    let watches = c
        .prepare("SELECT routine_id,path,pending FROM routine_watch")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<Vec<(String, String, Option<String>)>, _>>()?;
    for (id, path, pending) in watches {
        let now = space::live::moved_key(&path, from, to).unwrap_or_else(|| path.clone());
        let told = pending
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok())
            .map(|changes| space::live::moved_changes(changes, from, to))
            .and_then(|changes| serde_json::to_string(&changes).ok());
        if now != path || told != pending {
            c.execute(
                "UPDATE routine_watch SET path=?2,pending=?3 WHERE routine_id=?1",
                params![id, now, told],
            )?;
        }
    }
    Ok(())
}

fn validate_name(name: &str) -> Result<&str, ApiError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(bad("请输入任务名称"));
    }
    if name.len() > 100 {
        return Err(bad("名称太长，缩短后再试"));
    }
    Ok(trimmed)
}

fn validate_prompt(prompt: &str) -> Result<(), ApiError> {
    if prompt.trim().is_empty() {
        return Err(bad("请输入任务内容"));
    }
    if prompt.len() > 8000 {
        return Err(bad("任务内容太长，缩短后再试"));
    }
    Ok(())
}

fn validate_zone(name: &str) -> Result<TimeZone, ApiError> {
    zone(name.trim()).ok_or_else(|| bad("服务器不认识你的时区，请更新服务器后再试"))
}

fn validate_cron<'a>(
    schedule: &'a str,
    now: i64,
    zone: Option<&TimeZone>,
) -> Result<(&'a str, i64), ApiError> {
    let trimmed = schedule.trim();
    if trimmed.is_empty() {
        return Err(bad("定时规则格式不正确，请使用 5 段 Cron 表达式"));
    }
    let next = next_after(trimmed, now, zone)
        .map_err(|_| bad("定时规则格式不正确，请使用 5 段 Cron 表达式"))?;
    Ok((trimmed, next))
}

fn validate_once(at: &str, now: i64, zone: Option<&TimeZone>) -> Result<i64, ApiError> {
    let next = cron::at(at, zone).map_err(|_| bad("时间格式不正确，请使用 YYYY-MM-DD HH:MM"))?;
    if next <= now || next > now + 366 * 86400 {
        return Err(bad("单次运行时间必须在未来一年内"));
    }
    Ok(next)
}

fn check_watch_target(a: &App, c: &Connection, bot: &str, path: &str) -> Result<String, ApiError> {
    if rooms::is_room(c, bot)? {
        return Err(bad("协作不能盯资料空间"));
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
    let when = When {
        schedule: "",
        next: IDLE,
        zone: None,
    };
    let made = create_shared(c, bot, name, when, prompt, quiet).map_err(bad)?;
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
    when: When,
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
        return Err("Collaborations cannot run scheduled tasks".into());
    }
    let id = Uuid::new_v4().to_string();
    let next = when.next;
    let zone = when.zone.and_then(TimeZone::iana_name);
    // The route and Bot importer already hold a transaction. A direct tool call needs its own.
    let failed = |_| "Could not save the routine";
    let tx = if zone.is_some() && c.is_autocommit() {
        Some(c.unchecked_transaction().map_err(failed)?)
    } else {
        None
    };
    c.execute(
        "INSERT INTO routines(id,bot_id,name,schedule,prompt,enabled,next_run_at,quiet) VALUES(?1,?2,?3,?4,?5,1,?6,?7)",
        params![id, bot, name.trim(), when.schedule.trim(), prompt, next, quiet],
    )
    .map_err(failed)?;
    if let Some(name) = zone {
        save_zone(c, &id, name).map_err(failed)?;
    }
    if let Some(tx) = tx {
        tx.commit().map_err(failed)?;
    }
    Ok(json!({"id":id,"next_run_at":next,"enabled":true,"time_zone":zone}))
}

fn save_zone(c: &Connection, id: &str, name: &str) -> rusqlite::Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO routine_zones(routine_id,time_zone) VALUES(?1,?2)",
        [id, name],
    )?;
    Ok(())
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
    crate::memory::check_bot_allowed(&a, &headers, &bot)?;
    let made = {
        let mut c = a.db.lock().unwrap();
        let tx = c.transaction()?;
        bot_workbench::require_live_bot(&a, &tx, &bot)?;
        let made = create_watch_in(&a, &tx, &bot, &w.name, &w.watch, &w.prompt, w.quiet)?;
        if w.now {
            let id = made["id"].as_str().unwrap();
            let routine = get(&tx, id)?;
            // Atomic with creation: a failed first run rolls back both routines and routine_watch.
            fire_in(&a, &tx, &routine, crate::time_util::now(), 0)?;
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
    let c = a.read_db();
    let mut listed = all(&a, &c)?;
    if let Some(routines) = listed["routines"].as_array_mut() {
        routines.retain(|r| {
            r["bot_id"]
                .as_str()
                .is_some_and(|bot| a.hooks.policy().central_bot_allowed(&headers, bot))
        });
    }
    Ok(Json(listed))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    sources: String,
    layout: String,
}

impl Report {
    fn save(&self, c: &Connection, id: &str) -> Result<(), ApiError> {
        if self.sources.len() + self.layout.len() > 2048 {
            return Err(bad("任务内容太长，缩短后再试"));
        }
        if [&self.sources, &self.layout]
            .iter()
            .any(|value| crate::chat_secrets::contains(value.as_bytes()))
        {
            return Err(bad(crate::chat_secrets::REJECTED));
        }
        c.execute(
            "INSERT INTO routine_reports(routine_id,sources,layout) VALUES(?1,?2,?3)
             ON CONFLICT(routine_id) DO UPDATE SET sources=excluded.sources,layout=excluded.layout",
            params![id, self.sources.trim(), self.layout.trim()],
        )?;
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRoutine {
    report: Option<Report>,
    bot_id: String,
    name: String,
    #[serde(default)]
    schedule: Option<String>,
    #[serde(default)]
    at: Option<String>,
    #[serde(default)]
    watch: Option<String>,
    /// The IANA time zone `schedule` or `at` is written in. An older app names none, and the
    /// routine goes by this machine's clock.
    #[serde(default)]
    time_zone: Option<String>,
    prompt: String,
    #[serde(default)]
    quiet: bool,
    #[serde(default)]
    now: bool,
}

enum Trigger<'a> {
    At(When<'a>),
    Watch(&'a str),
}
/// What sets a routine off, of its rule, single time and watched path; `several` refuses more
/// than one.
fn trigger<'a>(
    given: [&'a Option<String>; 3],
    zone: Option<&'a TimeZone>,
    now: i64,
    several: &str,
) -> Result<Option<Trigger<'a>>, ApiError> {
    Ok(Some(
        match given.map(|v| v.as_deref().map(str::trim).filter(|s| !s.is_empty())) {
            [None, None, None] => return Ok(None),
            [Some(rule), None, None] => {
                let (schedule, next) = validate_cron(rule, now, zone)?;
                Trigger::At(When {
                    schedule,
                    next,
                    zone,
                })
            }
            [None, Some(at), None] => Trigger::At(When {
                schedule: ONCE,
                next: validate_once(at, now, zone)?,
                zone,
            }),
            [None, None, Some(path)] => Trigger::Watch(path),
            _ => return Err(bad(several)),
        },
    ))
}

pub async fn create_route(
    State(a): State<App>,
    headers: HeaderMap,
    Json(req): Json<CreateRoutine>,
) -> ApiResult {
    crate::memory::check_bot_allowed(&a, &headers, &req.bot_id)?;
    validate_name(&req.name)?;
    validate_prompt(&req.prompt)?;
    if req.report.is_some()
        && [&req.name, &req.prompt]
            .iter()
            .any(|value| crate::chat_secrets::contains(value.as_bytes()))
    {
        return Err(bad(crate::chat_secrets::REJECTED));
    }
    let now = crate::time_util::now();
    const ONE: &str = "定时规则、单次时间和监听路径必须且只能填写一项";
    let zone = req.time_zone.as_deref().map(validate_zone).transpose()?;
    let given = [&req.schedule, &req.at, &req.watch];
    let trigger = trigger(given, zone.as_ref(), now, ONE)?.ok_or_else(|| bad(ONE))?;
    let created = {
        let mut c = a.db.lock().unwrap();
        let tx = c.transaction()?;
        bot_workbench::require_live_bot(&a, &tx, &req.bot_id)?;
        if special::is(&tx, &req.bot_id)? {
            return Err(bad("特殊 Bot 不能设置定时任务"));
        }
        if rooms::is_room(&tx, &req.bot_id)? {
            return Err(bad(if matches!(trigger, Trigger::Watch(_)) {
                "协作不能盯资料空间"
            } else {
                "定时任务无效"
            }));
        }
        let made = match trigger {
            Trigger::At(when) => {
                create_shared(&tx, &req.bot_id, &req.name, when, &req.prompt, req.quiet)
                    .map_err(bad)?
            }
            Trigger::Watch(path) => create_watch_in(
                &a,
                &tx,
                &req.bot_id,
                &req.name,
                path,
                &req.prompt,
                req.quiet,
            )?,
        };
        let id = made["id"].as_str().unwrap();
        if let Some(report) = req.report {
            report.save(&tx, id)?;
        }
        if req.now {
            a.require_admission()?;
            let routine = get(&tx, id)?;
            fire_in(&a, &tx, &routine, now, 0)?;
        }
        let created = get(&tx, id)?;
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
    crate::memory::check_bot_allowed(&a, &headers, &bot)?;
    let c = a.read_db();
    bot_workbench::require_live_bot(&a, &c, &bot)?;
    Ok(Json(list(&c, &bot)?))
}
fn authorized_routine(
    a: &App,
    c: &Connection,
    headers: &HeaderMap,
    id: &str,
    check_purging: bool,
) -> Result<(Value, String), ApiError> {
    let routine = get(c, id)?;
    let bot = routine["bot_id"].as_str().unwrap().to_owned();
    if !a.hooks.policy().central_bot_allowed(headers, &bot) {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个定时任务".into()));
    }
    if check_purging {
        bot_workbench::not_purging(a, &bot)?;
    }
    Ok((routine, bot))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    report: Option<Report>,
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
    /// The IANA time zone `schedule` or `at` is written in. An older app names none: they are in
    /// the zone the routine has, which it keeps.
    #[serde(default)]
    time_zone: Option<String>,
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
    let now = crate::time_util::now();
    let named = change.time_zone.as_deref().map(validate_zone).transpose()?;
    let c = a.db.lock().unwrap();
    let (routine, bot) = authorized_routine(&a, &c, &headers, &id, true)?;
    let zone = named.or_else(|| zone_of(&routine));
    let trigger = trigger(
        [&change.schedule, &change.at, &change.watch],
        zone.as_ref(),
        now,
        "定时规则、单次时间和监听路径只能设置一项",
    )?;
    if (routine["report"].is_object() || change.report.is_some())
        && [
            name.or(routine["name"].as_str()),
            change.prompt.as_deref().or(routine["prompt"].as_str()),
        ]
        .into_iter()
        .flatten()
        .any(|value| crate::chat_secrets::contains(value.as_bytes()))
    {
        return Err(bad(crate::chat_secrets::REJECTED));
    }
    if special::is(&c, &bot)? {
        return Err(bad("特殊 Bot 不能设置定时任务"));
    }
    if rooms::is_room(&c, &bot)? {
        return Err(bad("定时任务无效"));
    }
    let tx = c.unchecked_transaction()?;
    let mut retitled = false;
    if let Some(report) = change.report {
        report.save(&tx, &id)?;
    }
    if let Some(trimmed) = name {
        tx.execute(
            "UPDATE routines SET name=?2 WHERE id=?1",
            params![id, trimmed],
        )?;
        // A check's own tab is renamed with it, unless the owner renamed the tab.
        retitled = tx.execute(
            "UPDATE thread_meta SET title=?2 WHERE title=?3
             AND thread_id=(SELECT thread_id FROM routine_threads WHERE routine_id=?1)",
            params![
                id,
                bot_workbench::threads::title_from(trimmed),
                bot_workbench::threads::title_from(routine["name"].as_str().unwrap_or_default()),
            ],
        )? > 0;
    }
    if let Some(ref prompt) = change.prompt {
        tx.execute(
            "UPDATE routines SET prompt=?2 WHERE id=?1",
            params![id, prompt],
        )?;
    }
    // A one-off that ran turned itself off; its new time or change is one to run at.
    let rearmed = trigger.is_some() && once_ran(&routine);
    match trigger {
        None => {}
        Some(Trigger::At(when)) => {
            tx.execute("DELETE FROM routine_watch WHERE routine_id=?1", [&id])?;
            tx.execute(
                "UPDATE routines SET schedule=?2,next_run_at=?3,last_run_at=CASE WHEN ?4 THEN NULL ELSE last_run_at END WHERE id=?1",
                params![id, when.schedule, when.next, when.schedule == ONCE],
            )?;
            if let Some(name) = when.zone.and_then(TimeZone::iana_name) {
                save_zone(&tx, &id, name)?;
            }
        }
        Some(Trigger::Watch(watch)) => {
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
    if let Some(enabled) = change.enabled.or(rearmed.then_some(true)) {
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
    if retitled {
        a.sync.bump_chat(&bot);
    }
    Ok(Json(get(&c, &id)?))
}
pub async fn delete_route(
    State(a): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let c = a.db.lock().unwrap();
    let (_, bot) = authorized_routine(&a, &c, &headers, &id, true)?;
    Ok(Json(remove(&c, &bot, &id)?))
}
pub async fn run_now(
    State(a): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let bot = {
        let mut c = a.db.lock().unwrap();
        a.require_admission()?;
        let (routine, bot) = authorized_routine(&a, &c, &headers, &id, true)?;
        if rooms::is_room(&c, &bot)? {
            return Err(bad("定时任务无效"));
        }
        fire(&a, &mut c, &routine, crate::time_util::now(), 0)?;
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
        a.require_admission()?;
        let tx = c.unchecked_transaction()?;
        let (routine, bot) = authorized_routine(&a, &tx, &headers, &id, true)?;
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
        let now = crate::time_util::now();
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

/// The short preview loses row boundaries. Only pass a complete, simple report
/// through for comparison, never the hidden part of a link, plan or card.
fn comparable_reply(text: &str) -> Option<&str> {
    (text.len() <= REPLY_SHOWN
        && text.contains('\n')
        && !text.contains("](")
        && !text.contains("~~~")
        && !text.contains("```")
        && !text.contains(['<', '>'])
        && bot_config::strip_cat_actions(text) == text
        && genmubot_widget::reply::readable(text) == text)
        .then_some(text)
}

pub async fn runs(State(a): State<App>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    let c = a.read_db();
    let (_, bot_id) = authorized_routine(&a, &c, &headers, &id, false)?;
    let bot_id = bot_id.as_str();
    let main = bot_workbench::bookmarks::effective_main(&a, bot_id, &headers)?;
    let mut q = c.prepare_cached(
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
    let task_ids: Vec<&str> = rows.iter().map(|(task, ..)| task.as_str()).collect();
    let mut threads = bot_workbench::threads::threads_of_batch(&c, &task_ids)?;
    let mut runs = Vec::with_capacity(rows.len());
    for (task, status, request, provider, origin, updated_sec, elapsed_ms) in rows {
        let reply = bot_workbench::last_reply(&c, &task, &provider)?;
        let thread = bot_workbench::bookmarks::display_thread(
            &a,
            &headers,
            &main,
            threads.remove(&task).unwrap_or_default(),
        );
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
            c.prepare_cached(
                "SELECT data FROM events WHERE task_id=?1 AND kind='failed' ORDER BY id DESC LIMIT 1",
            )?
            .query_row([&task], |r| r.get::<_, String>(0))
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
        let visible = reply.as_deref().filter(|_| !silent);
        let plain = visible.map(bot_config::plain_reply);
        runs.push(json!({
            "task_id": task,
            "thread": thread,
            "status":if silent { "silent" } else { status.as_str() },
            "at":request.rsplit(':').next().and_then(|at| at.parse::<i64>().ok()),
            "finished_at": finished_at,
            "duration_ms": duration_ms,
            "error": error,
            "report_text":visible.filter(|_|status=="completed").and_then(comparable_reply),
            "reply":plain.map(|text| bot_workbench::clip(&text, REPLY_SHOWN)),
        }));
    }
    Ok(Json(json!({"runs":runs})))
}

#[cfg(test)]
mod tests;
