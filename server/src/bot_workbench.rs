//! Persistent bot chat over task executions. Each bot has one queue and runs one task at a time.
use super::*;
use rusqlite::OptionalExtension;
use std::collections::BTreeSet;

pub(crate) mod answers;
pub mod bookmarks;
mod execution;
pub mod export;
pub(crate) mod intro;
pub mod mentions;
mod messages;
pub mod preview;
pub mod receipts;
pub mod threads;
pub(crate) mod titles;

#[cfg(unix)]
pub use execution::ephemeral_cli;
pub use execution::personal_chat;
pub use execution::plan_start;
pub use execution::plan_without_cli_session;
pub use execution::{clip, drain, handoff, last_reply, resume_waiting};
pub(crate) use execution::{
    ready_bot, recovery, retry_sources, unconfirmed, HANDOFF_HEADER, READY,
};
pub use messages::{
    cancel_queued, edit_queued, enqueue, enqueue_approval_result, enqueue_greeting, enqueue_in,
    freeze_queued_prompt, go_first, insert_from, insert_from_as, insert_from_room, receipt, remark,
    room_turn, send, send_route, steer_as, supplement_target,
};
pub use messages::{enqueue_mail_watch, turn_compact_mode, turn_plan_mode, PLAN_MODE_PROMPT};
pub(crate) use messages::{follow_up_at_checkpoint, hold_after_stop, noted};
pub use receipts::{acknowledge_all, ReadRequest};
pub use threads::{
    choice as thread_choice, close as close_thread, compact_thread, fork_thread,
    pick as pick_thread_model, thread_of,
};
pub use threads::{
    fallback_compact_summary, of as thread_sql, shown_sql, validate as validate_thread,
};

pub(crate) const WORK_COPYING: &str = "正在复制 Bot 文件夹，请稍后再试。";
pub(crate) const WORK_PURGING: &str = "正在删除 Bot 文件，请稍后再试。";

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS bot_messages(id TEXT PRIMARY KEY,bot_id TEXT NOT NULL REFERENCES bots(id),request_id TEXT NOT NULL,task_id TEXT NOT NULL UNIQUE REFERENCES tasks(id),payload TEXT NOT NULL,continuation TEXT NOT NULL,continuation_reason TEXT NOT NULL,origin TEXT NOT NULL DEFAULT 'user',created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),author TEXT,author_name TEXT,UNIQUE(bot_id,request_id));
CREATE INDEX IF NOT EXISTS idx_bot_messages_bot_origin_created ON bot_messages(bot_id, origin, created_at);
CREATE TABLE IF NOT EXISTS bot_chat_entries(id INTEGER PRIMARY KEY AUTOINCREMENT,bot_id TEXT NOT NULL REFERENCES bots(id),task_id TEXT NOT NULL REFERENCES tasks(id),source_key TEXT NOT NULL UNIQUE,kind TEXT NOT NULL,content TEXT,event_id INTEGER UNIQUE REFERENCES events(id),created_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS task_execution_prompts(task_id TEXT PRIMARY KEY REFERENCES tasks(id),prompt TEXT NOT NULL);
CREATE TRIGGER IF NOT EXISTS immutable_execution_prompt BEFORE UPDATE ON task_execution_prompts BEGIN SELECT RAISE(ABORT,'Execution prompt is immutable'); END;
CREATE INDEX IF NOT EXISTS bot_chat_cursor ON bot_chat_entries(bot_id,id);
CREATE INDEX IF NOT EXISTS bot_chat_task ON bot_chat_entries(task_id);
CREATE TABLE IF NOT EXISTS forgotten_turns(task_id TEXT PRIMARY KEY REFERENCES tasks(id),bot_id TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS forgotten_by_bot ON forgotten_turns(bot_id);
")?;
    threads::init(c)?;
    bookmarks::init(c)?;
    intro::init(c)?;
    answers::init(c)?;
    receipts::init(c)?;
    crate::search::init(c)?;
    titles::init(c)?;
    Ok(())
}
const TERMINAL_DELTA_STATUSES: &str = "('completed','failed','stopped','interrupted')";
const NON_COMPLETED_TERMINAL_STATUSES: &str = "('failed','stopped','interrupted')";

fn deltas_for_statuses(one: bool, statuses: &str) -> String {
    let runs = if one {
        format!("SELECT id FROM tasks WHERE id=?1 AND status IN {statuses}")
    } else {
        format!(
            "SELECT id FROM tasks WHERE status IN {statuses} AND updated_at>=strftime('%Y-%m-%dT%H:%M:%fZ','now','-7 days')"
        )
    };
    format!(
        "SELECT e.id FROM events e INDEXED BY events_task_cursor LEFT JOIN (
             SELECT task_id, max(id) AS last FROM events INDEXED BY events_task_cursor
             WHERE task_id IN ({runs}) AND kind='fallback' GROUP BY task_id
         ) f ON f.task_id=e.task_id
         WHERE e.task_id IN ({runs}) AND e.id>coalesce(f.last,0)
         AND e.kind='output' AND json_extract(e.data,'$.type')='stream_event'
         AND json_extract(e.data,'$.event.type') IS NOT 'message_start'"
    )
}

/// Which frames [`drop_deltas`] takes: from one run, or from the last week's. Always from the runs
/// to their events: left to SQLite, the sweep at start reads every output ever saved, twice.
fn deltas(one: bool) -> String {
    deltas_for_statuses(one, TERMINAL_DELTA_STATUSES)
}

