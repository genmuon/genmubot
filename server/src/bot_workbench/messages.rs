//! Create, queue, and send messages without changing their stored payloads.
use super::*;

/// Read-only planning instruction prepended at execution time when a turn was sent in `"plan"` mode.
/// The runner adds its own `<plan_mode>` block only to a prompt that has none.
pub const PLAN_MODE_PROMPT: &str = "<plan_mode>\n【方案模式（只读）】本次回合处于方案规划模式：请先阅读和分析相关代码与上下文，给出清晰、可执行的分步实现方案与关键风险点，不要修改任何文件、不要执行写操作、提交或其他有副作用的命令。\n</plan_mode>\n\n";

/// Instruction used by in-place context compaction (`POST /api/bots/{id}/threads/compact`).
/// Runs inside the current session in read-only mode so the model summarizes the real context
/// before the next turn starts a fresh, lightweight session seeded with this summary.
pub const COMPACT_CONTEXT_PROMPT: &str = "【压缩上下文（只读）】请将目前为止的整段对话压缩成一份高密度、结构化的续聊上下文摘要，供你接下来在同一对话中开启干净的新上下文后无缝继续工作。\n\
要求：\n\
1. 不要调用任何工具，不要修改任何文件，不要重新执行之前的请求，也不要加开场白或客套话；\n\
2. 使用与当前对话相同的语言，按以下结构精炼输出（无内容的小节可省略）：\n\
   - **当前目标与背景**：用户要解决什么问题、当前所处阶段；\n\
   - **已完成工作与关键结论**：已经确认的事实、做出的设计/方案决定及原因；\n\
   - **涉及文件、分支与关键标识**：重要文件路径、符号、分支/PR、命令或配置；\n\
   - **待办与下一步**：尚未完成或等待确认的事项。\n\
3. 保留所有后续继续工作必需的精确细节（路径、错误信息、约束、用户偏好），删去冗余寒暄与重复过程，尽量控制在 1500 字以内。";

fn message_flag(c: &rusqlite::Connection, task_id: &str, expr: &str) -> bool {
    c.query_row(
        &format!("SELECT COALESCE({expr}, 0) FROM bot_messages WHERE task_id = ?1"),
        [task_id],
        |r| r.get::<_, bool>(0),
    )
    .optional()
    .ok()
    .flatten()
    .unwrap_or(false)
}

/// Whether `task_id` was sent in per-turn `"plan"` (read-only planning) mode.
pub fn turn_plan_mode(c: &rusqlite::Connection, task_id: &str) -> bool {
    message_flag(c, task_id, "json_extract(payload, '$.mode') = 'plan'")
}

/// Read-only reports use the same execution constraints as planning, but produce a result.
pub(crate) fn plan_instruction(c: &rusqlite::Connection, task_id: &str) -> &'static str {
    if message_flag(c, task_id, "origin IN ('routine','quiet')") {
        "<plan_mode>\n本轮只读。使用本期的最新数据，按指定来源和版式生成独立完整的报告。按本次运行时间重新确定相对日期。只提供结果或草稿，不做计划，不发送、不写入、不复用之前的操作授权。来源不可用时明确标出缺失，不能沿用旧数值。保留稳定的分段和字段名，方便与上期对照。\n</plan_mode>\n\n"
    } else {
        PLAN_MODE_PROMPT
    }
}

/// Whether `task_id` is an in-place context compaction turn (`origin = 'compact'`).
pub fn turn_compact_mode(c: &rusqlite::Connection, task_id: &str) -> bool {
    message_flag(c, task_id, "origin = 'compact'")
}

/// Who started `task` in the team Bots' workbench, if anyone.
pub fn author_of(c: &Connection, task: &str) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT author FROM bot_messages WHERE task_id=?1 AND author IS NOT NULL",
        [task],
        |r| r.get(0),
    )
    .optional()
}

/// Whether someone else asked for `task` in a member's own workbench. Older tasks do not say.
pub fn workbench_guest_for_task(c: &Connection, task: &str) -> rusqlite::Result<Option<bool>> {
    c.query_row(
        "SELECT CASE json_type(payload,'$.workbench_guest') WHEN 'true' THEN 1 WHEN 'false' THEN 0 END
         FROM bot_messages WHERE task_id=?1",
        [task],
        |row| row.get(0),
    )
    .optional()
    .map(Option::flatten)
}

pub(super) fn check_accepting(a: &App) -> Result<(), ApiError> {
    if a.shutting_down.load(Ordering::SeqCst) {
        return Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "服务器正在关闭".into(),
        ));
    }
    a.admit_unqueued()
}

pub(super) fn compose_prompt(
    content: &str,
    files: &[attachments::Prepared],
) -> Result<String, ApiError> {
    let prompt = if files.is_empty() {
        content.to_owned()
    } else {
        let data = files
            .iter()
            .map(|f| json!({"filename":f.metadata["filename"],"path":f.path,"size_bytes":f.metadata["size_bytes"]}))
            .collect::<Vec<_>>();
        format!(
            "{content}\n\n{}\n{}",
            crate::bridge_extras::ATTACHMENT_MARKER,
            serde_json::to_string(&data).unwrap()
        )
    };
    if prompt.len() > 32000 {
        return Err(bad("消息太长，请缩短，或把文字放进附件"));
    }
    Ok(prompt)
}
// Project the current queue, never the author's original queue hint. A late
// acknowledgement may see a hold, a delivery in progress or a consumed input.
// The lookup by request id returns only this metadata, never a prompt or a file.
const IN_QUEUE: &str = "t.status='queued' AND m.continuation='queued'
    AND json_type(m.payload,'$.queued_prompt')='object'
    AND json_type(m.payload,'$.queued_prompt.takeover') IS NULL";

fn queue_columns() -> String {
    format!(
        "m.continuation_reason AS reason,
             json_extract(m.payload,'$.follow_up') AS parent, ({RECEIVING}) AS receiving"
    )
}

fn delivery(row: &rusqlite::Row<'_>, message: &mut Value) -> rusqlite::Result<()> {
    if row.get::<_, bool>("in_queue")? {
        message["queue"] = true.into();
        return queue_flags(row, message);
    }
    if row.get_ref("reason")?.as_str()? == "follow_up" {
        if let Some(id) = row.get_ref("parent")?.as_str_or_null()? {
            message["follow_up_to"] = id.into();
        }
    }
    Ok(())
}

fn queue_flags(row: &rusqlite::Row<'_>, message: &mut Value) -> rusqlite::Result<()> {
    if row.get::<_, bool>("receiving")? {
        message["receiving"] = true.into();
    } else if row.get_ref("reason")?.as_str()? == "held" {
        message["held"] = true.into();
    } else if let Some(id) = row.get_ref("parent")?.as_str_or_null()? {
        message["follow_up"] = id.into();
    }
    Ok(())
}

