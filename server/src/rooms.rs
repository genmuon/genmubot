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
    brief, earlier, heard, pass, react, release, retry, supplement, supplement_target,
};

pub const PROVIDER: &str = "room";
pub const MODE_AUTO: &str = "auto";
pub const MODE_MENTIONS_ONLY: &str = "mentions_only";
pub const MODE_ROUND_ROBIN: &str = "round_robin";
pub const MODE_COMMANDER: &str = "commander";
const VALID_MODES: [&str; 4] = [
    MODE_AUTO,
    MODE_MENTIONS_ONLY,
    MODE_ROUND_ROBIN,
    MODE_COMMANDER,
];
/// A message from the user buys this many replies in a row, however the bots hand on.
const MAX_HOPS: i64 = 8;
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

/// Queue a member's task and its remaining speakers in the caller's transaction.
/// The Bot workbench returns a message ID. Room handoffs and plans track the task ID.
fn queue_turn(
    a: &App,
    c: &Connection,
    room: &str,
    member: &str,
    hops: i64,
    note: &str,
    queue: &str,
) -> Result<String, ApiError> {
    let message = bot_workbench::room_turn_told(a, c, member, room, hops, note)?;
    let task: String = c.query_row(
        "SELECT task_id FROM bot_messages WHERE id=?1",
        [message],
        |r| r.get(0),
    )?;
    if !queue.is_empty() {
        c.execute(
            "UPDATE room_runs SET queue=?2 WHERE task_id=?1",
            params![task, queue],
        )?;
    }
    Ok(task)
}

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS room_members(room_id TEXT NOT NULL REFERENCES bots(id),bot_id TEXT NOT NULL REFERENCES bots(id),position INTEGER NOT NULL,PRIMARY KEY(room_id,bot_id));
CREATE TABLE IF NOT EXISTS room_runs(task_id TEXT PRIMARY KEY REFERENCES tasks(id),room_id TEXT NOT NULL REFERENCES bots(id),hops INTEGER NOT NULL,seen INTEGER NOT NULL DEFAULT 0,queue TEXT NOT NULL DEFAULT '');
CREATE INDEX IF NOT EXISTS room_runs_room ON room_runs(room_id);
CREATE TABLE IF NOT EXISTS room_coordination(room_id TEXT PRIMARY KEY REFERENCES bots(id) ON DELETE CASCADE, plan TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS room_settings(room_id TEXT PRIMARY KEY REFERENCES bots(id) ON DELETE CASCADE, mode TEXT NOT NULL DEFAULT 'auto');")
}