/// Before pruning raw `stream_event` rows on a `stopped` / `failed` / `interrupted` task, preserve
/// any un-persisted partial streamed reply (text and/or thinking deltas without a final `assistant`
/// message yet) into a single synthetic `assistant` `output` event + `bot_chat_entries` row.
fn synthesize_partial_terminal_replies(
    tx: &Connection,
    task: Option<&str>,
) -> rusqlite::Result<()> {
    let candidate_deltas = deltas_for_statuses(task.is_some(), NON_COMPLETED_TERMINAL_STATUSES);
    let candidate_sql =
        format!("SELECT DISTINCT e.task_id FROM events e WHERE e.id IN ({candidate_deltas})");
    let task_ids: Vec<String> = tx
        .prepare_cached(&candidate_sql)?
        .query_map(rusqlite::params_from_iter(task), |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if task_ids.is_empty() {
        return Ok(());
    }
    let mut scan = tx.prepare_cached(
        "SELECT kind, data FROM events INDEXED BY events_task_cursor
         WHERE task_id=?1 AND kind IN ('fallback','output') ORDER BY id ASC",
    )?;
    for tid in task_ids {
        let mut msg_id: Option<String> = None;
        let mut thinking = String::new();
        let mut text = String::new();
        let mut finalized = false;
        let mut rows = scan.query([&tid])?;
        while let Some(row) = rows.next()? {
            if row.get_ref(0)?.as_str()? == "fallback" {
                msg_id = None;
                thinking.clear();
                text.clear();
                finalized = false;
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(row.get_ref(1)?.as_str()?) else {
                continue;
            };
            match v["type"].as_str() {
                Some("assistant") => {
                    thinking.clear();
                    text.clear();
                    finalized = true;
                }
                Some("result") if v["result"].as_str().is_some_and(|s| !s.trim().is_empty()) => {
                    thinking.clear();
                    text.clear();
                    finalized = true;
                }
                Some("item.completed")
                    if v["item"]["type"].as_str() == Some("agent_message")
                        && v["item"]["text"]
                            .as_str()
                            .is_some_and(|s| !s.trim().is_empty()) =>
                {
                    thinking.clear();
                    text.clear();
                    finalized = true;
                }
                Some("stream_event") => {
                    let ev = &v["event"];
                    match ev["type"].as_str() {
                        Some("message_start") => {
                            thinking.clear();
                            text.clear();
                            finalized = false;
                            msg_id = ev["message"]["id"]
                                .as_str()
                                .filter(|id| !id.is_empty())
                                .map(str::to_owned);
                        }
                        Some("content_block_start") => {
                            finalized = false;
                            let cb = &ev["content_block"];
                            match cb["type"].as_str() {
                                Some("text") => {
                                    if let Some(s) = cb["text"].as_str() {
                                        text.push_str(s);
                                    }
                                }
                                Some("thinking") => {
                                    if let Some(s) = cb["thinking"].as_str() {
                                        thinking.push_str(s);
                                    }
                                }
                                _ => {}
                            }
                        }
                        Some("content_block_delta") => {
                            finalized = false;
                            let delta = &ev["delta"];
                            match delta["type"].as_str() {
                                Some("text_delta") => {
                                    if let Some(s) = delta["text"].as_str() {
                                        text.push_str(s);
                                    }
                                }
                                Some("thinking_delta") => {
                                    if let Some(s) = delta["thinking"].as_str() {
                                        thinking.push_str(s);
                                    }
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        drop(rows);
        if !finalized && (!thinking.is_empty() || !text.is_empty()) {
            let mut content = Vec::new();
            if !thinking.is_empty() {
                content.push(json!({"type": "thinking", "thinking": thinking}));
            }
            if !text.is_empty() {
                content.push(json!({"type": "text", "text": text}));
            }
            let mut message = json!({
                "role": "assistant",
                "content": content,
            });
            if let Some(id) = msg_id {
                message["id"] = Value::String(id);
            }
            crate::event(
                tx,
                &tid,
                "output",
                json!({"type": "assistant", "partial": true, "message": message}),
            )?;
        }
    }
    Ok(())
}

/// A terminal run's reply is in its final messages (or synthesized above into a single partial
/// `assistant` message on stop/failure/interruption), so the deltas that streamed it are pruned.
/// Attempts before a `fallback` keep their frames, and each message keeps its `message_start` frame
/// so marks and bookmarks still point at the original entry.
pub fn drop_deltas(c: &Connection, task: Option<&str>) -> rusqlite::Result<usize> {
    let deltas = deltas(task.is_some());
    let params = || rusqlite::params_from_iter(task);
    let tx = c.unchecked_transaction()?;
    synthesize_partial_terminal_replies(&tx, task)?;
    tx.prepare_cached(&format!(
        "DELETE FROM bot_chat_entries WHERE event_id IN ({deltas})"
    ))?
    .execute(params())?;
    let removed = tx
        .prepare_cached(&format!("DELETE FROM events WHERE id IN ({deltas})"))?
        .execute(params())?;
    tx.commit()?;
    Ok(removed)
}
pub fn record(c: &Connection, task_id: &str, event_id: i64) -> rusqlite::Result<()> {
    let is_stream_delta: bool = c
        .prepare_cached(
            "SELECT COALESCE(kind='output' AND json_extract(data,'$.type') IS 'stream_event', 0) FROM events WHERE id=?1",
        )?
        .query_row([event_id], |r| r.get(0))
        .optional()?
        .unwrap_or(false);
    let entry_id = record_event(c, task_id, event_id, is_stream_delta)?;
    if is_stream_delta {
        if let Some(id) = entry_id {
            crate::search::advance_entry_watermark(c, id, id)?;
        }
    }
    Ok(())
}

/// Inserts the chat entry for `event_id`. When `is_stream_delta` is true (`kind == "output"` and
/// `data["type"] == "stream_event"`), FTS5 indexing is skipped completely because streaming deltas
/// are never searchable and are pruned by `drop_deltas`; callers in a batch should advance the
/// search watermark once at batch end via `search::advance_entry_watermark`.
pub fn record_event(
    c: &Connection,
    task_id: &str,
    event_id: i64,
    is_stream_delta: bool,
) -> rusqlite::Result<Option<i64>> {
    // Explicitly queued text first enters chat once its turn starts (or fails to start).
    let prompt_inserted = c.prepare_cached("INSERT OR IGNORE INTO bot_chat_entries(bot_id,task_id,source_key,kind,content,created_at)
        SELECT t.bot_id,t.id,'prompt:'||t.id,'user_message',t.prompt,t.created_at FROM tasks t
        WHERE t.id=?1 AND t.id NOT IN (SELECT task_id FROM room_runs) AND t.id NOT IN (SELECT task_id FROM forgotten_turns)
        AND (t.status<>'queued' OR NOT EXISTS (SELECT 1 FROM bot_messages m WHERE m.task_id=t.id AND json_extract(m.payload,'$.queue')=1))")?
        .execute([task_id])?;
    if prompt_inserted > 0 {
        crate::search::index_entry(c, c.last_insert_rowid())?;
    }
    append_event(c, event_id, is_stream_delta)
}

pub(super) fn append_event(
    c: &Connection,
    event_id: i64,
    is_stream_delta: bool,
) -> rusqlite::Result<Option<i64>> {
    let event_inserted = c.prepare_cached("INSERT OR IGNORE INTO bot_chat_entries(bot_id,task_id,source_key,kind,event_id,created_at)
        SELECT COALESCE(r.room_id,t.bot_id),e.task_id,'event:'||e.id,'task_event',e.id,e.created_at
        FROM events e JOIN tasks t ON t.id=e.task_id LEFT JOIN room_runs r ON r.task_id=t.id
        WHERE e.id=?1 AND e.task_id NOT IN (SELECT task_id FROM forgotten_turns)
        AND (r.room_id IS NULL OR (e.kind IN ('connector_action','connector_action_started','connector_action_finished')
            AND json_extract(e.data,'$.automatic') IS NOT 1)
            OR NOT EXISTS (SELECT 1 FROM bot_messages bm WHERE bm.task_id=e.task_id AND bm.origin='room_work'))
        AND (t.status<>'queued' OR NOT EXISTS (SELECT 1 FROM bot_messages m WHERE m.task_id=t.id AND json_extract(m.payload,'$.queue')=1))")?
        .execute([event_id])?;
    if event_inserted > 0 {
        let entry_id = c.last_insert_rowid();
        if !is_stream_delta {
            crate::search::index_entry(c, entry_id)?;
        }
        return Ok(Some(entry_id));
    }
    Ok(None)
}
pub fn bot(a: &crate::App, c: &Connection, id: &str) -> Result<Value, ApiError> {
    let main = a
        .hooks
        .policy()
        .shared(a)
        .then(|| a.hooks.policy().central_main_thread(a, id))
        .transpose()?;
    bot_with_main(a, c, id, main.as_deref())
}

pub fn bot_with_main(
    a: &crate::App,
    c: &Connection,
    id: &str,
    main: Option<&str>,
) -> Result<Value, ApiError> {
    if a.hooks.execution().purging(a, id) {
        return Err(ApiError(StatusCode::CONFLICT, WORK_PURGING.into()));
    }
    let value = c
        .prepare_cached(&format!("{} AND b.id=?1", bot_config::BOT_SELECT))?
        .query_row([id], |r| bot_config::bot_row(a, r))
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => {
                ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into())
            }
            other => other.into(),
        })?;
    Ok(bot_config::enrich_batched(a, c, value, main, None)?)
}

pub fn all(a: &crate::App, c: &Connection) -> rusqlite::Result<Vec<Value>> {
    let batch = bot_config::BatchData::load(a, c)?;
    all_inner(a, c, &batch).map(|rows| rows.into_iter().map(|(bot, _)| bot).collect())
}

fn all_inner(
    a: &crate::App,
    c: &Connection,
    batch: &bot_config::BatchData,
) -> rusqlite::Result<Vec<(Value, Option<String>)>> {
    let mut q = c.prepare_cached(&format!(
        "{} ORDER BY b.created_at,b.rowid",
        bot_config::BOT_SELECT
    ))?;
    let shared = a.hooks.policy().shared(a);
    let rows = q
        .query_map([], |r| bot_config::bot_row(a, r))?
        .map(|r| {
            let value = r?;
            let main = shared
                .then(|| {
                    a.hooks
                        .policy()
                        .central_main_thread(a, value["id"].as_str().unwrap())
                })
                .transpose()?;
            let bot = bot_config::enrich_batched(a, c, value, main.as_deref(), Some(batch))?;
            Ok((bot, main))
        })
        .collect();
    rows
}
#[derive(Deserialize)]
pub struct ListQuery {
    /// In the team Bots' workbench, whom the entry reads the list for: their own unread.
    reader: Option<String>,
    /// The team entry requests a scoped preview and supplies the reader's role.
    reader_admin: Option<bool>,
}
pub async fn listed(State(a): State<App>, Query(q): Query<ListQuery>) -> ApiResult {
    list_for(a, q.reader, q.reader_admin).await
}
pub async fn list(State(a): State<App>) -> ApiResult {
    list_for(a, None, None).await
}
async fn list_for(a: App, reader: Option<String>, reader_admin: Option<bool>) -> ApiResult {
    if let Err(error) = bot_config::welcome_main(&a).await {
        eprintln!("The main bot could not greet: {}", error.1);
    }
    tokio::task::spawn_blocking(move || list_for_sync(&a, reader, reader_admin))
        .await
        .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "数据库操作失败".into()))?
}

fn list_for_sync(a: &App, reader: Option<String>, reader_admin: Option<bool>) -> ApiResult {
    let guard = a.read_db();
    // One snapshot: a turn deleted between two of these reads would fail the whole list.
    let c = guard.unchecked_transaction()?;
    // Only the entry's own read names a reader; a person's request never reaches this list.
    let shared = a.hooks.policy().shared(a);
    let reader = reader.filter(|_| shared);
    let batch = bot_config::BatchData::load(a, &c)?;
    let rows = all_inner(a, &c, &batch)?;
    let mut previews = a.live_previews.snapshot(a, &c)?;
    let mut batched_previews = if !shared {
        previews.latest_messages_all(&c)?
    } else {
        HashMap::new()
    };
    // What its widgets' schedules have to tell the owner, for a desktop client's notifications.
    let mut reminders = HashMap::<String, Vec<Value>>::new();
    for reminder in a.reminders.fresh(crate::time_util::now()) {
        if let Some(id) = reminder["bot"].as_str() {
            reminders.entry(id.to_owned()).or_default().push(reminder);
        }
    }
    let mut pending = if let Some(reader) = &reader {
        let mains = rows
            .iter()
            .map(|(bot, main)| {
                (
                    bot["id"].as_str().unwrap(),
                    main.as_deref().unwrap_or_default(),
                )
            })
            .collect();
        approvals::team_pending_for(&c, a.hooks.policy(), reader, mains)?
    } else {
        HashMap::new()
    };
    let mut unread = Vec::new();
    let catalogue = rows
        .iter()
        .any(|(bot, _)| {
            a.hooks.policy().company_model_applies_with_chosen(
                a,
                bot,
                batch.chosen_computer(bot["id"].as_str().unwrap_or_default()),
            )
        })
        .then(|| providers::company_catalogue(a, &c))
        .transpose()?;
    let mut bots = Vec::with_capacity(rows.len());
    for (mut bot, main) in rows {
        task_context::enrich_from(a, &c, &mut bot, catalogue.as_ref(), Some(&batch))?;
        let id = bot["id"].as_str().unwrap_or_default().to_owned();
        let main = main.as_deref().unwrap_or_default();
        let own = reader
            .as_ref()
            .map(|reader| a.hooks.policy().central_private_tabs(&c, &id, reader))
            .transpose()?
            .unwrap_or_default();
        let own: Vec<&str> = own.iter().map(String::as_str).collect();
        if !shared {
            bot["last_message_preview"] = batched_previews.remove(&id).unwrap_or_default().into();
        } else if let (Some(reader), Some(admin)) = (&reader, reader_admin) {
            bot["last_message_preview"] = previews
                .latest_message(&c, &id, Some(&[main]), None)?
                .into();
            bot["reader_private_preview"] = previews
                .latest_message(&c, &id, Some(&own), admin.then_some(reader.as_str()))?
                .into();
        }
        if !shared || reader_admin == Some(true) {
            if let Some(preview) = previews.working.remove(&id) {
                bot["work_preview"] = preview.into();
            }
        }
        let active = batch.working_tabs(&id);
        if shared {
            let main_working = active.is_some_and(|tabs| tabs.contains(main));
            let private_working =
                active.is_some_and(|tabs| own.iter().any(|thread| tabs.contains(*thread)));
            bot["main_working"] = main_working.into();
            bot["private_working"] = private_working.into();
            bot["admin_working"] = active.is_some().into();
            bot["working"] = (main_working || private_working).into();
        } else {
            bot["working"] = active.is_some().into();
        }
        if let Some(reader) = &reader {
            let id = id.as_str();
            let [main_cursor, private, all] = a
                .hooks
                .policy()
                .central_unread_cursors(&c, id, reader, main, &own, None)?;
            unread.push([main_cursor, private, all]);
            bot["reader_unread"] = json!({
                "main":main_cursor, "private":private, "all":all, "notices":{},
                "marked":a.hooks.policy().central_read_flag(
                    &c,
                    id,
                    reader,
                    crate::hooks::CentralReadQuery::MarkedUnread,
                )?,
            });
            bot["reader_pending"] = json!(pending.remove(id).unwrap_or_default());
        }
        if shared && reader_admin == Some(false) {
            bot["thread_grants"] = json!([]);
        }
        if let Some(told) = reminders.remove(&id) {
            bot["reminders"] = Value::Array(told);
        }
        bots.push(bot);
    }
    let cursors: Vec<_> = unread
        .iter()
        .flatten()
        .copied()
        .filter(|id| *id > 0)
        .collect();
    let notices = receipts::notices_batch(&c, &cursors)?;
    for (bot, ids) in bots.iter_mut().zip(unread) {
        for id in ids.into_iter().filter(|id| *id > 0) {
            let notice = notices
                .get(&id)
                .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
            bot["reader_unread"]["notices"][id.to_string()] = notice.clone();
        }
    }
    let mut out = Value::Null;
    out["bots"] = Value::Array(bots);
    Ok(Json(out))
}
pub async fn detail(State(a): State<App>, Path(id): Path<String>, headers: HeaderMap) -> ApiResult {
    let c = a.read_db();
    let mut bot = bot(&a, &c, &id)?;
    task_context::enrich(&a, &c, &mut bot)?;
    if let Some((member, _)) = a
        .hooks
        .policy()
        .author(&a, &headers)
        .filter(|_| !a.hooks.policy().admin(&headers))
    {
        computer::retain_member_grants(&mut bot["computer_grants"], &member);
        bot["thread_grants"] = json!([]);
    }
    Ok(Json(json!({"bot":bot})))
}
#[derive(Default, Deserialize)]
pub struct ChatQuery {
    /// Last deletion applied by this tab, only for forward reads.
    forgotten_after: Option<String>,
    /// Older entries for a client which already has the live view.
    #[serde(default)]
    history_only: bool,
    #[serde(default)]
    after: i64,
    /// The newest page only: a long chat is not read from its first message.
    #[serde(default)]
    latest: bool,
    /// The page before this entry, for reading further back.
    before: Option<i64>,
    /// Which tab; none is the bot's first conversation.
    #[serde(default)]
    thread: String,
    /// Fast streaming poll: incremental entries/tasks and current message delivery state.
    #[serde(default)]
    pub delta_only: bool,
    /// The `details` of the last full reply. Older clients do not send it.
    details: Option<u64>,
}

const PAGE: i64 = 250;

#[cfg(test)]
pub async fn chat(
    State(a): State<App>,
    Path(id): Path<String>,
    Query(q): Query<ChatQuery>,
) -> ApiResult {
    chat_for(a, id, q, None, false, false).await
}

pub async fn chat_route(
    State(a): State<App>,
    Path(id): Path<String>,
    Query(q): Query<ChatQuery>,
    headers: HeaderMap,
    widget_read: Option<axum::Extension<crate::islands::own::SharedWidgetRead>>,
) -> ApiResult {
    let author = a.hooks.policy().author(&a, &headers);
    let reader = author.as_ref().map(|(user, _)| approvals::TeamReader {
        user,
        admin: a.hooks.policy().admin(&headers),
        head: a.hooks.policy().central_approver(&headers),
    });
    let private = a.hooks.policy().central_private_enabled(&headers);
    let shared_widget = widget_read.is_some() && a.hooks.policy().shared(&a);
    chat_for(a, id, q, reader, private, shared_widget).await
}

// Let an author's own sync acknowledge a desktop send before the POST returns.
// Never forward IDs belonging to external channels or other members.
fn attach_send_id(row: &mut Value, request: &str) {
    if request.starts_with("desktop-") {
        row["request_id"] = request.into();
    }
}

fn chat_entries(
    mut rows: rusqlite::Rows<'_>,
    viewer: Option<&str>,
) -> rusqlite::Result<(Vec<Value>, bool)> {
    // Adjacent events share the parent message. Keep only that one payload, even
    // on pages that interleave several runs or contain a large attachment brief.
    let mut previous_task = None;
    let mut payload = Value::Null;
    let mut entries = Vec::new();
    while entries.len() < PAGE as usize {
        let Some(r) = rows.next()? else { break };
        let task = r.get_ref(1)?.as_str()?;
        if previous_task.as_deref() != Some(task) {
            previous_task = Some(task.to_owned());
            payload = r
                .get_ref(13)?
                .as_str_or_null()?
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            // Old peers deserialize reply strictly. Keep the full snapshot beside
            // that field for new clients, without changing the stored request.
            if let Some(plain) = widget_card::WidgetSource::selection(&payload["reply"]) {
                let full = payload["reply"].take();
                payload["widget_reply"] = full;
                payload["reply"] = plain;
            }
        }
        let cursor: i64 = r.get(0)?;
        let kind = r.get_ref(2)?.as_str()?;
        let mut entry = json!({
            "id": cursor, "cursor": cursor, "task_id": task, "kind": kind,
            "content": r.get_ref(3)?.as_str_or_null()?, "created_at": r.get_ref(4)?.as_str()?,
            "message_id": r.get_ref(9)?.as_str_or_null()?,
            "continuation": r.get_ref(10)?.as_str_or_null()?,
            "continuation_reason": r.get_ref(11)?.as_str_or_null()?,
            "origin": r.get_ref(12)?.as_str()?, "reply": payload.get("reply"),
            "from": payload.get("from"), "mentions": payload.get("mentions"), "event": null
        });
        if let Some(event_id) = r.get::<_, Option<i64>>(5)? {
            let event_kind = r.get_ref(6)?.as_str_or_null()?;
            let data = r
                .get_ref(7)?
                .as_str_or_null()?
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            let mut event = json!({"id": event_id, "task_id": task, "kind": event_kind,
                                   "created_at": r.get_ref(8)?.as_str_or_null()?});
            event["data"] = if event_kind == Some("output") {
                slim_output(data)
            } else {
                data
            };
            entry["event"] = event;
        }
        if kind == "user_message" {
            if let Some(full) = payload.get("widget_reply") {
                entry["widget_reply"] = full.clone();
            }
            if entry["continuation_reason"] == "follow_up" {
                entry["follow_up_to"] = payload["follow_up"].clone();
            }
            if let Some(display) = payload.get("display_content") {
                entry["display_content"] = display.clone();
            }
            if payload["mode"] == "plan" {
                entry["mode"] = json!("plan");
            }
            if payload.get("retry_mentions").is_some() {
                entry["widgets_removed"] = true.into();
            }
            let author = r.get_ref(14)?.as_str_or_null()?;
            if author == viewer {
                attach_send_id(&mut entry, r.get_ref(16)?.as_str()?);
            }
            if let Some(user) = author {
                entry["author"] = json!({"user": user, "name": r.get_ref(15)?.as_str_or_null()?});
            }
        }
        entries.push(entry);
    }
    let more = rows.next()?.is_some();
    Ok((entries, more))
}

/// How to join a tab's entries and its tasks, as `ce`/`t` and `tt`.
/// A short tab can run out of entries before LIMIT and scan the entire Bot.
/// Bound both the number of entries and the number of tasks (including empty
/// ones) before using the task index for the page and its latest status.
/// A live poll on the newest task can skip counting and sorting the tab.
fn tab_joins(
    c: &Connection,
    bot: &str,
    thread: &str,
    live: bool,
) -> rusqlite::Result<(&'static str, &'static str)> {
    if thread.is_empty() {
        return Ok((
            "bot_chat_entries ce LEFT JOIN thread_tasks tt ON tt.task_id=ce.task_id",
            "tasks t LEFT JOIN thread_tasks tt ON tt.task_id=t.id",
        ));
    }
    let live_tail = live
        && c.prepare_cached(
            "SELECT 1 FROM thread_tasks WHERE thread_id=?1 AND task_id=(
                 SELECT id FROM tasks WHERE bot_id=?2 ORDER BY created_at DESC,rowid DESC LIMIT 1
             )",
        )?
        .exists(params![thread, bot])?;
    Ok(if live_tail
        || c.prepare_cached(
            "SELECT 1 FROM thread_tasks tt LEFT JOIN bot_chat_entries ce INDEXED BY bot_chat_task
             ON ce.task_id=tt.task_id WHERE tt.thread_id=?1 LIMIT 1 OFFSET ?2",
        )?
        .exists(params![thread, PAGE])?
    {
        (
            "bot_chat_entries ce CROSS JOIN thread_tasks tt ON tt.task_id=ce.task_id AND tt.thread_id=?4",
            "tasks t CROSS JOIN thread_tasks tt ON tt.task_id=t.id AND tt.thread_id=?2",
        )
    } else {
        (
            "thread_tasks tt CROSS JOIN bot_chat_entries ce INDEXED BY bot_chat_task
             ON ce.task_id=tt.task_id AND tt.thread_id=?4",
            "thread_tasks tt CROSS JOIN tasks t ON t.id=tt.task_id AND tt.thread_id=?2",
        )
    })
}

/// One page of a tab's entries between two cursors, and whether there are more.
fn page(
    c: &Connection,
    source: &str,
    bot: &str,
    thread: &str,
    (after, before, order): (i64, i64, &str),
    viewer: Option<&str>,
) -> rusqlite::Result<(Vec<Value>, bool)> {
    // Most forward polls are already at the end. Skip the joined page, but
    // still refresh permissions, pending cards, and tasks without new events.
    if after > 0
        && !c
            .prepare_cached("SELECT 1 FROM bot_chat_entries WHERE bot_id=?1 AND id>?2")?
            .exists(params![bot, after])?
    {
        return Ok((Vec::new(), false));
    }
    // What `remark` says has no message above it; the empty one would be drawn as a bubble.
    // A `hidden` message is only for the bot, like where an answered key was saved.
    // Older versions stored Claude's thinking token counters as chat entries. Skip them here so
    // they do not take up the page or obscure the actual messages when opening an existing chat.
    let mut query = c.prepare_cached(&format!(
        "SELECT ce.id,ce.task_id,ce.kind,ce.content,ce.created_at,e.id,e.kind,e.data,e.created_at,bm.id,bm.continuation,bm.continuation_reason,bm.origin,bm.payload,bm.author,bm.author_name,bm.request_id
         FROM {source}
         LEFT JOIN events e ON e.id=ce.event_id JOIN bot_messages bm ON bm.task_id=ce.task_id
         WHERE ce.bot_id=?1 AND ce.id>?2 AND ce.id<?3 AND {}=?4
         AND (ce.kind<>'user_message' OR ((bm.origin<>'notice' OR ce.content<>'') AND json_extract(bm.payload,'$.hidden') IS NULL))
         AND (e.kind IS NOT 'output' OR json_extract(e.data,'$.type') IS NOT 'system' OR json_extract(e.data,'$.subtype') IS NOT 'thinking_tokens')
         ORDER BY ce.id {order} LIMIT ?5",
        threads::entry_tab("tt.thread_id", "ce.bot_id")
    ))?;
    let rows = query.query(params![bot, after, before, thread, PAGE + 1])?;
    chat_entries(rows, viewer)
}

fn latest_task(
    c: &Connection,
    tasks_join: &str,
    bot: &str,
    thread: &str,
) -> rusqlite::Result<Option<String>> {
    c.prepare_cached(&format!(
        "SELECT t.id FROM {tasks_join} WHERE t.bot_id=?1 AND t.status<>'usage' AND COALESCE(tt.thread_id,'')=?2
         AND NOT EXISTS (SELECT 1 FROM bot_messages m WHERE m.task_id=t.id
                 AND t.status='queued' AND json_extract(m.payload,'$.queue')=1)
         AND NOT EXISTS (SELECT 1 FROM forgotten_turns f WHERE f.task_id=t.id)
         ORDER BY t.created_at DESC,t.rowid DESC LIMIT 1",
    ))?
    .query_row(params![bot, thread], |r| r.get(0))
    .optional()
}

fn attach_files(c: &Connection, entries: &mut [Value]) -> rusqlite::Result<()> {
    let sent = |e: &Value| e["kind"] == "user_message" && e["event"].is_null();
    let tasks: Vec<&str> = entries
        .iter()
        .filter(|e| sent(e))
        .filter_map(|e| e["task_id"].as_str())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let files = attachments::for_tasks(c, &tasks)?;
    for entry in entries.iter_mut().filter(|e| sent(e)) {
        let task = entry["task_id"].as_str().unwrap();
        entry["attachments"] = json!(files.get(task).map(Vec::as_slice).unwrap_or(&[]));
    }
    Ok(())
}

/// Which tab each task runs in, so another tab doesn't show it as going, and its room.
fn place_tasks(
    c: &Connection,
    tasks: &mut [Value],
    ids: &[&str],
    room: Option<&str>,
) -> rusqlite::Result<()> {
    let tabs = threads::threads_of_batch(c, ids)?;
    for task in tasks {
        if let Some(room) = room {
            task["room"] = json!(room);
        }
        let id = task["id"].as_str().unwrap_or_default();
        task["thread"] = json!(tabs.get(id).map(String::as_str).unwrap_or(""));
    }
    Ok(())
}

async fn chat_for(
    a: App,
    id: String,
    q: ChatQuery,
    reader: Option<approvals::TeamReader<'_>>,
    private: bool,
    shared_widget: bool,
) -> ApiResult {
    if shared_widget && q.thread.starts_with("u-") {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "团队挂件只能读取所属 Bot 的数据".into(),
        ));
    }
    let history = q.history_only && q.before.is_some();
    let viewer = reader.map(|reader| reader.user);
    // Before the data, so a change in between is read once more instead of missed.
    let details = a.sync.chat_details(
        &id,
        a.hooks
            .policy()
            .central_private_thread_owner(&id, &q.thread)
            .or(viewer),
    );
    // Read entries and outstanding deliveries from the same snapshot, even if a
    // checkpoint consumes the queue between the two queries.
    let connection = a.read_db();
    let c = connection.unchecked_transaction()?;
    let main = a.hooks.policy().central_main_thread(&a, &id)?;
    let approval_event = |event: &Value| {
        matches!(
            event["kind"].as_str(),
            Some("connector_action" | "connector_action_started" | "connector_action_finished")
        ) && event["data"]["automatic"] != true
    };
    // A room shows its members' work itself, and a member may not open what two Bots said.
    let between_bots = |room: bool| !room && reader.is_none_or(|reader| reader.admin);
    let owned_tab = || {
        if q.thread.is_empty() {
            Ok(Some(true))
        } else {
            threads::owned_open(&c, &id, &q.thread)
        }
    };
    let delta_candidate = q.delta_only
        && q.after > 0
        && !q.latest
        && q.before.is_none()
        && !history
        && q.details.is_none_or(|seen| seen == details);
    if delta_candidate {
        let team_thread_allowed = match reader {
            Some(r) if a.hooks.policy().shared(&a) && !r.admin => {
                q.thread == main
                    || (private
                        && a.hooks
                            .policy()
                            .central_owns_private_thread(r.user, &id, &q.thread))
            }
            _ => true,
        };
        if team_thread_allowed {
            if a.hooks.execution().purging(&a, &id) {
                return Err(ApiError(StatusCode::CONFLICT, WORK_PURGING.into()));
            }
            let bot_provider: String = c
                .prepare_cached(
                    "SELECT b.provider FROM bots b LEFT JOIN bot_metadata m ON m.bot_id=b.id
                     WHERE m.deleted_at IS NULL AND b.id=?1",
                )?
                .query_row([&id], |r| r.get(0))
                .map_err(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => {
                        ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into())
                    }
                    other => other.into(),
                })?;
            if owned_tab()? == Some(true) {
                let (source, tasks_join) = tab_joins(&c, &id, &q.thread, true)?;
                let (mut entries, more) = page(
                    &c,
                    source,
                    &id,
                    &q.thread,
                    (q.after, i64::MAX, "ASC"),
                    viewer,
                )?;
                let has_approval_entry = entries.iter().any(|e| approval_event(&e["event"]));
                if !has_approval_entry {
                    let latest_task = latest_task(&c, tasks_join, &id, &q.thread)?;
                    let room = bot_provider == rooms::PROVIDER;
                    let active = if room {
                        rooms::active(&c, &id)?
                    } else {
                        c.prepare_cached(
                            "SELECT t.id FROM tasks t INDEXED BY tasks_bot_status
                             LEFT JOIN thread_tasks tt ON tt.task_id=t.id
                             WHERE t.bot_id=?1 AND t.status IN ('queued','running')
                               AND COALESCE(tt.thread_id,'')=?2
                               AND NOT EXISTS (SELECT 1 FROM bot_messages m WHERE m.task_id=t.id
                                   AND t.status='queued' AND json_extract(m.payload,'$.queue')=1)
                               AND NOT EXISTS (SELECT 1 FROM forgotten_turns f WHERE f.task_id=t.id)",
                        )?
                        .query_map(params![id, q.thread], |r| r.get::<_, String>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?
                    };
                    let mut ids = entries
                        .iter()
                        .filter_map(|v| v["task_id"].as_str().map(str::to_owned))
                        .chain(active)
                        .collect::<BTreeSet<_>>();
                    if let Some(latest) = latest_task {
                        ids.insert(latest);
                    }
                    let id_list: Vec<&str> = ids.iter().map(String::as_str).collect();
                    let mut tasks = tasks_batch(&c, &id_list)?;
                    if !tasks.is_empty() && tasks.iter().all(|t| t["status"] == "running") {
                        attach_files(&c, &mut entries)?;
                        place_tasks(&c, &mut tasks, &id_list, room.then_some(id.as_str()))?;
                        if between_bots(room) {
                            crate::fleet::mark_exchanges(&c, &mut tasks)?;
                        }
                        let next_cursor = entries
                            .last()
                            .and_then(|v| v["cursor"].as_i64())
                            .unwrap_or(q.after);
                        let forgotten_list = forgotten(&c, &id, q.forgotten_after.as_deref())?;
                        // All returned tasks on this fast-path are still `"running"`, and memory
                        // receipts are only persisted during turn settlement (`settle_turn`).
                        let mut out = json!({
                            "delta_only": true,
                            "entries": entries,
                            "tasks": tasks,
                            "forgotten": forgotten_list,
                            "memory_receipts": Value::Object(serde_json::Map::new()),
                            "older": false,
                            "next_cursor": next_cursor,
                            "has_more": more,
                        });
                        attach_queue(&mut out, &c, &id, &q.thread, viewer, room)?;
                        return Ok(Json(out));
                    }
                }
            }
        }
    }
    let mut bot = bot_with_main(
        &a,
        &c,
        &id,
        a.hooks.policy().shared(&a).then_some(main.as_str()),
    )?;
    let mut out = json!({});
    if !history {
        out["details"] = details.into();
        let company_model = a
            .hooks
            .enrichment()
            .bot_model_view(&a, &c, &bot, Some(&q.thread))?;
        task_context::enrich(&a, &c, &mut bot)?;
        if let Some(reader) = reader.filter(|reader| !reader.admin) {
            computer::retain_member_grants(&mut bot["computer_grants"], reader.user);
            bot["thread_grants"] = json!([]);
        } else if shared_widget {
            bot["computer_grants"] = json!([]);
            bot["thread_grants"] = json!([]);
        }
        let (tabs, pending) =
            threads::list_with_main_pending(&a, &c, &id, &main, reader, private, shared_widget)?;
        let anchor = q
            .forgotten_after
            .as_deref()
            .filter(|_| q.after > 0 && !q.latest && q.before.is_none());
        out["threads"] = Value::Array(tabs);
        out["main_pending_approvals"] = pending.into();
        out["company_model"] = json!(company_model);
        out["forgotten"] = Value::Array(forgotten(&c, &id, anchor)?);
        if !a.hooks.policy().in_team(&a) {
            if let Some(st) = a.virtual_browser.status_for(&id) {
                out["virtual_browser"] =
                    crate::virtual_browser::bridge::status_json(&id, Some(&st));
            }
        }
    }
    let read_point = |cursor| -> rusqlite::Result<Value> {
        let needed = if a.hooks.policy().shared(&a) {
            match viewer {
                Some(reader) => a.hooks.policy().central_read_flag(
                    &c,
                    &id,
                    reader,
                    crate::hooks::CentralReadQuery::NeedsRead {
                        main: &main,
                        tab: &q.thread,
                        cursor,
                    },
                )?,
                None => false,
            }
        } else {
            bot["unread"] == true && receipts::needs_read(&c, &id, &q.thread, cursor)?
        };
        Ok(json!({"tab":q.thread,"cursor":cursor,"needed":needed}))
    };
    let tab = owned_tab()?;
    if tab != Some(true) {
        // An unopened private tab still belongs to the team member. Its empty page can acknowledge a manual mark.
        let private_draft = viewer.is_some_and(|reader| {
            a.hooks
                .policy()
                .central_owns_private_thread(reader, &id, &q.thread)
        }) && tab.is_none();
        let point = if private_draft || q.thread == main {
            read_point(0)?
        } else {
            json!({"tab":q.thread,"cursor":0,"needed":false})
        };
        if !history {
            out["bot"] = bot;
        }
        out["team_read"] = point;
        for field in ["entries", "tasks", "actions", "reactions"] {
            out[field] = json!([]);
        }
        out["memory_receipts"] = json!({});
        out["next_cursor"] = q.after.into();
        out["has_more"] = false.into();
        out["older"] = false.into();
        return Ok(Json(out));
    }
    let back = q.latest || q.before.is_some();
    let (after, before, order) = if back {
        (0, q.before.unwrap_or(i64::MAX), "DESC")
    } else {
        (q.after, i64::MAX, "ASC")
    };
    let (source, tasks_join) = tab_joins(&c, &id, &q.thread, after > 0)?;
    let (mut entries, more) = page(&c, source, &id, &q.thread, (after, before, order), viewer)?;
    if back {
        entries.reverse();
    }
    attach_files(&c, &mut entries)?;
    let next_cursor = entries
        .last()
        .and_then(|v| v["cursor"].as_i64())
        .unwrap_or(q.after);
    let latest_task = if history {
        None
    } else {
        latest_task(&c, tasks_join, &id, &q.thread)?
    };
    let room = bot["provider"] == rooms::PROVIDER;
    let active = if room && !history {
        rooms::active(&c, &id)?
    } else {
        Vec::new()
    };
    let mut ids = entries
        .iter()
        .filter_map(|v| v["task_id"].as_str())
        .chain(active.iter().map(String::as_str))
        .collect::<BTreeSet<_>>();
    // Cleanup and capability changes need not append an event. Refresh the latest
    // selected-bot task even when this cursor page contains no new entries.
    if let Some(ref latest) = latest_task {
        ids.insert(latest.as_str());
    }
    let id_list: Vec<&str> = ids.into_iter().collect();
    let mut tasks = tasks_batch(&c, &id_list)?;
    place_tasks(&c, &mut tasks, &id_list, room.then_some(id.as_str()))?;
    if between_bots(room) {
        crate::fleet::mark_exchanges(&c, &mut tasks)?;
    }
    let memory_receipts = crate::memory::turn_receipts(&c, &id_list)?;
    attach_memory_receipts(&c, &mut entries, &memory_receipts)?;
    // A card waiting in another tab is answered there.
    let mut actions =
        if !history || (reader.is_some() && entries.iter().any(|e| approval_event(&e["event"]))) {
            approvals::in_thread(&a, &c, &id, &q.thread)?
        } else {
            Vec::new()
        };
    if let Some(reader) = reader {
        let archived = a.hooks.policy().central_archived_main(&q.thread, &main);
        actions = actions
            .iter()
            .filter(|action| !archived || action["status"] != "pending")
            .filter_map(|action| reader.card(action, true))
            .collect();
        for entry in &mut entries {
            let event = &mut entry["event"];
            if !approval_event(event) {
                continue;
            }
            match actions
                .iter()
                .find(|a| a["id"] == event["data"]["action_id"])
            {
                Some(action) if action.get("approval_notice").is_some() => {
                    let waiting = event["data"]["waits_for_approval"] == true;
                    event["data"] = json!({"action_id":action["id"],"status":action["status"]});
                    if waiting {
                        event["data"]["waits_for_approval"] = json!(true);
                    }
                }
                Some(_) => {}
                None => *event = Value::Null,
            }
        }
    }
    out["entries"] = Value::Array(entries);
    out["tasks"] = Value::Array(tasks);
    out["memory_receipts"] = Value::Object(memory_receipts.into_iter().collect());
    out["older"] = (back && more).into();
    if history {
        out["team_read"] = json!({"tab": q.thread});
        return Ok(Json(out));
    }
    out["team_read"] = read_point(next_cursor)?;
    out["bot"] = bot;
    out["answers"] = json!(answers::offered(&c, &id, &q.thread)?);
    out["actions"] = Value::Array(actions);
    out["reactions"] = reactions::for_bot(
        &c,
        &id,
        a.hooks.policy().shared(&a).then_some(q.thread.as_str()),
    )?;
    out["next_cursor"] = next_cursor.into();
    out["has_more"] = (!back && more).into();
    attach_queue(&mut out, &c, &id, &q.thread, viewer, room)?;
    out["background"] = Value::Array(fleet::background::going(&c, &id, &q.thread, viewer)?);
    Ok(Json(out))
}

/// Queue changes do not advance the chat cursor until a message is claimed.
fn attach_queue(
    out: &mut Value,
    c: &Connection,
    bot: &str,
    thread: &str,
    viewer: Option<&str>,
    room: bool,
) -> rusqlite::Result<()> {
    out["queued"] = Value::Array(messages::queued_in(c, bot, thread, viewer)?);
    let target = if room {
        rooms::supplement_target(c, bot, viewer)?
    } else {
        messages::supplement_target(c, bot, thread, viewer)?
    };
    // The running engine, not the selected vendor or a locally installed CLI,
    // knows whether it can checkpoint. Read the latest init/thread.started after
    // any fallback event so failover updates step_follow_up immediately.
    let step_follow_up = match target.as_deref().filter(|_| !room) {
        Some(task) => c.prepare_cached(
            "SELECT json_extract(data,'$.step_follow_up') IS 1
             FROM events
             WHERE task_id=?1
               AND kind='output'
               AND id > COALESCE((SELECT MAX(id) FROM events WHERE task_id=?1 AND kind='fallback'), 0)
               AND (json_extract(data,'$.subtype') IS 'init' OR json_extract(data,'$.type') IS 'thread.started')
             ORDER BY id DESC LIMIT 1"
        )?.query_row([task], |row|row.get::<_,bool>(0)).optional()?.unwrap_or(false),
        None => false,
    };
    out["follow_up"] = step_follow_up.into();
    out["supplement_task"] = json!(target);
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BotMessage {
    content: String,
    request_id: String,
    /// A short label for the timeline. Content still carries the full message for execution.
    #[serde(default)]
    display_content: Option<String>,
    #[serde(default)]
    attachment_ids: Vec<String>,
    #[serde(default)]
    reply: Option<Reply>,
    /// The tab it was sent in.
    #[serde(default)]
    thread: String,
    #[serde(default)]
    mentions: Option<mentions::Mentions>,
    #[serde(default)]
    retry_of: Option<String>,
    /// Regenerate: the tab's newest turn, which this message answers again (`answers`).
    #[serde(default)]
    answer_of: Option<String>,
    #[serde(default)]
    queue: bool,
    #[serde(default)]
    supplement: Option<String>,
    /// A non-interrupting follow-up is scoped to the turn visible at send time.
    #[serde(default)]
    expected_task: Option<String>,
    /// The one open question these words were typed for, away from the chat (a notification).
    /// They answer that question or are refused, never whatever is open by the time they arrive.
    #[serde(default)]
    expected_question: Option<String>,
    /// Per-turn execution mode: `"execute"` (default) or `"plan"` (read-only planning).
    #[serde(default)]
    pub mode: Option<String>,
}
/// The message this one answers, as the owner read it.
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sources: Vec<widget_card::WidgetSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    card: Option<WidgetCard>,
    entry: i64,
    from: String,
    text: String,
    /// Which bot, in a room.
    #[serde(default)]
    name: Option<String>,
}

#[path = "../../shared/widget_card.rs"]
mod widget_card;
use widget_card::WidgetCard;

/// Takes a turn out of the chat and its search: the message and what the run said back. Output
/// still on its way stays out too. The bot forgets it: later handoffs leave it out, a session
/// holding it is not resumed (`execution::plan`), and what it put in shared memory goes.
pub async fn forget(
    State(a): State<App>,
    Path((bot, task)): Path<(String, String)>,
    Query(forget): Query<Forget>,
    headers: axum::http::HeaderMap,
) -> ApiResult {
    let (thread, cancelled) = {
        let c = a.db.lock().unwrap();
        changeable(&a, &c, &headers, &bot, &task)?;
        let thread = threads::thread_of(&c, &task)?;
        let tx = c.unchecked_transaction()?;
        let cancelled = delete_turn(&tx, &bot, &task)?;
        if forget.all {
            answers::delete(&tx, &task)?;
        } else {
            answers::gone(&tx, &bot, &thread, &task)?;
        }
        tx.commit()?;
        (thread, cancelled)
    };
    crate::sync_hub::bump_chat_for_thread(&a, &bot, &thread);
    a.sync.bump_bots();
    if cancelled {
        a.sync.bump_waiting();
    }
    Ok(Json(json!({ "task_id": task })))
}
#[derive(Default, Deserialize)]
pub struct Forget {
    /// Edit: the message goes with every answer to it. Without this, deleting a turn that did not
    /// finish brings back the answer it was to replace (`answers::gone`).
    #[serde(default)]
    all: bool,
}
fn delete_turn(c: &Connection, bot: &str, task: &str) -> rusqlite::Result<bool> {
    let sources = execution::retry_sources(c, task)?;
    let mut cancelled = crate::approvals::cancel_leaving(c, &[task.to_owned()], true)?;
    cancelled |= unretry(c, &sources)?;
    leave_chat(c, bot, task)?;
    crate::memory::unshare(c, task)?;
    Ok(cancelled)
}
/// Whether this person may take `task` out of the chat now: it is shown, theirs to change and over.
fn changeable(
    a: &App,
    c: &Connection,
    headers: &axum::http::HeaderMap,
    bot: &str,
    task: &str,
) -> Result<(), ApiError> {
    let shown: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_chat_entries WHERE task_id=?1 AND bot_id=?2)",
        params![task, bot],
        |r| r.get(0),
    )?;
    if !shown {
        return Err(unknown("找不到这条消息"));
    }
    let policy = a.hooks.policy();
    if policy.shared(a) {
        policy.central_same_bot(c, headers, task)?;
        let thread = policy.central_task_thread(c, task)?;
        if !policy.central_can_see_thread(a, headers, &thread) {
            return Err(unknown("找不到这条消息"));
        }
        let main = bookmarks::effective_main(a, bot, headers)?;
        if policy.central_archived_main(&thread, &main) {
            return Err(conflict("这段主对话已经归档"));
        }
        let user = policy.author(a, headers).map(|(user, _)| user);
        policy.central_watch_only(a, (user.as_deref(), policy.admin(headers)), bot, &thread)?;
    }
    let busy: bool = c.query_row(
        "SELECT t.status IN ('queued','running')
             OR EXISTS(SELECT 1 FROM connector_actions a WHERE a.task_id=t.id AND a.status='approved')
         FROM tasks t WHERE t.id=?1",
        [task],
        |r| r.get(0),
    )?;
    if busy || fleet::active_descendants(c, task)? > 0 {
        return Err(conflict("请等这条回复结束后再删除"));
    }
    Ok(())
}
/// Turns sent again (`messages::retried`) are deleted once the turn sent in their place is, is
/// withdrawn while it waits, or their tab is closed. They left the chat before, so their row in
/// `forgotten_turns` stays where readers have it (`forgotten`); `$.forgotten_at` dates the
/// deletion now, with the deletion that comes with it, for the summaries made from them before
/// (`execution::derived_gone`). What still waits on them goes too: returns whether anything did.
fn unretry(c: &Connection, tasks: &[String]) -> rusqlite::Result<bool> {
    let cancelled = crate::approvals::cancel_leaving(c, tasks, true)?;
    c.execute(
        "UPDATE bot_messages SET payload=json_set(json_remove(payload,'$.retried'),'$.forgotten_at',
             (SELECT COALESCE(MAX(rowid),0)+1 FROM forgotten_turns))
         WHERE task_id IN (SELECT value FROM json_each(?1))
           AND json_extract(payload,'$.retried') IS NOT NULL",
        [json!(tasks).to_string()],
    )?;
    Ok(cancelled)
}
/// Out of the chat and its search, for a turn deleted or sent again (`messages::retried`).
fn leave_chat(c: &Connection, bot: &str, task: &str) -> rusqlite::Result<()> {
    set_aside(c, bot, task)?;
    c.execute("DELETE FROM turn_memory_receipts WHERE task_id=?1", [task])?;
    c.execute("DELETE FROM turn_memory_baselines WHERE task_id=?1", [task])?;
    Ok(())
}
/// [`leave_chat`] for a turn that can come back (`answers::show`).
/// Known limit: its reactions and saved-message marks go and do not come back with it.
fn set_aside(c: &Connection, bot: &str, task: &str) -> rusqlite::Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO forgotten_turns(task_id,bot_id) VALUES(?1,?2)",
        params![task, bot],
    )?;
    c.execute(
        "DELETE FROM message_reactions WHERE entry_id IN (SELECT id FROM bot_chat_entries WHERE task_id=?1)",
        [task],
    )?;
    c.execute(
        "DELETE FROM message_bookmarks WHERE entry_id IN (SELECT id FROM bot_chat_entries WHERE task_id=?1)",
        [task],
    )?;
    crate::search::delete_task(c, task)?;
    c.execute("DELETE FROM bot_chat_entries WHERE task_id=?1", [task])?;
    Ok(())
}