fn message_result(c: &Connection, id: &str) -> ApiResult {
    let mut message = c
        .prepare_cached(&format!(
            "SELECT m.id,m.bot_id,m.request_id,m.task_id,t.prompt,m.continuation,
                m.continuation_reason,m.created_at,m.origin,({IN_QUEUE}) IS TRUE AS in_queue,{}
         FROM bot_messages m JOIN tasks t ON t.id=m.task_id WHERE m.id=?1",
            queue_columns()
        ))?
        .query_row([id], |r| {
            let mut message = json!({
                "id":r.get::<_,String>(0)?,"bot_id":r.get::<_,String>(1)?,
                "request_id":r.get::<_,String>(2)?,"task_id":r.get::<_,String>(3)?,
                "content":r.get::<_,String>(4)?,"continuation":r.get::<_,String>(5)?,
                "continuation_reason":r.get::<_,String>(6)?,"created_at":r.get::<_,String>(7)?,
                "origin":r.get::<_,String>(8)?
            });
            delivery(r, &mut message)?;
            Ok(message)
        })?;
    message["attachments"] = json!(attachments::for_task(
        c,
        message["task_id"].as_str().unwrap()
    )?);
    let task = task(c, message["task_id"].as_str().unwrap())?;
    Ok(Json(json!({"message":message,"task":task})))
}
struct NewMessage<'a> {
    bot: &'a str,
    request_id: &'a str,
    content: &'a str,
    prompt: Option<&'a str>,
    payload: &'a str,
    origin: &'a str,
    room: Option<&'a str>,
    attached: &'a [attachments::Prepared],
    /// Who wrote it, in the team Bots' workbench: `(user, name)`.
    author: Option<&'a (String, String)>,
}
/// A message from another bot: `payload` says who, for the chat to show. Returns the run.
#[allow(clippy::too_many_arguments)]
pub fn insert_from(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    request_id: &str,
    content: &str,
    prompt: &str,
    payload: &str,
    origin: &str,
) -> Result<String, ApiError> {
    insert_from_as(
        a, c, bot, request_id, content, prompt, payload, origin, None,
    )
}
/// [`insert_from`] written by a member, in the team Bots' workbench: `(user, name)`.
#[allow(clippy::too_many_arguments)]
pub fn insert_from_as(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    request_id: &str,
    content: &str,
    prompt: &str,
    payload: &str,
    origin: &str,
    author: Option<&(String, String)>,
) -> Result<String, ApiError> {
    insert_from_room(
        a, c, bot, request_id, content, prompt, payload, origin, author, None,
    )
}
/// [`insert_from`] with an optional room, so delegated reports land in the group chat that asked
/// for the work instead of a hidden member tab.
#[allow(clippy::too_many_arguments)]
pub fn insert_from_room(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    request_id: &str,
    content: &str,
    prompt: &str,
    payload: &str,
    origin: &str,
    author: Option<&(String, String)>,
    room: Option<&str>,
) -> Result<String, ApiError> {
    Ok(insert(
        a,
        c,
        NewMessage {
            bot,
            request_id,
            content,
            prompt: Some(prompt),
            payload,
            origin,
            attached: &[],
            room,
            author,
        },
    )?
    .1)
}
fn insert(a: &crate::App, tx: &Connection, m: NewMessage) -> Result<(String, String), ApiError> {
    super::not_purging(a, m.bot)?;
    let message_id = Uuid::new_v4().to_string();
    let task_id = Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,?2,?3,'queued',?4)",
        params![
            task_id,
            m.bot,
            m.content,
            format!("bot-message:{message_id}")
        ],
    )?;
    if let Some(room) = m.room {
        tx.execute(
            "INSERT INTO room_runs(task_id,room_id,hops) VALUES(?1,?2,0)",
            params![task_id, room],
        )?;
    }
    if let Some(prompt) = m.prompt {
        tx.execute(
            "INSERT INTO task_execution_prompts(task_id,prompt) VALUES(?1,?2)",
            params![task_id, prompt],
        )?;
    }
    attachments::attach(tx, &task_id, m.attached)?;
    tx.execute("INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin,author,author_name) VALUES(?1,?2,?3,?4,?5,'queued','',?6,?7,?8)",params![message_id,m.bot,m.request_id,task_id,m.payload,m.origin,m.author.map(|a| &a.0),m.author.map(|a| &a.1)])?;
    event(
        tx,
        &task_id,
        "queued",
        json!({"message":"Bot message saved"}),
    )?;
    Ok((message_id, task_id))
}
/// Only an explicit takeover or a direct answer may stop the current command.
/// Other tabs, workflows, and another member's tasks always finish first.
/// Stops the running turn in the sender's transaction. `drain` signals its process once that is
/// committed, so a send refused further on leaves the turn running.
pub fn steer_as(
    c: &Connection,
    bot: &str,
    thread: &str,
    prompt: &str,
    author: Option<&str>,
) -> Result<(String, Option<String>), ApiError> {
    let Some((task, doing)) = interruption_target(c, bot, thread, author)? else {
        return Ok((prompt.to_owned(), None));
    };
    crate::halt_tasks(c, &task, crate::STOP_REQUESTED, |_| Ok(()))?;
    Ok((steering_prompt(&doing, prompt), Some(task)))
}

fn steering_prompt(doing: &str, prompt: &str) -> String {
    format!(
        "（用户在你工作途中发来下面这条消息，运行因此中断，正在跑的命令可能没跑完。中断前在做：{}\n把这条消息当作补充或调整，接着做完；用户要你停才停。）\n\n{prompt}",
        clip(doing, 2000)
    )
}

/// A run waiting on an approval card is not cut short: that would throw the card away.
fn interruption_target(
    c: &Connection,
    bot: &str,
    thread: &str,
    author: Option<&str>,
) -> rusqlite::Result<Option<(String, String)>> {
    let Some((task, doing)) = running_turn(c, bot, thread, author)? else {
        return Ok(None);
    };
    Ok((!awaits_card(c, &task)?).then_some((task, doing)))
}

/// An approval card (not a question, which a typed reply answers) still open for the run or the
/// work it handed on.
fn awaits_card(c: &Connection, task: &str) -> rusqlite::Result<bool> {
    let family = json!(fleet::descendants(c, task)?).to_string();
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM connector_actions WHERE status='pending' AND connector<>?2
         AND expires_at>?3 AND (task_id=?1 OR task_id IN (SELECT value FROM json_each(?4))))",
        params![task, approvals::QUESTION, crate::time_util::now(), family],
        |r| r.get(0),
    )
}

/// What a turn `t` was doing, for a note on it (`steering_prompt`): the prompt it was sent, `p`,
/// or its message `m` as shown once a turn its own note names is deleted.
fn doing(t: &str, p: &str, m: &str) -> String {
    format!(
        "CASE WHEN {} THEN {t}.prompt ELSE {p}.prompt END",
        super::execution::note_gone(m)
    )
}

fn running_turn(
    c: &Connection,
    bot: &str,
    thread: &str,
    author: Option<&str>,
) -> rusqlite::Result<Option<(String, String)>> {
    let running = c
        .query_row(
            &format!(
                "SELECT t.id,{},m.author FROM tasks t JOIN task_execution_prompts p ON p.task_id=t.id
                 JOIN bot_messages m ON m.task_id=t.id WHERE t.bot_id=?1 AND t.status='running'
                 AND m.origin NOT IN ('routine','delegate','pulls','compact')
                 AND NOT EXISTS(SELECT 1 FROM delegations d WHERE d.task_id=t.id AND d.from_bot IS NOT NULL)
                 AND {}=?2",
                doing("t", "p", "m"),
                super::threads::of("t.id"),
            ),
            params![bot, thread],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((task, doing, by)) = running else {
        return Ok(None);
    };
    let can_interrupt = (author.is_none() || by.as_deref() == author)
        && crate::bot_pulls::follow::scope(c, &task)?.is_none();
    Ok(can_interrupt.then_some((task, doing)))
}

pub fn supplement_target(
    c: &Connection,
    bot: &str,
    thread: &str,
    author: Option<&str>,
) -> rusqlite::Result<Option<String>> {
    let Some((task, _)) = interruption_target(c, bot, thread, author)? else {
        return Ok(None);
    };
    Ok(approvals::workbench_questions(c, bot, thread, author)?
        .is_empty()
        .then_some(task))
}
/// `task` was sent with a note on what `halted` was doing (`steering_prompt`), and so with the turns
/// that turn's own note named, unless one was deleted by then (`doing`). Deleting any of them
/// leaves the note out of later runs (`execution::handed_off`).
pub(crate) fn noted(c: &Connection, task: &str, halted: &str) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE bot_messages SET payload=json_set(payload,'$.halted',json((SELECT json_group_array(id)
             FROM (SELECT ?2 AS id UNION SELECT h.value FROM bot_messages b
                   JOIN json_each(b.payload,'$.halted') h WHERE b.task_id=?2))))
         WHERE task_id=?1",
        params![task, halted],
    )?;
    Ok(())
}
/// The turn `halted` stopped goes on as `task` at once, ahead of anything that queued behind it.
pub fn go_first(c: &Connection, halted: &str, task: &str) -> rusqlite::Result<usize> {
    c.execute(
        "UPDATE tasks SET created_at=(SELECT created_at FROM tasks WHERE id=?1) WHERE id=?2",
        [halted, task],
    )
}
/// A member's turn in a room. Its brief is written when the turn starts. It runs in a tab of the
/// member's for that room ([`rooms::thread`]), which no list shows: the group's session and the
/// member's own chats never pick each other up or cut each other short.
/// `note` is a word for the member after its brief.
pub fn room_turn(
    a: &crate::App,
    tx: &Connection,
    bot: &str,
    room: &str,
    note: &str,
) -> Result<String, ApiError> {
    let coordinated = rooms::mode(tx, room)? == rooms::MODE_COMMANDER;
    let worker = coordinated && rooms::coordination::lead(tx, room)? != bot;
    let (message, task) = insert(
        a,
        tx,
        NewMessage {
            bot,
            request_id: &Uuid::new_v4().to_string(),
            content: "协作消息",
            prompt: Some(note),
            payload: if coordinated && !worker {
                r#"{"mode":"plan"}"#
            } else {
                "{}"
            },
            origin: if worker { "room_work" } else { "room" },
            attached: &[],
            room: Some(room),
            author: None,
        },
    )?;
    let thread = if worker {
        format!("room:{room}:{message}")
    } else {
        rooms::thread(room)
    };
    tx.execute(
        "INSERT INTO thread_tasks(task_id,thread_id) VALUES(?1,?2)",
        params![task, thread],
    )?;
    if coordinated && !worker {
        rooms::coordination::preparing(tx, room, bot, &task)?;
    }
    Ok(message)
}
/// A line from the bot that no run wrote, and that its conversation never hears about.
/// Said beside chat entry `about`, in its tab.
pub fn remark(
    a: &crate::App,
    c: &mut Connection,
    bot: &str,
    about: i64,
    text: &str,
    recipient: Option<&(String, String)>,
) -> Result<(), ApiError> {
    let tx = c.transaction()?;
    let (_, task) = insert(
        a,
        &tx,
        NewMessage {
            bot,
            request_id: &Uuid::new_v4().to_string(),
            content: "",
            prompt: Some(""),
            payload: "{}",
            origin: "notice",
            attached: &[],
            room: None,
            author: recipient,
        },
    )?;
    tx.execute("INSERT OR IGNORE INTO thread_tasks(task_id,thread_id) SELECT ?1,x.thread_id FROM bot_chat_entries ce JOIN thread_tasks x ON x.task_id=ce.task_id WHERE ce.id=?2", params![task, about])?;
    event(
        &tx,
        &task,
        "output",
        json!({"type":"item.completed","item":{"type":"agent_message","text":text}}),
    )?;
    tx.execute("UPDATE tasks SET status='completed',updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1",[&task])?;
    receipts::delivered(a, &tx, &task)?;
    let thread = crate::effective_task_thread(a, &tx, &task);
    tx.commit()?;
    crate::sync_hub::bump_chat_for_thread(a, bot, &thread);
    a.sync.bump_bots();
    Ok(())
}
/// Messages the server sends a bot itself: routine runs and connector results.
pub fn enqueue(
    a: &crate::App,
    c: &mut Connection,
    bot: &str,
    request_id: &str,
    content: &str,
    prompt: &str,
    origin: &str,
) -> Result<String, ApiError> {
    let tx = c.transaction()?;
    let id = enqueue_in(a, &tx, bot, request_id, content, prompt, origin, None)?;
    tx.commit()?;
    a.sync.bump_chat(bot);
    a.sync.bump_bots();
    Ok(id)
}
/// Store the inbox batch with the original watch task, never with a deduplicated message.
pub fn enqueue_mail_watch(
    a: &crate::App,
    c: &mut Connection,
    bot: &str,
    request_id: &str,
    content: &str,
    payload: &str,
) -> Result<(), ApiError> {
    let tx = c.transaction()?;
    enqueue_message(
        a,
        &tx,
        NewMessage {
            bot,
            request_id,
            content,
            prompt: Some(content),
            payload,
            origin: "quiet",
            attached: &[],
            room: None,
            author: None,
        },
    )?;
    tx.commit()?;
    a.sync.bump_chat(bot);
    a.sync.bump_bots();
    Ok(())
}