fn valid_mode(mode: &str) -> Result<&str, ApiError> {
    if VALID_MODES.contains(&mode) {
        Ok(mode)
    } else {
        Err(bad("不支持的协作发言模式"))
    }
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
    saved
        .filter(|m| VALID_MODES.contains(&m.as_str()))
        .unwrap_or_else(|| MODE_AUTO.to_owned())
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

struct InvitationRoom {
    id: String,
    title: String,
    members: Vec<(String, String)>,
}

fn inviting_room(
    a: &App,
    c: &Connection,
    bot: &str,
    task: &str,
) -> Result<InvitationRoom, ApiError> {
    if a.hooks.policy().shared(a) || a.hooks.policy().read_only(a) {
        return Err(bad("当前工作台不能发起协作邀请。"));
    }
    let (room, title): (String, String) = c
        .query_row(
            "SELECT r.room_id,b.name FROM room_runs r JOIN bots b ON b.id=r.room_id
             JOIN tasks t ON t.id=r.task_id
             WHERE r.task_id=?1 AND t.bot_id=?2 AND t.status IN ('running','completed')",
            params![task, bot],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| bad("只有协作成员的有效任务才能邀请 Bot。"))?;
    if mode(c, &room)? == MODE_COMMANDER {
        return Err(conflict("请在协作页面管理成员"));
    }
    let current = members(c, &room)?;
    if !current.iter().any(|(id, _)| id == bot) || fleet::stopped(c, task)? {
        return Err(conflict("发起邀请的 Bot 已退出协作或停止任务。"));
    }
    Ok(InvitationRoom {
        id: room,
        title,
        members: current,
    })
}

fn invite_target(c: &Connection, id: &str) -> Result<Option<String>, ApiError> {
    let candidate = c
        .query_row(
            "SELECT b.name FROM bots b JOIN bot_metadata m ON m.bot_id=b.id
         WHERE b.id=?1 AND b.provider<>?2 AND m.hidden=0 AND m.deleted_at IS NULL",
            params![id, PROVIDER],
            |row| row.get(0),
        )
        .optional()?;
    if special::is(c, id)? {
        return Ok(None);
    }
    Ok(candidate)
}

pub fn request_invite(a: &App, bot: &str, task: &str, name: &str) -> ApiResult {
    let mut c = a.db();
    let tx = c.transaction()?;
    let InvitationRoom {
        id: room,
        title,
        members: current,
    } = inviting_room(a, &tx, bot, task)?;
    if current
        .iter()
        .any(|(_, member)| member.eq_ignore_ascii_case(name.trim()))
    {
        return Err(conflict(&format!(
            "{} 已加入协作，要它说话就 @它。",
            name.trim()
        )));
    }
    let (id, name) = {
        let mut query = tx.prepare(
            "SELECT b.id,b.name FROM bots b JOIN bot_metadata m ON m.bot_id=b.id
             WHERE b.provider<>?1 AND m.hidden=0 AND m.deleted_at IS NULL",
        )?;
        let mut found = None;
        let rows = query.query_map([PROVIDER], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (id, candidate) = row?;
            if candidate.eq_ignore_ascii_case(name.trim()) && !special::is(&tx, &id)? {
                if found.is_some() {
                    return Err(conflict("工作台里有同名 Bot，请先改名再邀请。"));
                }
                found = Some((id, candidate));
            }
        }
        found.ok_or_else(|| bad("找不到可邀请的 Bot，请从 bot_list 里选择。"))?
    };
    let mut ids: Vec<String> = current.into_iter().map(|(id, _)| id).collect();
    ids.push(id.clone());
    valid(a, &tx, &ids)?;

    let request = connectors::Request {
        connector: INVITATION.into(),
        method: "INVITE".into(),
        path: "/invite".into(),
        query: Default::default(),
        body: Some(json!({
            "room_id":room, "bot_id":id, "群聊":title, "受邀 Bot":name,
            "邀请范围":"批准后，对方可以看到此协作的历史消息和已分享的附件。"
        })),
    };
    let existing: Option<String> = tx.query_row(
        "SELECT id FROM connector_actions WHERE task_id=?1 AND connector=?2 AND status='pending'
         AND expires_at>?3 AND json_extract(request,'$.body.bot_id')=?4 LIMIT 1",
        params![task, INVITATION, crate::time_util::now(), id],
        |row| row.get(0),
    ).optional()?;
    let action_id = match existing {
        Some(id) => json!(id),
        None => approvals::create(a, &tx, bot, task, &request)?["id"].clone(),
    };
    tx.commit()?;
    a.sync.bump_chat(&room);
    a.sync.bump_chat(bot);
    a.sync.bump_waiting();
    a.sync.bump_bots();
    Ok(Json(json!({
        "status":"pending_approval","action_id":action_id,
        "message":format!("已发出邀请 {name} 的确认卡。请告诉用户为什么建议邀请，等待用户批准。")
    })))
}

pub fn join_approved(
    a: &App,
    bot: &str,
    task: &str,
    request: &connectors::Request,
) -> Result<Value, ApiError> {
    if request.connector != INVITATION || request.method != "INVITE" || request.path != "/invite" {
        return Err(bad("保存的协作邀请无效。"));
    }
    let body = request
        .body
        .as_ref()
        .ok_or_else(|| bad("保存的协作邀请无效。"))?;
    let id = body["bot_id"]
        .as_str()
        .ok_or_else(|| bad("找不到受邀 Bot。"))?;
    let mut c = a.db();
    let tx = c.transaction()?;
    let InvitationRoom {
        id: room,
        title,
        members: current,
    } = inviting_room(a, &tx, bot, task)?;
    let name = invite_target(&tx, id)?.ok_or_else(|| conflict("受邀 Bot 已不可用。"))?;
    if body["room_id"] != room || body["群聊"] != title || body["受邀 Bot"] != name {
        return Err(conflict("协作或受邀 Bot 已变化，请重新邀请。"));
    }
    let mut ids: Vec<String> = current.into_iter().map(|(id, _)| id).collect();
    ids.push(id.to_owned());
    valid(a, &tx, &ids)?;
    tx.execute(
        "INSERT INTO room_members(room_id,bot_id,position) SELECT ?1,?2,COALESCE(MAX(position),-1)+1 FROM room_members WHERE room_id=?1",
        params![room, id],
    )?;
    tx.commit()?;
    a.sync.bump_bots();
    a.sync.bump_chat(&room);
    Ok(json!({"status":200,"message":format!("{name} 已加入协作。要它接话，请在回复里 @{name}。")}))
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
    let mode = r.mode.as_deref().map(valid_mode).transpose()?;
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
    if mode == Some(MODE_COMMANDER) {
        coordination::create(&tx, &id, &r.members[0])?;
    }
    if let Some(mode) = mode {
        tx.execute(
            "INSERT INTO room_settings(room_id,mode) VALUES(?1,?2) ON CONFLICT(room_id) DO UPDATE SET mode=excluded.mode",
            params![id, mode],
        )?;
    }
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
pub struct RoomModeRequest {
    mode: String,
}
pub async fn set_mode(
    State(a): State<App>,
    Path(id): Path<String>,
    Json(r): Json<RoomModeRequest>,
) -> ApiResult {
    let mode = valid_mode(&r.mode)?.to_owned();
    {
        let c = a.db.lock().unwrap();
        let room = bot_workbench::bot(&a, &c, &id)?;
        if room["provider"] != PROVIDER {
            return Err(bad("这不是协作"));
        }
        if mode == MODE_COMMANDER || room["room_mode"] == MODE_COMMANDER {
            return Err(conflict("指挥官模式不能切换发言模式"));
        }
        c.execute(
            "INSERT INTO room_settings(room_id,mode) VALUES(?1,?2) ON CONFLICT(room_id) DO UPDATE SET mode=excluded.mode",
            params![id, mode],
        )?;
    }
    a.sync.bump_bots();
    a.sync.bump_chat(&id);
    Ok(Json(json!({"id": id, "room_mode": mode})))
}
fn can_summarize(a: &App, c: &Connection, bot_id: &str, target: &str) -> Result<(), ApiError> {
    if target == "space" {
        let access = bot_config::run_settings(c, bot_id)
            .map(|(acc, _)| acc)
            .unwrap_or(runner::Access::ReadOnly);
        if a.hooks.policy().capped(a, access) != runner::Access::Full {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                if a.hooks.policy().read_only(a) {
                    "公司已将你的 Bot 设为只读".into()
                } else {
                    "权限不足".into()
                },
            ));
        }
    }
    Ok(())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SummarizeRequest {
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    bot_id: Option<String>,
}
pub async fn summarize(
    State(a): State<App>,
    Path(id): Path<String>,
    Json(r): Json<SummarizeRequest>,
) -> ApiResult {
    if a.shutting_down.load(Ordering::SeqCst) {
        return Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "服务器正在关闭".into(),
        ));
    }
    a.require_admission()?;
    a.hooks.policy().require_policy(&a)?;
    let target = r.target.as_deref().unwrap_or("chat");
    let prompt = match target {
        "chat" => "（用户发起了「一键总结」，请忽略上面的简短口语限制，输出结构清晰的总结。）\n请总结本轮协作的核心结论、共识、分歧与待办事项。",
        "shared_memory" => "（用户发起了「一键总结并沉淀到共享记忆」，请忽略上面的简短口语限制。）\n请总结本轮协作的核心结论与约定，并用 `memory_share` 沉淀到共享记忆，然后简短汇报沉淀了哪些条目。",
        "space" => "（用户发起了「一键总结并保存到资料空间」，请忽略上面的简短口语限制。）\n请总结本轮协作的核心结论、决策依据与行动清单，整理成 Markdown，调用 `space_write` 保存到相对路径 `协作纪要/<文件名>.md`（不要加 `mine/` 前缀），然后在回复里附上链接 `[名字](<genmubot-space:mine/协作纪要/...>)` 简短汇报。",
        _ => return Err(bad("不支持的总结目标")),
    };
    let chosen_bot = {
        let mut c = a.db.lock().unwrap();
        let room = bot_workbench::bot(&a, &c, &id)?;
        if room["provider"] != PROVIDER {
            return Err(bad("这不是协作"));
        }
        if room["room_mode"] == MODE_COMMANDER {
            return Err(conflict("请直接让指挥官总结"));
        }
        let current = members(&c, &id)?;
        let chosen_bot = match r.bot_id.as_deref() {
            Some(bot_id) => {
                if !current.iter().any(|(m, _)| m == bot_id) {
                    return Err(bad("指定的 Bot 不在此协作中"));
                }
                can_summarize(&a, &c, bot_id, target)?;
                bot_id.to_owned()
            }
            None => current
                .iter()
                .find(|(m, _)| can_summarize(&a, &c, m, target).is_ok())
                .map(|(m, _)| m.clone())
                .ok_or_else(|| {
                    if target == "space" && a.hooks.policy().read_only(&a) {
                        ApiError(StatusCode::FORBIDDEN, "公司已将你的 Bot 设为只读".into())
                    } else {
                        conflict("此协作暂时没有可发言的 Bot")
                    }
                })?,
        };
        let tx = c.transaction()?;
        if !active(&tx, &id)?.is_empty() {
            return Err(conflict("请等这段对话的回复结束"));
        }
        bot_workbench::room_turn_told(&a, &tx, &chosen_bot, &id, MAX_HOPS, prompt)?;
        tx.commit()?;
        chosen_bot
    };
    a.sync.bump_chat(&id);
    a.sync.bump_chat(&chosen_bot);
    a.sync.bump_bots();
    bot_workbench::drain(&a, &chosen_bot);
    Ok(Json(json!({
        "started": true,
        "bot_id": chosen_bot,
        "target": target,
    })))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seats {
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
    if mode(&tx, &id)? == MODE_COMMANDER {
        coordination::check_seats(&tx, &id, &r.members[0])?;
    }
    seat(&tx, &id, &r.members)?;
    let removed = {
        let mut q = tx.prepare("SELECT t.id FROM room_runs r JOIN tasks t ON t.id=r.task_id WHERE r.room_id=?1 AND t.status IN ('queued','running') AND t.bot_id NOT IN (SELECT bot_id FROM room_members WHERE room_id=?1)")?;
        let rows = q.query_map([&id], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for task in removed {
        super::halt(&a, &tx, &task)?;
    }
    tx.commit()?;
    a.sync.bump_bots();
    a.sync.bump_groups();
    a.sync.bump_chat(&id);
    let seated = bot_workbench::bot(&a, &c, &id)?;
    drop(c);
    // Whoever left may have been the last one speaking.
    bot_workbench::drain(&a, &id);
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