fn attach_memory_receipts(
    c: &Connection,
    entries: &mut [Value],
    receipts: &HashMap<String, Value>,
) -> rusqlite::Result<()> {
    if receipts.is_empty() || entries.is_empty() {
        return Ok(());
    }
    let receipt_task_ids: Vec<&str> = entries
        .iter()
        .filter_map(|e| e["task_id"].as_str())
        .filter(|tid| receipts.contains_key(*tid))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if receipt_task_ids.is_empty() {
        return Ok(());
    }
    let mut max_stmt = c.prepare_cached(
        "SELECT task_id, MAX(id) FROM bot_chat_entries
         WHERE kind='task_event' AND task_id IN (SELECT value FROM json_each(?1))
         GROUP BY task_id",
    )?;
    let mut latest_cursors: std::collections::HashMap<String, i64> =
        std::collections::HashMap::new();
    for row in max_stmt.query_map([json!(receipt_task_ids).to_string()], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    })? {
        let (task_id, max_id) = row?;
        latest_cursors.insert(task_id, max_id);
    }

    let mut page_max_cursor: std::collections::HashMap<String, i64> =
        std::collections::HashMap::new();
    let mut target: std::collections::HashMap<String, (u8, usize)> =
        std::collections::HashMap::new();
    for (idx, entry) in entries.iter().enumerate() {
        let Some(task_id) = entry["task_id"].as_str() else {
            continue;
        };
        if !receipts.contains_key(task_id) || entry["kind"] != "task_event" {
            continue;
        }
        if let Some(cursor) = entry["cursor"].as_i64() {
            page_max_cursor
                .entry(task_id.to_owned())
                .and_modify(|max| *max = (*max).max(cursor))
                .or_insert(cursor);
        }
        let rank = assistant_receipt_rank(entry);
        target
            .entry(task_id.to_owned())
            .and_modify(|(best_rank, best_idx)| {
                if rank >= *best_rank {
                    *best_rank = rank;
                    *best_idx = idx;
                }
            })
            .or_insert((rank, idx));
    }
    for (task_id, (_, idx)) in target {
        if page_max_cursor
            .get(&task_id)
            .zip(latest_cursors.get(&task_id))
            .is_some_and(|(&page_max, &db_max)| page_max < db_max)
        {
            continue;
        }
        if let Some(receipt) = receipts.get(&task_id) {
            entries[idx]["memory_receipt"] = receipt.clone();
        }
    }
    Ok(())
}