/// Opens the selected tab before the first run can be picked up.
pub fn enqueue_greeting(
    a: &crate::App,
    c: &mut Connection,
    bot: &str,
    prompt: &str,
    author: Option<&(String, String)>,
    guest: Option<bool>,
    thread: &str,
) -> Result<String, ApiError> {
    let mut payload = json!({});
    if author.is_some() {
        payload["team_admin"] = true.into();
    }
    // Whose request made the Bot, so its first turn may ask the owner of the workbench for a key.
    if let Some(guest) = guest {
        payload["workbench_guest"] = guest.into();
    }
    let tx = c.transaction()?;
    if let Some(id) = find_message_id(&tx, bot, "greet")? {
        return Ok(id);
    }
    threads::validate(&tx, bot, thread)?;
    let (id, task) = insert(
        a,
        &tx,
        NewMessage {
            bot,
            request_id: "greet",
            content: prompt,
            prompt: Some(prompt),
            payload: &payload.to_string(),
            origin: "quiet",
            attached: &[],
            room: None,
            author,
        },
    )?;
    if !thread.is_empty() {
        threads::place(&tx, bot, thread, &task)?;
    }
    tx.commit()?;
    a.sync.bump_chat(bot);
    a.sync.bump_bots();
    Ok(id)
}
/// Used when the message and its source action must commit together.
#[allow(clippy::too_many_arguments)]
pub fn enqueue_in(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    request_id: &str,
    content: &str,
    prompt: &str,
    origin: &str,
    room: Option<&str>,
) -> Result<String, ApiError> {
    enqueue_message(
        a,
        c,
        NewMessage {
            bot,
            request_id,
            content,
            prompt: Some(prompt),
            payload: "{}",
            origin,
            attached: &[],
            room,
            author: None,
        },
    )
}

/// An approved action resumes the same task. Keep its model, but no plugin selections.
pub fn enqueue_approval_result(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    request_id: &str,
    content: &str,
    previous: &str,
    room: Option<&str>,
) -> Result<String, ApiError> {
    let model = mentions::for_run(a, c, previous)
        .map_err(bad)?
        .and_then(mentions::Mentions::into_model_only);
    let payload = model.map_or_else(
        || "{}".into(),
        |model| json!({"mentions":model}).to_string(),
    );
    let worker = match room {
        Some(id) if rooms::mode(c, id)? == rooms::MODE_COMMANDER => Some(id),
        _ => None,
    };
    let id = enqueue_message(
        a,
        c,
        NewMessage {
            bot,
            request_id,
            content,
            prompt: Some(content),
            payload: &payload,
            origin: if worker.is_some() {
                "room_work"
            } else {
                "system"
            },
            attached: &[],
            room,
            author: None,
        },
    )?;
    if let Some(room) = worker {
        rooms::coordination::continued(c, room, previous, &id)?;
    }
    Ok(id)
}

fn find_message_id(
    c: &Connection,
    bot: &str,
    request_id: &str,
) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT id FROM bot_messages WHERE bot_id=?1 AND request_id=?2",
        params![bot, request_id],
        |r| r.get(0),
    )
    .optional()
}

fn enqueue_message(
    a: &crate::App,
    c: &Connection,
    message: NewMessage<'_>,
) -> Result<String, ApiError> {
    if let Some(id) = find_message_id(c, message.bot, message.request_id)? {
        return Ok(id);
    }
    Ok(insert(a, c, message)?.0)
}
/// Retry of a turn that failed, was cut off or was stopped: it leaves the chat for the message
/// sent in its place, in the same transaction. Unlike a deleted turn it is not forgotten: the mark
/// keeps its session going (`execution::plan`), so the Bot knows how far it had got, until that
/// message is deleted, withdrawn while it waits or its tab closed (`super::unretry`). A turn that
/// was answered is deleted by the app (Edit) or replaced (`answers::replace`), and one already
/// deleted stays deleted. One `author` did not send stays in the chat: only its sender's next turn
/// goes on from it (`execution::retry_sources`). Returns whether `old` was marked.
pub(super) fn retried(
    c: &Connection,
    bot: &str,
    thread: &str,
    old: &str,
    author: Option<&str>,
) -> rusqlite::Result<bool> {
    let marked = c.execute(
        &format!(
            "UPDATE bot_messages SET payload=json_set(payload,'$.retried',json('true'))
             WHERE task_id=?1 AND bot_id=?2 AND origin='user' AND {}=?3 AND author IS ?4
             AND task_id IN (SELECT id FROM tasks WHERE status IN ('failed','interrupted','stopped'))
             AND task_id NOT IN (SELECT task_id FROM forgotten_turns)",
            super::threads::of("bot_messages.task_id")
        ),
        params![old, bot, thread, author],
    )?;
    if marked == 1 {
        super::leave_chat(c, bot, old)?;
    }
    Ok(marked == 1)
}
// Server-added delivery state isn't part of the original request. Explicit queue
// choices, by contrast, distinguish two requests with the same id.
fn strip_server_payload(fields: &mut serde_json::Map<String, Value>) {
    if fields.remove("follow_up").is_some() {
        fields.remove("queue");
    }
    for key in [
        "widget_context",
        "queued_prompt",
        "personal_node_author",
        "workbench_guest",
        "handed_off",
        "retried",
        "forgotten_at",
        "halted",
        "cut",
    ] {
        fields.remove(key);
    }
    for (src, dst) in [
        ("queued_original_content", "content"),
        ("retry_mentions", "mentions"),
    ] {
        if let Some(original) = fields.remove(src) {
            fields.insert(dst.into(), original);
        }
    }
}

/// Only a resend of a failed user message in the same conversation may drop missing widgets.
fn recover_widget_mentions(
    c: &Connection,
    bot: &str,
    thread: &str,
    source: &str,
    payload: &mut Value,
    widgets: &[Value],
) -> Result<(), ApiError> {
    let original: Option<String> = c
        .query_row(
            "SELECT bm.payload FROM bot_messages bm JOIN tasks t ON t.id=bm.task_id
             WHERE bm.bot_id=?1 AND bm.task_id=?2 AND bm.origin='user'
             AND t.status IN ('failed','interrupted','stopped','completed')",
            params![bot, source],
            |r| r.get(0),
        )
        .optional()?;
    let mismatch = || bad("要重试的原消息已变更或不可用。");
    let original = original
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .ok_or_else(mismatch)?;
    // Only what was asked. How it was sent or delivered (queued, a follow-up, handed off)
    // stays in the original's payload and is never part of a resend.
    let asked = [
        "content",
        "attachments",
        "reply",
        "mentions",
        "display_content",
        "mode",
    ];
    if asked.iter().any(|key| original[key] != payload[key]) || thread_of(c, source)? != thread {
        return Err(mismatch());
    }

    let original_mentions = payload["mentions"].clone();
    let effective = payload["mentions"].as_object_mut().unwrap();
    if widgets.is_empty() {
        effective.remove("widgets");
    } else if let Some(refs) = effective.get_mut("widgets").and_then(Value::as_array_mut) {
        refs.retain(|item| widgets.iter().any(|widget| widget["id"] == item["id"]));
    }
    if effective.is_empty() {
        payload.as_object_mut().unwrap().remove("mentions");
    }
    payload["retry_mentions"] = original_mentions;
    Ok(())
}

