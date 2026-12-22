//! A group chat. A room is a row in `bots` that never runs anything: each reply is a run of the
//! member, in the member's workspace and in a session of its own for this room ([`thread`]),
//! whose entries land in the room.
use super::*;
use rusqlite::OptionalExtension;
use std::collections::BTreeSet;

mod conversation;
pub(crate) mod coordination;
pub use coordination::{coordinate, Coordinate};
pub(crate) use coordination::{is_coordinated_turn, recover};

pub use conversation::{
    brief, earlier, heard, pass, release, retry, supplement, supplement_target,
};

pub const PROVIDER: &str = "room";
pub const MODE_COMMANDER: &str = "commander";
/// What a member reads of what was said since it last spoke: the newest lines, as many as fit.
/// A line is cut only when it is very long. The brief shares the member's prompt with the session
/// handoff (`bot_workbench::HANDOFF_LIMIT`, 48 KiB), or with the room's earlier lines cut the same
/// way when the member starts over ([`earlier`]), and the memory notes. Cursor and Antigravity
/// get that prompt as one argument, which Linux caps at 128 KiB; the others read a long one from
/// standard input (`runner::command::pipe_prompt`).
const BACKLOG: usize = 100;
const LINE_CHARS: usize = 8000;
const BRIEF_BYTES: usize = 48 * 1024;

/// The member's tab for a room: no tab a person opens has a `:` (`threads::validate`).
pub fn thread(room: &str) -> String {
    format!("room:{room}")
}

/// Track work by task ID in the same transaction that queues the message.
fn queue_turn(
    a: &App,
    c: &Connection,
    room: &str,
    member: &str,
    note: &str,
) -> Result<String, ApiError> {
    let message = bot_workbench::room_turn_told(a, c, member, room, 0, note)?;
    let task: String = c.query_row(
        "SELECT task_id FROM bot_messages WHERE id=?1",
        [message],
        |r| r.get(0),
    )?;
    Ok(task)
}

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS room_members(room_id TEXT NOT NULL REFERENCES bots(id),bot_id TEXT NOT NULL REFERENCES bots(id),position INTEGER NOT NULL,PRIMARY KEY(room_id,bot_id));
CREATE TABLE IF NOT EXISTS room_runs(task_id TEXT PRIMARY KEY REFERENCES tasks(id),room_id TEXT NOT NULL REFERENCES bots(id),hops INTEGER NOT NULL,seen INTEGER NOT NULL DEFAULT 0,queue TEXT NOT NULL DEFAULT '');
CREATE INDEX IF NOT EXISTS room_runs_room ON room_runs(room_id);
CREATE TABLE IF NOT EXISTS room_coordination(room_id TEXT PRIMARY KEY REFERENCES bots(id) ON DELETE CASCADE, plan TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS room_settings(room_id TEXT PRIMARY KEY REFERENCES bots(id) ON DELETE CASCADE, mode TEXT NOT NULL DEFAULT 'auto');")
}

pub fn mode(c: &Connection, room: &str) -> rusqlite::Result<String> {
    let saved: Option<String> = c
        .query_row(
            "SELECT mode FROM room_settings WHERE room_id=?1",
            [room],
            |r| r.get(0),
        )
        .optional()?;
    Ok(saved_mode(saved))
}

pub(crate) fn saved_mode(saved: Option<String>) -> String {
    saved.unwrap_or_else(|| "auto".to_owned())
}