fn assistant_receipt_rank(entry: &Value) -> u8 {
    if entry["event"]["kind"] != "output" {
        return 1;
    }
    let data = &entry["event"]["data"];
    match data["type"].as_str() {
        Some("assistant") => {
            let content = &data["message"]["content"];
            let has_text = content.is_string()
                || content
                    .as_array()
                    .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "text"));
            if has_text {
                3
            } else {
                1
            }
        }
        Some("item.completed" | "item.updated" | "item.started")
            if data["item"]["type"] == "agent_message" =>
        {
            3
        }
        Some("result")
            if !output_failed(data)
                && (data["subtype"] == "success" || data["subtype"].is_null()) =>
        {
            2
        }
        _ => 1,
    }
}
/// So a chat open in another tab drops them too.
/// Resolve the stable task ID inside this Bot. Missing anchors replay all deletions.
fn forgotten(c: &Connection, bot: &str, after: Option<&str>) -> rusqlite::Result<Vec<Value>> {
    c.prepare_cached(
        "SELECT task_id FROM forgotten_turns WHERE bot_id=?1
         AND rowid > COALESCE((SELECT rowid FROM forgotten_turns WHERE bot_id=?1 AND task_id=?2),0)
         ORDER BY rowid",
    )?
    .query_map(params![bot, after], |r| r.get(0).map(Value::String))?
    .collect()
}
/// What the next run should pick up from. Decided when it leaves the queue, not when sent.
#[derive(Default)]
pub struct RunPlan {
    pub resume_id: Option<String>,
    pub(crate) api_session: bool,
    pub handoff: Option<String>,
    /// A personal Claude Code Bot's fork of `resume_id`: the reply it is cut after and the new
    /// session's ID (`execution::plan`).
    pub fork: Option<(String, String)>,
}