pub async fn send(
    State(a): State<App>,
    Path(bot_id): Path<String>,
    Json(m): Json<BotMessage>,
) -> ApiResult {
    send_as(a, bot_id, m, None, false, None, None).await
}
#[derive(Deserialize)]
pub struct Receipt {
    request_id: String,
    #[serde(default)]
    status: bool,
    #[serde(default)]
    thread: String,
}

/// Read back a lost acknowledgement without posting the message a second time.
/// An idempotency key belongs to one bot, author and conversation.
pub async fn receipt(
    State(a): State<App>,
    Path(bot): Path<String>,
    Query(q): Query<Receipt>,
    headers: HeaderMap,
) -> ApiResult {
    let author = a.hooks.policy().author(&a, &headers).map(|(user, _)| user);
    let c = a.read_db();
    let mut receipt = json!({"request_id":q.request_id,"task_id":null});
    let fields = if q.status {
        format!(
            ", t.status, ({IN_QUEUE}) IS TRUE AS in_queue, {}",
            queue_columns()
        )
    } else {
        String::new()
    };
    let mut statement = c.prepare_cached(&format!(
        "SELECT m.task_id{fields} FROM bot_messages m JOIN tasks t ON t.id=m.task_id
         WHERE m.bot_id=?1 AND m.request_id=?2
         AND m.author IS ?3 AND m.origin='user' AND {}=?4",
        threads::of("m.task_id")
    ))?;
    let mut rows = statement.query(params![bot, q.request_id, author, q.thread])?;
    if let Some(row) = rows.next()? {
        let task: String = row.get(0)?;
        a.hooks.policy().central_same_bot(&c, &headers, &task)?;
        receipt["task_id"] = task.into();
        if q.status {
            receipt["status"] = row.get::<_, String>(1)?.into();
            receipt["message"] = json!({});
            delivery(row, &mut receipt["message"])?;
        }
    } else if q.status {
        receipt["status"] = Value::Null;
    }
    Ok(Json(receipt))
}

/// `POST /api/bots/{id}/messages`: for a team Bot, as the person the entry names.
pub async fn send_route(
    State(a): State<App>,
    Path(bot_id): Path<String>,
    headers: HeaderMap,
    message: Result<Json<BotMessage>, axum::extract::rejection::JsonRejection>,
) -> ApiResult {
    let Json(m) = message.map_err(|error| ApiError(error.status(), "消息格式无效".into()))?;
    let admin = a.hooks.policy().admin(&headers);
    let author = a.hooks.policy().author(&a, &headers);
    let guest = a.hooks.policy().workbench_guest(&a, &headers);
    let personal_node_author = a.hooks.policy().personal_node_author(&a, &headers);
    send_as(
        a,
        bot_id,
        m,
        author,
        admin,
        personal_node_author.as_deref(),
        guest,
    )
    .await
}
fn validate_message_content(content: &str, has_files: bool) -> Result<(), ApiError> {
    if content.contains('\0') {
        return Err(bad("消息格式无效"));
    }
    if content.trim().is_empty() && !has_files {
        return Err(bad("消息不能为空"));
    }
    if content.len() > 32000 {
        return Err(bad("消息太长，请缩短，或把文字放进附件"));
    }
    Ok(())
}