/// Everyone still around, in the order they were added.
pub fn members(c: &Connection, room: &str) -> rusqlite::Result<Vec<(String, String)>> {
    let mut q = c.prepare("SELECT b.id,b.name FROM room_members r JOIN bots b ON b.id=r.bot_id LEFT JOIN bot_metadata m ON m.bot_id=b.id WHERE r.room_id=?1 AND m.deleted_at IS NULL AND (SELECT deleted_at FROM bot_metadata WHERE bot_id=?1) IS NULL ORDER BY r.position")?;
    let rows = q.query_map([room], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect()
}

pub fn members_all(c: &Connection) -> rusqlite::Result<HashMap<String, Vec<String>>> {
    let mut q = c.prepare_cached(
        "SELECT r.room_id, b.id FROM room_members r
         JOIN bots b ON b.id=r.bot_id
         LEFT JOIN bot_metadata m ON m.bot_id=b.id
         LEFT JOIN bot_metadata rm ON rm.bot_id=r.room_id
         WHERE m.deleted_at IS NULL AND rm.deleted_at IS NULL
         ORDER BY r.room_id, r.position",
    )?;
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        out.entry(r.get::<_, String>(0)?)
            .or_default()
            .push(r.get::<_, String>(1)?);
    }
    Ok(out)
}
pub fn is_room(c: &Connection, bot: &str) -> rusqlite::Result<bool> {
    let provider: Option<String> = c
        .query_row("SELECT provider FROM bots WHERE id=?1", [bot], |r| r.get(0))
        .optional()?;
    Ok(provider.as_deref() == Some(PROVIDER))
}
/// The room a run answers in, if it is one of the room's.
pub fn room_of(c: &Connection, task: &str) -> Option<String> {
    c.query_row(
        "SELECT room_id FROM room_runs WHERE task_id=?1",
        [task],
        |r| r.get(0),
    )
    .ok()
}
fn valid(a: &crate::App, c: &Connection, ids: &[String]) -> Result<(), ApiError> {
    let unique = ids.iter().collect::<BTreeSet<_>>();
    if !(2..=6).contains(&ids.len()) || unique.len() != ids.len() {
        return Err(bad("协作需要 2 到 6 个不同的 Bot"));
    }
    for id in ids {
        if bot_workbench::bot(a, c, id)?["provider"] == PROVIDER {
            return Err(bad("协作不能嵌套"));
        }
        if special::is(c, id)? {
            return Err(bad("特殊 Bot 不能加入协作"));
        }
    }
    Ok(())
}
fn seat(tx: &Connection, room: &str, ids: &[String]) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM room_members WHERE room_id=?1", [room])?;
    for (position, id) in ids.iter().enumerate() {
        tx.execute(
            "INSERT INTO room_members(room_id,bot_id,position) VALUES(?1,?2,?3)",
            params![room, id, position as i64],
        )?;
    }
    Ok(())
}
pub const INVITATION: &str = "room_invite";