pub mod run_results;
#[cfg(test)]
mod tests;

pub(crate) fn plan_tool(name: &str) -> bool {
    matches!(name.rsplit("__").next(), Some("task_plan" | "TodoWrite"))
}

/// Project the plan from the same public fields the chat uses. Never copy the
/// tool arguments, output, or hidden reasoning into a handoff.
pub(crate) fn reported_plan(name: &str, input: &Value) -> Option<Value> {
    if !plan_tool(name) && name != "todo_list" {
        return None;
    }
    let decoded;
    let input = if let Some(text) = input.as_str() {
        decoded = serde_json::from_str::<Value>(text).ok()?;
        &decoded
    } else {
        input
    };
    let list = if name == "todo_list" {
        &input["items"]
    } else {
        input.get("steps").unwrap_or(&input["todos"])
    };
    let steps = list.as_array()?;
    if steps.is_empty() || (name.ends_with("task_plan") && !valid_plan(list)) {
        return None;
    }
    let mut shown = plan_steps(list);
    let steps = shown.as_array_mut()?;
    if steps.is_empty() {
        return None;
    }
    let mut next = None;
    let mut pending = None;
    for (at, step) in steps.iter_mut().enumerate() {
        let key = if step["text"].is_string() {
            "text"
        } else {
            "content"
        };
        step[key] = json!(clip(
            &crate::upgrade::without_secrets(step[key].as_str()?),
            240
        ));
        if step["status"] == "in_progress" {
            next.get_or_insert(at);
        } else if step["status"] != "completed" && step["completed"] != true {
            pending.get_or_insert(at);
        }
    }
    Some(json!({"steps": shown, "next_index": next.or(pending)}))
}