async fn send_as(
    a: App,
    bot_id: String,
    mut m: BotMessage,
    author: Option<(String, String)>,
    admin: bool,
    personal_node_author: Option<&str>,
    workbench_guest: Option<bool>,
) -> ApiResult {
    if m.request_id.is_empty() || m.request_id.len() > 128 || m.request_id.contains('\0') {
        return Err(bad("无效的请求编号"));
    }
    validate_message_content(&m.content, !m.attachment_ids.is_empty())?;
    if m.display_content.as_ref().is_some_and(|display| {
        display.trim().is_empty() || display.len() > 32000 || display.contains('\0')
    }) {
        return Err(bad("显示内容须为 1–32000 字节"));
    }
    if !matches!(m.mode.as_deref(), None | Some("execute" | "plan")) {
        return Err(bad("无效的执行模式"));
    }
    let protected = |text: &str| crate::chat_secrets::contains(text.as_bytes());
    if let Some(reply) = &m.reply {
        if !super::widget_card::WidgetSource::valid_group(&reply.text, &reply.sources) {
            return Err(bad("回复引用信息无效。"));
        }
        if reply.sources.iter().any(|item| item.protected(protected)) {
            return Err(bad(crate::chat_secrets::REJECTED));
        }
        if let Some(card) = &reply.card {
            if reply.from != "island" || reply.entry != 0 || !card.valid_for(&reply.text) {
                return Err(bad("回复引用信息无效。"));
            }
            if protected(&card.title) || protected(&card.meta) || protected(&card.target) {
                return Err(bad(crate::chat_secrets::REJECTED));
            }
        }
    }
    if protected(&m.content)
        || protected(&m.request_id)
        || m.mentions.as_ref().is_some_and(|mentions| {
            serde_json::to_vec(mentions).is_ok_and(|fields| crate::chat_secrets::contains(&fields))
        })
        || m.display_content.as_deref().is_some_and(protected)
        || m.reply.as_ref().is_some_and(|reply| {
            protected(&reply.text)
                || protected(&reply.from)
                || reply.name.as_deref().is_some_and(protected)
        })
    {
        return Err(bad(crate::chat_secrets::REJECTED));
    }
    let user = author.as_ref().map(|(user, _)| user.as_str());
    a.hooks
        .policy()
        .central_watch_only(&a, (user, admin), &bot_id, &m.thread)?;
    let member = author.is_some() && !admin;
    let checked =
        attachments::check_for_message(&a, &bot_id, &m.thread, &m.attachment_ids, member).await;
    let room;
    let mut supplemented = Vec::new();
    let message_id = {
        let mut c = a.db.lock().unwrap();
        let tx = c.transaction()?;
        check_accepting(&a)?;
        let bot = message_target(&a, &tx, &bot_id)?;
        room = bot["provider"] == rooms::PROVIDER;
        if room && rooms::mode(&tx, &bot_id)? != rooms::MODE_COMMANDER {
            return Err(conflict("请在协作页面管理成员"));
        }
        if (m.queue && m.supplement.is_some())
            || ((m.queue || m.supplement.is_some())
                && (m.display_content.is_some() || crate::channels::outside(&a, &m.request_id)))
        {
            return Err(bad("发送选项无效。"));
        }
        if room && !m.thread.is_empty() {
            return Err(bad("协作只有一段对话"));
        }
        super::validate_thread(&tx, &bot_id, &m.thread)?;
        if member {
            attachments::only_in(&tx, &m.attachment_ids, &m.thread)?;
        }
        let attached = attachments::prepare(&tx, &bot, &m.thread, &m.attachment_ids)?;
        let mut prompt = compose_prompt(&m.content, &attached)?;
        let composed_len = prompt.len();
        // Many people talk to a team Bot: each message says whose it is.
        if let Some((_, name)) = &author {
            prompt = format!("（{name} 发来）\n{prompt}");
        }
        if let Some(reply) = &mut m.reply {
            // A selection is what is asked about, whole; a reply only reminds of what it answers.
            let limit = if reply.from == "selection" {
                32000
            } else {
                2000
            };
            let quoted = clip(&reply.text, limit);
            reply.text.truncate(reply.text.floor_char_boundary(32000));
            // Preserve the request as the suffix for retries and turn edits.
            if !reply.sources.is_empty() {
                let mut extra = String::new();
                for source in &reply.sources {
                    extra.push_str(&format!(
                        "（挂件「{}」的引用：\n{}\n）\n\n",
                        source.name,
                        clip(&source.text, 2000)
                    ));
                }
                prompt = extra + &prompt;
            }
            prompt = if reply.from == "edit" {
                let name = reply.name.as_deref().unwrap_or_default();
                format!("修改挂件「{name}」：{prompt}")
            } else if reply.from == "selection" {
                // Selected anywhere in the app; a document names itself.
                let place = reply
                    .name
                    .as_deref()
                    .map(|name| format!("「{name}」里"))
                    .unwrap_or_default();
                format!("（用户选中了{place}这段文字：\n{quoted}\n）\n\n{prompt}")
            } else if reply.from == "island" {
                let name = reply.name.as_deref().unwrap_or_default();
                format!("（用户从挂件「{name}」拖来一张卡片，问的是它：\n{quoted}\n）\n\n{prompt}")
            } else {
                let whose = if reply.from == "bot" { "你" } else { "用户" };
                format!("（这条消息回复的是{whose}之前说的：\n{quoted}\n）\n\n{prompt}")
            };
        }
        let content_start = prompt.len() - composed_len;
        let ids = attached.iter().map(|f| &f.id).collect::<Vec<_>>();
        let mut payload = json!({"content":m.content,"attachments":ids,"reply":m.reply});
        if m.queue {
            payload["queue"] = true.into();
        }
        if let Some(task) = &m.supplement {
            payload["supplement"] = json!(task);
        }
        if m.expected_task.is_some() || m.expected_question.is_some() {
            if m.queue
                || m.supplement.is_some()
                || room
                || m.retry_of.is_some()
                || m.display_content.is_some()
                || (m.expected_task.is_some() && m.expected_question.is_some())
                || crate::channels::outside(&a, &m.request_id)
            {
                return Err(bad("发送选项无效。"));
            }
            for (field, id) in [
                ("expected_task", &m.expected_task),
                ("expected_question", &m.expected_question),
            ] {
                if let Some(id) = id {
                    payload[field] = json!(id);
                }
            }
        }
        // A team Bot gives an admin's turns its whole toolset (`team::central::member_turn`).
        if admin && author.is_some() {
            payload["team_admin"] = true.into();
        }
        if let Some(display) = &m.display_content {
            payload["display_content"] = json!(display);
        }
        if m.mode.as_deref() == Some("plan") {
            payload["mode"] = json!("plan");
        }
        let mentioned = m.mentions.as_ref().filter(|mentions| !mentions.is_empty());
        if let Some(mentions) = mentioned {
            payload["mentions"] = json!(mentions);
        }
        if let Some(source) = &m.retry_of {
            payload["retry_of"] = json!(source);
        }
        if let Some(source) = &m.answer_of {
            payload["answer_of"] = json!(source);
        }
        if let Some((id, previous, previous_task, same_sender)) = tx
            .query_row(
                "SELECT id,payload,task_id,author IS ?3 AND origin='user'
                 FROM bot_messages WHERE bot_id=?1 AND request_id=?2",
                params![bot_id, m.request_id, user],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, bool>(3)?,
                    ))
                },
            )
            .optional()?
        {
            // Server-resolved widget context is a snapshot, not part of the client's request.
            let mut previous: Value = serde_json::from_str(&previous).unwrap_or_default();
            if let Some(fields) = previous.as_object_mut() {
                strip_server_payload(fields);
            }
            if !same_sender || previous != payload || thread_of(&tx, &previous_task)? != m.thread {
                return Err(conflict("这个请求 ID 已用于别的消息"));
            }
            return message_result(&tx, &id);
        }
        checked?;
        if let Some(zone) = &m.time_zone {
            crate::routines::see_zone(&a, &tx, &bot_id, &m.thread, zone)?;
        }
        if let Some(user) = personal_node_author {
            payload["personal_node_author"] = user.into();
        }
        if m.request_id.starts_with(approvals::REQUEST_PREFIX) {
            return Err(bad("请求 ID 用了保留前缀"));
        }
        if let Some(mentions) = mentioned {
            if room && mentions.has_run_options() {
                return Err(bad("只有和 Bot 单独聊天时才能 @ 模型和插件"));
            }
            let widgets = mentions.widget_context(&tx, m.retry_of.is_some())?;
            if let Some(source) = m.retry_of.as_deref().filter(|_| {
                payload["mentions"]["widgets"]
                    .as_array()
                    .is_some_and(|refs| refs.len() != widgets.len())
            }) {
                recover_widget_mentions(&tx, &bot_id, &m.thread, source, &mut payload, &widgets)?;
            }
            if !widgets.is_empty() {
                payload["widget_context"] = json!(widgets);
                prompt.push_str(&mentions::widget_prompt(&payload["widget_context"]));
            }
            if mentions.has_run_options() {
                if mentions.picks_model() {
                    if member {
                        return Err(ApiError(
                            StatusCode::FORBIDDEN,
                            "只有管理员能更改团队 Bot 的模型".into(),
                        ));
                    }
                    let policy = a.hooks.policy();
                    if let Some(models) = policy
                        .company()
                        .filter(|_| policy.company_model_applies(&a, &bot))
                    {
                        models
                            .resolve(&a, &tx, &bot_id, Some(&m.thread), Some(mentions))
                            .map_err(bad)?;
                    } else {
                        let provider = bot["provider"].as_str().unwrap_or_default();
                        let mut choice = threads::choice(&a, &tx, &bot_id, &m.thread);
                        mentions.apply_model(provider, &mut choice).map_err(bad)?;
                    }
                }
                let (_, allowed) = bot_config::run_settings(&tx, &bot_id)?;
                mentions
                    .validate_plugins(&a, allowed.as_deref())
                    .map_err(bad)?;
                if !mentions.plugins.is_empty() {
                    let plugins = mentions.plugins.join(", ");
                    prompt = format!(
                        "{prompt}\n\n用户为这条消息选了插件：{plugins}。根据任务使用相应工具，照常遵循访问权限和审批。"
                    );
                }
            }
        }
        let by = author.as_ref().map(|(user, _)| user.as_str());
        if let Some(target) = &m.supplement {
            let current = if room {
                rooms::supplement_target(&tx, &bot_id, by)?
            } else {
                supplement_target(&tx, &bot_id, &m.thread, by)?
            };
            if current.as_ref() != Some(target) {
                return Err(conflict("当前任务已变化，消息仍保留在草稿中。"));
            }
        }
        if let Some(question) = &m.expected_question {
            if !approvals::words_answer(&tx, &bot_id, &m.thread, by, question)? {
                return Err(conflict("问题已经变化，请重新读取。"));
            }
        }
        let answered = if m.queue
            || m.supplement.is_some()
            || m.expected_task.is_some()
            || m.retry_of.is_some()
            || m.answer_of.is_some()
        {
            approvals::ChatQuestion::None
        } else {
            approvals::answer_in_chat(&tx, &bot_id, &m.thread, by)?
        };
        let pull_answer = if let approvals::ChatQuestion::Answered(previous) = &answered {
            crate::bot_pulls::follow::scope(&tx, previous)?.map(|_| previous)
        } else {
            None
        };
        // A normal follow-up must never kill a command. Use the existing editable
        // queue until the engine can continue at a complete step, or the turn ends.
        if !room
            && !m.queue
            && m.supplement.is_none()
            && matches!(answered, approvals::ChatQuestion::None)
            && m.display_content.is_none()
            && m.retry_of.is_none()
            && !crate::channels::outside(&a, &m.request_id)
        {
            let active = running_turn(&tx, &bot_id, &m.thread, by)?;
            if active.is_some() || m.expected_task.is_some() {
                m.queue = true;
                payload["queue"] = true.into();
                // Rich messages need a fresh execution scope. A late send must
                // never become an answer or an instruction to a different run.
                payload["follow_up"] = Value::Null;
                if let Some((active, _)) = active {
                    if m.expected_task.as_ref().is_none_or(|id| id == &active)
                        && attached.is_empty()
                        && mentioned.is_none()
                        && m.reply.is_none()
                        && !awaits_card(&tx, &active)?
                        && turn_plan_mode(&tx, &active) == (payload["mode"] == "plan")
                    {
                        payload["follow_up"] = active.into();
                    }
                }
            }
        }
        // Do not interrupt an ordinary run with a pending question if the reply was ambiguous.
        let (prompt, halted) = if room
            || m.queue
            || m.retry_of.is_some()
            || pull_answer.is_some()
            || matches!(answered, approvals::ChatQuestion::Ambiguous)
        {
            (prompt, None)
        } else {
            steer_as(&tx, &bot_id, &m.thread, &prompt, by)?
        };
        // User text can change until claim. Keep its already-validated surrounding
        // context so attaching files, replying and selecting tools still use the sent snapshot.
        if m.queue {
            payload["queued_prompt"] = json!({
                "before": &prompt[..content_start],
                "after": &prompt[content_start + m.content.len()..],
            });
        }
        if let Some(mut guest) = workbench_guest {
            let answered_task = match &answered {
                approvals::ChatQuestion::Answered(previous) => Some(previous.as_str()),
                _ => None,
            };
            for previous in [
                answered_task,
                halted.as_deref(),
                m.retry_of.as_deref(),
                m.supplement.as_deref(),
                payload["follow_up"].as_str(),
            ]
            .into_iter()
            .flatten()
            {
                guest |= workbench_guest_for_task(&tx, previous)? != Some(false);
            }
            payload["workbench_guest"] = guest.into();
        }
        let (id, task) = insert(
            &a,
            &tx,
            NewMessage {
                bot: &bot_id,
                request_id: &m.request_id,
                content: &m.content,
                prompt: (!m.queue).then_some(prompt.as_str()),
                payload: &payload.to_string(),
                origin: "user",
                attached: &attached,
                room: None,
                author: author.as_ref(),
            },
        )?;
        super::threads::place(&tx, &bot_id, &m.thread, &task)?;
        if a.shared() {
            for old in [
                m.retry_of.as_deref(),
                m.answer_of.as_deref(),
                halted.as_deref(),
                m.supplement.as_deref(),
                payload["follow_up"].as_str(),
                match &answered {
                    approvals::ChatQuestion::Answered(previous) => Some(previous.as_str()),
                    _ => None,
                },
            ]
            .into_iter()
            .flatten()
            {
                crate::bot_resources::continue_in(&tx, old, &task)?;
            }
        }
        // A turn sent with files stays, as it did when the app deleted the old turn itself.
        if let Some(old) = m
            .retry_of
            .as_deref()
            .filter(|_| !room && m.attachment_ids.is_empty())
        {
            if retried(&tx, &bot_id, &m.thread, old, by)? {
                super::answers::join(&tx, old, &task)?;
            }
        }
        let mut replaced_cancelled = false;
        if let Some(old) = m
            .answer_of
            .as_deref()
            .filter(|_| !room && m.attachment_ids.is_empty())
        {
            replaced_cancelled = super::answers::replace(&tx, &bot_id, &m.thread, old, &task)?;
        }
        if let Some(halted) = halted {
            noted(&tx, &task, &halted)?;
            go_first(&tx, &halted, &task)?;
        }
        if let Some(previous) = pull_answer {
            fleet::continue_in(&tx, previous, &id)?;
        }
        // A job from the other workbench reports the turn that goes on from an answer typed here.
        if let approvals::ChatQuestion::Answered(previous) = &answered {
            fleet::relay::continue_in(&tx, previous, &task)?;
        }
        if room && m.supplement.is_some() {
            supplemented = rooms::supplement(&a, &tx, &bot_id, &task, by)?;
        } else if room && !m.queue {
            supplemented.push(rooms::heard(&a, &tx, &bot_id, &task)?);
        }
        tx.commit()?;
        if let Some(target) = payload["follow_up"].as_str() {
            let _ = a.sync.follow_ups.send(target.to_owned());
        }
        (
            id,
            matches!(answered, approvals::ChatQuestion::Answered(_)) || replaced_cancelled,
        )
    };
    let (message_id, answered_question) = message_id;
    crate::sync_hub::bump_chat_for_thread(&a, &bot_id, &m.thread);
    a.sync.bump_bots();
    if answered_question {
        a.sync.bump_waiting();
    }
    for member in &supplemented {
        a.sync.bump_chat(member);
        drain(&a, member);
    }
    if !room || m.queue {
        drain(&a, &bot_id);
    }
    let c = a.read_db();
    let read = c.unchecked_transaction()?;
    message_result(&read, &message_id)
}