pub(crate) fn start_coordination(tx: &Connection, room: &str, lead: &str) -> rusqlite::Result<()> {
    coordination::create(tx, room, lead)?;
    tx.execute(
        "INSERT INTO room_settings(room_id,mode) VALUES(?1,?2) ON CONFLICT(room_id) DO UPDATE SET mode=excluded.mode",
        params![room, MODE_COMMANDER],
    )?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewRoom {
    #[serde(default)]
    name: String,
    members: Vec<String>,
    #[serde(default)]
    mode: Option<String>,
}
pub async fn create(State(a): State<App>, Json(r): Json<NewRoom>) -> ApiResult {
    if r.mode.as_deref().is_some_and(|m| m != MODE_COMMANDER) {
        return Err(bad("不支持的协作发言模式"));
    }
    let mut c = a.db.lock().unwrap();
    valid(&a, &c, &r.members)?;
    let id = Uuid::new_v4().to_string();
    let name = match r.name.trim() {
        "" => r
            .members
            .iter()
            .map(|m| bot_workbench::bot(&a, &c, m).map(|b| b["name"].as_str().unwrap().to_owned()))
            .collect::<Result<Vec<_>, _>>()?
            .join("、"),
        name => name.to_owned(),
    };
    let name = name.chars().take(30).collect::<String>();
    let tx = c.transaction()?;
    tx.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES(?1,?2,?3,'')",
        params![id, name, PROVIDER],
    )?;
    tx.execute(
        "INSERT INTO bot_metadata(bot_id,avatar_emoji) VALUES(?1,'👥')",
        [&id],
    )?;
    seat(&tx, &id, &r.members)?;
    start_coordination(&tx, &id, &r.members[0])?;
    tx.commit()?;
    a.sync.bump_bots();
    a.sync.bump_groups();
    if a.hooks.telemetry().enabled(&a) {
        let count = crate::hooks::count_active_bots(&c);
        a.hooks.telemetry().track(
            &a,
            "bot.created",
            json!({"source": "room", "member_count": r.members.len()}),
        );
        a.hooks
            .telemetry()
            .update_user(&a, "user_set", json!({"active_bots_count": count}));
    }
    Ok(Json(bot_workbench::bot(&a, &c, &id)?))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seats {
    #[serde(default)]
    commander: Option<String>,
    members: Vec<String>,
}
pub async fn set_members(
    State(a): State<App>,
    Path(id): Path<String>,
    Json(r): Json<Seats>,
) -> ApiResult {
    let mut c = a.db.lock().unwrap();
    let tx = c.transaction()?;
    if !is_room(&tx, &id)? {
        return Err(bad("这不是协作"));
    }
    valid(&a, &tx, &r.members)?;
    let lead = &r.members[0];
    if mode(&tx, &id)? == MODE_COMMANDER {
        if r.commander.is_some() && coordination::lead(&tx, &id)? != *lead {
            return Err(conflict("当前协作不能更换指挥官或成员"));
        }
        coordination::check_seats(&tx, &id, lead)?;
    } else {
        // Old clients can edit a roster but cannot implicitly promote its first member.
        if r.commander.as_ref() != Some(lead) || !active(&tx, &id)?.is_empty() {
            return Err(conflict("请在协作页面管理成员"));
        }
        start_coordination(&tx, &id, lead)?;
        // Do not replay old unsent discussion prompts against the newly chosen commander.
        let waiting = {
            let mut q = tx.prepare("SELECT id FROM tasks WHERE bot_id=?1 AND status='queued'")?;
            let rows = q.query_map([&id], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for task in waiting {
            tx.execute(
                "INSERT OR IGNORE INTO forgotten_turns(task_id,bot_id) VALUES(?1,?2)",
                params![task, id],
            )?;
            super::halt(&a, &tx, &task)?;
        }
    }
    seat(&tx, &id, &r.members)?;
    tx.commit()?;
    a.sync.bump_bots();
    a.sync.bump_groups();
    a.sync.bump_chat(&id);
    let seated = bot_workbench::bot(&a, &c, &id)?;
    Ok(Json(seated))
}
/// The round in progress: member turns, and user messages being routed. A message sent with
/// Queue message waits for all of them ([`release`]) and is none of them.
pub fn active(c: &Connection, room: &str) -> rusqlite::Result<Vec<String>> {
    let mut q = c.prepare("SELECT t.id FROM tasks t LEFT JOIN room_runs r ON r.task_id=t.id WHERE (r.room_id=?1 AND t.status IN ('queued','running')) OR (t.bot_id=?1 AND t.status='running')")?;
    let rows = q.query_map([room], |r| r.get(0))?;
    rows.collect()
}
/// Stop in a room stops the room: otherwise the next bot in the chain just carries on.
pub fn hush(a: &App, c: &Connection, task: &str) -> rusqlite::Result<Vec<String>> {
    let owner: String =
        c.query_row("SELECT bot_id FROM tasks WHERE id=?1", [task], |r| r.get(0))?;
    let room = match room_of(c, task) {
        Some(room) => room,
        None if is_room(c, &owner)? => owner,
        None => return Ok(Vec::new()),
    };
    coordination::stop(c, &room)?;
    let mut woken = Vec::new();
    for id in active(c, &room)? {
        woken.extend(super::halt(a, c, &id)?);
    }
    woken.push(room);
    Ok(woken)
}

#[cfg(test)]
mod tests;