pub(crate) fn valid_plan(list: &Value) -> bool {
    list.as_array().is_some_and(|steps| {
        (1..=12).contains(&steps.len())
            && steps.iter().all(|step| {
                step["text"]
                    .as_str()
                    .is_some_and(|text| !text.trim().is_empty())
                    && matches!(
                        step["status"].as_str(),
                        Some("pending" | "in_progress" | "completed")
                    )
            })
    })
}

pub(crate) fn event_plan(event: &Value) -> Option<Value> {
    match event["type"].as_str()? {
        "assistant" => event["message"]["content"]
            .as_array()?
            .iter()
            .rev()
            .find_map(|b| {
                if !matches!(b["type"].as_str(), Some("tool_use" | "server_tool_use")) {
                    return None;
                }
                reported_plan(b["name"].as_str()?, &b["input"])
            }),
        "item.completed" | "item.updated" | "item.started" => {
            let item = &event["item"];
            match item["type"].as_str()? {
                "todo_list" => reported_plan("todo_list", item),
                "mcp_tool_call" if item["status"] != "failed" && item["error"].is_null() => {
                    reported_plan(item["tool"].as_str()?, &item["arguments"])
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn plan_steps(list: &Value) -> Value {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|step| {
            let (key, text) = ["text", "content"]
                .into_iter()
                .find_map(|key| step[key].as_str().map(|text| (key, text)))?;
            if text.trim().is_empty() {
                return None;
            }
            let mut shown = serde_json::Map::new();
            shown.insert(key.into(), json!(text));
            if let Some(status @ ("pending" | "in_progress" | "completed")) =
                step["status"].as_str()
            {
                shown.insert("status".into(), json!(status));
            }
            if let Some(completed) = step["completed"].as_bool() {
                shown.insert("completed".into(), json!(completed));
            }
            Some(Value::Object(shown))
        })
        .collect()
}

pub(crate) fn output_failed(data: &Value) -> bool {
    ["is_error", "error", "errors"].iter().any(|key| {
        data.get(*key).is_some_and(|v| {
            !v.is_null() && v != false && v.as_array().is_none_or(|a| !a.is_empty())
        })
    })
}

/// An engine's raw output, cut down to what the chat shows: what kind it is, whether it
/// failed, the words of a reply and narrowly scoped result metadata. Tool lists, input, terminal
/// output and usage go: they were most of every page. A tool call keeps one clipped line of what
/// it works on, and a failed one why, for the step list. The stored event stays whole.
fn slim_output(data: Value) -> Value {
    let failed = output_failed(&data);
    let Value::Object(all) = data else {
        return data;
    };
    let kind = all
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    // A failed result is shown as it is, to say what went wrong.
    if kind == "result" && (failed || all.get("subtype").and_then(Value::as_str) != Some("success"))
    {
        return Value::Object(all);
    }
    let mut out = serde_json::Map::new();
    for key in ["type", "subtype", "is_error", "error", "errors", "status"] {
        if let Some(v) = all.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    let text = |v: &Value| {
        v.as_str()
            .map(|s| json!(run_results::strip_container_file_links(s)))
    };
    let pick = |v: &Value, keys: &[&str]| -> Value {
        Value::Object(
            keys.iter()
                .filter_map(|k| v.get(*k).map(|x| (k.to_string(), x.clone())))
                .collect(),
        )
    };
    let words = |v: &Value| -> Value {
        // Only text is read; thinking keeps its type. A tool call also keeps its name, and a
        // connector call which connector, for the progress line beside a working Bot.
        // A task list also keeps the title and completion state of each visible step.
        let mut block = pick(v, &["type", "id"]);
        match (v.get("type").and_then(Value::as_str), v.get("text")) {
            (Some("text" | "agent_message"), Some(t)) => {
                block["text"] = t
                    .as_str()
                    .map(|s| json!(run_results::strip_container_file_links(s)))
                    .unwrap_or_else(|| t.clone());
            }
            (Some("todo_list"), _) => block["items"] = plan_steps(&v["items"]),
            (Some("tool_use" | "server_tool_use" | "mcp_tool_call"), _) => {
                if let Some(command) = run_results::shell_call(v) {
                    block["result_check"] = json!(command);
                }
                let parsed_input = match v.get("input") {
                    Some(Value::String(text)) => serde_json::from_str(text).ok(),
                    other => other.cloned(),
                };
                let unwrapped = v.get("name").and_then(Value::as_str).and_then(|name| {
                    run_results::unwrap_mcp_call(
                        name,
                        parsed_input.as_ref().unwrap_or(&Value::Null),
                    )
                });
                let mut plan = false;
                if let Some((ref name, _)) = unwrapped {
                    block["name"] = json!(name);
                    plan |= plan_tool(name);
                } else {
                    for key in ["name", "tool"] {
                        if let Some(name) = v.get(key).and_then(Value::as_str) {
                            block[key] = json!(name);
                            plan |= plan_tool(name);
                        }
                    }
                }
                for key in ["input", "arguments"] {
                    let given = if key == "input" {
                        unwrapped
                            .as_ref()
                            .map(|(_, args)| args.clone())
                            .or_else(|| parsed_input.clone())
                    } else {
                        match v.get(key) {
                            Some(Value::String(text)) => serde_json::from_str(text).ok(),
                            other => other.cloned(),
                        }
                    };
                    let Some(given) = given else { continue };
                    if plan {
                        block[key] = Value::Object(
                            ["steps", "todos"]
                                .into_iter()
                                .filter_map(|list| {
                                    given
                                        .get(list)
                                        .map(|steps| (list.into(), plan_steps(steps)))
                                })
                                .collect(),
                        );
                    } else if let Some(id) = given["connector"].as_str() {
                        block[key] = json!({ "connector": id });
                    }
                }
            }
            _ => {}
        }
        // A short line of what it works on, for the step list under the reply.
        if let Some(brief) = run_results::step_brief(v) {
            block["brief"] = json!(brief);
        }
        block
    };
    match kind.as_str() {
        "assistant" => {
            if let Some(m) = all.get("message") {
                out.insert(
                    "message".into(),
                    match m {
                        Value::Object(_) => {
                            let mut kept = pick(m, &["id", "role"]);
                            match m.get("content") {
                                Some(Value::Array(blocks)) => {
                                    kept["content"] = blocks.iter().map(words).collect()
                                }
                                Some(c @ Value::String(_)) => kept["content"] = c.clone(),
                                _ => {}
                            }
                            kept
                        }
                        other => other.clone(),
                    },
                );
            }
        }
        "stream_event" => {
            if let Some(f) = all.get("event") {
                let mut frame = pick(f, &["type", "index", "error"]);
                if let Some(id) = f.pointer("/message/id") {
                    frame["message"] = json!({ "id": id });
                }
                if let Some(b) = f.get("content_block") {
                    frame["content_block"] = words(b);
                }
                if let Some(d) = f.get("delta") {
                    let mut delta = pick(d, &["type"]);
                    if let Some(t) = d.get("text") {
                        delta["text"] = t.clone();
                    }
                    frame["delta"] = delta;
                }
                out.insert("event".into(), frame);
            }
        }
        "result" => {
            if let Some(r) = all.get("result").and_then(text) {
                out.insert("result".into(), r);
            }
            if let Some(r) = all.get("stop_reason").and_then(text) {
                out.insert("stop_reason".into(), r);
            }
        }
        k if k.starts_with("item.") => {
            if let Some(i) = all.get("item") {
                let mut item = words(i);
                if k == "item.completed" && i["type"] == "command_execution" {
                    if let Some(result) = run_results::command_result(i) {
                        item["result_evidence"] = result;
                    }
                }
                let exit = i["exit_code"].as_i64().unwrap_or(0);
                if k == "item.completed"
                    && (matches!(i["status"].as_str(), Some("failed" | "declined")) || exit != 0)
                {
                    item["failed"] = json!(true);
                    let why = if i["error"].is_object() {
                        &i["error"]
                    } else {
                        &i["aggregated_output"]
                    };
                    if let Some(why) = run_results::failure(why) {
                        item["failure"] = json!(why);
                    }
                }
                out.insert("item".into(), item);
            }
        }
        "user" => {
            if let Some(Value::Array(blocks)) = all.get("message").and_then(|m| m.get("content")) {
                let kinds: Vec<Value> = blocks
                    .iter()
                    .map(|block| {
                        if block["type"] == "tool_result" && block["tool_use_id"].is_string() {
                            let mut kept = pick(block, &["type", "tool_use_id"]);
                            let is_error = block["is_error"] == true;
                            kept["is_error"] = json!(is_error);
                            // A failure says why in one short line.
                            if is_error {
                                if let Some(why) = run_results::failure(&block["content"]) {
                                    kept["failure"] = json!(why);
                                }
                            }
                            kept
                        } else {
                            pick(block, &["type"])
                        }
                    })
                    .collect();
                out.insert("message".into(), json!({ "content": kinds }));
            }
        }
        _ => {
            // An error says why in its message; a line that was not JSON is kept short.
            if let Some(m) = all.get("message").and_then(text) {
                out.insert("message".into(), m);
            }
            if let Some(t) = all.get("text").and_then(Value::as_str) {
                let short: String = t.chars().take(2000).collect();
                out.insert("text".into(), json!(short));
            }
        }
    }
    Value::Object(out)
}

#[cfg(test)]
mod attach_queue_tests {
    use super::*;

    #[test]
    fn attach_queue_reflects_backup_step_follow_up_after_fallback() {
        let (a, _dir) = crate::tests::with_bot();
        let c = a.db();
        c.execute_batch(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
             VALUES('t1','b','hi','running','t1');
             INSERT INTO task_execution_prompts(task_id,prompt)
             VALUES('t1','hi');
             INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin)
             VALUES('m1','b','r1','t1','{\"text\":\"hi\"}','fresh','','user');",
        )
        .unwrap();

        let check = || {
            let mut out = json!({});
            attach_queue(&mut out, &c, "b", "", None, false).unwrap();
            assert_eq!(out["supplement_task"], "t1");
            out["follow_up"].as_bool().unwrap()
        };

        // Primary Claude emits init with step_follow_up = true.
        insert_event(
            &c,
            "t1",
            "output",
            &json!({"type":"system","subtype":"init","session_id":"s1","step_follow_up":true}),
        )
        .unwrap();
        assert!(check());

        // Failover event invalidates the primary's capability until the backup emits init.
        insert_event(
            &c,
            "t1",
            "fallback",
            &json!({"from":"claude","to":"gemini","reason":"upstream_error"}),
        )
        .unwrap();
        assert!(!check());

        // Backup engine emits init without step_follow_up.
        insert_event(
            &c,
            "t1",
            "output",
            &json!({"type":"system","subtype":"init","session_id":"s2","step_follow_up":false}),
        )
        .unwrap();
        assert!(!check());

        // Second failover to Codex emits thread.started with step_follow_up = true.
        insert_event(
            &c,
            "t1",
            "fallback",
            &json!({"from":"gemini","to":"codex","reason":"limited"}),
        )
        .unwrap();
        assert!(!check());
        insert_event(
            &c,
            "t1",
            "output",
            &json!({"type":"thread.started","thread_id":"th-1","step_follow_up":true}),
        )
        .unwrap();
        assert!(check());
    }
}

#[cfg(test)]
mod chat_bug_tests;