/// Reserve the existing queue slot. Keep queued_prompt until the worker claims
/// it so the normal restart recovery and Stop still apply during the hand-off.
fn take_next(
    tx: &rusqlite::Transaction<'_>,
    active: &str,
    next: &str,
    prefix: &str,
) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE bot_messages SET payload=json_set(payload,'$.queued_prompt.takeover',?2)
                WHERE task_id=?1",
        [next, prefix],
    )?;
    noted(tx, next, active)?;
    go_first(tx, active, next)?;
    Ok(())
}

/// Only one in-flight delivery per engine. Use the first message ID as the
/// receipt, and the existing Stop hold while accepting it. A crash after sending
/// but before acknowledgement must not automatically repeat a real write.
pub(crate) fn follow_up_at_checkpoint(
    a: &App,
    bot: &str,
    active: &str,
    request: &Value,
) -> Result<Value, ApiError> {
    let c = a.db();
    let tx = c.unchecked_transaction()?;
    if let Some(receipt) = request["received"]
        .as_str()
        .or_else(|| request["declined"].as_str())
    {
        let received = request["received"].is_string();
        let ids = tx
            .prepare_cached(
                "SELECT q.id FROM tasks q INDEXED BY tasks_bot_status
             CROSS JOIN bot_messages m ON m.task_id=q.id
             WHERE q.status='queued' AND q.bot_id=?1 AND m.continuation_reason='held'
             AND json_extract(m.payload,'$.follow_up')=?2
             AND json_extract(m.payload,'$.queued_prompt.receipt')=?3
             ORDER BY q.created_at,q.rowid",
            )?
            .query_map(params![bot, active, receipt], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if ids.is_empty() {
            return Ok(tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM bot_messages WHERE task_id=?1 AND bot_id=?2
                 AND continuation_reason='follow_up' AND json_extract(payload,'$.follow_up')=?3)",
                    params![receipt, bot, active],
                    |r| r.get::<_, bool>(0),
                )?
                .into());
        }
        let thread = thread_of(&tx, active)?;
        for id in ids {
            if !received {
                tx.execute("UPDATE bot_messages SET continuation_reason='',
                    payload=json_set(json_remove(payload,'$.queued_prompt.receipt'),'$.follow_up',NULL)
                    WHERE task_id=?1",[&id])?;
                continue;
            }
            tx.execute(
                "UPDATE bot_messages SET continuation='native',continuation_reason='follow_up',
                payload=json_remove(payload,'$.queued_prompt') WHERE task_id=?1",
                [&id],
            )?;
            tx.execute("UPDATE tasks SET status='completed',updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1",[&id])?;
            event(&tx, &id, "completed", json!({"follow_up":active}))?;
        }
        tx.commit()?;
        drop(c);
        crate::sync_hub::bump_chat_for_thread(a, bot, &thread);
        a.sync.bump_bots();
        return Ok(true.into());
    }
    let mut ids = Vec::<String>::new();
    let mut text = String::new();
    let mut author = None::<String>;
    {
        let mut query = tx.prepare_cached(&format!(
            "SELECT q.id, m.author, json_extract(m.payload,'$.queued_prompt.before') || q.prompt
                    || json_extract(m.payload,'$.queued_prompt.after')
             FROM tasks q INDEXED BY tasks_bot_status CROSS JOIN bot_messages m ON m.task_id=q.id
             JOIN tasks t ON t.id=?2 AND t.bot_id=q.bot_id AND t.status='running'
             JOIN bot_messages prev ON prev.task_id=t.id AND prev.author IS m.author
             WHERE q.bot_id=?1 AND q.status='queued' AND m.origin='user' AND prev.origin='user'
             AND m.continuation='queued' AND m.continuation_reason<>'held'
             AND json_extract(m.payload,'$.follow_up')=?2
             AND json_type(m.payload,'$.queued_prompt')='object'
             AND json_type(m.payload,'$.queued_prompt.takeover') IS NULL
             AND json_extract(m.payload,'$.mode') IS json_extract(prev.payload,'$.mode')
             AND json_extract(m.payload,'$.team_admin') IS json_extract(prev.payload,'$.team_admin')
             AND json_extract(m.payload,'$.workbench_guest') IS json_extract(prev.payload,'$.workbench_guest')
             AND json_extract(m.payload,'$.personal_node_author') IS json_extract(prev.payload,'$.personal_node_author')
             AND {}={} ORDER BY q.created_at,q.rowid", threads::of("q.id"), threads::of("t.id")
        ))?;
        let mut rows = query.query(params![bot, active])?;
        while let Some(row) = rows.next()? {
            let message: String = row.get(2)?;
            if text.len() + message.len() + usize::from(!ids.is_empty()) * 2 > 32000 {
                break;
            }
            if !ids.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&message);
            ids.push(row.get(0)?);
            author = row.get(1)?;
        }
    }
    if ids.is_empty() {
        return Ok(Value::Null);
    }
    let thread = thread_of(&tx, active)?;
    if supplement_target(&tx, bot, &thread, author.as_deref())?.as_deref() != Some(active) {
        return Ok(Value::Null);
    }
    a.admit_unqueued()?;
    let receipt = &ids[0];
    for id in &ids {
        tx.execute(
            "UPDATE bot_messages SET continuation_reason='held',
            payload=json_set(payload,'$.queued_prompt.receipt',?2) WHERE task_id=?1",
            params![id, receipt],
        )?;
    }
    tx.commit()?;
    drop(c);
    crate::sync_hub::bump_chat_for_thread(a, bot, &thread);
    Ok(json!({"text":text,"receipt":receipt}))
}

/// An input being delivered cannot be edited out from under its receiver. If
/// that receiver has gone away, the ordinary held row is editable again.
const RECEIVING: &str = "json_type(m.payload,'$.queued_prompt.receipt') IS NOT NULL AND EXISTS(
    SELECT 1 FROM tasks owner WHERE owner.id=json_extract(m.payload,'$.follow_up')
    AND owner.status='running')";

/// Only a user stop pauses deferred messages. Steering, cancelling a queued
/// message and a late stop of a finished task must leave other work alone.
pub(crate) fn hold_after_stop(c: &Connection, bot: &str, task: &str) -> rusqlite::Result<()> {
    if rooms::is_room(c, bot)? {
        return Ok(());
    }
    c.execute(
        &format!(
            "UPDATE bot_messages SET continuation_reason='held',
              payload=json_remove(payload,'$.queued_prompt.takeover','$.queued_prompt.receipt') WHERE task_id IN (
              SELECT q.id FROM tasks t JOIN bot_messages current ON current.task_id=t.id
              JOIN tasks q ON q.bot_id=t.bot_id AND q.status='queued'
              JOIN bot_messages m ON m.task_id=q.id AND m.author IS current.author
              WHERE t.id=?1 AND t.bot_id=?2 AND t.status='running' AND current.origin IN ('user','report')
              AND NOT EXISTS(SELECT 1 FROM delegations d WHERE d.task_id=t.id AND d.from_bot IS NOT NULL)
              AND m.continuation='queued' AND json_type(m.payload,'$.queued_prompt')='object'
              AND {}={})",
            threads::of("t.id"),
            threads::of("q.id")
        ),
        params![task, bot],
    )?;
    Ok(())
}

pub(super) fn queued_in(
    c: &Connection,
    bot: &str,
    thread: &str,
    author: Option<&str>,
) -> rusqlite::Result<Vec<Value>> {
    // Prefer the few active rows over scanning this Bot's entire history in date order.
    c.prepare_cached(&format!(
        "SELECT t.id,t.prompt,coalesce(json_array_length(m.payload,'$.attachments'),0)>0,
                m.request_id, {}
         FROM tasks t INDEXED BY tasks_bot_status CROSS JOIN bot_messages m ON m.task_id=t.id
         WHERE t.bot_id=?1 AND {}=?2 AND m.author IS ?3 AND {IN_QUEUE}
         ORDER BY t.created_at,t.rowid",
        queue_columns(), threads::of("t.id"),
    ))?
    .query_map(params![bot, thread, author], |row| {
        let mut item = json!({"task":row.get::<_,String>(0)?,"text":row.get::<_,String>(1)?,"has_attachments":row.get::<_,bool>(2)?});
        super::attach_send_id(&mut item, row.get_ref(3)?.as_str()?);
        queue_flags(row, &mut item)?;
        Ok(item)
    })?
    .collect()
}

#[derive(Deserialize)]
pub struct QueueScope {
    #[serde(default)]
    thread: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueEdit {
    expected: String,
    content: String,
    #[serde(default)]
    resume: bool,
    /// Explicitly take over exactly the turn shown when the action was chosen.
    #[serde(default)]
    supplement: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueCancel {
    expected: String,
}

fn queue_row(
    a: &crate::App,
    c: &Connection,
    headers: &HeaderMap,
    bot: &str,
    thread: &str,
    task: &str,
) -> Result<(String, String, Value), ApiError> {
    a.hooks.policy().central_same_bot(c, headers, task)?;
    let author = a.hooks.policy().author(a, headers).map(|(user, _)| user);
    let found: Option<(String, String, String)> = c.query_row(
        &format!(
            "SELECT t.status,CASE WHEN {RECEIVING} THEN 'sending' ELSE m.continuation END,m.payload FROM tasks t JOIN bot_messages m ON m.task_id=t.id
             WHERE t.id=?1 AND t.bot_id=?2 AND {}=?3 AND m.author IS ?4",
            threads::of("t.id"),
        ),
        params![task, bot, thread, author],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional()?;
    let Some((status, continuation, raw)) = found else {
        return Err(unknown("找不到这条消息"));
    };
    let payload = serde_json::from_str::<Value>(&raw).unwrap_or_default();
    if payload["queue"] != true {
        return Err(conflict("这条消息无法编辑。"));
    }
    Ok((status, continuation, payload))
}

fn require_waiting(status: &str, continuation: &str, payload: &Value) -> Result<(), ApiError> {
    if status == "queued"
        && continuation == "queued"
        && payload["queued_prompt"].is_object()
        && payload["queued_prompt"]["takeover"].is_null()
    {
        Ok(())
    } else {
        Err(conflict("这条消息已开始处理。"))
    }
}

pub async fn edit_queued(
    State(a): State<App>,
    Path((bot, task)): Path<(String, String)>,
    Query(scope): Query<QueueScope>,
    headers: HeaderMap,
    edit: Result<Json<QueueEdit>, axum::extract::rejection::JsonRejection>,
) -> ApiResult {
    let Json(edit) = edit.map_err(|error| ApiError(error.status(), "消息格式无效".into()))?;
    if crate::chat_secrets::contains(edit.content.as_bytes()) {
        return Err(bad(crate::chat_secrets::REJECTED));
    }
    let c = a.db.lock().unwrap();
    let tx = c.unchecked_transaction()?;
    let (status, continuation, mut payload) =
        queue_row(&a, &tx, &headers, &bot, &scope.thread, &task)?;
    require_waiting(&status, &continuation, &payload)?;
    let has_files = payload["attachments"]
        .as_array()
        .is_some_and(|files| !files.is_empty());
    validate_message_content(&edit.content, has_files)?;
    let current = payload["content"].as_str().unwrap_or_default();
    let mut woken = Vec::new();
    let mut stopped = Vec::new();
    if let Some(target) = &edit.supplement {
        if edit.resume || edit.expected != current || edit.content != current {
            return Err(conflict("排队消息已在别处修改，请重新打开。"));
        }
        let policy = a.hooks.policy();
        a.admit_unqueued()?;
        let author = policy.author(&a, &headers).map(|(user, _)| user);
        let by = author.as_deref();
        policy.central_watch_only(&a, (by, policy.admin(&headers)), &bot, &scope.thread)?;
        let room = rooms::is_room(&tx, &bot)?;
        let active = if room {
            rooms::supplement_target(&tx, &bot, by)?
        } else {
            supplement_target(&tx, &bot, &scope.thread, by)?
        };
        let held: bool = tx.query_row(
            "SELECT continuation_reason='held' FROM bot_messages WHERE task_id=?1",
            [&task],
            |row| row.get(0),
        )?;
        if held || active.as_ref() != Some(target) {
            return Err(conflict("当前任务已变化，排队消息未改动。"));
        }
        if let Some(guest) = policy.workbench_guest(&a, &headers) {
            if guest || workbench_guest_for_task(&tx, target)? != Some(false) {
                tx.execute("UPDATE bot_messages SET payload=json_set(payload,'$.workbench_guest',json('true')) WHERE task_id=?1", [&task])?;
            }
        }
        // The original task owns the validated attachments, mentions and reply. Keep them
        // and the request receipt together, even if the client misses the PATCH response.
        if room {
            freeze_queued_prompt(&tx, &task)?;
            woken = rooms::supplement(&a, &tx, &bot, &task, by)?;
        } else {
            let doing: String = tx.query_row(
                &format!(
                    "SELECT {} FROM tasks t JOIN task_execution_prompts p ON p.task_id=t.id
                     JOIN bot_messages m ON m.task_id=t.id WHERE t.id=?1",
                    doing("t", "p", "m")
                ),
                [target],
                |row| row.get(0),
            )?;
            take_next(&tx, target, &task, &steering_prompt(&doing, ""))?;
            crate::halt_tasks(&tx, target, crate::STOP_REQUESTED, |id| {
                stopped.push(id.to_owned());
                Ok(())
            })?;
        }
    } else if edit.resume {
        a.admit_unqueued()?;
        if edit.expected != current || edit.content != current {
            return Err(conflict("排队消息已在别处修改，请重新打开。"));
        }
        let now: String = tx.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')", [], |r| {
            r.get(0)
        })?;
        let resumed = tx.execute(
            "UPDATE bot_messages
             SET continuation_reason='',
                 payload=json_remove(payload,'$.queued_prompt.receipt'),
                 created_at=?2
             WHERE task_id=?1 AND continuation_reason='held'",
            params![task, now],
        )?;
        if resumed > 0 {
            tx.execute(
                "UPDATE tasks SET created_at=?2 WHERE id=?1",
                params![task, now],
            )?;
        }
    } else if edit.content != current {
        if edit.expected != current {
            return Err(conflict("排队消息已在别处修改，请重新打开。"));
        }
        if payload["queued_original_content"].is_null() {
            payload["queued_original_content"] = json!(current);
        }
        payload["content"] = json!(edit.content);
        if a.hooks.policy().workbench_guest(&a, &headers) == Some(true) {
            payload["workbench_guest"] = json!(true);
        }
        tx.execute(
            "UPDATE tasks SET prompt=?2 WHERE id=?1",
            params![task, edit.content],
        )?;
        tx.execute(
            "UPDATE bot_messages SET payload=?2 WHERE task_id=?1",
            params![task, payload.to_string()],
        )?;
    }
    tx.commit()?;
    drop(c);
    crate::sync_hub::bump_chat_for_thread(&a, &bot, &scope.thread);
    a.sync.bump_bots();
    for id in stopped {
        crate::signal_stop(&a, &id);
    }
    for member in woken {
        a.sync.bump_chat(&member);
        drain(&a, &member);
    }
    if edit.resume || edit.supplement.is_some() {
        drain(&a, &bot);
    }
    Ok(Json(json!({"task":task})))
}

pub async fn cancel_queued(
    State(a): State<App>,
    Path((bot, task)): Path<(String, String)>,
    Query(scope): Query<QueueScope>,
    headers: HeaderMap,
    Json(cancel): Json<QueueCancel>,
) -> ApiResult {
    {
        let c = a.db.lock().unwrap();
        let tx = c.unchecked_transaction()?;
        let (status, continuation, payload) =
            queue_row(&a, &tx, &headers, &bot, &scope.thread, &task)?;
        let forgotten: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM forgotten_turns WHERE task_id=?1)",
            [&task],
            |row| row.get(0),
        )?;
        if status == "stopped" && forgotten {
            return Ok(Json(json!({"task":task})));
        }
        require_waiting(&status, &continuation, &payload)?;
        if payload["content"] != cancel.expected {
            return Err(conflict("排队消息已在别处修改，请重新打开。"));
        }
        super::unretry(&tx, &super::execution::retry_sources(&tx, &task)?)?;
        tx.execute(
            "INSERT INTO forgotten_turns(task_id,bot_id) VALUES(?1,?2)",
            params![task, bot],
        )?;
        super::answers::gone(&tx, &bot, &scope.thread, &task)?;
        halt(&a, &tx, &task)?;
        tx.commit()?;
    }
    crate::sync_hub::bump_chat_for_thread(&a, &bot, &scope.thread);
    a.sync.bump_bots();
    a.sync.bump_waiting();
    drain(&a, &bot);
    Ok(Json(json!({"task":task})))
}

pub fn freeze_queued_prompt(tx: &rusqlite::Transaction<'_>, task: &str) -> rusqlite::Result<()> {
    if tx.execute(
        "INSERT INTO task_execution_prompts(task_id,prompt)
         SELECT m.task_id,coalesce(json_extract(m.payload,'$.queued_prompt.takeover'),'')
                  || json_extract(m.payload,'$.queued_prompt.before') || t.prompt
                  || json_extract(m.payload,'$.queued_prompt.after')
         FROM bot_messages m JOIN tasks t ON t.id=m.task_id
         WHERE m.task_id=?1 AND json_type(m.payload,'$.queued_prompt')='object'",
        [task],
    )? > 0
    {
        tx.execute(
            "UPDATE bot_messages SET payload=json_remove(payload,'$.queued_prompt') WHERE task_id=?1",
            [task],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submitting_uses_only_a_live_bots_routing_fields() {
        let (a, _folder) = crate::tests::with_bot();
        let c = a.db();
        let id: String = c
            .query_row("SELECT id FROM bots LIMIT 1", [], |r| r.get(0))
            .unwrap();
        let details = bot(&a, &c, &id).unwrap();
        assert_eq!(
            message_target(&a, &c, &id).unwrap(),
            json!({"id": id, "project": details["project"], "provider": details["provider"],
                "computer": details["computer"]})
        );
        c.execute(
            "INSERT INTO bot_metadata(bot_id,deleted_at) VALUES(?1,'gone')
               ON CONFLICT(bot_id) DO UPDATE SET deleted_at=excluded.deleted_at",
            [&id],
        )
        .unwrap();
        for missing in [id.as_str(), "not-a-bot"] {
            assert_eq!(
                message_target(&a, &c, missing).unwrap_err().0,
                StatusCode::NOT_FOUND
            );
        }
    }

    #[tokio::test]
    async fn plan_mode_persists_echoes_in_chat_and_validates() {
        let c = Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        let dir = tempfile::tempdir().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex',?1)",
            [dir.path().to_str().unwrap()],
        )
        .unwrap();
        let a = crate::app(c);

        // 1. mode: "plan" stores "mode": "plan", echoes in chat_for, and turn_plan_mode is true.
        let plan_msg: BotMessage = serde_json::from_value(json!({
            "content": "分析重构方案",
            "request_id": "plan-1",
            "mode": "plan"
        }))
        .unwrap();
        let Json(plan_sent) = send(State(a.clone()), Path("b".into()), Json(plan_msg))
            .await
            .unwrap();
        let plan_task = plan_sent["task"]["id"].as_str().unwrap().to_owned();
        {
            let c = a.db();
            let raw: String = c
                .query_row(
                    "SELECT payload FROM bot_messages WHERE task_id=?1",
                    [&plan_task],
                    |r| r.get(0),
                )
                .unwrap();
            let stored: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(stored["mode"], "plan");
            assert!(turn_plan_mode(&c, &plan_task));
            assert!(!turn_plan_mode(&c, "missing-task"));
        }
        // Idempotent replay with mode: "plan" succeeds; mismatched mode conflicts.
        let plan_replay: BotMessage = serde_json::from_value(json!({
            "content": "分析重构方案",
            "request_id": "plan-1",
            "mode": "plan"
        }))
        .unwrap();
        let Json(replayed) = send(State(a.clone()), Path("b".into()), Json(plan_replay))
            .await
            .unwrap();
        assert_eq!(replayed["task"]["id"], plan_task);
        let plan_conflict: BotMessage = serde_json::from_value(json!({
            "content": "分析重构方案",
            "request_id": "plan-1",
            "mode": "execute"
        }))
        .unwrap();
        assert_eq!(
            send(State(a.clone()), Path("b".into()), Json(plan_conflict))
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );

        // 2. mode: "execute" omits "mode" and turn_plan_mode is false.
        let exec_msg: BotMessage = serde_json::from_value(json!({
            "content": "直接实现",
            "request_id": "exec-1",
            "mode": "execute"
        }))
        .unwrap();
        let Json(exec_sent) = send(State(a.clone()), Path("b".into()), Json(exec_msg))
            .await
            .unwrap();
        let exec_task = exec_sent["task"]["id"].as_str().unwrap().to_owned();

        // 3. mode: None omits "mode" and turn_plan_mode is false.
        let default_msg: BotMessage = serde_json::from_value(json!({
            "content": "默认执行",
            "request_id": "default-1"
        }))
        .unwrap();
        let Json(default_sent) = send(State(a.clone()), Path("b".into()), Json(default_msg))
            .await
            .unwrap();
        let default_task = default_sent["task"]["id"].as_str().unwrap().to_owned();

        {
            let c = a.db();
            for task_id in [&exec_task, &default_task] {
                let raw: String = c
                    .query_row(
                        "SELECT payload FROM bot_messages WHERE task_id=?1",
                        [task_id],
                        |r| r.get(0),
                    )
                    .unwrap();
                let stored: Value = serde_json::from_str(&raw).unwrap();
                assert!(
                    stored.get("mode").is_none(),
                    "expected mode omitted: {stored}"
                );
                assert!(!turn_plan_mode(&c, task_id));
            }
        }

        // Verify chat_for echoes "mode": "plan" only on plan-mode user_message entries.
        let Json(chat_page) = crate::bot_workbench::chat(
            State(a.clone()),
            Path("b".into()),
            Query(serde_json::from_value(json!({})).unwrap()),
        )
        .await
        .unwrap();
        let user_entries: Vec<&Value> = chat_page["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "user_message")
            .collect();
        let plan_entry = user_entries
            .iter()
            .find(|e| e["task_id"] == plan_task)
            .expect("plan user_message entry");
        assert_eq!(plan_entry["mode"], "plan");
        for task_id in [&exec_task, &default_task] {
            let entry = user_entries
                .iter()
                .find(|e| e["task_id"] == task_id.as_str())
                .expect("non-plan user_message entry");
            assert!(entry.get("mode").is_none(), "unexpected mode on {entry}");
        }

        // 4. Invalid mode is rejected with 400.
        for invalid in ["yolo", "", "PLAN"] {
            let bad_msg: BotMessage = serde_json::from_value(json!({
                "content": "测试",
                "request_id": format!("bad-{invalid}"),
                "mode": invalid
            }))
            .unwrap();
            let err = send(State(a.clone()), Path("b".into()), Json(bad_msg))
                .await
                .unwrap_err();
            assert_eq!(err.0, StatusCode::BAD_REQUEST);
            assert_eq!(err.1, "无效的执行模式");
        }

        assert!(PLAN_MODE_PROMPT.starts_with("<plan_mode>\n【方案模式（只读）】"));
        crate::wait_workers(&a).await;
    }
}
