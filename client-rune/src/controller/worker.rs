//! Blocking IO stays off Rune's rendering thread. Mutations are submitted once.
use super::uploads::WorkerPool;
use super::{
    Action, Command, Event, MutationJob, SendOrigin, UiApply, WorkbenchConnection, provider_actions,
};
use crate::{
    composition::{HttpAction, Method, Scope, encode},
    model::{JsonExt, SearchLocation, TeamChange, TeamReply},
};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use genmubot_client_core::server;
use genmubot_client_core::{
    Api, PreferenceScope, Preferences, Server, State as BackendState,
    api::{Coded, ConditionalGet, Refusal},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

pub(super) fn wake_worker(wake: &Weak<mpsc::Sender<Command>>) {
    if let Some(tx) = wake.upgrade() {
        let _ = tx.send(Command::Wake);
    }
}

/// In the profile while this device's own first setup is unfinished.
const SETUP_UNFINISHED: &str = "setup-unfinished";
const SYNC_WAIT_TIMEOUT_MS: u64 = 25_000;
const SYNC_WAIT_HTTP_TIMEOUT_SECS: u64 = 40;
const SYNC_WAIT_ERROR_THRESHOLD: u32 = 3;
const SYNC_WAIT_RETRY_COOLDOWN: Duration = Duration::from_secs(60);
const SYNC_FALLBACK_RESYNC: Duration = Duration::from_secs(60);
const TRANSIENT_BLIP_RETRY: Duration = Duration::from_millis(800);

#[cfg(test)]
static TEST_SYNC_WAIT_RETRY_COOLDOWN_MS: AtomicU64 = AtomicU64::new(0);

fn sync_wait_retry_cooldown() -> Duration {
    #[cfg(test)]
    {
        let override_ms = TEST_SYNC_WAIT_RETRY_COOLDOWN_MS.load(Ordering::Relaxed);
        if override_ms > 0 {
            return Duration::from_millis(override_ms);
        }
    }
    SYNC_WAIT_RETRY_COOLDOWN
}

/// Transient transport/gateway failure that may recover on a single quick retry (e.g. a 15-minute
/// relay tunnel recycle or Wi-Fi handoff). Auth, permission, and coded refusals surface at once.
fn is_transient_poll_error(status: u16, code: Option<&str>) -> bool {
    code.is_none() && matches!(status, 0 | 502 | 503 | 504)
}

/// Skip the extra synchronous `GET /api/genmu` check on the 1st transient transport/timeout glitch
/// so a single tunnel recycle never stalls `ListPoll` behind another round-trip.
fn should_check_signed_out(error: &Refusal, prior_failures: u32) -> bool {
    matches!(error.status, 401 | 403)
        || prior_failures >= 1
        || !is_transient_poll_error(error.status, error.code.as_deref())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SyncRevisions {
    boot: u64,
    bots: u64,
    groups: u64,
    islands: u64,
    prefs: u64,
    waiting: u64,
    chat: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ListDomains {
    boot: bool,
    bots: bool,
    groups: bool,
    islands: bool,
    prefs: bool,
}

impl ListDomains {
    const fn all() -> Self {
        Self {
            boot: true,
            bots: true,
            groups: true,
            islands: true,
            prefs: true,
        }
    }

    const fn none() -> Self {
        Self {
            boot: false,
            bots: false,
            groups: false,
            islands: false,
            prefs: false,
        }
    }

    const fn any(self) -> bool {
        self.boot || self.bots || self.groups || self.islands || self.prefs
    }
}

#[derive(Clone)]
struct CachedLists {
    boot: Value,
    bots: Vec<Value>,
    bots_etag: Option<String>,
    groups: Vec<Value>,
    groups_etag: Option<String>,
    islands: Vec<Value>,
    islands_etag: Option<String>,
}

#[derive(Clone, Default)]
struct ListEtags {
    bots: Option<String>,
    groups: Option<String>,
    islands: Option<String>,
}

enum ListField<T> {
    Unchanged,
    Updated(T, Option<String>),
}

struct ListsDelta {
    boot: Option<Value>,
    bots: ListField<Vec<Value>>,
    groups: ListField<Vec<Value>>,
    islands: ListField<Vec<Value>>,
}

impl ListsDelta {
    fn unchanged() -> Self {
        Self {
            boot: None,
            bots: ListField::Unchanged,
            groups: ListField::Unchanged,
            islands: ListField::Unchanged,
        }
    }
}

enum SyncWaitMsg {
    Update {
        waiter_id: u64,
        session: Option<u32>,
        bot: Option<String>,
        revs: SyncRevisions,
    },
    Unsupported {
        waiter_id: u64,
        session: Option<u32>,
    },
    Error {
        waiter_id: u64,
        session: Option<u32>,
    },
}

fn parse_sync_wait(value: &Value) -> Option<(bool, SyncRevisions)> {
    let changed = value.get("changed")?.as_bool()?;
    let revs = SyncRevisions {
        boot: value.get("boot")?.as_u64()?,
        bots: value.get("bots")?.as_u64()?,
        groups: value.get("groups")?.as_u64()?,
        islands: value.get("islands")?.as_u64()?,
        prefs: value.get("prefs")?.as_u64()?,
        waiting: value.get("waiting")?.as_u64()?,
        chat: value.get("chat").and_then(Value::as_u64).unwrap_or(0),
    };
    Some((changed, revs))
}

fn spawn_sync_waiter(
    api: &Api,
    waiter_id: u64,
    desired_bot: Arc<Mutex<Option<String>>>,
    mut revs: SyncRevisions,
    tx: mpsc::Sender<SyncWaitMsg>,
    wake: Weak<mpsc::Sender<Command>>,
) -> Arc<AtomicBool> {
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancel_flag = cancelled.clone();
    let api = api.for_poll();
    let session = api.session();
    let _ = std::thread::Builder::new()
        .name("rune-sync-wait".into())
        .spawn(move || {
            let mut errors: u32 = 0;
            let mut fast_idle_streak: u32 = 0;
            let mut current_bot = desired_bot.lock().unwrap().clone();
            let sleep_until = |wait: Duration, step_ms: u64| -> bool {
                let until = Instant::now() + wait;
                while Instant::now() < until {
                    if cancel_flag.load(Ordering::Acquire) || !api.is_current() {
                        return false;
                    }
                    std::thread::sleep(
                        Duration::from_millis(step_ms)
                            .min(until.saturating_duration_since(Instant::now())),
                    );
                }
                true
            };
            while !cancel_flag.load(Ordering::Acquire) && api.is_current() {
                let next_bot = desired_bot.lock().unwrap().clone();
                if next_bot != current_bot {
                    current_bot = next_bot;
                    // Switching bots subscribes with chat=0 so the server reports the new bot's baseline.
                    revs.chat = 0;
                }
                let mut path = format!(
                    "/sync/wait?boot={}&bots={}&groups={}&islands={}&prefs={}&waiting={}&timeout_ms={SYNC_WAIT_TIMEOUT_MS}",
                    revs.boot, revs.bots, revs.groups, revs.islands, revs.prefs, revs.waiting
                );
                if let Some(bot_id) = current_bot.as_deref() {
                    path.push_str(&format!("&bot={}&chat={}", encode(bot_id), revs.chat));
                }
                let started = Instant::now();
                match api.get_slow_poll(&path, SYNC_WAIT_HTTP_TIMEOUT_SECS) {
                    Ok(value) => {
                        if cancel_flag.load(Ordering::Acquire) || !api.is_current() {
                            break;
                        }
                        if let Some((changed, next_revs)) = parse_sync_wait(&value) {
                            revs = next_revs;
                            errors = 0;
                            let sent = tx.send(SyncWaitMsg::Update {
                                waiter_id,
                                session,
                                bot: current_bot.clone(),
                                revs,
                            });
                            wake_worker(&wake);
                            if sent.is_err() {
                                break;
                            }
                            if !changed && started.elapsed() < Duration::from_secs(1) {
                                let wait = if fast_idle_streak == 0 {
                                    Duration::from_millis(500)
                                } else {
                                    Duration::from_secs(1)
                                };
                                fast_idle_streak = fast_idle_streak.saturating_add(1);
                                if !sleep_until(wait, 50) {
                                    return;
                                }
                            } else {
                                fast_idle_streak = 0;
                            }
                        } else {
                            let _ = tx.send(SyncWaitMsg::Unsupported { waiter_id, session });
                            wake_worker(&wake);
                            break;
                        }
                    }
                    Err(refusal) if matches!(refusal.status, 404 | 405 | 501) => {
                        if !cancel_flag.load(Ordering::Acquire) && api.is_current() {
                            let _ = tx.send(SyncWaitMsg::Unsupported { waiter_id, session });
                            wake_worker(&wake);
                        }
                        break;
                    }
                    Err(_) => {
                        fast_idle_streak = 0;
                        if cancel_flag.load(Ordering::Acquire) || !api.is_current() {
                            break;
                        }
                        if tx.send(SyncWaitMsg::Error { waiter_id, session }).is_err() {
                            break;
                        }
                        wake_worker(&wake);
                        let wait = backoff(1_000, errors).min(Duration::from_secs(10));
                        errors = errors.saturating_add(1);
                        if !sleep_until(wait, 100) {
                            return;
                        }
                    }
                }
            }
        });
    cancelled
}

use crate::onboarding::{self, Request as SetupRequest, Response as SetupResponse};

const MAX_PARKED: usize = 12;
const MAX_PARKED_ENTRIES: usize = 200;

#[derive(Default)]
struct Chat {
    entries: Vec<Value>,
    tasks: HashMap<String, Value>,
    task_order: Vec<String>,
    cursor: i64,
    last_forgotten: Option<String>,
    older: bool,
    body: Value,
    live_etag: Option<(String, String)>,
}

/// The task, block index and delta type of a streamed content delta without an error or a memory
/// receipt. Adjacent text or thinking deltas with one key render as one delta carrying their
/// joined text.
fn delta_key(entry: &Value) -> Option<(&str, i64, &str)> {
    let data = &entry["event"]["data"];
    let frame = &data["event"];
    let delta = &frame["delta"];
    let kind = delta["type"].as_str()?;
    let clean = |value: &Value| {
        ["is_error", "error", "errors"]
            .iter()
            .all(|key| value[*key].is_null())
    };
    (entry["event"]["kind"] == "output"
        && entry["memory_receipt"].is_null()
        && data["type"] == "stream_event"
        && frame["type"] == "content_block_delta"
        && clean(data)
        && clean(frame)
        && (kind != "text_delta" || delta["text"].is_string())
        && (kind != "thinking_delta"
            || delta["thinking"].is_null()
            || delta["thinking"].is_string()))
    .then_some((entry["task_id"].as_str()?, frame["index"].as_i64()?, kind))
}

impl Chat {
    const DELIVERY_FIELDS: [&str; 3] = ["queued", "supplement_task", "follow_up"];

    fn can_poll_delta_only(&self, bot: &str, thread: Option<&str>, room: bool) -> bool {
        !room
            && self.cursor > 0
            && !self.body.is_null()
            // An answer on another device or an expiry can change the card
            // without producing a model frame.
            && !self.body.list("actions").iter().any(|action| action["status"] == "pending")
            && self
                .replying_task(bot, thread, room)
                .is_some_and(|task| task["status"] == "running")
    }

    fn live_path(&self, bot: &str, thread: Option<&str>, room: bool) -> Option<String> {
        let mut path = self.path(bot, thread, false)?;
        if self.can_poll_delta_only(bot, thread, room) {
            path.push_str("&delta_only=true");
            // The server answers in full when more than the running reply changed since.
            if let Some(details) = self.body["details"].as_u64() {
                path.push_str(&format!("&details={details}"));
            }
        }
        Some(path)
    }

    fn hydrate_sent(
        &mut self,
        conversation: &crate::composition::Conversation,
        room: bool,
        origin: &SendOrigin,
        snapshot: &crate::composition::SendSnapshot,
        receipt: &SendReceipt,
    ) -> bool {
        if *origin == SendOrigin::Widget {
            return false;
        }
        // A more recent snapshot wins, including its terminal state. Only look
        // for the user's entry when the task is outside the current page.
        if self.tasks.contains_key(&receipt.task_id)
            || self.entries.iter().rev().any(|entry| {
                entry["task_id"].as_str() == Some(receipt.task_id.as_str())
                    && entry["kind"] == "user_message"
            })
            || self
                .body
                .list("queued")
                .iter()
                .any(|row| row["task"] == receipt.task_id)
        {
            return false;
        }
        if receipt
            .message
            .as_ref()
            .map_or_else(|| origin.defers(), |msg| msg["queue"] == true)
        {
            let status = receipt
                .task
                .as_ref()
                .and_then(|task| task["status"].as_str());
            if status.is_none_or(|status| status == "queued") {
                let text = snapshot
                    .display_content
                    .as_deref()
                    .unwrap_or_else(|| crate::composition::trim_js(&snapshot.original_text));
                let mut row = json!({
                    "task":receipt.task_id, "text":text,
                    "has_attachments":!snapshot.attachment_ids.is_empty(),
                });
                if let Some(message) = &receipt.message {
                    for key in ["held", "receiving", "follow_up", "request_id"] {
                        if let Some(value) = message.get(key) {
                            row[key] = value.clone();
                        }
                    }
                } else if let SendOrigin::FollowUpComposer(parent) = origin {
                    // Older servers returned only the task id on receipt recovery.
                    row["follow_up"] = json!(parent);
                }
                if let Some(queue) = self.body["queued"].as_array_mut() {
                    queue.push(row);
                } else {
                    self.body["queued"] = json!([row]);
                }
                self.live_etag = None;
                return true;
            }
        }
        let content = crate::composition::trim_js(&snapshot.original_text);
        let created_at = receipt
            .message
            .as_ref()
            .and_then(|m| m["created_at"].as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
        let mut entry = json!({
            "provisional": true,
            "id": Value::Null,
            "task_id": receipt.task_id,
            "kind": "user_message",
            "content": content,
            "created_at": created_at,
            "origin": receipt
                .message
                .as_ref()
                .and_then(|m| m["origin"].as_str())
                .unwrap_or("user"),
            "event": Value::Null,
        });
        if let Some(msg) = &receipt.message {
            for field in [
                "continuation",
                "continuation_reason",
                "attachments",
                "follow_up_to",
                "request_id",
            ] {
                if !msg[field].is_null() {
                    entry[field] = msg[field].clone();
                }
            }
        }
        if let Some(display) = &snapshot.display_content {
            entry["display_content"] = json!(display);
        }
        if snapshot.mode.as_deref() == Some("plan") {
            entry["mode"] = json!("plan");
        }
        if let Some(reply) = &snapshot.references.reply {
            entry["reply"] = reply.value();
        }
        if let Some(mentions) = &snapshot.references.mentions {
            entry["mentions"] = mentions.value();
        }
        self.entries.push(entry);
        let task_obj = receipt.task.clone().or_else(|| {
            (!room).then(|| {
                json!({
                    "id": receipt.task_id,
                    "bot_id": conversation.bot,
                    "status": "running",
                })
            })
        });
        if let Some(mut task) = task_obj
            && let Some(id) = task["id"].as_str().map(str::to_owned)
        {
            if room {
                task["room"] = json!(conversation.bot);
            }
            let thread = if conversation.thread == crate::composition::SHARED_CHAT_THREAD {
                ""
            } else {
                conversation.thread.as_str()
            };
            task["thread"] = json!(thread);
            self.task_order.push(id.clone());
            self.tasks.insert(id, task);
        }
        self.live_etag = None;
        true
    }

    fn path(&self, bot: &str, thread: Option<&str>, before: bool) -> Option<String> {
        let tab = thread
            .map(|value| format!("&thread={}", encode(value)))
            .unwrap_or_default();
        let query = if before {
            let oldest = self
                .entries
                .first()?
                .get("id")?
                .as_i64()
                .filter(|_| self.older)?;
            format!("before={oldest}&history_only=true")
        } else if self.cursor == 0 {
            "latest=true".into()
        } else {
            let mut query = format!("after={}", self.cursor);
            if let Some(last) = &self.last_forgotten {
                query.push_str("&forgotten_after=");
                query.push_str(&encode(last));
            }
            query
        };
        Some(format!("/bots/{}/chat?{query}{tab}", encode(bot)))
    }

    fn same_tab(&self, result: &Value) -> bool {
        result["delta_only"] == true
            || !self.body.is_object()
            || result["team_read"]["tab"] == self.body["team_read"]["tab"]
    }

    fn accept(&mut self, result: Value, before: bool) -> Result<bool, String> {
        if self.unchanged(&result, before) {
            if let Some(details) = result.get("details") {
                self.body["details"] = details.clone();
            }
            return Ok(false);
        }
        self.merge(result, before)?;
        Ok(true)
    }

    /// A forward delta with no new entries is compared before rebuilding retained history.
    /// Every live surface is included: task status/output, approval/question snapshots,
    /// reactions, tabs, Bot settings, catch-up state and forgotten-turn tombstones.
    fn unchanged(&self, result: &Value, before: bool) -> bool {
        if result["delta_only"] == true {
            return !before
                && self.body.is_object()
                && result["has_more"] != true
                && result.list("entries").is_empty()
                && result.list("forgotten").is_empty()
                && result["next_cursor"].as_i64().unwrap_or(self.cursor) == self.cursor
                && result["has_more"] == self.body["has_more"]
                && Self::DELIVERY_FIELDS.iter().all(|key| {
                    result
                        .get(*key)
                        .is_none_or(|value| self.body.get(*key) == Some(value))
                })
                && result
                    .get("memory_receipts")
                    .and_then(Value::as_object)
                    .is_none_or(|incoming| {
                        incoming
                            .iter()
                            .all(|(k, v)| self.body["memory_receipts"].get(k) == Some(v))
                    })
                && result.list("tasks").iter().all(|task| {
                    task["id"].as_str().and_then(|id| self.tasks.get(id)) == Some(task)
                });
        }
        !before
            && self.body.is_object()
            && result["has_more"] != true
            && result.list("entries").is_empty()
            && result["next_cursor"].as_i64().unwrap_or(self.cursor) == self.cursor
            && [
                "actions",
                "threads",
                "main_pending_approvals",
                "private_thread",
                "team_read",
                "company_model",
                "queued",
                "supplement_task",
                "follow_up",
                "background",
                "reactions",
                "answers",
                "has_more",
                "bot",
                "forgotten",
                "virtual_browser",
            ]
            .iter()
            .all(|key| result[*key] == self.body[*key])
            && result
                .list("tasks")
                .iter()
                .all(|task| task["id"].as_str().and_then(|id| self.tasks.get(id)) == Some(task))
    }

    /// Older pages add entries and task snapshots, while forward polls
    /// own actions, tabs and reactions. Removing the last loaded turn resets to latest.
    fn merge(&mut self, result: Value, before: bool) -> Result<(), String> {
        let next = result["next_cursor"].as_i64().unwrap_or(self.cursor);
        if !before && result["has_more"] == true && next <= self.cursor {
            return Err("对话游标未前进，请重新打开此 Bot。".into());
        }
        let Value::Object(mut metadata) = result else {
            return Err("后台读取没有完成。".into());
        };
        let is_delta_only = metadata.remove("delta_only") == Some(Value::Bool(true));
        let mut incoming = match metadata.remove("entries") {
            Some(Value::Array(entries)) => entries,
            _ => Vec::new(),
        };
        let had_incoming = !incoming.is_empty();
        if !before {
            let full_page = self.cursor == 0;
            let mut confirmed: HashSet<&str> = incoming
                .iter()
                .filter(|e| e["kind"] == "user_message")
                .filter_map(|e| e["task_id"].as_str())
                .collect();
            // A prompt or withdrawal retires its queue row even on older deltas
            // that omit the queue. A page boundary alone cannot retire it.
            if let Some(old) = self.body.get_mut("queued").and_then(Value::as_array_mut) {
                let forgotten = metadata.get("forgotten").and_then(Value::as_array);
                old.retain(|row| {
                    !confirmed.contains(row["task"].as_str().unwrap_or(""))
                        && !forgotten.is_some_and(|ids| ids.contains(&row["task"]))
                });
                if metadata.get("has_more") == Some(&Value::Bool(true))
                    && let Some(queue) = metadata.get_mut("queued").and_then(Value::as_array_mut)
                {
                    old.retain(|row| !queue.iter().any(|new| new["task"] == row["task"]));
                    for row in old.iter_mut() {
                        row["receiving"] = true.into();
                        row["held"] = false.into();
                    }
                    old.append(queue);
                    *queue = std::mem::take(old);
                }
            }
            // The server can defer an ordinary send after the client has already
            // shown a provisional prompt and, for a recovered receipt, a running task.
            if let Some(queue) = metadata.get("queued").and_then(Value::as_array)
                && self.body.get("queued").and_then(Value::as_array) != Some(queue)
            {
                for id in queue.iter().filter_map(|row| row["task"].as_str()) {
                    confirmed.insert(id);
                    if self.tasks.remove(id).is_some() {
                        self.task_order.retain(|task| task != id);
                    }
                }
            }
            if full_page || !confirmed.is_empty() {
                self.entries.retain(|entry| {
                    entry["provisional"] != true
                        || (!full_page
                            && !confirmed.contains(entry["task_id"].as_str().unwrap_or("")))
                });
            }
        }
        if had_incoming {
            // Normal pages have increasing, disjoint IDs. Only a replay needs to
            // walk the retained history. Keep the fallback for overlapping pages.
            let id = |v: &Value| v["id"].as_i64();
            // A folded delta keeps only its first frame's ID, so the check below cannot see
            // the frames folded into it. A forward page adds only what is past the cursor.
            if !before {
                incoming.retain(|entry| id(entry).is_none_or(|id| id > self.cursor));
            }
            let ordered = incoming.iter().all(|v| id(v).is_some())
                && incoming.windows(2).all(|w| id(&w[0]) < id(&w[1]));
            let disjoint = self.entries.is_empty()
                || if before {
                    incoming.last().and_then(id) < self.entries.first().and_then(id)
                } else {
                    self.entries.last().and_then(id) < incoming.first().and_then(id)
                };
            if !ordered || !disjoint {
                let mut ids: HashSet<_> =
                    self.entries.iter().map(|v| v["id"].to_string()).collect();
                incoming.retain(|entry| ids.insert(entry["id"].to_string()));
            }
            // Keep `self.tasks` as the single source of truth instead of duplicating full task
            // JSON objects onto every entry in `self.entries`.
            // A turn read again from its prompt on came back to the chat (`ShowAnswer`): its
            // entries have new IDs, and the old ones may have gone unnoticed between two reads.
            if !before {
                let returned: HashSet<&str> = incoming
                    .iter()
                    .filter(|e| e["kind"] == "user_message")
                    .filter_map(|e| e["task_id"].as_str())
                    .collect();
                self.entries
                    .retain(|e| !returned.contains(e["task_id"].as_str().unwrap_or("")));
            }
            for entry in &mut incoming {
                let task_id = entry["task_id"].as_str().unwrap_or("").to_owned();
                if !task_id.is_empty()
                    && let Some(task) = entry
                        .as_object_mut()
                        .and_then(|obj| obj.remove("task"))
                        .filter(Value::is_object)
                    && !self.tasks.contains_key(&task_id)
                {
                    self.task_order.push(task_id.clone());
                    self.tasks.insert(task_id, task);
                }
            }
        }
        if before {
            // Known limit: older pages are not folded. A chat opened mid-reply keeps one entry
            // per frame for the part of the reply it reads back.
            incoming.append(&mut self.entries);
            self.entries = incoming;
            self.older = metadata.get("older") == Some(&Value::Bool(true));
        } else {
            if self.cursor == 0 {
                self.older = metadata.get("older") == Some(&Value::Bool(true));
            }
            for mut entry in incoming {
                // Engines stream a frame per token, and every update reads every entry. A
                // block's adjacent deltas stay one entry: the first frame, with all the text
                // so far and the newest time. It keeps the first frame's ID because older pages
                // (`path`) and `PreparedChat::older` read back from the first entry's ID.
                if let Some(last) = self.entries.last_mut()
                    && delta_key(last).is_some_and(|key| delta_key(&entry) == Some(key))
                {
                    for field in [
                        "/event/data/event/delta/text",
                        "/event/data/event/delta/thinking",
                    ] {
                        if let Some(more) = entry.pointer(field).and_then(Value::as_str) {
                            match last.pointer_mut(field) {
                                Some(Value::String(kept)) => kept.push_str(more),
                                Some(slot) if slot.is_null() => {
                                    *slot = Value::String(more.to_owned());
                                }
                                None => {
                                    let name = field.rsplit('/').next().unwrap();
                                    if let Some(obj) = last
                                        .pointer_mut("/event/data/event/delta")
                                        .and_then(Value::as_object_mut)
                                    {
                                        obj.insert(name.to_owned(), Value::String(more.to_owned()));
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    if let Some(at) = entry.get_mut("created_at") {
                        last["created_at"] = at.take();
                    }
                    continue;
                }
                self.entries.push(entry);
            }
            // A stale page must not move the cursor back: what follows it is folded in already.
            self.cursor = self.cursor.max(next);
        }
        if !before {
            let deleted = metadata.get("forgotten").and_then(Value::as_array);
            if let Some(last) = deleted.and_then(|ids| ids.last()).and_then(Value::as_str) {
                self.last_forgotten = Some(last.to_owned());
            }
            let forgotten: HashSet<&str> = deleted
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            if !forgotten.is_empty() {
                let loaded = self.entries.len();
                self.entries
                    .retain(|entry| !forgotten.contains(entry["task_id"].as_str().unwrap_or("")));
                if loaded != self.entries.len() && self.entries.is_empty() {
                    self.cursor = 0;
                }
                self.tasks.retain(|id, _| !forgotten.contains(id.as_str()));
                self.task_order
                    .retain(|id| !forgotten.contains(id.as_str()));
            }
        }
        if let Some(Value::Array(tasks)) = metadata.remove("tasks") {
            for task in tasks {
                if let Some(id) = task["id"].as_str().map(str::to_owned) {
                    if !self.tasks.contains_key(&id) {
                        self.task_order.push(id.clone());
                    }
                    if self.tasks.get(&id) != Some(&task) {
                        self.tasks.insert(id, task);
                    }
                }
            }
        }
        if before {
            // Live cards and the forward cursor stay put while scrolling back.
            if let Some(receipts) = metadata.remove("memory_receipts") {
                self.body["memory_receipts"] = receipts;
            }
        } else if is_delta_only {
            // Older hosts omit delivery fields. An explicit [] or null clears them.
            for key in Self::DELIVERY_FIELDS
                .into_iter()
                .chain(["next_cursor", "has_more"])
            {
                if let Some(value) = metadata.remove(key) {
                    self.body[key] = value;
                }
            }
            if let Some(Value::Object(receipts)) = metadata.remove("memory_receipts") {
                if !self.body["memory_receipts"].is_object() {
                    self.body["memory_receipts"] = Value::Object(serde_json::Map::new());
                }
                if let Some(target) = self.body["memory_receipts"].as_object_mut() {
                    for (key, value) in receipts {
                        target.insert(key, value);
                    }
                }
            }
        } else {
            self.body = Value::Object(metadata);
        }
        Ok(())
    }

    fn replying_task(&self, bot: &str, thread: Option<&str>, room: bool) -> Option<&Value> {
        self.replying_tasks(bot, thread, room).next()
    }

    fn replying_tasks<'s: 'q, 'q>(
        &'s self,
        bot: &'q str,
        thread: Option<&'q str>,
        room: bool,
    ) -> impl Iterator<Item = &'s Value> + 'q {
        let thread = thread.filter(|id| *id != crate::composition::SHARED_CHAT_THREAD);
        self.task_order
            .iter()
            .filter_map(|id| self.tasks.get(id))
            .filter(move |task| {
                let in_conversation = task["room"].as_str() == Some(bot)
                    || (task["bot_id"].as_str() == Some(bot)
                        && task["thread"].as_str().unwrap_or("") == thread.unwrap_or(""));
                // A turn waiting for a sandbox shows where it is in the line.
                let waiting = task["status"] == "queued"
                    && (room
                        || crate::presentation::queue_ahead(
                            &self.entries,
                            task["id"].as_str().unwrap_or(""),
                        )
                        .is_some());
                in_conversation
                    && (task["status"] == "running"
                        || task["active_descendants"].as_u64().unwrap_or(0) > 0
                        || waiting)
            })
    }

    fn trim_for_park(&mut self) {
        // A running turn stays whole. Its frames without their prompt and message_start would
        // come back as one empty bubble until older pages load.
        // Known limit: a running turn is kept whole however long it is, so a parked chat can
        // hold more than MAX_PARKED_ENTRIES.
        let running = self.entries.iter().position(|entry| {
            entry["task_id"]
                .as_str()
                .and_then(|id| self.tasks.get(id))
                .is_some_and(|task| task["status"] == "running")
        });
        let drop_count = self
            .entries
            .len()
            .saturating_sub(MAX_PARKED_ENTRIES)
            .min(running.unwrap_or(usize::MAX));
        if drop_count > 0 {
            self.entries.drain(..drop_count);
            self.older = true;
            let live_tasks: HashSet<&str> = self
                .entries
                .iter()
                .filter_map(|entry| entry["task_id"].as_str())
                .collect();
            self.tasks.retain(|id, task| {
                live_tasks.contains(id.as_str())
                    || task["status"] == "running"
                    || task["status"] == "queued"
                    || task["active_descendants"].as_u64().unwrap_or(0) > 0
            });
            self.task_order.retain(|id| self.tasks.contains_key(id));
        }
    }

    fn thinking_entries(&self, bot: &str, thread: Option<&str>, room: bool) -> Vec<Value> {
        let actions = self.body.list("actions");
        self.replying_tasks(bot, thread, room)
            .map(|task| {
                let id = task["id"].as_str().unwrap_or("");
                let step = crate::presentation::queue_ahead(&self.entries, id)
                    .map(|ahead| format!("queued:{ahead}"))
                    .or_else(|| crate::presentation::running_step(&self.entries, id));
                json!({
                    "id": id,
                    "bot_id": task["bot_id"],
                    "step": step,
                    "plan": crate::presentation::plan(&self.entries, id, actions),
                })
            })
            .collect()
    }

    fn prepare(&self, bot: &str, thread: Option<&str>, room: bool) -> super::PreparedChat {
        let thinking = self.thinking_entries(bot, thread, room);
        let running = !thinking.is_empty();
        let mut body = self.body.clone();
        let actions = match body.get_mut("actions").map(Value::take) {
            Some(Value::Array(values)) => values,
            _ => Vec::new(),
        };
        super::prepare_chat_from_parts(
            &self.entries,
            actions,
            Some(&self.tasks),
            body,
            Some((running, thinking)),
            self.older,
            self.cursor,
        )
    }
}

enum ChatRead {
    Live { deadline: Instant, path: String },
    Older(Option<(SearchLocation, u64)>),
    MainAfterClosed(String),
}

/// Only the selected view can consume its read. Leaving the view drops the receiver so a
/// slow request cannot queue up work for the next conversation.
struct ChatPoll {
    read: ChatRead,
    reply: mpsc::Receiver<Result<ConditionalGet, Refusal>>,
}

impl ChatPoll {
    fn discard_live(poll: &mut Option<Self>) {
        if poll
            .as_ref()
            .is_some_and(|poll| matches!(poll.read, ChatRead::Live { .. }))
        {
            *poll = None;
        }
    }

    fn start(
        pool: &WorkerPool,
        api: &Api,
        path: String,
        etag: Option<String>,
        read: ChatRead,
        wake: Weak<mpsc::Sender<Command>>,
    ) -> Self {
        let api = api.for_poll();
        let conditional = matches!(read, ChatRead::Live { .. });
        let (send, reply) = mpsc::channel();
        pool.spawn(move || {
            let result = if conditional {
                api.get_if_none_match(&path, etag.as_deref())
            } else {
                api.get_coded(&path)
                    .map(|value| ConditionalGet::Modified { value, etag: None })
            };
            let _ = send.send(result);
            wake_worker(&wake);
        });
        Self { read, reply }
    }

    fn reply(&self) -> Option<Result<ConditionalGet, Refusal>> {
        match self.reply.try_recv() {
            Ok(reply) => Some(reply),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err(Refusal::from("后台读取没有完成。".to_owned())))
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct SendReceipt {
    task_id: String,
    message: Option<Value>,
    task: Option<Value>,
}

impl PartialEq<&str> for SendReceipt {
    fn eq(&self, other: &&str) -> bool {
        self.task_id == *other
    }
}

struct SendPoll {
    request_id: Option<String>,
    scope: Scope,
    origin: SendOrigin,
    snapshot: Option<crate::composition::SendSnapshot>,
    operation: u64,
    sent: Option<Event>,
    unsent: Option<Event>,
    reply: mpsc::Receiver<Result<SendReceipt, String>>,
}

/// One POST only. A read of the same author's receipt can resolve a lost
/// response, but an empty success body must never clear the user's draft.
fn send_message(api: &Api, request: HttpAction) -> Result<SendReceipt, String> {
    ensure_current(api, &request)?;
    let body = request.body.ok_or("消息格式无效")?;
    let key = body
        .str_nonempty("request_id")
        .ok_or("消息格式无效")?
        .to_owned();
    let chat = &request.scope.conversation;
    let error = match api.post_slow_coded(&request.path, body, 15) {
        Ok(value) => {
            let ids = [
                &value["message"]["task_id"],
                &value["task"]["id"],
                &value["task_id"],
            ];
            let agrees = |fields: &[&Value], expected: &str| {
                fields
                    .iter()
                    .all(|v| v.is_null() || v.as_str() == Some(expected))
            };
            if let Some(id) = ids.iter().find_map(|v| v.as_str())
                && !id.trim().is_empty()
                && agrees(&ids, id)
                && agrees(
                    &[&value["message"]["request_id"], &value["request_id"]],
                    &key,
                )
                && agrees(
                    &[&value["message"]["bot_id"], &value["task"]["bot_id"]],
                    &chat.bot,
                )
            {
                return Ok(SendReceipt {
                    task_id: id.to_owned(),
                    message: value.get("message").filter(|v| v.is_object()).cloned(),
                    task: value.get("task").filter(|v| v.is_object()).cloned(),
                });
            }
            genmubot_client_core::i18n::t("未收到有效回执，请先检查对话再重试。", &[])
        }
        Err(err) if (400..500).contains(&err.status) => return Err(err.said),
        Err(err) => err.said,
    };
    if api.is_current()
        && let Ok(receipt) = api.get_slow(
            &format!(
                "{}?request_id={}&status=true&thread={}",
                request.path,
                encode(&key),
                encode(&chat.thread)
            ),
            3,
        )
        && receipt["request_id"] == key
        && let Some(id) = receipt["task_id"]
            .as_str()
            .filter(|id| !id.trim().is_empty())
    {
        let task = receipt
            .str_nonempty("status")
            .map(|status| json!({"id":id,"bot_id":chat.bot,"status":status}));
        return Ok(SendReceipt {
            task_id: id.to_owned(),
            message: receipt.get("message").filter(|m| m.is_object()).cloned(),
            task,
        });
    }
    Err(error)
}

// Sync and the POST can cross. Match the exact request, never the text of
// another identical message, so a missing POST response cannot undo delivery.
fn synced_send(page: &Value, request_id: &str) -> Option<SendReceipt> {
    let task = page
        .list("queued")
        .iter()
        .find(|row| row["request_id"] == request_id)
        .and_then(|row| row.str_nonempty("task"))
        .or_else(|| {
            page.list("entries")
                .iter()
                .find(|row| row["kind"] == "user_message" && row["request_id"] == request_id)
                .and_then(|row| row.str_nonempty("task_id"))
        })?;
    Some(SendReceipt {
        task_id: task.into(),
        message: None,
        task: None,
    })
}

impl SendPoll {
    #[allow(clippy::too_many_arguments)]
    fn start(
        pool: &WorkerPool,
        api: &Api,
        origin: SendOrigin,
        snapshot: Option<crate::composition::SendSnapshot>,
        operation: u64,
        request: HttpAction,
        sent: Option<Event>,
        unsent: Option<Event>,
        wake: Weak<mpsc::Sender<Command>>,
    ) -> Self {
        let scope = request.scope.clone();
        let request_id = request
            .body
            .as_ref()
            .and_then(|v| v.str_nonempty("request_id"))
            .map(str::to_owned);
        let api = api.clone();
        let (send, reply) = mpsc::channel();
        pool.spawn(move || {
            let _ = send.send(send_message(&api, request));
            wake_worker(&wake);
        });
        Self {
            request_id,
            scope,
            origin,
            snapshot,
            operation,
            sent,
            unsent,
            reply,
        }
    }

    fn reply(&self) -> Option<Result<SendReceipt, String>> {
        match self.reply.try_recv() {
            Ok(reply) => Some(reply),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                let message = if matches!(self.sent, Some(Event::WidgetSent { .. })) {
                    "后台连接已结束。"
                } else {
                    "后台连接已结束，消息仍保留在草稿中。"
                };
                Some(Err(message.into()))
            }
        }
    }
}

/// A send in place of a turn deleted already gives its words back however it ends, even when
/// the session it went to is gone.
fn give_back(emit: &impl Fn(Event), send: Option<SendPoll>) {
    if let Some(SendPoll {
        unsent: Some(event @ Event::Unsent { .. }),
        ..
    }) = send
    {
        emit(event);
    }
}

fn finish_send(
    emit: &impl Fn(Event),
    operation: u64,
    sent: Option<Event>,
    unsent: Option<Event>,
    reply: Result<SendReceipt, String>,
) {
    match (&reply, sent, unsent) {
        (Ok(receipt), Some(Event::WidgetSent { scope, key, .. }), _) => emit(Event::WidgetSent {
            scope,
            key,
            task_id: Some(receipt.task_id.clone()),
        }),
        (Ok(_), Some(event), _) => emit(event),
        (Err(error), Some(Event::WidgetSent { scope, key, .. }), _) => emit(Event::WidgetFailed {
            scope,
            key,
            error: error.clone(),
        }),
        (Err(_), _, Some(event @ Event::Unsent { .. })) => emit(event),
        _ => {}
    }
    emit(Event::Finished {
        operation,
        reply: reply.map(|_| ()),
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    profile: PathBuf,
    port: u16,
    #[cfg(not(any(target_os = "ios", target_os = "android")))] backend: Arc<Server>,
    hooks: Arc<dyn crate::hooks::ClientHooks>,
    receive: mpsc::Receiver<Command>,
    wake: Weak<mpsc::Sender<Command>>,
    control: super::lifecycle::Control,
    emit: Arc<dyn Fn(Event) + Send + Sync>,
) {
    if control.is_quitting() {
        return;
    }
    genmubot_client_core::i18n::init(None);
    let prefs = match Preferences::load(Some(&profile)) {
        Ok(value) => value,
        Err(error) => {
            report_unread_preferences(&|event| emit(event), error);
            Preferences::default()
        }
    };
    if control.is_quitting() {
        return;
    }
    // A phone runs no backend: its gateway reaches the account's primary through the relay.
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let backend = hooks.mobile().phone_backend(&profile);
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let snapshot_profile = Some(profile);
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let snapshot_profile = None;
    run_with_backend_profile_and_hooks(
        prefs,
        snapshot_profile,
        port,
        backend,
        hooks,
        receive,
        wake,
        control,
        emit,
    );
}

fn report_unread_preferences(emit: &impl Fn(Event), error: std::io::Error) {
    eprintln!("Interface settings not read: {error}");
    emit(Event::ReadError(genmubot_client_core::i18n::t(
        "界面设置没有读出来。",
        &[],
    )));
}

fn unsaved_preferences(error: impl std::fmt::Display) -> Event {
    eprintln!("Interface settings not saved: {error}");
    Event::ReadError(genmubot_client_core::i18n::t("界面设置没有保存。", &[]))
}

/// An account's backend. It runs until the last holder lets go of it, a worker or not.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(super) fn backend(
    profile: &std::path::Path,
    local_chat_home: Option<PathBuf>,
    port: u16,
    hot: Option<PathBuf>,
) -> Arc<Server> {
    genmubot_client_core::i18n::init(None);
    #[cfg(windows)]
    let executable = server::bundled_executable().unwrap_or_else(server::executable);
    #[cfg(not(windows))]
    let executable = server::executable();
    Arc::new(Server::start_with_local_chat_home(
        executable,
        port,
        profile.to_owned(),
        profile.join(".genmubot/app/rune-server.log"),
        genmubot_client_core::i18n::t("Genmubot 后台未能启动。", &[]),
        local_chat_home,
        hot,
    ))
}

fn read_onboarding_session_with(
    port: u16,
    backend: &Arc<Server>,
    session: u32,
    notify_moved: impl FnOnce(&str),
) -> (Option<Api>, genmubot_client_core::Reply) {
    let mut client = Api::new(port, backend.clone(), Some(session));
    let result = onboarding::session(&mut client);
    if let Some(to) = result
        .as_ref()
        .ok()
        .and_then(|value| value["moved_to"].as_str())
    {
        notify_moved(to);
    }
    (result.is_ok().then_some(client), result)
}

fn read_onboarding_session(
    port: u16,
    backend: &Arc<Server>,
    session: u32,
) -> (Option<Api>, genmubot_client_core::Reply) {
    read_onboarding_session_with(port, backend, session, crate::desktop::moved)
}

#[cfg(all(test, unix))]
fn run_with_backend(
    prefs: Preferences,
    port: u16,
    backend: Arc<Server>,
    receive: mpsc::Receiver<Command>,
    wake: Weak<mpsc::Sender<Command>>,
    control: super::lifecycle::Control,
    emit: Arc<dyn Fn(Event) + Send + Sync>,
) {
    run_with_backend_profile_and_hooks(
        prefs,
        None,
        port,
        backend,
        crate::hooks::default_hooks(),
        receive,
        wake,
        control,
        emit,
    );
}

#[allow(clippy::too_many_arguments)]
fn run_with_backend_profile_and_hooks(
    prefs: Preferences,
    profile: Option<PathBuf>,
    port: u16,
    backend: Arc<Server>,
    hooks: Arc<dyn crate::hooks::ClientHooks>,
    receive: mpsc::Receiver<Command>,
    wake: Weak<mpsc::Sender<Command>>,
    control: super::lifecycle::Control,
    emit: Arc<dyn Fn(Event) + Send + Sync>,
) {
    let emit = move |event| emit(event);
    let worker_id = {
        static NEXT_WORKER: AtomicU64 = AtomicU64::new(1);
        NEXT_WORKER.fetch_add(1, Ordering::Relaxed)
    };
    if let Err(error) = control.install(backend.clone()) {
        emit(Event::Status {
            ready: false,
            message: error,
        });
        return;
    }
    if control.is_quitting() {
        return;
    }
    let now = Instant::now();
    let mut worker = Worker {
        worker_id,
        hooks,
        prefs,
        profile,
        port,
        backend,
        receive,
        wake,
        control,
        emit,
        api: None,
        setup_api: None,
        setup_attempted: false,
        preparing_local_host: false,
        workbench_open: false,
        workbench: None,
        previous_state: None,
        selected: None,
        thread: None,
        chat_view: 0,
        selected_is_room: false,
        chat: Chat::default(),
        chat_poll: None,
        cache: ChatCache::default(),
        sending: None,
        after_send: VecDeque::new(),
        pending_reads: HashMap::new(),
        retries: HashMap::new(),
        create_attempt: None,
        next_lists: now,
        list_poll: None,
        cached_lists: None,
        onboarding_seed: None,
        pending_local_setup: false,
        list_connected: false,
        last_emitted_status: None,
        pending_list_domains: ListDomains::all(),
        pending_waiting_refresh: false,
        sync_wait_supported: true,
        sync_revisions: None,
        sync_waiter_bot: None,
        sync_waiter_chat_synced: false,
        sync_waiter_id: 0,
        sync_waiter_cancel: None,
        sync_waiter_desired_bot: None,
        sync_wait_rx: None,
        sync_wait_errors: 0,
        sync_wait_retry_at: None,
        next_chat: now,
        was_shown: true,
        mentions: None,
        next_mentions: now,
        list_failures: 0,
        chat_failures: 0,
        preference_failures: 0,
        pending_preferences: None,
        shared_snapshot: None,
        shared_values: json!({}),
        providers_watched: false,
        refresh_providers: false,
        cli_watch: CliStatusWatch::default(),
        last_cli_stages: None,
        poll_pool: WorkerPool::with_limit("rune-poll-", 6),
        fanout_pool: Arc::new(WorkerPool::with_limit("rune-fanout-", 4)),
        uploads: super::uploads::Uploads::new(),
        uploads_active_until: None,
        next_command: None,
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        next_swap: now,
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        retirement: None,
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        install_session: None,
    };
    worker.pending_local_setup = local_setup_unfinished(worker.profile.as_deref());
    worker.run();
    worker.shutdown();
}

fn local_setup_unfinished(profile: Option<&std::path::Path>) -> bool {
    profile.is_some_and(|profile| profile.join(SETUP_UNFINISHED).exists())
}

enum LoopStep {
    Poll,
    SkipPoll,
    Break,
}

pub(super) enum MutationLifecycle {
    None,
    MoveComputer(crate::bot_operations::BotAction),
    RetrySnapshot(Box<crate::composition::SendSnapshot>),
    CompleteSignOut,
    RestartSession,
    RunExt(Arc<dyn std::any::Any + Send + Sync>),
}

pub(crate) struct MutationContext<'a> {
    api: &'a Option<Api>,
    pub(super) session: u32,
    selected: Option<&'a str>,
    thread: Option<&'a str>,
    chat: &'a mut Chat,
    cache: &'a mut ChatCache,
    create_attempt: &'a mut Option<(String, String)>,
    providers_watched: &'a mut bool,
    refresh_providers: &'a mut bool,
    cli_watch: &'a mut CliStatusWatch,
    hooks: &'a dyn crate::hooks::ClientHooks,
    emit: &'a dyn Fn(Event),
    pub(super) lifecycle: MutationLifecycle,
}

impl<'a> MutationContext<'a> {
    pub(super) fn api(&self) -> Result<&'a Api, String> {
        mutation_api(self.api, self.session)
    }

    pub(super) fn emit(&self, event: Event) {
        (self.emit)(event);
    }

    pub(super) fn refresh_panel(&self, cache: impl Into<String>, fetch: &str) {
        let value = self.api().and_then(|c| c.get(fetch));
        self.emit(Event::PanelFor {
            session: self.session,
            path: cache.into(),
            value,
        });
    }

    pub(super) fn after_backup_imported(&mut self) {
        *self.chat = Chat::default();
        *self.cache = ChatCache::default();
        let backups = crate::view::panels::storage::BACKUPS;
        self.refresh_panel(backups, backups);
        self.refresh_panel("/settings", "/settings");
    }

    pub(super) fn defer(&mut self, lifecycle: MutationLifecycle) -> Result<UiApply, String> {
        self.lifecycle = lifecycle;
        Ok(UiApply::noop())
    }

    pub(super) fn run_mutate(&mut self, action: Action) -> Result<Value, String> {
        let api = mutation_api(self.api, self.session)?;
        mutate(api, action, self.selected, self.chat, self.create_attempt)
    }

    pub(super) fn close_thread(
        &mut self,
        target: &crate::composition::Conversation,
        confirmed: bool,
    ) -> Result<(), String> {
        let session = self.session;
        let scope = crate::model::AttachmentScope {
            session,
            bot: target.bot.clone(),
            thread: Some(target.thread.clone()),
            key: target.key(),
        };
        let api = mutation_api(self.api, session)?;
        let emit = self.emit;
        close_thread(
            api,
            target,
            confirmed,
            self.selected,
            self.thread,
            self.chat,
            |id, reply| {
                emit(Event::AttachmentRemoved {
                    scope: scope.clone(),
                    id,
                    reply,
                });
            },
        )?;
        self.cache.evict_thread(&target.bot, &target.thread);
        if self.selected == Some(target.bot.as_str()) {
            if self.thread == Some(target.thread.as_str()) {
                *self.chat = Chat::default();
            } else if let Some(threads) = self.chat.body["threads"].as_array_mut() {
                threads.retain(|tab| tab["id"] != target.thread);
                self.chat.live_etag = None;
            }
        }
        Ok(())
    }

    pub(super) fn finish_panel_mutation(
        &mut self,
        path: &'static str,
        result: &Result<Value, String>,
    ) -> bool {
        if (path == crate::view::panels::storage::PATH
            || Some(path) == self.hooks.policy().primary_server_path)
            && result
                .as_ref()
                .is_ok_and(|value| value["restart_required"] == true)
        {
            self.lifecycle = MutationLifecycle::RestartSession;
            return true;
        }
        if let Some(value) = panel_reply(path, result) {
            self.emit(Event::Panel {
                path: path.into(),
                value,
            });
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_provider(
        &mut self,
        id: String,
        operation: String,
        computer: Option<String>,
        code_job: Option<String>,
        read_back: String,
        shared_choices: bool,
        result: Result<Value, String>,
    ) -> Result<UiApply, String> {
        let session = self.session;
        match result {
            Ok(value) => {
                let new_vendor = operation == "vendor-save" && id == "new";
                let id = if operation == "vendor-save" {
                    value["id"].as_str().unwrap_or(&id).to_owned()
                } else {
                    id
                };
                *self.providers_watched = true;
                self.cli_watch.started(&read_back, &value, Instant::now());
                // Refresh through the existing node watch. Never put another computer's
                // CLI probe in the blocking mutation lane after a successful save.
                if self.cli_watch.page == read_back {
                    *self.refresh_providers = true;
                }
                let another_installation =
                    operation == "uninstall" && value["another_installation"] == true;
                Ok(UiApply::state(move |s| {
                    super::apply_provider_saved_with_notice(
                        s,
                        session,
                        id,
                        operation,
                        another_installation,
                        new_vendor,
                        computer,
                        code_job,
                    )
                }))
            }
            Err(error) => {
                if self.cli_watch.page == read_back
                    && (shared_choices || matches!(operation.as_str(), "logout" | "uninstall"))
                {
                    self.cli_watch.pending = None;
                    *self.refresh_providers = true;
                }
                Err(error)
            }
        }
    }

    pub(super) fn emit_team_reply(
        &self,
        reply: TeamReply,
        inline: bool,
        result: &Result<Value, String>,
    ) {
        let session = self.session;
        let (path, value) = match reply {
            TeamReply::Page(page) => (page.into(), result.clone()),
            TeamReply::Inline(path) => (path, result.clone()),
            TeamReply::WithTeamStatus(page) => {
                if result.is_ok()
                    && let Some(status) = self.hooks.policy().team_status_path
                {
                    self.refresh_panel(status, status);
                }
                (page.into(), result.clone())
            }
            TeamReply::ReloadOnError(path) => {
                let value = result.clone().or_else(|_| {
                    mutation_api(self.api, session).and_then(|client| client.get(&path))
                });
                (path, value)
            }
        };
        if team_reply_is_scoped(&path, inline) {
            self.emit(Event::PanelFor {
                session,
                path,
                value,
            });
        } else {
            self.emit(Event::Panel { path, value });
        }
    }
}

fn forget_replaced_turn(
    emit: &impl Fn(Event),
    client: &Api,
    scope: &Scope,
    task: &str,
) -> Result<(), String> {
    let forget = crate::composition::ForgetTurn::confirmed(scope.clone(), task, None)?;
    let mut request = forget.request(&forget.scope)?;
    // With every answer to the message: none comes back beside the one sent in its place.
    request.path.push_str("?all=true");
    forget.accepted(&composition_request(client, request)?)?;
    emit(Event::TurnForgot {
        scope: forget.scope,
        task: forget.task,
    });
    Ok(())
}

struct Worker<F> {
    worker_id: u64,
    hooks: Arc<dyn crate::hooks::ClientHooks>,
    prefs: Preferences,
    profile: Option<PathBuf>,
    port: u16,
    backend: Arc<Server>,
    receive: mpsc::Receiver<Command>,
    wake: Weak<mpsc::Sender<Command>>,
    control: super::lifecycle::Control,
    emit: F,
    api: Option<Api>,
    setup_api: Option<Api>,
    setup_attempted: bool,
    preparing_local_host: bool,
    workbench_open: bool,
    workbench: Option<WorkbenchConnection>,
    previous_state: Option<BackendState>,
    selected: Option<String>,
    thread: Option<String>,
    chat_view: u64,
    selected_is_room: bool,
    chat: Chat,
    chat_poll: Option<ChatPoll>,
    cache: ChatCache,
    sending: Option<SendPoll>,
    after_send: VecDeque<Command>,
    // Keep each displayed conversation until its primary acknowledges it. Switching tabs
    // while a list poll is in flight must not discard the previous tab's receipt.
    pending_reads: HashMap<(String, String), i64>,
    // Retry request IDs outlive tab switches; viewing another Bot must not mint a new
    // request ID for an uncertain retry of the same original entry.
    retries: HashMap<String, String>,
    create_attempt: Option<(String, String)>,
    next_lists: Instant,
    list_poll: Option<ListPoll>,
    cached_lists: Option<CachedLists>,
    onboarding_seed: Option<(Value, Vec<Value>)>,
    /// Set when first-time `Use This Device` (`Call::Select(None)`) triggers a backend restart
    /// so the post-restart session continues into `Phase::Models` and `Phase::Bot` instead of
    /// treating the brand-new primary as an already-set-up returning launch. Kept on disk
    /// (`SETUP_UNFINISHED`) until setup completes, so quitting halfway resumes it.
    pending_local_setup: bool,
    list_connected: bool,
    last_emitted_status: Option<(bool, String)>,
    pending_list_domains: ListDomains,
    pending_waiting_refresh: bool,
    sync_wait_supported: bool,
    sync_revisions: Option<SyncRevisions>,
    sync_waiter_bot: Option<String>,
    sync_waiter_chat_synced: bool,
    sync_waiter_id: u64,
    sync_waiter_cancel: Option<Arc<AtomicBool>>,
    sync_waiter_desired_bot: Option<Arc<Mutex<Option<String>>>>,
    sync_wait_rx: Option<mpsc::Receiver<SyncWaitMsg>>,
    sync_wait_errors: u32,
    sync_wait_retry_at: Option<Instant>,
    next_chat: Instant,
    was_shown: bool,
    // Comments in Company space that named this person: where the last one told was, `None`
    // until this workbench answered once.
    mentions: Option<i64>,
    next_mentions: Instant,
    list_failures: u32,
    chat_failures: u32,
    preference_failures: u32,
    pending_preferences: Option<(u32, Value, Instant)>,
    shared_snapshot: Option<Value>,
    shared_values: Value,
    providers_watched: bool,
    refresh_providers: bool,
    // The providers page's computer (work computers), and whether a sign-in or upgrade runs there:
    // another desktop's are not in the bootstrap, so its list is read again until done.
    cli_watch: CliStatusWatch,
    last_cli_stages: Option<String>,
    poll_pool: WorkerPool,
    fanout_pool: Arc<WorkerPool>,
    uploads: super::uploads::Uploads,
    uploads_active_until: Option<Instant>,
    next_command: Option<Command>,
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    next_swap: Instant,
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    retirement: Option<PendingRetirement>,
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    install_session: Option<u32>,
}

impl<F: Fn(Event) + Clone + Send + Sync + 'static> Worker<F> {
    /// Remembers, across launches, that this device became a new primary and its setup
    /// (models, look, main Bot) is not finished.
    fn set_local_setup(&mut self, unfinished: bool) {
        self.pending_local_setup = unfinished;
        if let Some(marker) = self.profile.as_deref().map(|p| p.join(SETUP_UNFINISHED)) {
            let _ = if unfinished {
                std::fs::write(marker, b"")
            } else {
                std::fs::remove_file(marker)
            };
        }
    }

    fn clear_snapshot(&self) {
        if let Some(profile) = self.profile.as_deref() {
            crate::snapshot::clear(profile);
        }
    }

    fn emit(&self, event: Event) {
        (self.emit)(event);
    }

    fn note_uploads_activity(&mut self) {
        self.uploads_active_until = Some(Instant::now() + Duration::from_secs(2));
    }

    fn spawn_ui(&mut self, work: impl FnOnce(&dyn Fn(UiApply)) -> UiApply + Send + 'static) {
        self.uploads.run_ui(self.wake.clone(), work);
        self.note_uploads_activity();
    }

    fn sync_wait_active(&self) -> bool {
        self.sync_wait_supported
            && self.sync_revisions.is_some()
            && self.sync_wait_errors < SYNC_WAIT_ERROR_THRESHOLD
    }

    fn stop_sync_waiter(&mut self) {
        if let Some(cancel) = self.sync_waiter_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.sync_waiter_desired_bot = None;
        self.sync_wait_rx = None;
        self.sync_waiter_bot = None;
        self.sync_waiter_chat_synced = false;
    }

    fn clear_etags(&mut self) {
        if let Some(cached) = &mut self.cached_lists {
            cached.bots_etag = None;
            cached.groups_etag = None;
            cached.islands_etag = None;
        }
        self.chat.live_etag = None;
        self.cache.clear_etags();
    }

    fn reset_sync_state(&mut self) {
        self.stop_sync_waiter();
        self.sync_wait_supported = true;
        self.sync_revisions = None;
        self.sync_wait_errors = 0;
        self.sync_wait_retry_at = None;
        self.cached_lists = None;
        self.clear_etags();
        self.onboarding_seed = None;
        self.last_emitted_status = None;
        self.pending_list_domains = ListDomains::all();
        self.pending_waiting_refresh = false;
    }

    fn ensure_sync_waiter(&mut self) {
        if !self.sync_wait_supported || self.cached_lists.is_none() {
            return;
        }
        if self
            .sync_wait_retry_at
            .is_some_and(|retry_at| Instant::now() < retry_at)
        {
            return;
        }
        self.sync_wait_retry_at = None;
        let Some(client) = self.api.clone() else {
            return;
        };
        if let Some(desired) = self.sync_waiter_desired_bot.as_ref() {
            let mut target = desired.lock().unwrap();
            if *target != self.selected {
                *target = self.selected.clone();
                self.sync_waiter_chat_synced = false;
            }
            return;
        }
        self.stop_sync_waiter();
        self.sync_waiter_id = self.sync_waiter_id.wrapping_add(1);
        let waiter_id = self.sync_waiter_id;
        let mut initial = self.sync_revisions.unwrap_or_default();
        // Start with chat=0 so the server reports the selected bot's baseline.
        initial.chat = 0;
        let desired_bot = Arc::new(Mutex::new(self.selected.clone()));
        let (tx, rx) = mpsc::channel();
        let cancel = spawn_sync_waiter(
            &client,
            waiter_id,
            desired_bot.clone(),
            initial,
            tx,
            self.wake.clone(),
        );
        self.sync_waiter_cancel = Some(cancel);
        self.sync_waiter_desired_bot = Some(desired_bot);
        self.sync_wait_rx = Some(rx);
        self.sync_waiter_bot = self.selected.clone();
        self.sync_waiter_chat_synced = false;
    }

    fn cap_fallback_deadlines(&mut self) {
        let now = Instant::now();
        self.next_lists = self.next_lists.min(now + Duration::from_millis(2500));
        self.next_chat = self.next_chat.min(now + Duration::from_millis(1300));
    }

    fn park_current_chat(&mut self, session: u32) {
        self.chat_poll = None;
        self.cache.park(
            session,
            &mut self.chat,
            self.selected.as_deref(),
            &self.thread,
        );
    }

    fn poll_sync_wait(&mut self) {
        let Some(client_session) = self.api.as_ref().and_then(Api::session) else {
            return;
        };
        let mut messages = Vec::new();
        if let Some(rx) = self.sync_wait_rx.as_ref() {
            while let Ok(msg) = rx.try_recv() {
                messages.push(msg);
            }
        }
        for msg in messages {
            match msg {
                SyncWaitMsg::Unsupported { waiter_id, session } => {
                    if waiter_id != self.sync_waiter_id || session != Some(client_session) {
                        continue;
                    }
                    self.sync_wait_supported = false;
                    self.sync_wait_retry_at = None;
                    self.stop_sync_waiter();
                    self.cap_fallback_deadlines();
                }
                SyncWaitMsg::Error { waiter_id, session } => {
                    if waiter_id != self.sync_waiter_id || session != Some(client_session) {
                        continue;
                    }
                    self.sync_wait_errors = self.sync_wait_errors.saturating_add(1);
                    if self.sync_wait_errors >= SYNC_WAIT_ERROR_THRESHOLD {
                        self.stop_sync_waiter();
                        self.sync_wait_retry_at = Some(Instant::now() + sync_wait_retry_cooldown());
                        self.cap_fallback_deadlines();
                    }
                }
                SyncWaitMsg::Update {
                    waiter_id,
                    session,
                    bot,
                    revs,
                } => {
                    if waiter_id != self.sync_waiter_id || session != Some(client_session) {
                        continue;
                    }
                    self.sync_wait_retry_at = None;
                    let recovered_from_error = self.sync_wait_errors > 0;
                    self.sync_wait_errors = 0;
                    let now = Instant::now();
                    if let Some(prev) = self.sync_revisions {
                        let d_boot = recovered_from_error || revs.boot != prev.boot;
                        let d_bots = recovered_from_error
                            || revs.bots != prev.bots
                            || revs.waiting != prev.waiting;
                        let d_groups = recovered_from_error || revs.groups != prev.groups;
                        let d_islands = recovered_from_error || revs.islands != prev.islands;
                        let d_prefs = recovered_from_error || revs.prefs != prev.prefs;
                        let bot_matches = bot == self.selected;
                        let adopted_bot_baseline = bot_matches
                            && (!self.sync_waiter_chat_synced || self.sync_waiter_bot != bot);
                        let d_chat = bot_matches
                            && (recovered_from_error
                                || adopted_bot_baseline
                                || revs.chat != prev.chat);
                        self.sync_revisions = Some(revs);
                        self.sync_waiter_bot = bot;
                        self.sync_waiter_chat_synced = bot_matches;
                        self.pending_list_domains.boot |= d_boot;
                        self.pending_list_domains.bots |= d_bots;
                        self.pending_list_domains.groups |= d_groups;
                        self.pending_list_domains.islands |= d_islands;
                        self.pending_list_domains.prefs |= d_prefs;
                        if d_boot || d_bots || d_groups || d_islands || d_prefs {
                            self.next_lists = now;
                        }
                        if recovered_from_error || revs.waiting != prev.waiting {
                            self.pending_waiting_refresh = true;
                        }
                        if d_chat {
                            self.next_chat = now;
                        }
                    } else {
                        let bot_matches = bot == self.selected;
                        self.sync_revisions = Some(revs);
                        self.sync_waiter_bot = bot;
                        self.sync_waiter_chat_synced = bot_matches;
                        // Run one confirming poll after adopting the initial baseline so any
                        // mutations between the initial reads and `/sync/wait` are never missed.
                        self.pending_list_domains = ListDomains::all();
                        self.next_lists = now;
                        if self.selected.is_some() {
                            self.next_chat = now;
                        }
                    }
                }
            }
        }
    }

    fn idle_wait_timeout(&self) -> Duration {
        let now = Instant::now();
        if self.uploads.has_pending_writes()
            || self.uploads_active_until.is_some_and(|until| until > now)
        {
            return Duration::from_millis(50);
        }
        if self.api.is_none() {
            return if self.backend.state() == BackendState::Starting {
                Duration::from_millis(10)
            } else {
                Duration::from_millis(500)
            };
        }
        if self.refresh_providers && self.cli_watch.pending.is_none() {
            return Duration::ZERO;
        }
        let mut timeout = Duration::from_millis(1000);
        let clamp = |timeout: &mut Duration, deadline: Instant| {
            *timeout = (*timeout).min(deadline.saturating_duration_since(now));
        };
        if let Some(at) = self.cli_watch.next(now) {
            clamp(&mut timeout, at);
        }
        if let Some((_, _, at)) = &self.pending_preferences {
            clamp(&mut timeout, *at + Duration::from_millis(500));
        }
        if self.list_poll.is_none() {
            clamp(&mut timeout, self.next_lists);
        }
        if self.selected.is_some() && self.chat_poll.is_none() {
            clamp(&mut timeout, self.next_chat);
        }
        if let Some(retry_at) = self.sync_wait_retry_at {
            clamp(&mut timeout, retry_at);
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        if let Some(pending) = &self.retirement {
            clamp(&mut timeout, pending.check_at);
        }
        timeout
    }

    fn invalidate_lists(&mut self) {
        if let Some(poll) = &mut self.list_poll {
            poll.lists_current = false;
        }
        self.onboarding_seed = None;
        self.pending_list_domains = ListDomains::all();
        self.next_lists = Instant::now();
    }

    fn reset_workbench_for_reopen(&mut self) {
        self.workbench_open = false;
        self.api = None;
        self.setup_api = None;
        self.setup_attempted = false;
        self.pending_preferences = None;
        self.shared_snapshot = None;
        self.list_connected = false;
        self.reset_sync_state();
    }

    fn restart_session(&mut self) {
        self.pending_preferences = None;
        self.shared_snapshot = None;
        self.api = None;
        self.list_connected = false;
        self.reset_sync_state();
        self.emit(Event::SessionReset);
        self.backend.restart();
    }

    fn finish_resume(&mut self) {
        if let Some(poll) = self.chat_poll.take() {
            match poll.read {
                ChatRead::MainAfterClosed(tab) => {
                    if let Some(bot) = self.selected.clone() {
                        self.emit(Event::MainAfterClosedTab {
                            view: self.chat_view,
                            bot,
                            tab,
                            result: Err("无法确认主对话，正在重新读取。".into()),
                        });
                    }
                }
                ChatRead::Older(Some((location, serial))) => {
                    self.emit(Event::SearchPage {
                        location,
                        serial,
                        reply: Err("搜索结果无法读取，请重试。".into()),
                    });
                }
                ChatRead::Live { .. } | ChatRead::Older(None) => {}
            }
        }
        self.list_poll = None;
        self.list_failures = 0;
        self.chat_failures = 0;
        self.reset_sync_state();
        self.next_lists = Instant::now();
        self.next_chat = Instant::now();
    }

    fn run(&mut self) {
        loop {
            if self.control.is_quitting() {
                break;
            }
            if self.backend.finish_resume() {
                self.finish_resume();
            }
            let state = self.backend.state();
            self.sync_backend_state(&state);
            self.clear_if_disconnected();
            self.poll_sending();
            self.poll_initial_onboarding(&state);
            self.drain_uploads();
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            if self.poll_pending_retirement(&state) {
                continue;
            }
            let command = self.next_pending_command();
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            let queue_idle = matches!(command, Err(mpsc::RecvTimeoutError::Timeout));
            match self.dispatch_command(command) {
                LoopStep::Break => break,
                LoopStep::SkipPoll => continue,
                LoopStep::Poll => {}
            }
            if self.backend.resume_pending() {
                continue;
            }
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            if self.install_session.is_some() {
                continue;
            }
            self.flush_pending_preferences();
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            if self.poll_retirement_offer(queue_idle) {
                continue;
            }
            if self.api.is_none() {
                continue;
            }
            // Shown again: read now, not when the hidden pace comes round.
            let shown = crate::desktop::shown();
            if shown && !self.was_shown {
                self.pending_list_domains = ListDomains::all();
                self.next_lists = Instant::now();
                self.next_chat = Instant::now();
                ChatPoll::discard_live(&mut self.chat_poll);
            }
            self.was_shown = shown;
            self.poll_sync_wait();
            if self.poll_lists() {
                continue;
            }
            self.ensure_sync_waiter();
            self.poll_chat(shown);
            self.poll_providers_refresh();
        }
    }

    fn sync_backend_state(&mut self, state: &BackendState) {
        if self.previous_state.as_ref() == Some(state) {
            return;
        }
        self.previous_state = Some(state.clone());
        if self.workbench_open {
            self.emit(Event::Onboarding(SetupResponse::Opening));
        }
        self.reset_workbench_for_reopen();
        self.list_failures = 0;
        self.chat_failures = 0;
        self.preference_failures = 0;
        self.last_cli_stages = None;
        self.cli_watch.clear();
        self.refresh_providers = self.providers_watched;
        self.emit(Event::SessionReset);
        #[cfg(any(target_os = "ios", target_os = "android"))]
        if let BackendState::Failed(message) = state {
            self.emit(Event::Fatal(message.clone()));
        }
        self.emit(Event::Status {
            ready: false,
            message: match state {
                BackendState::Starting => "正在启动 Genmubot…".into(),
                BackendState::Failed(message) | BackendState::Maintenance(message) => {
                    message.clone()
                }
                BackendState::Ready(_) => "正在连接 Genmubot…".into(),
            },
        });
        let setup_error = match state {
            BackendState::Maintenance(message) => Some(message),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            BackendState::Failed(message) => Some(message),
            _ => None,
        };
        if let Some(message) = setup_error {
            self.emit(Event::Onboarding(SetupResponse::Session(
                None,
                Err(message.clone()),
                true,
            )));
        }
    }

    fn clear_if_disconnected(&mut self) {
        if self.api.is_none() {
            // Workbench handoffs and sign-out may leave the same backend generation running.
            self.stop_sync_waiter();
            self.list_poll = None;
            self.chat_poll = None;
            give_back(&self.emit, self.sending.take());
            self.after_send.clear();
            self.chat = Chat::default();
            self.pending_reads.clear();
            self.cache = ChatCache::default();
            self.clear_etags();
            self.selected_is_room = false;
        }
    }

    fn poll_sending(&mut self) {
        let Some(reply) = self.sending.as_ref().and_then(SendPoll::reply) else {
            return;
        };
        self.complete_send(reply);
    }

    fn complete_send(&mut self, reply: Result<SendReceipt, String>) {
        let send = self.sending.take().unwrap();
        if reply.is_ok()
            && let Some(request_id) = send.request_id.as_deref()
        {
            self.retries.retain(|_, id| id != request_id);
        }
        if mutation_api(&self.api, send.scope.session).is_ok() {
            let active_conversation = self.selected.as_deref()
                == Some(send.scope.conversation.bot.as_str())
                && self.thread.as_deref().unwrap_or_default() == send.scope.conversation.thread;
            if active_conversation
                && let (Ok(receipt), Some(snapshot)) = (&reply, send.snapshot.as_ref())
                && self.chat.hydrate_sent(
                    &send.scope.conversation,
                    self.selected_is_room,
                    &send.origin,
                    snapshot,
                    receipt,
                )
            {
                let bot = send.scope.conversation.bot.clone();
                self.emit(Event::ChatPrepared {
                    view: self.chat_view,
                    bot: bot.clone(),
                    thread: self.thread.clone(),
                    prepared: Box::new(self.chat.prepare(
                        &bot,
                        self.thread.as_deref(),
                        self.selected_is_room,
                    )),
                });
            }
            finish_send(&self.emit, send.operation, send.sent, send.unsent, reply);
            self.invalidate_lists();
            if active_conversation {
                ChatPoll::discard_live(&mut self.chat_poll);
                self.next_chat = Instant::now();
            }
        } else {
            give_back(&self.emit, Some(send));
        }
    }

    /// A freshly signed-in viewer may need to reopen as a local host. If verifying
    /// its role still fails after that restart, leave Retry available instead of looping.
    fn needs_host_restart(&mut self, result: &mut genmubot_client_core::Reply) -> bool {
        let requested = result.as_ref().is_ok_and(|v| v["restart_required"] == true);
        if requested && self.preparing_local_host {
            *result = Err(genmubot_client_core::i18n::t("后台未启动，请重试。", &[]));
            self.preparing_local_host = false;
            return false;
        }
        self.preparing_local_host = requested;
        requested
    }

    fn poll_initial_onboarding(&mut self, state: &BackendState) {
        if let BackendState::Ready(session) = *state
            && !self.workbench_open
            && !self.setup_attempted
        {
            self.setup_attempted = true;
            let (client, mut result) = read_onboarding_session(self.port, &self.backend, session);
            if self.needs_host_restart(&mut result) {
                self.restart_session();
                return;
            }
            self.setup_api = client;
            let restore = !self.pending_local_setup;
            self.emit(Event::Onboarding(SetupResponse::Session(
                Some(session),
                result,
                restore,
            )));
        }
    }

    fn drain_uploads(&mut self) {
        let mut invalidated_lists = false;
        let mut invalidated_chat = false;
        let mut drained = false;
        self.uploads.drain(|event| {
            drained = true;
            if let Event::BotOperation {
                action,
                move_receipt: Some((session, _)),
                ..
            } = &event
            {
                if mutation_api(&self.api, *session).is_err() {
                    return;
                }
                invalidated_lists = true;
                if action.0.target_bot() == self.selected.as_deref() {
                    invalidated_chat = true;
                }
            }
            (self.emit)(event);
        });
        if drained {
            self.note_uploads_activity();
        }
        if invalidated_lists {
            self.invalidate_lists();
        }
        if invalidated_chat {
            self.next_chat = Instant::now();
        }
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn poll_pending_retirement(&mut self, state: &BackendState) -> bool {
        // A hot update that did not start here is not staged or offered again.
        if let Some(refused) = self.backend.take_refused() {
            self.control.backend_taken(&refused);
            if let Some((folder, name)) = refused
                .parent()
                .and_then(|folder| Some((folder, folder.file_name()?.to_str()?)))
            {
                let _ = std::fs::write(folder.with_file_name("backend-refused"), name);
            }
        }
        // Check the original session even after the offer disappears. A status check
        // cannot retire a live child, so queued commands can still run after a lost reply.
        if let Some(pending) = &mut self.retirement {
            if !pending.client.is_current() {
                self.retirement = None;
            } else if self.sending.is_none()
                && self.after_send.is_empty()
                && Instant::now() >= pending.check_at
            {
                pending.check_at = Instant::now() + Duration::from_secs(30);
                let retired = retirement_status(&pending.client, true);
                if retired == Some(true) {
                    let pending = self.retirement.take().unwrap();
                    let can_install = if matches!(pending.intent, Retirement::Install) {
                        self.next_command = self.receive.try_recv().ok();
                        self.next_command.is_none()
                            && self.pending_preferences.is_none()
                            && !self.uploads.has_pending_writes()
                    } else {
                        false
                    };
                    self.install_session = finish_retirement(
                        pending.intent,
                        &pending.client,
                        &self.backend,
                        &self.control,
                        &self.emit,
                        can_install,
                    );
                    return true;
                }
                // The first request may still be in flight, even after a live status.
                pending.taking_work = retired == Some(false);
            }
        }
        if self
            .install_session
            .is_some_and(|session| *state != BackendState::Ready(session))
        {
            self.install_session = None;
        }
        false
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn poll_retirement_offer(&mut self, queue_idle: bool) -> bool {
        if queue_idle
            && self.pending_preferences.is_none()
            && !self.uploads.has_pending_writes()
            && self.sending.is_none()
            && Instant::now() >= self.next_swap
            && self
                .retirement
                .as_ref()
                .is_none_or(|pending| pending.taking_work)
            && let Some(client) = self.api.as_ref().or(self.setup_api.as_ref())
            && let Some(intent) = Retirement::offered(&self.control)
        {
            self.next_swap = Instant::now() + Duration::from_secs(30);
            match retirement_status(client, false) {
                Some(true) => {
                    self.retirement = None;
                    let can_install = if matches!(intent, Retirement::Install) {
                        self.next_command = self.receive.try_recv().ok();
                        self.next_command.is_none()
                    } else {
                        false
                    };
                    self.install_session = finish_retirement(
                        intent,
                        client,
                        &self.backend,
                        &self.control,
                        &self.emit,
                        can_install,
                    );
                    return true;
                }
                Some(false) => {}
                None => {
                    self.retirement = Some(PendingRetirement {
                        intent,
                        client: client.clone(),
                        check_at: Instant::now(),
                        taking_work: false,
                    });
                    return true;
                }
            }
        }
        false
    }

    fn next_pending_command(&mut self) -> Result<Command, mpsc::RecvTimeoutError> {
        self.next_command
            .take()
            .or_else(|| {
                if self.sending.is_none() {
                    self.after_send.pop_front()
                } else {
                    None
                }
            })
            .map(Ok)
            .unwrap_or_else(|| self.receive.recv_timeout(self.idle_wait_timeout()))
    }

    fn dispatch_command(&mut self, command: Result<Command, mpsc::RecvTimeoutError>) -> LoopStep {
        match command {
            Ok(Command::Quit) | Err(mpsc::RecvTimeoutError::Disconnected) => LoopStep::Break,
            // Acceptance chooses the model and consumes draft attachments. Keep those
            // writes ordered with sends while reads and navigation continue.
            Ok(Command::Send { .. } | Command::Attachment(Action::RemoveAttachment { .. }))
                if self.sending.is_some() =>
            {
                self.after_send.push_back(command.unwrap());
                LoopStep::Poll
            }
            Ok(command @ Command::Mutation { .. })
                if self.sending.is_some()
                    && matches!(&command, Command::Mutation { job, .. } if job.orders_after_send) =>
            {
                self.after_send.push_back(command);
                LoopStep::Poll
            }
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            Ok(Command::RestartAfterInstall(session)) => {
                if self.install_session == Some(session)
                    && self.backend.state() == BackendState::Ready(session)
                {
                    if let Some((draft_session, value, _)) = self.pending_preferences.take()
                        && draft_session == session
                        && let Some(workbench) = &self.workbench
                        && let Err(error) = self.prefs.save_snapshot(&workbench.scope, &value)
                    {
                        self.emit(unsaved_preferences(error));
                    }
                    self.backend.restart();
                    self.install_session = None;
                }
                LoopStep::SkipPoll
            }
            Ok(Command::Resume | Command::Wake) => LoopStep::Poll, // Wake the worker; the signal lives outside the queue.
            Ok(Command::Async(job)) => {
                let client = mutation_api(&self.api, job.session).cloned();
                self.spawn_ui(move |emit| (job.run)(client, emit));
                LoopStep::Poll
            }
            Ok(Command::Onboarding(request)) => self.handle_onboarding(request),
            Ok(Command::Preferences { session, value }) => {
                if self
                    .api
                    .as_ref()
                    .is_some_and(|api| api.session() == Some(session) && api.is_current())
                    && self.workbench.is_some()
                {
                    stage_preferences(
                        &mut self.pending_preferences,
                        &mut self.shared_snapshot,
                        &self.shared_values,
                        session,
                        value,
                        Instant::now(),
                    );
                }
                LoopStep::Poll
            }
            Ok(Command::OpenDocument {
                session,
                path,
                name,
            }) => {
                // Known limit: an unready backend drops the request; opening it again retries.
                if let Ok(api) = mutation_api(&self.api, session) {
                    let emit = self.emit.clone();
                    let on_news: Arc<dyn Fn() + Send + Sync> =
                        Arc::new(move || emit(Event::DocumentChanged));
                    let link = genmubot_client_core::live::Link::open_with_wake(
                        api.clone(),
                        &path,
                        &name,
                        on_news,
                    );
                    self.emit(Event::DocumentOpened {
                        session,
                        path,
                        link: Arc::new(link),
                    });
                }
                LoopStep::Poll
            }
            Ok(Command::Attachment(action)) => {
                let Some(session) = action.attachment_session() else {
                    return LoopStep::SkipPoll;
                };
                self.uploads
                    .submit(action, mutation_api(&self.api, session).cloned());
                self.note_uploads_activity();
                LoopStep::Poll
            }
            Ok(Command::Send {
                origin,
                operation,
                session,
                bot,
                thread: tab,
                key,
                sent,
                attachment_ids,
                snapshot,
                body,
            }) => {
                self.handle_send(
                    origin,
                    operation,
                    session,
                    bot,
                    tab,
                    key,
                    sent,
                    attachment_ids,
                    snapshot,
                    body,
                );
                LoopStep::Poll
            }
            Ok(Command::Mutation {
                operation,
                session,
                job,
                ..
            }) => self.run_mutation_job(operation, session, job),
            Ok(Command::ChatShown {
                session,
                bot,
                point,
            }) => {
                if mutation_api(&self.api, session).is_ok() {
                    self.pending_reads
                        .entry((bot, point.tab))
                        .and_modify(|cursor| *cursor = (*cursor).max(point.cursor))
                        .or_insert(point.cursor);
                    self.pending_list_domains.bots = true;
                    self.next_lists = Instant::now();
                }
                LoopStep::Poll
            }
            Ok(Command::Action(action)) => {
                let (session, action) = match action {
                    Action::Scoped { session, action } => {
                        if mutation_api(&self.api, session).is_err() {
                            return LoopStep::SkipPoll;
                        }
                        (session, *action)
                    }
                    _ => return LoopStep::SkipPoll,
                };
                self.handle_action(session, action)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => LoopStep::Poll,
        }
    }

    fn handle_onboarding(&mut self, request: SetupRequest) -> LoopStep {
        match request {
            SetupRequest::Session { restore } => {
                // Foreground recovery may have completed while Retry was queued.
                #[cfg(any(target_os = "ios", target_os = "android"))]
                if restore && self.setup_api.as_ref().is_some_and(Api::is_current) {
                    return LoopStep::SkipPoll;
                }
                self.workbench_open = false;
                self.setup_attempted = true;
                self.api = None;
                self.pending_preferences = None;
                self.shared_snapshot = None;
                self.reset_sync_state();
                self.emit(Event::SessionReset);
                let (session, mut result) = match self.backend.state() {
                    BackendState::Ready(session) => {
                        let (client, result) =
                            read_onboarding_session(self.port, &self.backend, session);
                        self.setup_api = client;
                        (Some(session), result)
                    }
                    BackendState::Maintenance(_) => {
                        self.backend.restart();
                        return LoopStep::SkipPoll;
                    }
                    // Retry starts it again. With nothing to start, the reason stays on screen.
                    BackendState::Failed(message) => {
                        self.backend.restart();
                        if matches!(self.backend.state(), BackendState::Failed(_)) {
                            (None, Err(message))
                        } else {
                            // The next pass reports whatever the new start came to, even the
                            // same failure again.
                            self.previous_state = None;
                            return LoopStep::SkipPoll;
                        }
                    }
                    BackendState::Starting => (
                        None,
                        Err(genmubot_client_core::i18n::t("后台未启动，请重试。", &[])),
                    ),
                };
                if self.needs_host_restart(&mut result) {
                    self.restart_session();
                    return LoopStep::SkipPoll;
                }
                self.emit(Event::Onboarding(SetupResponse::Session(
                    session,
                    result,
                    restore && !self.pending_local_setup,
                )));
                LoopStep::Poll
            }
            SetupRequest::Call { session, call } => {
                if let Some(client) = self
                    .setup_api
                    .as_mut()
                    .filter(|api| api.session() == Some(session))
                {
                    let local_activate = matches!(call, onboarding::Call::Select(None));
                    let (kind, result) = call.run(client, self.hooks.as_ref());
                    if result
                        .as_ref()
                        .is_ok_and(|value| value["restart_required"] == true)
                        || (result.is_ok() && matches!(kind, onboarding::Kind::SignOut))
                    {
                        if result.is_ok() && matches!(kind, onboarding::Kind::SignOut) {
                            self.set_local_setup(false);
                            self.clear_snapshot();
                        } else if local_activate {
                            self.set_local_setup(true);
                        }
                        self.restart_session();
                        return LoopStep::SkipPoll;
                    }
                    self.emit(Event::Onboarding(SetupResponse::Call(kind, result)));
                }
                LoopStep::Poll
            }
            SetupRequest::Complete {
                session,
                bot,
                preserve_navigation,
            } => self.complete_onboarding(session, bot, preserve_navigation),
        }
    }

    fn complete_onboarding(
        &mut self,
        session: u32,
        bot: String,
        preserve_navigation: bool,
    ) -> LoopStep {
        let Some(mut client) = self
            .setup_api
            .clone()
            .filter(|api| api.session() == Some(session))
        else {
            return LoopStep::SkipPoll;
        };
        let result = (|| {
            let boot = client.connect()?;
            let owner = boot.str_nonempty("owner").ok_or("主服务器未返回账号。")?;
            let primary = boot.str_nonempty("primary").ok_or("主服务器未返回身份。")?;
            // A team workbench belongs to the person it serves, including when
            // an administrator or another member is using it under delegation.
            let workbench_id = if boot["team"].is_null() {
                primary.to_owned()
            } else {
                let team = boot["team"]
                    .str_nonempty("company")
                    .ok_or("主服务器未返回身份。")?;
                let user = boot["team"]
                    .str_nonempty("user")
                    .ok_or("主服务器未返回身份。")?;
                format!("team:{team}/{user}")
            };
            let current = WorkbenchConnection {
                scope: PreferenceScope {
                    owner: owner.into(),
                    primary: workbench_id,
                },
                connection: primary.into(),
            };
            let shared = client.desktop_preferences()?;
            if let Err(error) = self.prefs.reload() {
                report_unread_preferences(&self.emit, error);
                self.prefs = Preferences::default();
            }
            let mut restored = self.prefs.navigation(&current.scope);
            if let (Some(restored), Some(shared)) = (restored.as_object_mut(), shared.as_object()) {
                restored.extend(shared.clone());
                if !shared.contains_key("colourTheme")
                    && let Some(theme) = self.prefs.local_colour_theme(&current.scope)
                {
                    restored.insert("colourTheme".into(), json!(theme));
                }
            }
            if let Some(owner_bar) = self.prefs.look().get("ownerBar").cloned()
                && let Some(restored) = restored.as_object_mut()
            {
                restored.insert("ownerBar".into(), owner_bar);
            }
            if let Some(hidden) = self.prefs.look().get("usageEdgeHidden").cloned()
                && let Some(restored) = restored.as_object_mut()
            {
                restored.insert("usageEdgeHidden".into(), hidden);
            }
            let mut available = client.get("/bots")?;
            let navigation = restored_navigation(&restored, &available, &bot, preserve_navigation);
            restored["selected"] = json!(navigation.0);
            restored["selectionCleared"] = json!(navigation.0.is_none());
            if !preserve_navigation && let Some(threads) = restored["threadOf"].as_object_mut() {
                threads.remove(&bot);
            }
            let client = client.renew_session()?;
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            if let Some(pending) = &mut self.retirement {
                // Onboarding renews the API session without replacing the child.
                pending.client = client.clone();
            }
            let connected = client.session().ok_or("主服务器会话已结束。")?;
            self.previous_state = Some(BackendState::Ready(connected));
            self.pending_reads.clear();
            let same_workbench = self.workbench.as_ref() == Some(&current);
            if !same_workbench {
                self.retries.clear();
                self.create_attempt = None;
                self.cli_watch = CliStatusWatch::default();
                self.providers_watched = false;
                self.refresh_providers = false;
                self.last_cli_stages = None;
            }
            if let Some(language) = shared["language"].as_str() {
                genmubot_client_core::i18n::set_language(language);
            }
            self.shared_values = shared;
            self.shared_snapshot = None;
            self.pending_preferences = None;
            // Give back an in-flight replacement only when reconnecting to the same
            // workbench, before SessionReset/Preferences so saved(state) keeps it;
            // switching workbenches drops it so no text leaks across accounts.
            if same_workbench {
                give_back(&self.emit, self.sending.take());
            } else {
                let _ = self.sending.take();
            }
            self.emit(Event::SessionReset);
            self.emit(Event::ContentSession(super::CapturedApi(client.clone())));
            self.emit(Event::Connected(connected));
            self.emit(Event::Preferences {
                session: connected,
                scope: current.scope.clone(),
                connection: current.connection.clone(),
                value: restored,
            });
            self.workbench = Some(current);
            self.workbench_open = true;
            self.list_poll = None;
            self.chat_poll = None;
            self.reset_sync_state();
            self.after_send.clear();
            self.api = Some(client);
            // Another workbench or account starts from where its own mentions are.
            self.mentions = None;
            self.next_mentions = Instant::now();
            self.selected = navigation.0;
            self.thread = navigation.1;
            self.chat = Chat::default();
            self.cache = ChatCache::default();
            if let Some(Value::Array(bots)) = available
                .as_object_mut()
                .and_then(|object| object.remove("bots"))
            {
                self.cache
                    .update(Some(connected), &boot, &bots, self.selected.as_deref());
                self.onboarding_seed = Some((boot, bots));
            }
            self.selected_is_room = self
                .selected
                .as_deref()
                .is_some_and(|id| self.cache.room(id));
            self.next_lists = Instant::now();
            self.next_chat = Instant::now();
            Ok(())
        })();
        if result.is_ok() && self.pending_local_setup {
            self.set_local_setup(false);
        }
        self.emit(Event::Onboarding(SetupResponse::Finished(result)));
        LoopStep::Poll
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_send(
        &mut self,
        origin: SendOrigin,
        operation: u64,
        session: u32,
        bot: String,
        tab: Option<String>,
        key: String,
        sent: String,
        attachment_ids: Vec<String>,
        snapshot: crate::composition::SendSnapshot,
        body: Value,
    ) {
        let scope = snapshot.scope.clone();
        let unsent_text = snapshot.original_text.clone();
        let unsent_refs = snapshot.references.clone();
        let replaces = snapshot.replaces.clone();
        let unsent = || Event::Unsent {
            scope: scope.clone(),
            text: unsent_text.clone(),
            references: unsent_refs.clone(),
        };
        let hydration_snapshot = snapshot.clone();
        let mut sent_event = Some(match &origin {
            SendOrigin::Composer
            | SendOrigin::QueuedComposer
            | SendOrigin::FollowUpComposer(_)
            | SendOrigin::SupplementComposer(_) => Event::Sent {
                key,
                sent,
                attachment_ids,
                snapshot: Box::new(snapshot),
            },
            SendOrigin::Widget => Event::WidgetSent {
                scope: snapshot.scope,
                key,
                task_id: None,
            },
        });
        let mut forgot = false;
        let start = mutation_api(&self.api, session).and_then(|client| {
            if let Some(task) = replaces.as_ref() {
                forget_replaced_turn(&self.emit, client, &scope, task)?;
                forgot = true;
            }
            let request = HttpAction {
                path: format!("/bots/{}/messages", encode(&bot)),
                scope: Scope::new(session, bot, tab.as_deref()),
                method: Method::Post,
                body: Some(body),
            };
            Ok(SendPoll::start(
                &self.poll_pool,
                client,
                origin,
                Some(hydration_snapshot),
                operation,
                request,
                sent_event.take(),
                forgot.then(unsent),
                self.wake.clone(),
            ))
        });
        match start {
            Ok(send) => self.sending = Some(send),
            Err(error) => finish_send(
                &self.emit,
                operation,
                sent_event,
                forgot.then(unsent),
                Err(error),
            ),
        }
    }

    fn handle_retry_snapshot(
        &mut self,
        operation: u64,
        session: u32,
        snapshot: crate::composition::SendSnapshot,
    ) {
        let unsent = || Event::Unsent {
            scope: snapshot.scope.clone(),
            text: snapshot.original_text.clone(),
            references: snapshot.references.clone(),
        };
        let mut forgot = false;
        let start = mutation_api(&self.api, session).and_then(|client| {
            let boot = self
                .cached_lists
                .as_ref()
                .map_or(&Value::Null, |lists| &lists.boot);
            let (delete, answer_of) = replaced_turn(&snapshot, boot);
            if let Some(task) = delete {
                forget_replaced_turn(&self.emit, client, &snapshot.scope, task)?;
                forgot = true;
            }
            let mut request = retry_request(&snapshot, &mut self.retries)?;
            if let Some(body) = &mut request.body {
                crate::capabilities::adapt_widget_reply(body, boot);
                if let Some(task) = answer_of {
                    body["answer_of"] = task.into();
                }
            }
            Ok(SendPoll::start(
                &self.poll_pool,
                client,
                SendOrigin::Composer,
                None,
                operation,
                request,
                None,
                forgot.then(unsent),
                self.wake.clone(),
            ))
        });
        match start {
            Ok(send) => self.sending = Some(send),
            Err(error) => finish_send(&self.emit, operation, None, forgot.then(unsent), Err(error)),
        }
    }

    fn flush_pending_preferences_for_mutation(&mut self, session: u32) -> Result<(), String> {
        let _ = mutation_api(&self.api, session)?;
        if let Some((saved_session, value, _)) = self.pending_preferences.take() {
            if saved_session != session {
                return Err("后台已经重启，请检查当前状态后手动重试。".into());
            }
            save_preferences(
                &mut self.prefs,
                &self.api,
                session,
                self.workbench.as_ref().map(|workbench| &workbench.scope),
                &mut self.shared_snapshot,
                &mut self.shared_values,
                value,
            )?;
        }
        Ok(())
    }

    fn run_ext_mutation(
        &mut self,
        operation: u64,
        session: u32,
        payload: Arc<dyn std::any::Any + Send + Sync>,
    ) {
        let api = mutation_api(&self.api, session).cloned();
        let hooks = Arc::clone(&self.hooks);
        let emit_hook = self.emit.clone();
        let mut emit = move |event: crate::hooks::HookEvent| emit_hook(event.into());
        let mut flush = || self.flush_pending_preferences_for_mutation(session);
        let (handled, effect) = {
            let api_ref = api.as_ref().map_err(Clone::clone);
            let mut ctx = crate::hooks::WorkerMutationContext::new(
                api_ref, operation, session, &mut emit, &mut flush,
            );
            let handled = hooks.runtime().handle_worker_mutation(&mut ctx, payload);
            (handled, ctx.effect)
        };
        if !handled {
            self.emit(Event::Finished {
                operation,
                reply: Err("这个操作尚未接通。".into()),
            });
            return;
        }
        match effect {
            crate::hooks::WorkerMutationEffect::None => {}
            crate::hooks::WorkerMutationEffect::InvalidateLists => {
                self.pending_list_domains = ListDomains::all();
                self.next_lists = Instant::now();
                self.next_chat = Instant::now();
            }
            crate::hooks::WorkerMutationEffect::RestartSession => {
                self.restart_session();
            }
            crate::hooks::WorkerMutationEffect::SwitchWorkbench {
                restart_backend,
                warning,
            } => {
                self.emit(Event::Ui(UiApply::state(|state| {
                    super::reset_for_workbench_switch(state);
                    true
                })));
                self.reset_workbench_for_reopen();
                self.emit(Event::Onboarding(SetupResponse::Opening));
                self.emit(Event::SessionReset);
                if let Some(warning) = warning {
                    self.emit(Event::Warning(warning));
                }
                if restart_backend {
                    self.backend.restart();
                }
            }
        }
    }

    fn run_mutation_job(&mut self, operation: u64, session: u32, job: MutationJob) -> LoopStep {
        if job.invalidate_in_flight_lists
            && let Some(poll) = &mut self.list_poll
        {
            poll.lists_current = false;
        }
        let (outcome, lifecycle) = if job.flush_preferences_first
            && let Err(error) = self.flush_pending_preferences_for_mutation(session)
        {
            if job.sign_out {
                self.emit(Event::SignOutFinished(false));
            }
            (Err(error), MutationLifecycle::None)
        } else {
            let emit_fn = self.emit.clone();
            let emit_dyn: &dyn Fn(Event) = &move |event| emit_fn(event);
            let mut ctx = MutationContext {
                api: &self.api,
                session,
                selected: self.selected.as_deref(),
                thread: self.thread.as_deref(),
                chat: &mut self.chat,
                cache: &mut self.cache,
                create_attempt: &mut self.create_attempt,
                providers_watched: &mut self.providers_watched,
                refresh_providers: &mut self.refresh_providers,
                cli_watch: &mut self.cli_watch,
                hooks: self.hooks.as_ref(),
                emit: emit_dyn,
                lifecycle: MutationLifecycle::None,
            };
            let outcome = (job.execute)(&mut ctx);
            (outcome, ctx.lifecycle)
        };
        match lifecycle {
            MutationLifecycle::MoveComputer(action) => {
                self.uploads.move_computer(
                    mutation_api(&self.api, session).cloned(),
                    session,
                    operation,
                    action,
                );
                self.note_uploads_activity();
                return LoopStep::SkipPoll;
            }
            MutationLifecycle::RetrySnapshot(snapshot) => {
                self.handle_retry_snapshot(operation, session, *snapshot);
                return LoopStep::Poll;
            }
            MutationLifecycle::CompleteSignOut => {
                self.clear_snapshot();
                self.reset_workbench_for_reopen();
                self.emit(Event::SignOutFinished(true));
                self.emit(Event::Onboarding(SetupResponse::Opening));
                self.emit(Event::SessionReset);
                self.backend.restart();
                return LoopStep::SkipPoll;
            }
            MutationLifecycle::RestartSession => {
                self.restart_session();
                return LoopStep::SkipPoll;
            }
            MutationLifecycle::RunExt(payload) => {
                self.run_ext_mutation(operation, session, payload);
                return LoopStep::SkipPoll;
            }
            MutationLifecycle::None => {}
        }
        match outcome {
            Ok(apply) if job.after_finished => {
                self.emit(Event::Finished {
                    operation,
                    reply: Ok(()),
                });
                if !apply.is_noop() {
                    self.emit(Event::Ui(apply));
                }
            }
            Ok(apply) => {
                if !apply.is_noop() {
                    self.emit(Event::Ui(apply));
                }
                self.emit(Event::Finished {
                    operation,
                    reply: Ok(()),
                });
            }
            Err(error) => {
                self.emit(Event::Finished {
                    operation,
                    reply: Err(error),
                });
            }
        }
        let now = Instant::now();
        if job.refresh.lists {
            self.pending_list_domains = ListDomains::all();
            self.next_lists = now;
        }
        if job.refresh.chat {
            self.next_chat = now;
        }
        if job.refresh.waiting {
            self.pending_waiting_refresh = true;
        }
        if job.poll_after {
            LoopStep::Poll
        } else {
            LoopStep::SkipPoll
        }
    }

    fn handle_action(&mut self, session: u32, action: Action) -> LoopStep {
        match action {
            Action::BotOperation(action) => {
                let result = match self.api.as_ref().filter(|api| api.is_current()) {
                    Some(api) if !action.is_mutation() => {
                        crate::bot_operations::execute(api, &action)
                    }
                    _ => Err(crate::bot_operations::BotError {
                        message: "后台尚未连接或操作未经过确认。".into(),
                        mutation_attempted: false,
                        readback: None,
                    }),
                };
                self.emit(Event::BotOperation {
                    action: super::CapturedBotAction(action),
                    result,
                    move_receipt: None,
                });
            }
            Action::SelectBot(id, tab, view) => {
                self.park_current_chat(session);
                self.selected_is_room = self.cache.room(&id);
                self.chat = self.cache.unpark(session, &id, &tab, view, &self.emit);
                self.selected = Some(id);
                self.thread = tab;
                self.chat_view = view;
                self.chat_failures = 0;
                self.next_chat = Instant::now();
                if !self.sync_wait_active() || self.cached_lists.is_none() {
                    self.pending_list_domains = ListDomains::all();
                    self.next_lists = Instant::now();
                }
            }
            Action::DeselectBot => {
                self.park_current_chat(session);
                self.selected = None;
                self.thread = None;
                self.selected_is_room = false;
                self.chat_failures = 0;
            }
            Action::SelectThread(tab, view) => {
                self.park_current_chat(session);
                if let Some(bot) = &self.selected {
                    self.chat = self.cache.unpark(session, bot, &tab, view, &self.emit);
                }
                self.thread = tab;
                self.chat_view = view;
                self.chat_failures = 0;
                self.next_chat = Instant::now();
            }
            Action::ReadMainAfterClosedTab { bot, tab, view } => {
                if self.chat_view != view
                    || self.selected.as_deref() != Some(&bot)
                    || self.thread.as_deref() != Some(&tab)
                {
                    return LoopStep::SkipPoll;
                }
                if let Some(client) = &self.api
                    && let Some(path) = Chat::default().path(&bot, None, false)
                {
                    self.chat_poll = Some(ChatPoll::start(
                        &self.poll_pool,
                        client,
                        path,
                        None,
                        ChatRead::MainAfterClosed(tab),
                        self.wake.clone(),
                    ));
                } else {
                    self.emit(Event::MainAfterClosedTab {
                        view,
                        bot,
                        tab,
                        result: Err("后台尚未连接。".into()),
                    });
                }
            }
            Action::Refresh => {
                self.list_failures = 0;
                self.pending_list_domains = ListDomains::all();
                self.next_lists = Instant::now();
                self.next_chat = Instant::now();
                ChatPoll::discard_live(&mut self.chat_poll);
            }
            Action::SetLanguage(language) => {
                genmubot_client_core::i18n::set_language(&language);
                self.clear_snapshot();
                self.clear_etags();
                if let Some(poll) = &mut self.list_poll {
                    poll.lists_current = false;
                }
                ChatPoll::discard_live(&mut self.chat_poll);
                self.pending_list_domains = ListDomains::all();
                self.next_lists = Instant::now();
                self.next_chat = Instant::now();
            }
            Action::ReadPanel(path) => return self.handle_read_panel(session, path),
            Action::FindOlder { location, serial } => {
                let scope = &location.scope;
                let conversation = &scope.conversation;
                let matches = self.selected.as_deref() == Some(conversation.bot.as_str())
                    && self.thread.as_deref().unwrap_or("") == conversation.thread;
                if let Some(client) = self.api.as_ref().filter(|client| {
                    matches && client.session() == Some(scope.session) && client.is_current()
                }) {
                    if let Some(path) =
                        self.chat
                            .path(&conversation.bot, self.thread.as_deref(), true)
                    {
                        self.chat_poll = Some(ChatPoll::start(
                            &self.poll_pool,
                            client,
                            path,
                            None,
                            ChatRead::Older(Some((location, serial))),
                            self.wake.clone(),
                        ));
                    } else {
                        self.emit(Event::SearchPage {
                            location,
                            serial,
                            reply: Ok(None),
                        });
                    }
                } else {
                    self.emit(Event::SearchPage {
                        location,
                        serial,
                        reply: Err("搜索会话已经改变。".into()),
                    });
                }
            }
            Action::LoadOlder => {
                if !self
                    .chat_poll
                    .as_ref()
                    .is_some_and(|poll| !matches!(poll.read, ChatRead::Live { .. }))
                    && let (Some(client), Some(bot)) = (&self.api, &self.selected)
                    && let Some(path) = self.chat.path(bot, self.thread.as_deref(), true)
                {
                    self.chat_poll = Some(ChatPoll::start(
                        &self.poll_pool,
                        client,
                        path,
                        None,
                        ChatRead::Older(None),
                        self.wake.clone(),
                    ));
                }
            }
            Action::Ext(payload) => {
                let api = mutation_api(&self.api, session).cloned();
                let raw_emit = self.emit.clone();
                let emit: Arc<dyn Fn(crate::hooks::HookEvent) + Send + Sync> =
                    Arc::new(move |event| raw_emit(event.into()));
                let spawn_fn = |job: Box<dyn FnOnce() + Send>| self.uploads.spawn_boxed(job);
                self.hooks.runtime().handle_worker_action(
                    session,
                    api,
                    payload.payload,
                    crate::hooks::WorkerSpawner::new(&spawn_fn),
                    emit,
                );
            }
            _ => self.emit(Event::ReadError("这个操作没有通过操作队列提交。".into())),
        }
        LoopStep::Poll
    }

    fn handle_read_panel(&mut self, session: u32, path: String) -> LoopStep {
        // An app's widget waits on GitHub, Google or Notion: off this loop, so a slow
        // reply does not hold up sends and chat.
        if crate::view::connector_widget::reads(&path) {
            let api = mutation_api(&self.api, session).cloned();
            self.spawn_ui(move |_| {
                let value = api.and_then(|c| crate::view::connector_widget::fetch(&c, &path));
                UiApply::state(move |s| super::apply_connector_widget_read(s, session, path, value))
            });
            return LoopStep::Poll;
        }
        if async_panel_read(&path) {
            self.uploads
                .read_panel(session, path, mutation_api(&self.api, session).cloned());
            self.note_uploads_activity();
            return LoopStep::Poll;
        }
        if let Some(poll_after) = self.hooks.runtime().handle_custom_panel_read(
            session,
            &path,
            mutation_api(&self.api, session),
            &|event: crate::hooks::HookEvent| self.emit(event.into()),
        ) {
            return if poll_after {
                LoopStep::Poll
            } else {
                LoopStep::SkipPoll
            };
        }
        if crate::model::is_providers_read(&path) && plain_read(&path) {
            if mutation_api(&self.api, session).is_ok() {
                self.providers_watched = true;
                self.cli_watch.select(&path);
                // A duplicate read cannot cancel a newer stage's pending refresh.
                self.refresh_providers |= self.cli_watch.pending.is_none();
                self.poll_providers_refresh();
            }
            return LoopStep::Poll;
        }
        let value = if plain_read(&path) {
            self.api
                .as_ref()
                .ok_or("后台尚未连接。".to_owned())
                .and_then(|client| {
                    if path.starts_with("/providers") {
                        client.get_slow(&path, 30)
                    } else if path == crate::view::panels::OWNED_TEAMS {
                        client.get_slow(&path, 65)
                    } else {
                        client.get(&path)
                    }
                })
        } else {
            Err("这个页面尚未接通。".into())
        };
        // Its data is in place: the backend starts again as the primary.
        if self.hooks.policy().primary_server_path == Some(path.as_str())
            && value
                .as_ref()
                .is_ok_and(|value| value["restart_required"] == true)
        {
            self.restart_session();
            return LoopStep::SkipPoll;
        }
        let path = if crate::view::panels::routines::reads_runs(&path) {
            crate::view::panels::routines::runs_cache_path(&path).to_owned()
        } else {
            self.hooks.runtime().normalize_panel_read_path(path)
        };
        if plain_read_is_scoped(&path) {
            self.emit(Event::PanelFor {
                session,
                path,
                value,
            });
        } else {
            self.emit(Event::Panel { path, value });
        }
        LoopStep::Poll
    }

    fn flush_pending_preferences(&mut self) {
        if self
            .pending_preferences
            .as_ref()
            .is_some_and(|(_, _, at)| at.elapsed() >= Duration::from_millis(500))
        {
            let (session, value, _) = self.pending_preferences.take().unwrap();
            if let Some(poll) = &mut self.list_poll {
                poll.preferences_current = false;
            }
            if let Err(error) = save_preferences(
                &mut self.prefs,
                &self.api,
                session,
                self.workbench.as_ref().map(|workbench| &workbench.scope),
                &mut self.shared_snapshot,
                &mut self.shared_values,
                value,
            ) {
                self.emit(unsaved_preferences(error));
            }
        }
    }

    fn poll_lists(&mut self) -> bool {
        let full_fetch = self.cached_lists.is_none()
            || self.list_failures > 0
            || !self.pending_reads.is_empty()
            || !self.sync_wait_active()
            || !self.pending_list_domains.any();
        let Some(client) = self.api.as_mut() else {
            return true;
        };
        if self.list_poll.is_none() && Instant::now() >= self.next_lists {
            let mention_path =
                (Instant::now() >= self.next_mentions).then(|| match self.mentions {
                    Some(after) => format!("/team/space/mentions?after={after}"),
                    None => "/team/space/mentions".into(),
                });
            let seed = self.onboarding_seed.take();
            let (domains, etags, poll_seed) = if let Some((boot, bots)) = seed
                && self.cached_lists.is_none()
                && self.list_failures == 0
                && self.pending_reads.is_empty()
            {
                (
                    ListDomains {
                        boot: false,
                        bots: false,
                        groups: true,
                        islands: true,
                        prefs: false,
                    },
                    ListEtags::default(),
                    Some((boot, bots)),
                )
            } else {
                let domains = if full_fetch {
                    ListDomains::all()
                } else {
                    self.pending_list_domains
                };
                let etags = if self.list_failures == 0 {
                    self.cached_lists
                        .as_ref()
                        .map(|cached| ListEtags {
                            bots: cached.bots_etag.clone(),
                            groups: cached.groups_etag.clone(),
                            islands: cached.islands_etag.clone(),
                        })
                        .unwrap_or_default()
                } else {
                    ListEtags::default()
                };
                (domains, etags, None)
            };
            self.pending_list_domains = ListDomains::none();
            self.list_poll = Some(ListPoll::start_selective(
                &self.poll_pool,
                &self.fanout_pool,
                client,
                self.next_lists,
                mention_path,
                self.workbench_open,
                self.pending_reads.clone(),
                domains,
                etags,
                poll_seed,
                self.list_failures,
                self.wake.clone(),
            ));
        }
        let completed = self
            .list_poll
            .as_ref()
            .and_then(|poll| match poll.reply.try_recv() {
                Ok(reply) => Some(reply),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(ListPollReply {
                    lists: Err(Refusal::from("后台读取没有完成。".to_owned())),
                    csrf: client.csrf.clone(),
                    preferences: None,
                    mentions: None,
                    signed_out: false,
                    finished_reads: HashMap::new(),
                }),
            });
        let Some(reply) = completed else {
            return false;
        };
        let poll = self.list_poll.take().unwrap();
        if self.backend.resume_pending() || poll.session != client.session() || !client.is_current()
        {
            return true;
        }
        self.pending_reads
            .retain(|key, cursor| reply.finished_reads.get(key) != Some(cursor));
        client.csrf = reply.csrf;
        // A snapshot started before a write can contain old Bot settings or omit a new Bot.
        if !poll.lists_current {
            return true;
        }
        let client_session = client.session();
        let mut transient_list_blip = false;
        match reply.lists {
            Ok(delta) => {
                let mut lists_changed = false;
                if let Some(cached) = self.cached_lists.as_mut() {
                    if let Some(boot) = delta.boot
                        && cached.boot != boot
                    {
                        cached.boot = boot;
                        lists_changed = true;
                    }
                    if let ListField::Updated(bots, etag) = delta.bots {
                        cached.bots_etag = etag;
                        if cached.bots != bots {
                            cached.bots = bots;
                            lists_changed = true;
                        }
                    }
                    if let ListField::Updated(groups, etag) = delta.groups {
                        cached.groups_etag = etag;
                        if cached.groups != groups {
                            cached.groups = groups;
                            lists_changed = true;
                        }
                    }
                    if let ListField::Updated(islands, etag) = delta.islands {
                        cached.islands_etag = etag;
                        if cached.islands != islands {
                            cached.islands = islands;
                            lists_changed = true;
                        }
                    }
                } else {
                    let (seed_boot, seed_bots) = match poll.seed {
                        Some((boot, bots)) => (Some(boot), Some(bots)),
                        None => (None, None),
                    };
                    let boot = delta.boot.or(seed_boot).unwrap_or(Value::Null);
                    let (bots, bots_etag) = match delta.bots {
                        ListField::Updated(bots, etag) => (bots, etag),
                        ListField::Unchanged => (seed_bots.unwrap_or_default(), None),
                    };
                    let (groups, groups_etag) = match delta.groups {
                        ListField::Updated(groups, etag) => (groups, etag),
                        ListField::Unchanged => (Vec::new(), None),
                    };
                    let (islands, islands_etag) = match delta.islands {
                        ListField::Updated(islands, etag) => (islands, etag),
                        ListField::Unchanged => (Vec::new(), None),
                    };
                    lists_changed = true;
                    self.cached_lists = Some(CachedLists {
                        boot,
                        bots,
                        bots_etag,
                        groups,
                        groups_etag,
                        islands,
                        islands_etag,
                    });
                }
                let chat_invalidated = {
                    let cached = self.cached_lists.as_ref().expect("cached lists populated");
                    self.cache.update(
                        client_session,
                        &cached.boot,
                        &cached.bots,
                        self.selected.as_deref(),
                    )
                };
                if chat_invalidated {
                    self.chat_poll = None;
                    self.chat = Chat::default();
                    self.chat_failures = 0;
                    self.next_chat = Instant::now();
                    if self.selected.is_some() {
                        self.emit(Event::ChatReloading {
                            view: self.chat_view,
                        });
                    }
                }
                self.selected_is_room = self
                    .selected
                    .as_deref()
                    .is_some_and(|id| self.cache.room(id));
                if let Some(preferences) = reply.preferences.filter(|_| poll.preferences_current) {
                    match preferences {
                        Ok(remote) => {
                            self.preference_failures = 0;
                            if let Some(event) = sync_preferences(
                                client_session.unwrap(),
                                remote,
                                &mut self.shared_values,
                                self.shared_snapshot.as_ref(),
                            ) {
                                self.emit(event);
                            }
                        }
                        Err(error) => {
                            if preference_failure_shown(&mut self.preference_failures) {
                                self.emit(Event::ReadError(genmubot_client_core::i18n::t(
                                    "工作台设置没有同步：{0}",
                                    &[&genmubot_client_core::i18n::t_server(&error)],
                                )));
                            }
                        }
                    }
                }
                // A worker the window has left says nothing for the account now on it.
                if let Some(session) = client_session.filter(|_| !self.control.is_quitting()) {
                    let preferences = crate::desktop::notifications::Preferences {
                        enabled: self.shared_values.get("notify").and_then(Value::as_str)
                            == Some("on"),
                        show_preview: self
                            .shared_values
                            .get("notificationPreview")
                            .and_then(Value::as_bool)
                            == Some(true),
                    };
                    crate::desktop::observe(
                        session,
                        &self
                            .cached_lists
                            .as_ref()
                            .expect("cached lists populated")
                            .bots,
                        preferences,
                        || {
                            self.api
                                .as_ref()
                                .and_then(|api| api.for_poll().get(crate::model::WAITING).ok())
                                .unwrap_or_default()
                        },
                    );
                    if let Some(mentions_reply) = reply.mentions {
                        // A workbench without a company space, or one briefly out, is asked
                        // again later rather than never.
                        let wait = match mentions_reply {
                            Ok(reply) => {
                                // Switched away while it was asked: the old account's stays quiet.
                                if self.mentions.is_some() && !self.control.is_quitting() {
                                    for said in reply.list("mentions") {
                                        crate::desktop::mentioned(
                                            self.worker_id,
                                            session,
                                            said,
                                            preferences,
                                        );
                                    }
                                }
                                self.mentions = reply["last"].as_i64().or(self.mentions);
                                60
                            }
                            Err(_) if self.mentions.is_some() => 60,
                            Err(_) => 600,
                        };
                        self.next_mentions = Instant::now() + Duration::from_secs(wait);
                    }
                }
                let stages = cli_stages(
                    &self
                        .cached_lists
                        .as_ref()
                        .expect("cached lists populated")
                        .boot,
                );
                let now = Instant::now();
                if self.providers_watched
                    && !self.cli_watch.remote()
                    && self
                        .last_cli_stages
                        .as_ref()
                        .is_some_and(|old| *old != stages)
                {
                    self.cli_watch.bootstrap_changed(now);
                    self.refresh_providers = true;
                }
                self.last_cli_stages = Some(stages);
                self.list_failures = 0;
                self.list_connected = true;
                let connected_status = (true, "已连接".to_owned());
                let status_changed = self.last_emitted_status.as_ref() != Some(&connected_status);
                if status_changed {
                    self.last_emitted_status = Some(connected_status);
                    self.emit(Event::Status {
                        ready: true,
                        message: "已连接".into(),
                    });
                }
                if lists_changed || status_changed {
                    let cached = self.cached_lists.as_ref().expect("cached lists populated");
                    self.emit(Event::Snapshot {
                        boot: cached.boot.clone(),
                        bots: cached.bots.clone(),
                        groups: cached.groups.clone(),
                        islands: cached.islands.clone(),
                    });
                }
                if self.pending_waiting_refresh {
                    self.pending_waiting_refresh = false;
                    if !lists_changed
                        && self.cached_lists.as_ref().is_some_and(|cached| {
                            cached
                                .bots
                                .iter()
                                .any(|b| b["pending_actions"].as_i64().unwrap_or(0) > 0)
                        })
                        && let Some(api) = self.api.as_ref()
                    {
                        let value = api.for_poll().get(crate::model::WAITING);
                        self.emit(Event::Panel {
                            path: crate::model::WAITING.into(),
                            value,
                        });
                    }
                }
            }
            Err(Refusal {
                said: error,
                code,
                status,
            }) => {
                // The backend dropped the GenmuID session (it expired or Genmu refused it), or
                // the company entry no longer knows this device (removed, a password reset,
                // switched off): the workbench only answers "sign in first" now, so bring
                // sign-in back. A team one opens on its page with the names filled in.
                let team_out = team_out(&error, code.as_deref(), crate::view::quota::PHONE);
                if self.workbench_open && (team_out || reply.signed_out) {
                    self.clear_snapshot();
                    self.emit(Event::Onboarding(SetupResponse::Opening));
                    self.reset_workbench_for_reopen();
                    self.emit(Event::SessionReset);
                    return true;
                }
                // The entry refuses only a workbench someone opened besides their own: the
                // handoff was withdrawn or the department Bot switched off. Go back home.
                if self.workbench_open
                    && refused(
                        &error,
                        code.as_deref(),
                        "workbench_refused",
                        "没有权限打开这个工作台",
                    )
                    && self.api.as_ref().is_some_and(|client| {
                        client
                            .post("/desktop-setup/team/workbench", json!({ "user": null }))
                            .is_ok()
                    })
                {
                    self.clear_snapshot();
                    self.reset_workbench_for_reopen();
                    self.emit(Event::Onboarding(SetupResponse::Opening));
                    self.emit(Event::SessionReset);
                    self.emit(Event::ReadError(genmubot_client_core::i18n::t(
                        "这个工作台已不再对你开放，已回到你自己的工作台",
                        &[],
                    )));
                    return true;
                }
                self.list_failures = self.list_failures.saturating_add(1);
                let transient = is_transient_poll_error(status, code.as_deref());
                if self.list_connected && self.list_failures == 1 && transient {
                    transient_list_blip = true;
                } else {
                    let offline_status = (false, error.clone());
                    if self.last_emitted_status.as_ref() != Some(&offline_status) {
                        self.last_emitted_status = Some(offline_status);
                        self.emit(Event::Status {
                            ready: false,
                            message: error,
                        });
                    }
                }
            }
        }
        if self.next_lists == poll.deadline {
            if self.pending_list_domains.any() {
                self.next_lists = Instant::now();
            } else if transient_list_blip {
                self.next_lists = Instant::now() + TRANSIENT_BLIP_RETRY;
            } else if self.sync_wait_active() && self.list_failures == 0 {
                self.next_lists = Instant::now() + SYNC_FALLBACK_RESYNC;
            } else {
                // Nobody looks at a hidden window: its lists are read four times less often.
                let pace = if crate::desktop::shown() {
                    2500
                } else {
                    10_000
                };
                self.next_lists = Instant::now() + backoff(pace, self.list_failures);
            }
        }
        false
    }

    fn poll_chat(&mut self, shown: bool) {
        let Some(bot) = self.selected.clone() else {
            return;
        };
        let Some(client) = self.api.as_ref() else {
            return;
        };
        if let Some(result) = self.chat_poll.as_ref().and_then(ChatPoll::reply)
            && client.is_current()
        {
            let poll = self.chat_poll.take().unwrap();
            let read =
                |chat: &Chat, view: u64, thread: &Option<String>, room: bool| Event::ChatPrepared {
                    view,
                    bot: bot.clone(),
                    thread: thread.clone(),
                    prepared: Box::new(chat.prepare(&bot, thread.as_deref(), room)),
                };
            match poll.read {
                ChatRead::MainAfterClosed(tab) => {
                    let result = result
                        .and_then(|res| match res {
                            ConditionalGet::Modified { value, .. } => Ok(value),
                            ConditionalGet::NotModified => {
                                Err(Refusal::from("后台读取没有完成。".to_owned()))
                            }
                        })
                        .map_err(|r| r.said)
                        .and_then(|result| {
                            let mut main = Chat::default();
                            main.accept(result, false)?;
                            if !super::chat_tab_missing(&main.body, &bot, &tab) {
                                return Err("无法确认主对话，正在重新读取。".into());
                            }
                            Ok(Box::new(main.prepare(&bot, None, self.selected_is_room)))
                        });
                    if result.is_err() {
                        self.chat = Chat::default();
                        self.next_chat = Instant::now() + Duration::from_secs(2);
                    }
                    self.emit(Event::MainAfterClosedTab {
                        view: self.chat_view,
                        bot: bot.clone(),
                        tab,
                        result,
                    });
                }
                ChatRead::Older(location) => {
                    let reply = result
                        .and_then(|res| match res {
                            ConditionalGet::Modified { value, .. } => Ok(value),
                            ConditionalGet::NotModified => {
                                Err(Refusal::from("后台读取没有完成。".to_owned()))
                            }
                        })
                        .map_err(|r| r.said)
                        .and_then(|result| {
                            if !self.chat.same_tab(&result) {
                                self.chat = Chat::default();
                                self.next_chat = Instant::now();
                                return Ok(false);
                            }
                            self.chat.accept(result, true)
                        });
                    if let Some((location, serial)) = location {
                        self.emit(Event::SearchPage {
                            location,
                            serial,
                            reply: reply.map(|changed| {
                                changed.then(|| {
                                    Box::new(self.chat.prepare(
                                        &bot,
                                        self.thread.as_deref(),
                                        self.selected_is_room,
                                    ))
                                })
                            }),
                        });
                    } else {
                        match reply {
                            Ok(true) => self.emit(read(
                                &self.chat,
                                self.chat_view,
                                &self.thread,
                                self.selected_is_room,
                            )),
                            Ok(false) => {}
                            Err(error) => self.emit(Event::ReadError(error)),
                        }
                    }
                }
                ChatRead::Live { deadline, path } => match result {
                    Ok(ConditionalGet::Modified { value, .. }) if !self.chat.same_tab(&value) => {
                        // The implicit tab can change server-side. Reload from latest.
                        self.chat = Chat::default();
                        self.next_chat = Instant::now();
                    }
                    result => {
                        let loaded = self.chat.body.is_object();
                        let mut transient_blip = false;
                        match result {
                            Ok(ConditionalGet::NotModified) => {
                                self.chat_failures = 0;
                            }
                            Ok(ConditionalGet::Modified { value: page, etag }) => {
                                let synced = self
                                    .sending
                                    .as_ref()
                                    .filter(|send| {
                                        send.origin != SendOrigin::Widget
                                            && send.scope.conversation.bot == bot
                                            && send.scope.conversation.thread
                                                == self.thread.as_deref().unwrap_or_default()
                                    })
                                    .and_then(|send| {
                                        synced_send(&page, send.request_id.as_deref()?)
                                    });
                                match self.chat.accept(page, false) {
                                    Ok(changed) => {
                                        let next_path = self.chat.live_path(
                                            &bot,
                                            self.thread.as_deref(),
                                            self.selected_is_room,
                                        );
                                        if next_path.as_deref() == Some(path.as_str()) {
                                            self.chat.live_etag = etag.map(|tag| (path, tag));
                                        } else {
                                            self.chat.live_etag = None;
                                        }
                                        if changed || self.chat_failures > 0 {
                                            self.emit(read(
                                                &self.chat,
                                                self.chat_view,
                                                &self.thread,
                                                self.selected_is_room,
                                            ));
                                        }
                                        if let Some(receipt) = synced {
                                            self.complete_send(Ok(receipt));
                                        }
                                        self.chat_failures = 0;
                                    }
                                    Err(error) => {
                                        self.chat.live_etag = None;
                                        self.chat_failures = self.chat_failures.saturating_add(1);
                                        self.emit(Event::ChatReadFailed {
                                            view: self.chat_view,
                                            error,
                                        });
                                    }
                                }
                            }
                            Err(refusal) => {
                                self.chat_failures = self.chat_failures.saturating_add(1);
                                let transient = is_transient_poll_error(
                                    refusal.status,
                                    refusal.code.as_deref(),
                                );
                                if loaded && self.chat_failures == 1 && transient {
                                    transient_blip = true;
                                } else {
                                    self.emit(Event::ChatReadFailed {
                                        view: self.chat_view,
                                        error: refusal.said,
                                    });
                                }
                            }
                        }
                        if deadline == self.next_chat || self.chat_failures > 0 {
                            let running = self
                                .chat
                                .replying_task(&bot, self.thread.as_deref(), self.selected_is_room)
                                .is_some();
                            self.next_chat = if transient_blip {
                                Instant::now() + TRANSIENT_BLIP_RETRY
                            } else if self.chat.body["has_more"] == true && self.chat_failures == 0
                            {
                                Instant::now()
                            } else if self.sync_wait_active()
                                && self.sync_waiter_bot == self.selected
                                && self.sync_waiter_chat_synced
                                && self.chat_failures == 0
                            {
                                Instant::now() + SYNC_FALLBACK_RESYNC
                            } else {
                                let pace = if !shown {
                                    5_000
                                } else if running {
                                    350
                                } else {
                                    1_300
                                };
                                Instant::now() + backoff(pace, self.chat_failures)
                            };
                        }
                    }
                },
            }
        }
        if self.chat_poll.is_none()
            && Instant::now() >= self.next_chat
            && let Some(client) = self.api.as_ref()
            && let Some(path) =
                self.chat
                    .live_path(&bot, self.thread.as_deref(), self.selected_is_room)
        {
            let etag = (self.chat_failures == 0)
                .then(|| {
                    self.chat
                        .live_etag
                        .as_ref()
                        .filter(|(cached_path, _)| cached_path == &path)
                        .map(|(_, tag)| tag.clone())
                })
                .flatten();
            self.chat_poll = Some(ChatPoll::start(
                &self.poll_pool,
                client,
                path.clone(),
                etag,
                ChatRead::Live {
                    deadline: self.next_chat,
                    path,
                },
                self.wake.clone(),
            ));
        }
    }

    fn poll_providers_refresh(&mut self) {
        let Some(client) = self.api.as_ref().filter(|api| api.is_current()) else {
            return;
        };
        while let Some(pending) = &self.cli_watch.pending {
            let (partial, value) = match pending.try_recv() {
                Ok(value) => value,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    (false, Err("后台读取没有完成。".to_owned().into()))
                }
            };
            if !self.refresh_providers
                && (partial || self.cli_watch.observed(&value, Instant::now()))
            {
                self.emit(Event::Panel {
                    path: self.cli_watch.page.clone(),
                    value: value.map_err(|error| error.said),
                });
            }
            if !partial {
                self.cli_watch.pending = None;
            }
        }
        if !self.refresh_providers && !self.cli_watch.due(Instant::now()) {
            return;
        }
        // A slow work computer must not hold the chat worker or a cancellation behind it.
        let api = client.for_poll();
        let path = self.cli_watch.page.clone();
        // Keep complete rows steady during periodic refreshes.
        let preview = self.refresh_providers && !self.cli_watch.loaded;
        let wake = self.wake.clone();
        let (tx, rx) = mpsc::channel();
        self.cli_watch.pending = Some(rx);
        self.refresh_providers = false;
        std::thread::spawn(move || {
            if preview {
                let mut previous = 0;
                loop {
                    let url = crate::model::providers_preview_path(&path, previous);
                    let value = api.get_slow_coded(&url, 30);
                    let pending = value.as_ref().map_or(0, crate::model::providers_checking);
                    if tx.send((pending > 0, value)).is_err() {
                        return;
                    }
                    wake_worker(&wake);
                    if pending == 0 || !api.is_current() {
                        return;
                    }
                    // Only wait for progress while there are several unresolved CLIs.
                    // A changed installation or an older node can also end the round.
                    if pending == 1 || (previous > 0 && pending >= previous) {
                        break;
                    }
                    previous = pending;
                }
            }
            let _ = tx.send((false, api.get_slow_coded(&path, 30)));
            wake_worker(&wake);
        });
    }

    fn shutdown(&mut self) {
        self.poll_pool.cancel();
        self.fanout_pool.cancel();
        self.stop_sync_waiter();
        // Quit skips queued actions but keeps the latest layout and drafts, including
        // a command prefetched while checking for an update.
        for command in self
            .next_command
            .take()
            .into_iter()
            .chain(self.receive.try_iter())
        {
            if let Command::Preferences { session, value } = command
                && self.api.as_ref().and_then(Api::session) == Some(session)
            {
                stage_preferences(
                    &mut self.pending_preferences,
                    &mut self.shared_snapshot,
                    &self.shared_values,
                    session,
                    value,
                    Instant::now(),
                );
            }
        }
        if let Some((session, value, _)) = self.pending_preferences.take()
            && let Err(error) = save_on_quit(
                &mut self.prefs,
                &self.api,
                session,
                self.workbench.as_ref().map(|workbench| &workbench.scope),
                &mut self.shared_snapshot,
                &mut self.shared_values,
                value,
            )
        {
            self.emit(unsaved_preferences(error));
        }
        // The window left this account and its backend runs on. One this worker closed for an
        // install or a swap, or may have and cannot now say, would take no work until the app
        // next starts: nobody else knows to reopen it.
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        if self.control.is_released()
            && (self
                .install_session
                .is_some_and(|session| self.backend.state() == BackendState::Ready(session))
                || self.retirement.as_ref().is_some_and(|pending| {
                    pending.client.is_current()
                        && retirement_status(&pending.client, true) != Some(false)
                }))
        {
            self.backend.restart();
        }
        if !self.control.is_released() {
            self.poll_pool.wait_idle(Duration::from_millis(25));
            self.fanout_pool.wait_idle(Duration::from_millis(25));
            self.control.stop();
        }
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
enum Retirement {
    Install,
    HotBackend(PathBuf),
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl Retirement {
    fn offered(control: &super::lifecycle::Control) -> Option<Self> {
        if control.held_for_payment() {
            return None;
        }
        // The new app brings its own backend.
        if install_wanted(control) {
            Some(Self::Install)
        } else {
            control.offered_backend().map(Self::HotBackend)
        }
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
struct PendingRetirement {
    intent: Retirement,
    client: Api,
    check_at: Instant,
    taking_work: bool,
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn install_wanted(control: &super::lifecycle::Control) -> bool {
    control.install_wanted() && !crate::desktop::focused()
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn retirement_status(client: &Api, status_only: bool) -> Option<bool> {
    let path = if status_only {
        "/desktop-setup/retire?status_only=true"
    } else {
        "/desktop-setup/retire"
    };
    client.post(path, json!({})).ok()?["retired"].as_bool()
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn finish_retirement(
    intent: Retirement,
    client: &Api,
    backend: &Server,
    control: &super::lifecycle::Control,
    emit: &impl Fn(Event),
    can_install: bool,
) -> Option<u32> {
    let session = client.session().filter(|_| client.is_current())?;
    match intent {
        Retirement::Install => {
            let wanted = can_install && install_wanted(control);
            control.install_retired(session, wanted);
            if wanted {
                emit(Event::Status {
                    ready: false,
                    message: "正在安装更新…".into(),
                });
            }
            return Some(session);
        }
        Retirement::HotBackend(file)
            if control.backend_taken(&file) && file.with_file_name("hot.json").is_file() =>
        {
            backend.swap(file);
        }
        _ => backend.restart(),
    }
    None
}

struct ListPoll {
    reply: mpsc::Receiver<ListPollReply>,
    session: Option<u32>,
    deadline: Instant,
    lists_current: bool,
    preferences_current: bool,
    seed: Option<(Value, Vec<Value>)>,
}

struct ListPollReply {
    lists: Result<ListsDelta, Refusal>,
    csrf: String,
    preferences: Option<Result<Value, String>>,
    mentions: Option<Result<Value, String>>,
    signed_out: bool,
    finished_reads: HashMap<(String, String), i64>,
}

#[cfg(all(test, unix))]
struct TestListPoll {
    reply: mpsc::Receiver<TestListPollReply>,
}

#[cfg(all(test, unix))]
type TestLists = (Value, Vec<Value>, Vec<Value>, Vec<Value>);

#[cfg(all(test, unix))]
struct TestListPollReply {
    lists: Result<TestLists, Refusal>,
    csrf: String,
    finished_reads: HashMap<(String, String), i64>,
}

impl ListPoll {
    #[cfg(all(test, unix))]
    fn start(
        api: &Api,
        deadline: Instant,
        mention_path: Option<String>,
        workbench_open: bool,
        pending_reads: HashMap<(String, String), i64>,
    ) -> TestListPoll {
        let poll_pool = WorkerPool::with_limit("rune-test-poll-", 2);
        let fanout_pool = Arc::new(WorkerPool::with_limit("rune-test-fanout-", 4));
        let poll = Self::start_selective(
            &poll_pool,
            &fanout_pool,
            api,
            deadline,
            mention_path,
            workbench_open,
            pending_reads,
            ListDomains::all(),
            ListEtags::default(),
            None,
            0,
            Weak::new(),
        );
        let (send, reply) = mpsc::channel();
        poll_pool.spawn(move || {
            let _keep_fanout = fanout_pool;
            if let Ok(inner) = poll.reply.recv() {
                let lists = inner.lists.map(|delta| {
                    (
                        delta.boot.unwrap_or(Value::Null),
                        match delta.bots {
                            ListField::Updated(v, _) => v,
                            ListField::Unchanged => Vec::new(),
                        },
                        match delta.groups {
                            ListField::Updated(v, _) => v,
                            ListField::Unchanged => Vec::new(),
                        },
                        match delta.islands {
                            ListField::Updated(v, _) => v,
                            ListField::Unchanged => Vec::new(),
                        },
                    )
                });
                let _ = send.send(TestListPollReply {
                    lists,
                    csrf: inner.csrf,
                    finished_reads: inner.finished_reads,
                });
            }
        });
        TestListPoll { reply }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_selective(
        pool: &WorkerPool,
        fanout: &Arc<WorkerPool>,
        api: &Api,
        deadline: Instant,
        mention_path: Option<String>,
        workbench_open: bool,
        mut pending_reads: HashMap<(String, String), i64>,
        domains: ListDomains,
        etags: ListEtags,
        seed: Option<(Value, Vec<Value>)>,
        prior_failures: u32,
        wake: Weak<mpsc::Sender<Command>>,
    ) -> Self {
        let mut poll = api.for_poll();
        let fanout = Arc::clone(fanout);
        let (send, reply) = mpsc::channel();
        pool.spawn(move || {
            // Write before fetching the list so a successful receipt and its sidebar dot
            // agree. A transient failure can be retried by the next normal poll.
            let csrf_before = poll.csrf.clone();
            let mut forbidden = Vec::new();
            pending_reads.retain(|(bot, tab), cursor| {
                let sent = if *cursor < 0 {
                    poll.patch_slow_coded(
                        &format!("/bots/{}", encode(bot)),
                        json!({"unread": false}),
                        15,
                    )
                } else {
                    poll.post_slow_coded(
                        &format!("/bots/{}/read", encode(bot)),
                        json!({"tab": tab, "cursor": *cursor}),
                        15,
                    )
                };
                match sent {
                    Ok(_) => true,
                    Err(error) if error.status == 403 => {
                        forbidden.push((bot.clone(), tab.clone()));
                        true
                    }
                    Err(error) => matches!(error.status, 400 | 404),
                }
            });
            let lists = read_lists_selective(&mut poll, domains, &etags, &fanout);
            // Reconnecting to a restarted primary can refresh the token after the POST.
            if lists.is_err() || poll.csrf != csrf_before {
                for key in forbidden {
                    pending_reads.remove(&key);
                }
            }
            let (preferences, mentions, signed_out) = match &lists {
                Ok(_) => {
                    if domains.prefs
                        && let Some(path) = mention_path
                    {
                        let poll_mentions = poll.clone();
                        let mentions_rx = fanout.spawn_result(move || poll_mentions.get(&path));
                        let preferences = poll.desktop_preferences();
                        (Some(preferences), mentions_rx.recv().ok(), false)
                    } else {
                        let preferences = domains.prefs.then(|| poll.desktop_preferences());
                        let mentions = mention_path.map(|path| poll.get(&path));
                        (preferences, mentions, false)
                    }
                }
                Err(error) => (
                    None,
                    None,
                    workbench_open
                        && !team_out(
                            &error.said,
                            error.code.as_deref(),
                            crate::view::quota::PHONE,
                        )
                        && should_check_signed_out(error, prior_failures)
                        && signed_out(&poll),
                ),
            };
            let _ = send.send(ListPollReply {
                lists,
                csrf: poll.csrf,
                preferences,
                mentions,
                signed_out,
                finished_reads: pending_reads,
            });
            wake_worker(&wake);
        });
        Self {
            reply,
            session: api.session(),
            deadline,
            lists_current: true,
            preferences_current: true,
            seed,
        }
    }
}

fn mutation_api(api: &Option<Api>, session: u32) -> Result<&Api, String> {
    api.as_ref()
        .filter(|client| client.session() == Some(session) && client.is_current())
        .ok_or_else(|| "后台已重新启动，请检查当前状态后再操作。".to_owned())
}

/// Whether this computer's backend has no GenmuID session left. Only a definite answer counts:
/// a backend that cannot be reached is a connection problem, not a sign-out.
/// Whether the entry refused with `code`. An entry from before the codes says only `words`,
/// which the reply translated.
fn refused(said: &str, code: Option<&str>, wanted: &str, words: &str) -> bool {
    code == Some(wanted) || said == genmubot_client_core::i18n::t_server(words)
}

/// Whether an open team workbench goes back to sign-in. A phone also leaves when the member lost
/// their seat: it has no account switcher, and Sign out waits for a workbench that is ready.
fn team_out(said: &str, code: Option<&str>, phone: bool) -> bool {
    refused(said, code, "team_signed_out", "请先登录团队账号")
        || phone && said == genmubot_client_core::i18n::t_server("这个团队子账号没有有效席位")
}

fn signed_out(api: &Api) -> bool {
    api.get("/genmu").is_ok_and(|status| {
        status["configured"] == true && status["account"].is_null() && status["team"].is_null()
    })
}

#[derive(Clone, PartialEq, Eq)]
struct ChatScope {
    session: u32,
    workbench: PreferenceScope,
    team: Value,
    team_key: Option<String>,
}

impl ChatScope {
    fn valid_team(&self) -> bool {
        if self.team.is_null() {
            return !self.workbench.owner.starts_with("team:");
        }
        self.team.is_object()
            && self.team["company"]
                .as_str()
                .is_some_and(|company| !company.is_empty())
    }
}

#[derive(Clone, PartialEq, Eq)]
struct ChatBot {
    room: bool,
    team: Value,
    team_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ParkedChatKey {
    session: u32,
    owner: String,
    primary: String,
    team_scope: Option<String>,
    bot_team: Option<String>,
    bot: String,
    thread: Option<String>,
}

fn canonical_json_key(value: &Value) -> Option<String> {
    (!value.is_null())
        .then(|| serde_json::to_string(value).ok())
        .flatten()
}

#[derive(Default)]
struct ChatCache {
    scope: Option<ChatScope>,
    bots: HashMap<String, ChatBot>,
    parked: HashMap<ParkedChatKey, Chat>,
    parked_order: VecDeque<ParkedChatKey>,
}

impl ChatCache {
    fn parked_key(
        &self,
        session: u32,
        bot: &str,
        thread: &Option<String>,
    ) -> Option<ParkedChatKey> {
        if !self.cacheable(session, bot) {
            return None;
        }
        let scope = self.scope.as_ref()?;
        let bot_meta = self.bots.get(bot)?;
        Some(ParkedChatKey {
            session,
            owner: scope.workbench.owner.clone(),
            primary: scope.workbench.primary.clone(),
            team_scope: scope.team_key.clone(),
            bot_team: bot_meta.team_key.clone(),
            bot: bot.to_owned(),
            thread: thread.clone(),
        })
    }

    #[cfg(test)]
    fn parked_for(&self, bot: &str, thread: Option<&str>) -> Option<&Chat> {
        self.parked
            .iter()
            .find(|(key, _)| key.bot == bot && key.thread.as_deref() == thread)
            .map(|(_, chat)| chat)
    }

    #[cfg(test)]
    fn parked_for_mut(&mut self, bot: &str, thread: Option<&str>) -> Option<&mut Chat> {
        self.parked
            .iter_mut()
            .find(|(key, _)| key.bot == bot && key.thread.as_deref() == thread)
            .map(|(_, chat)| chat)
    }

    /// Returns whether the current conversation needs a fresh first page.
    fn update(
        &mut self,
        session: Option<u32>,
        boot: &Value,
        bots: &[Value],
        selected: Option<&str>,
    ) -> bool {
        let scope = session.and_then(|session| {
            let owner = boot.str_nonempty("owner")?;
            let primary = boot.str_nonempty("primary")?;
            let team = boot["team"].clone();
            let team_key = canonical_json_key(&team);
            Some(ChatScope {
                session,
                workbench: PreferenceScope {
                    owner: owner.into(),
                    primary: primary.into(),
                },
                team,
                team_key,
            })
        });
        let bots: HashMap<_, _> = bots
            .iter()
            .filter_map(|bot| {
                let team = bot["team"].clone();
                let team_key = canonical_json_key(&team);
                Some((
                    bot["id"].as_str()?.to_owned(),
                    ChatBot {
                        room: bot["members"].is_array(),
                        team,
                        team_key,
                    },
                ))
            })
            .collect();
        let scope_changed = scope.is_none() || self.scope != scope;
        let bot_changed = selected.is_some_and(|id| self.bots.get(id) != bots.get(id));
        let old_bots = std::mem::replace(&mut self.bots, bots);
        self.scope = scope;
        if scope_changed || self.scope.as_ref().is_none_or(|s| !s.valid_team()) {
            self.parked.clear();
            self.parked_order.clear();
        } else {
            self.parked.retain(|key, _| {
                self.bots
                    .get(&key.bot)
                    .is_some_and(|bot| old_bots.get(&key.bot) == Some(bot))
            });
            self.parked_order
                .retain(|key| self.parked.contains_key(key));
        }
        scope_changed || bot_changed
    }

    fn room(&self, bot: &str) -> bool {
        self.bots.get(bot).is_some_and(|bot| bot.room)
    }

    fn cacheable(&self, session: u32, bot: &str) -> bool {
        self.scope
            .as_ref()
            .is_some_and(|scope| scope.session == session && scope.valid_team())
            && self.bots.contains_key(bot)
    }

    fn park(&mut self, session: u32, chat: &mut Chat, bot: Option<&str>, thread: &Option<String>) {
        let mut chat = std::mem::take(chat);
        let Some(key) = bot
            .filter(|_| chat.body.is_object())
            .and_then(|bot| self.parked_key(session, bot, thread))
        else {
            return;
        };
        chat.trim_for_park();
        self.parked_order.retain(|k| k != &key);
        self.parked_order.push_back(key.clone());
        self.parked.insert(key, chat);
        while self.parked.len() > MAX_PARKED {
            let Some(oldest) = self.parked_order.pop_front() else {
                break;
            };
            self.parked.remove(&oldest);
        }
    }

    fn unpark(
        &mut self,
        session: u32,
        bot: &str,
        thread: &Option<String>,
        view: u64,
        emit: &impl Fn(Event),
    ) -> Chat {
        let Some(key) = self.parked_key(session, bot, thread) else {
            return Chat::default();
        };
        self.parked_order.retain(|k| k != &key);
        let Some(chat) = self.parked.remove(&key) else {
            return Chat::default();
        };
        emit(Event::ChatPrepared {
            view,
            bot: bot.to_owned(),
            thread: thread.clone(),
            prepared: Box::new(chat.prepare(bot, thread.as_deref(), self.room(bot))),
        });
        chat
    }

    fn clear_etags(&mut self) {
        for chat in self.parked.values_mut() {
            chat.live_etag = None;
        }
    }

    fn evict_thread(&mut self, bot: &str, thread: &str) {
        self.parked
            .retain(|key, _| !(key.bot == bot && key.thread.as_deref() == Some(thread)));
        self.parked_order
            .retain(|key| !(key.bot == bot && key.thread.as_deref() == Some(thread)));
        for (key, chat) in &mut self.parked {
            if key.bot == bot
                && let Some(threads) = chat.body["threads"].as_array_mut()
            {
                threads.retain(|tab| tab["id"] != thread);
                chat.live_etag = None;
            }
        }
    }
}
fn read_conditional_array(
    api: &Api,
    path: &str,
    key: &str,
    etag: Option<&str>,
) -> Result<ListField<Vec<Value>>, Refusal> {
    match api.get_if_none_match(path, etag)? {
        ConditionalGet::NotModified => Ok(ListField::Unchanged),
        ConditionalGet::Modified { value, etag } => Ok(ListField::Updated(array(value, key), etag)),
    }
}

fn read_lists_selective(
    api: &mut Api,
    domains: ListDomains,
    etags: &ListEtags,
    fanout: &WorkerPool,
) -> Result<ListsDelta, Refusal> {
    let need_boot = domains.boot;
    let need_bots = domains.bots;
    let need_groups = domains.groups;
    let need_islands = domains.islands;
    let fetch_count = usize::from(need_boot)
        + usize::from(need_bots)
        + usize::from(need_groups)
        + usize::from(need_islands);
    if fetch_count == 0 {
        return Ok(ListsDelta::unchanged());
    }
    let mut poll = api.for_poll();
    if fetch_count == 1 {
        let mut delta = ListsDelta::unchanged();
        if need_boot {
            let boot = poll.connect()?;
            api.csrf = poll.csrf.clone();
            delta.boot = Some(boot);
        } else if need_bots {
            delta.bots = read_conditional_array(&poll, "/bots", "bots", etags.bots.as_deref())?;
        } else if need_groups {
            delta.groups =
                read_conditional_array(&poll, "/bot-groups", "groups", etags.groups.as_deref())?;
        } else if need_islands {
            delta.islands =
                read_conditional_array(&poll, "/islands", "islands", etags.islands.as_deref())?;
        }
        return Ok(delta);
    }
    // Read in parallel: independent read deadlines overlap rather than holding a queued
    // user action behind four sequential 15-second timeouts.
    let bots_rx = need_bots.then(|| {
        let read = poll.clone();
        let etag = etags.bots.clone();
        fanout.spawn_result(move || read_conditional_array(&read, "/bots", "bots", etag.as_deref()))
    });
    let groups_rx = need_groups.then(|| {
        let read = poll.clone();
        let etag = etags.groups.clone();
        fanout.spawn_result(move || {
            read_conditional_array(&read, "/bot-groups", "groups", etag.as_deref())
        })
    });
    let islands_rx = need_islands.then(|| {
        let read = poll.clone();
        let etag = etags.islands.clone();
        fanout.spawn_result(move || {
            read_conditional_array(&read, "/islands", "islands", etag.as_deref())
        })
    });
    let boot = if need_boot {
        let result = poll.connect();
        api.csrf = poll.csrf;
        Some(result)
    } else {
        None
    };
    let join = |rx: mpsc::Receiver<Result<ListField<Vec<Value>>, Refusal>>| {
        rx.recv()
            .map_err(|_| Refusal::from("后台读取没有完成。".to_owned()))?
    };
    // Join all siblings even when one fails; no detached read outlives the generation.
    let bots = bots_rx.map(join);
    let groups = groups_rx.map(join);
    let islands = islands_rx.map(join);
    let boot = match boot {
        Some(result) => Some(result?),
        None => None,
    };
    let bots = match bots {
        Some(result) => result?,
        None => ListField::Unchanged,
    };
    let groups = match groups {
        Some(result) => result?,
        None => ListField::Unchanged,
    };
    let islands = match islands {
        Some(result) => result?,
        None => ListField::Unchanged,
    };
    Ok(ListsDelta {
        boot,
        bots,
        groups,
        islands,
    })
}
fn array(value: Value, key: &str) -> Vec<Value> {
    value[key].as_array().cloned().unwrap_or_default()
}
/// Keep the provider page's refresh request until it is actually answered. Another
/// execution node's job is not in the primary bootstrap; for a local job, bootstrap
/// reports a stage change only once. A timeout on either path must not lose the refresh.
struct CliStatusWatch {
    page: String,
    pending: Option<mpsc::Receiver<(bool, Coded)>>,
    loaded: bool,
    until: Option<Instant>,
    retry_at: Option<Instant>,
    retrying: bool,
}
impl Default for CliStatusWatch {
    fn default() -> Self {
        Self {
            page: "/providers".into(),
            pending: None,
            loaded: false,
            until: None,
            retry_at: None,
            retrying: false,
        }
    }
}
impl CliStatusWatch {
    // A CLI install (10 min) may be followed by sign-in (15 min) in the same remote job.
    const REMOTE_LIMIT: Duration = Duration::from_secs(30 * 60);
    const LOCAL_LIMIT: Duration = Duration::from_secs(120);
    const RETRY: Duration = Duration::from_secs(3);

    fn remote(&self) -> bool {
        self.page != "/providers"
    }

    fn select(&mut self, page: &str) {
        if self.page != page {
            self.page = page.into();
            self.clear();
        } else if self.pending.is_none() {
            // An explicit refresh on the same computer should also show progress.
            self.loaded = false;
        }
    }

    fn clear(&mut self) {
        self.pending = None;
        self.loaded = false;
        self.until = None;
        self.retry_at = None;
        self.retrying = false;
    }

    fn started(&mut self, page: &str, reply: &Value, now: Instant) {
        if self.page != page {
            return;
        }
        // A pre-mutation read must not put an old login prompt back on screen.
        self.pending = None;
        self.loaded = false;
        self.retrying = false;
        if reply["sent"] == true || reply["job"].as_str().is_some_and(|id| !id.is_empty()) {
            self.until = Some(
                now + if self.remote() {
                    Self::REMOTE_LIMIT
                } else {
                    Self::LOCAL_LIMIT
                },
            );
            self.retry_at = None;
        }
    }

    fn bootstrap_changed(&mut self, now: Instant) {
        if !self.remote() {
            self.until = Some(now + Self::LOCAL_LIMIT);
            self.retry_at = None;
            self.retrying = false;
        }
    }

    // Only defer the first transport or gateway failure of this GET. Keep the open
    // form and its code intact until the same computer answers or fails again.
    fn observed(&mut self, reply: &Coded, now: Instant) -> bool {
        let retrying = std::mem::take(&mut self.retrying);
        match reply {
            Ok(value)
                if self.remote()
                    && value
                        .list("cli_jobs")
                        .iter()
                        .any(crate::model::cli_job_active) =>
            {
                self.until.get_or_insert(now + Self::REMOTE_LIMIT);
                let confirming = value
                    .list("cli_jobs")
                    .iter()
                    .any(|job| job["confirming"] == true);
                self.retry_at = Some(
                    now + if confirming {
                        Duration::from_millis(400)
                    } else {
                        Duration::from_secs(2)
                    },
                );
            }
            Err(error)
                if is_transient_poll_error(error.status, error.code.as_deref())
                    && self
                        .until
                        .is_none_or(|until| now + TRANSIENT_BLIP_RETRY < until) =>
            {
                if !retrying {
                    self.retrying = true;
                    self.retry_at = Some(now + TRANSIENT_BLIP_RETRY);
                    return false;
                }
                // Keep following an active job within its existing deadline.
                self.retry_at = self.until.map(|_| now + Self::RETRY);
            }
            _ => self.clear(),
        }
        self.loaded = reply.is_ok();
        true
    }

    fn next(&self, now: Instant) -> Option<Instant> {
        if self.pending.is_some() {
            return None;
        }
        if self.retrying {
            return self.retry_at;
        }
        (now < self.until?).then(|| self.retry_at.unwrap_or(now))
    }

    fn due(&self, now: Instant) -> bool {
        self.next(now).is_some_and(|after| now >= after)
    }
}

fn cli_stages(boot: &Value) -> String {
    boot.list("cli_jobs")
        .iter()
        .map(|job| json!([job["id"], job["stage"], job["confirming"] == true]).to_string())
        .collect::<Vec<_>>()
        .join(",")
}
fn backoff(base_ms: u64, failures: u32) -> Duration {
    Duration::from_millis((base_ms * 2u64.pow(failures.min(5))).min(30_000))
}
/// The first hydrated UI frame establishes the baseline before debounce can replace it.
fn stage_preferences(
    pending: &mut Option<(u32, Value, Instant)>,
    baseline: &mut Option<Value>,
    shared: &Value,
    session: u32,
    value: Value,
    now: Instant,
) {
    if baseline.is_none() {
        let mut initial = genmubot_client_core::workbench_preferences(&value);
        // The first frame already includes setup edits. Compare each appearance
        // row with the same defaults used to hydrate a sparse primary response.
        let defaults = super::saved(&crate::model::State::default());
        for key in [
            "theme",
            "themeMode",
            "glassMode",
            "colourTheme",
            "glassTint",
        ] {
            initial[key] = shared.get(key).unwrap_or(&defaults[key]).clone();
        }
        *baseline = Some(initial);
    }
    *pending = Some((session, value, now));
}

/// The workbench settings are read again with every list, so one that fails as a relay blips
/// is simply read on the next round. Only the third failure in a row is shown, and only once
/// until a read gets through.
fn preference_failure_shown(failures: &mut u32) -> bool {
    *failures = failures.saturating_add(1);
    *failures == 3
}

fn sync_preferences(
    session: u32,
    remote: Value,
    shared: &mut Value,
    baseline: Option<&Value>,
) -> Option<Event> {
    let event = baseline
        .filter(|expected| {
            remote.as_object().is_some_and(|values| {
                values.iter().any(|(key, value)| {
                    !(key == "theme" && expected["themeMode"] == "system")
                        && expected.get(key).is_none_or(|expected| {
                            !genmubot_client_core::workbench_preference_equal(expected, value)
                        })
                })
            })
        })
        .map(|expected| Event::SharedPreferences {
            session,
            expected: expected.clone(),
            value: remote.clone(),
        });
    *shared = remote;
    event
}

fn restored_navigation(
    saved: &Value,
    bots: &Value,
    main: &str,
    preserve: bool,
) -> (Option<String>, Option<String>) {
    if preserve && saved["selectionCleared"] == true {
        return (None, None);
    }
    let listed = bots["bots"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let available = |id: &str| {
        listed
            .iter()
            .any(|bot| bot["id"] == id && bot["special"] != "cat")
    };
    let selected = preserve
        .then(|| saved["selected"].as_str())
        .flatten()
        .filter(|id| available(id))
        .or_else(|| {
            if !main.is_empty()
                && !listed
                    .iter()
                    .any(|bot| bot["id"] == main && bot["special"] == "cat")
            {
                Some(main)
            } else {
                listed
                    .iter()
                    .find(|bot| bot["special"] != "cat")
                    .and_then(|bot| bot["id"].as_str())
            }
        })
        .map(str::to_owned);
    let thread = selected.as_deref().and_then(|selected| {
        preserve
            .then(|| saved["threadOf"][selected].as_str())
            .flatten()
            .filter(|thread| crate::composition::valid_chat_thread(thread))
            .map(str::to_owned)
    });
    (selected, thread)
}

fn save_preferences(
    prefs: &mut Preferences,
    api: &Option<Api>,
    session: u32,
    scope: Option<&genmubot_client_core::PreferenceScope>,
    baseline: &mut Option<Value>,
    shared: &mut Value,
    value: Value,
) -> Result<(), String> {
    let api = mutation_api(api, session)?;
    let scope = scope.ok_or("主服务器偏好尚未读取。")?;
    prefs
        .save_snapshot(scope, &value)
        .map_err(|error| error.to_string())?;
    let current = genmubot_client_core::workbench_preferences(&value);
    let mut delta = genmubot_client_core::workbench_preference_delta(baseline.as_ref(), &current);
    if let Some(changes) = delta.as_object_mut() {
        changes.retain(|key, value| {
            shared.get(key).is_none_or(|shared| {
                !genmubot_client_core::workbench_preference_equal(shared, value)
            })
        });
        if shared.get("colourTheme").is_none() {
            changes.remove("colourTheme");
        }
    }
    if delta.as_object().is_some_and(|delta| !delta.is_empty()) {
        *shared = api.patch_desktop_preferences(&delta)?;
    }
    *baseline = Some(current);
    Ok(())
}

/// A backend that is already stopping cannot take the shared-settings PATCH; the
/// device-local part is still written for the same session.
fn save_on_quit(
    prefs: &mut Preferences,
    api: &Option<Api>,
    session: u32,
    scope: Option<&genmubot_client_core::PreferenceScope>,
    baseline: &mut Option<Value>,
    shared: &mut Value,
    value: Value,
) -> Result<(), String> {
    if mutation_api(api, session).is_ok() {
        return save_preferences(prefs, api, session, scope, baseline, shared, value);
    }
    match scope {
        Some(scope)
            if api
                .as_ref()
                .is_some_and(|client| client.session() == Some(session)) =>
        {
            prefs
                .save_snapshot(scope, &value)
                .map_err(|error| error.to_string())
        }
        _ => Ok(()),
    }
}

/// A team Bot's turns and cards are routed by the entry to where the Bot runs: it is told whose.
fn of_bot(path: String, bot: Option<&str>) -> String {
    match bot {
        Some(bot) => format!("{path}?bot={}", encode(bot)),
        None => path,
    }
}

fn decide(
    api: &Api,
    bot: Option<&str>,
    id: &str,
    payload_hash: &str,
    allow: bool,
) -> Result<Value, String> {
    if payload_hash.is_empty() {
        return Err("审批内容已经变化，请重新读取。".into());
    }
    let path = format!(
        "/actions/{}/{}",
        encode(id),
        if allow { "approve" } else { "reject" }
    );
    api.post_slow(
        &of_bot(path, bot),
        json!({"payload_hash":payload_hash,"always":false}),
        60,
    )
}

pub(super) fn reject_mail_for_edit(api: &Api, id: &str, payload_hash: &str) -> Result<(), String> {
    let receipt = decide(api, None, id, payload_hash, false)?;
    if receipt["id"] != id || !receipt["status"].is_string() {
        return Err("无法确认邮件请求已拒绝，请刷新后再试。".into());
    }
    if receipt["status"] != "rejected" {
        return Err("这条邮件请求已经处理，无法接手。".into());
    }
    Ok(())
}

#[cfg(all(test, unix))]
pub(super) fn mutate_for_test(
    api: &Api,
    action: Action,
    bot: Option<&str>,
) -> Result<Value, String> {
    mutate(api, action, bot, &Chat::default(), &mut None)
}

fn mutate(
    api: &Api,
    action: Action,
    bot: Option<&str>,
    chat: &Chat,
    create_attempt: &mut Option<(String, String)>,
) -> Result<Value, String> {
    match action {
        Action::EditQueued {
            scope,
            task,
            expected,
            content,
            resume,
        } => {
            let mut body = json!({"expected":expected,"content":content});
            if resume {
                body["resume"] = true.into();
            }
            api.patch(&queued_path(&scope.conversation, &task), body)
        }
        Action::CancelQueued {
            scope,
            task,
            expected,
        } => api.delete(
            &queued_path(&scope.conversation, &task),
            Some(json!({"expected":expected})),
        ),
        Action::Stop(task) => api.post(
            &of_bot(format!("/tasks/{}/stop", encode(&task)), bot),
            json!({}),
        ),
        Action::RetryRoomTurn(task) => api.post(
            &format!(
                "/bots/{}/turns/{}/retry",
                encode(bot.unwrap_or_default()),
                encode(&task)
            ),
            json!({}),
        ),
        Action::Approve {
            bot,
            id,
            payload_hash,
            allow,
        } => decide(
            api,
            Some(&bot).filter(|b| !b.is_empty()).map(String::as_str),
            &id,
            &payload_hash,
            allow,
        ),
        Action::ApproveSshImport {
            bot,
            id,
            payload_hash,
        } => api.post_slow(
            &of_bot(format!("/actions/{}/approve", encode(&id)), Some(&bot)),
            json!({"payload_hash":payload_hash,"allow_ssh_command":true}),
            60,
        ),
        Action::ApproveEdited {
            bot,
            id,
            payload_hash,
            changes,
        } => {
            if payload_hash.is_empty() {
                return Err("审批内容已经变化，请重新读取。".into());
            }
            api.post_slow(
                &of_bot(
                    format!("/actions/{}/edit", encode(&id)),
                    Some(&bot).filter(|b| !b.is_empty()).map(String::as_str),
                ),
                json!({"payload_hash":payload_hash,"changes":changes}),
                60,
            )
        }
        Action::ApproveAlways {
            id,
            payload_hash,
            thread,
        } => {
            let matches = !payload_hash.is_empty()
                && chat.body["actions"].as_array().is_some_and(|actions| {
                    actions.iter().any(|action| {
                        action["id"] == id
                            && action["payload_hash"] == payload_hash
                            && crate::presentation::can_keep_grant(action)
                    })
                });
            if !matches {
                return Err("审批内容已经变化，请重新读取。".into());
            }
            api.post_slow(
                &of_bot(format!("/actions/{}/approve", encode(&id)), bot),
                json!({"payload_hash":payload_hash,"always":!thread,"thread":thread}),
                60,
            )
        }
        Action::BatchActions { items, approve } => {
            if items.is_empty() {
                return Ok(json!({"succeeded":[],"failed":[]}));
            }
            let decision = if approve { "approve" } else { "reject" };
            let mut succeeded = Vec::new();
            let mut failed: Vec<Value> = Vec::new();
            for (target_bot, chunk) in partition_batch_items(items) {
                let payload_items: Vec<Value> = chunk
                    .iter()
                    .map(|item| json!({"id": item.id, "payload_hash": item.payload_hash}))
                    .collect();
                let path = of_bot("/actions/batch".to_owned(), target_bot.as_deref());
                match api.post_slow(
                    &path,
                    json!({"items": payload_items, "decision": decision}),
                    60,
                ) {
                    Ok(reply) => {
                        if let Some(list) = reply["succeeded"].as_array() {
                            succeeded.extend(list.iter().cloned());
                        }
                        if let Some(list) = reply["failed"].as_array() {
                            failed.extend(list.iter().cloned());
                        }
                    }
                    Err(error) => {
                        for item in chunk {
                            failed.push(json!({"id": item.id, "error": error}));
                        }
                    }
                }
            }
            if !failed.is_empty() {
                let detail = failed
                    .first()
                    .and_then(|item| item["error"].as_str())
                    .unwrap_or("");
                return Err(format_batch_failure(succeeded.len(), failed.len(), detail));
            }
            Ok(json!({"succeeded": succeeded, "failed": failed}))
        }
        Action::Answer {
            id,
            payload_hash,
            answer,
            secret,
            secrets,
            skip,
            bot: origin,
        } => {
            if payload_hash.is_empty() {
                return Err("问题已经变化，请重新读取。".into());
            }
            if crate::composition::protected_chat_text(&answer) {
                return Err(crate::composition::protected_chat_notice());
            }
            let mut body = json!({"payload_hash":payload_hash,"text":answer,"secret":secret});
            if let Some(secrets) = secrets {
                body["secrets"] = json!(secrets);
            }
            if skip {
                body["skip"] = true.into();
            }
            api.post(
                &of_bot(
                    format!("/actions/{}/answer", encode(&id)),
                    origin.as_deref().or(bot),
                ),
                body,
            )
        }
        Action::CreateBot {
            name,
            emoji,
            appearance,
            group,
            approval,
            purpose,
            provider,
        } => {
            let mut body = Value::Object(appearance);
            body["name"] = name.into();
            body["avatar_emoji"] = emoji.into();
            if !purpose.is_empty() {
                body["purpose"] = purpose.into();
            }
            if let Some(provider) = provider.filter(|p| !p.is_empty()) {
                body["provider"] = provider.into();
            }
            let signature = body.to_string();
            if create_attempt
                .as_ref()
                .is_none_or(|(old, _)| *old != signature)
            {
                *create_attempt = Some((signature, Api::request_id()));
            }
            body["idempotency_key"] = create_attempt.as_ref().unwrap().1.clone().into();
            let mut result = api.post("/bots", body)?;
            let mut settings = serde_json::Map::new();
            if let Some(group) = group {
                settings.insert("group_id".into(), group.resolve(api)?.into());
            }
            if let Some(approval) = approval {
                settings.insert("approval".into(), approval.into());
            }
            if !settings.is_empty() {
                let id = result
                    .str_nonempty("id")
                    .ok_or("未收到 Bot 编号，请重新读取后再试。")?;
                result = api.patch(&format!("/bots/{}", encode(id)), Value::Object(settings))?;
            }
            *create_attempt = None;
            Ok(result)
        }
        Action::ClaimCat { name, .. } => {
            let cat = api.post("/cat", json!({"name":name}))?;
            if cat["special"] != "cat"
                || cat["hidden"] != false
                || cat["id"].as_str().is_none_or(str::is_empty)
            {
                return Err("未收到小猫资料，请刷新后再试。".into());
            }
            Ok(cat)
        }
        Action::SaveRoom {
            id,
            name,
            members,
            rename,
            reseat,
            upgrade,
        } => {
            let Some(id) = id else {
                return api
                    .post(
                        "/rooms",
                        json!({"name": name, "members": members, "mode": crate::model::COMMANDER}),
                    )
                    .map_err(|error| {
                        genmubot_client_core::i18n::t(
                            "{0}\n如请求结果未知，请先检查 Bot 列表，再决定是否重试。",
                            &[&error],
                        )
                    });
            };
            let encoded = encode(&id);
            let mut result = if reseat {
                let mut body = json!({"members":members});
                if upgrade {
                    body["commander"] = json!(members.first());
                }
                api.post(&format!("/rooms/{encoded}/members"), body)?
            } else {
                Value::Null
            };
            if rename {
                result = api
                    .patch(&format!("/bots/{encoded}"), json!({"name": name}))
                    .map_err(|error| {
                        if reseat {
                            genmubot_client_core::i18n::t(
                                "协作成员已保存，协作名称保存失败。{0}",
                                &[&error],
                            )
                        } else {
                            error
                        }
                    })?;
            }
            Ok(result)
        }
        Action::Coordinate {
            room,
            plan_id,
            action,
            index,
        } => {
            let mut body = json!({"plan_id": plan_id, "action": action});
            if let Some(i) = index {
                body["index"] = json!(i);
            }
            api.post(&format!("/rooms/{}/coordination", encode(&room)), body)
        }
        Action::SaveBot { id, body } => api.patch(&format!("/bots/{}", encode(&id)), body),
        Action::ChooseModel { id, body } => choose_model(api, &id, body),
        Action::ChooseTabModel { id, thread, body } => api.patch(
            &format!("/bots/{}/threads/{}", encode(&id), encode(&thread)),
            body,
        ),
        Action::UpdateThreadMeta {
            bot,
            thread,
            title,
            pinned,
        } => {
            let mut body = serde_json::Map::new();
            if let Some(title) = title {
                body.insert(
                    "title".into(),
                    match title {
                        Some(t) => json!(t),
                        None => Value::Null,
                    },
                );
            }
            if let Some(pinned) = pinned {
                body.insert("pinned".into(), json!(pinned));
            }
            api.patch(
                &format!("/bots/{}/threads/{}/meta", encode(&bot), encode(&thread)),
                Value::Object(body),
            )
        }
        Action::ToggleBookmark {
            bot,
            entry_id,
            bookmarked,
        } => {
            if bookmarked {
                api.post(
                    &format!("/bots/{}/bookmarks", encode(&bot)),
                    json!({ "entry_id": entry_id }),
                )
            } else {
                api.delete(
                    &format!("/bots/{}/bookmarks/{entry_id}", encode(&bot)),
                    None,
                )
            }
        }
        Action::ExportThreadToSpace { bot, thread } => {
            let body = match thread.as_deref().filter(|t| !t.is_empty()) {
                Some(t) => json!({ "thread": t }),
                None => json!({}),
            };
            api.post(&format!("/bots/{}/export-space", encode(&bot)), body)
        }
        Action::ChooseCompanyModel { id, body } => {
            api.patch(&format!("/bots/{}/model-choice", encode(&id)), body)
        }
        Action::EditIsland { id, changes } => {
            api.patch(&format!("/islands/{}", encode(&id)), changes)
        }
        Action::ClearIsland(id) => {
            let response = api.post(&format!("/islands/{}/data", encode(&id)), Value::Null)?;
            if response["saved"] == true {
                Ok(response)
            } else {
                Err("挂件已不存在，内容未清空。".into())
            }
        }
        Action::DeleteIsland(id) => {
            let response = api.delete(&format!("/islands/{}", encode(&id)), None)?;
            if response["deleted"] == true {
                Ok(response)
            } else {
                Err("挂件已经移除，请重新读取列表。".into())
            }
        }
        Action::CreateConnectorIsland(kind) => {
            let connector = crate::view::connector_widget::app(&kind);
            let path = crate::view::connector_widget::at(&kind, "/islands/connector");
            api.post(&path, json!({"connector": connector}))
        }
        Action::SaveSettings(body) => api.patch("/settings", body),
        Action::OldData(import) => api.post(crate::view::old_data::PATH, json!({"import": import})),
        Action::MoveSpace(folder) => {
            api.post(crate::view::panels::storage::PATH, json!({"path": folder}))
        }
        Action::SaveUsageBudget {
            daily_usd,
            monthly_usd,
            warn_percent,
        } => api.put(
            crate::model::USAGE_BUDGET,
            json!({
                "daily_usd": daily_usd,
                "monthly_usd": monthly_usd,
                "warn_percent": warn_percent,
            }),
        ),
        Action::CreateBackup { include_space } => api.post_slow(
            crate::view::panels::storage::BACKUPS,
            json!({ "include_space": include_space }),
            300,
        ),
        Action::DeleteBackup { id } => api.delete(
            &format!("{}/{}", crate::view::panels::storage::BACKUPS, encode(&id)),
            None,
        ),
        Action::ImportBackup { path, passphrase } => {
            api.restore_backup(std::path::Path::new(&path), passphrase)
        }
        Action::AccountSignOut => api.post("/genmu/signout", json!({})),
        Action::Team { path, change, .. } => match change {
            // Workbench handoff, restart and upgrade can wait on a container.
            TeamChange::Post(body) => api.post_slow(&path, body, 180),
            TeamChange::Put(body) if path.starts_with("/team/vault/") => {
                api.put_slow(&path, body, 180)
            }
            TeamChange::Put(body) => api.put(&path, body),
            TeamChange::Patch(body) => api.patch(&path, body),
            TeamChange::Delete => api.delete(&path, None),
        },
        Action::ProviderOperation {
            id,
            operation,
            body,
            computer,
        } => provider_actions::provider(api, &id, &operation, body, computer.as_deref()),
        Action::SaveVendor { id, body, computer } => {
            provider_actions::save_vendor(api, id.as_deref(), body, computer.as_deref())
        }
        Action::DeleteVendor { id, computer } => {
            provider_actions::delete_vendor(api, &id, computer.as_deref())
        }
        Action::Reaction(action) => composition_request(api, action.request(&action.scope)?),
        Action::RevertTurn(action) => composition_request(api, action.request(&action.scope)?),
        Action::ReapplyTurn(action) => composition_request(api, action.request(&action.scope)?),
        Action::HandoffThread {
            bot, source_thread, ..
        } => {
            if !crate::composition::valid_id(&bot, 128) {
                return Err("Bot 编号无效。".into());
            }
            let body = match source_thread.filter(|t| !t.is_empty()) {
                Some(thread) => json!({ "source_thread": thread }),
                None => json!({ "source_thread": "" }),
            };
            api.post_slow(
                &format!("/bots/{}/threads/compact", encode(&bot)),
                body,
                120,
            )
        }
        Action::ForkThread {
            bot,
            source_thread,
            up_to_task_id,
            ..
        } => {
            if !crate::composition::valid_id(&bot, 128) {
                return Err("Bot 编号无效。".into());
            }
            if !crate::composition::valid_id(&up_to_task_id, 128) {
                return Err("消息任务编号无效。".into());
            }
            let body = json!({
                "source_thread": source_thread.filter(|t| !t.is_empty()),
                "up_to_task_id": up_to_task_id,
            });
            api.post_slow(&format!("/bots/{}/threads/fork", encode(&bot)), body, 120)
        }
        Action::ShowAnswer(action) => composition_request(api, action.request(&action.scope)?),
        Action::ForgetTurn(action) => {
            let response = composition_request(api, action.request(&action.scope)?)?;
            action.accepted(&response)?;
            Ok(response)
        }
        Action::Routine { bot_id, change } => {
            let query = if bot_id.is_empty() {
                String::new()
            } else {
                format!("?bot={}", encode(&bot_id))
            };
            match change {
                crate::model::RoutineChange::Create(body) => {
                    api.post(crate::view::panels::routines::PATH, body)
                }
                crate::model::RoutineChange::Update { id, body } => api.patch(
                    &format!(
                        "{}/{}{query}",
                        crate::view::panels::routines::PATH,
                        encode(&id)
                    ),
                    body,
                ),
                crate::model::RoutineChange::Run(id) => api.post(
                    &format!(
                        "{}/{}/run{query}",
                        crate::view::panels::routines::PATH,
                        encode(&id)
                    ),
                    json!({}),
                ),
                crate::model::RoutineChange::Retry(id) => api.post(
                    &format!(
                        "{}/{}/retry{query}",
                        crate::view::panels::routines::PATH,
                        encode(&id)
                    ),
                    json!({}),
                ),
                crate::model::RoutineChange::Delete(id) => api.delete(
                    &format!(
                        "{}/{}{query}",
                        crate::view::panels::routines::PATH,
                        encode(&id)
                    ),
                    None,
                ),
            }
        }
        _ => Err("这个操作尚未接通。".into()),
    }
}

const BATCH_ACTION_CHUNK: usize = 20;

fn partition_batch_items(
    items: Vec<crate::model::BatchActionItem>,
) -> Vec<(Option<String>, Vec<crate::model::BatchActionItem>)> {
    let mut order: Vec<Option<String>> = Vec::new();
    let mut grouped: HashMap<Option<String>, Vec<crate::model::BatchActionItem>> = HashMap::new();
    for item in items {
        let key = item.bot.clone().filter(|b| !b.is_empty());
        if !grouped.contains_key(&key) {
            order.push(key.clone());
        }
        grouped.entry(key).or_default().push(item);
    }
    let mut chunks = Vec::new();
    for key in order {
        if let Some(group) = grouped.remove(&key) {
            for chunk in group.chunks(BATCH_ACTION_CHUNK) {
                chunks.push((key.clone(), chunk.to_vec()));
            }
        }
    }
    chunks
}

fn format_batch_failure(succeeded: usize, failed: usize, detail: &str) -> String {
    if detail.is_empty() {
        genmubot_client_core::i18n::t(
            "已完成 {0} 项，{1} 项失败。",
            &[&succeeded.to_string(), &failed.to_string()],
        )
    } else {
        let localized = genmubot_client_core::i18n::t_server(detail);
        genmubot_client_core::i18n::t(
            "已完成 {0} 项，{1} 项失败：{2}",
            &[&succeeded.to_string(), &failed.to_string(), &localized],
        )
    }
}

pub(super) fn queued_path(conversation: &crate::composition::Conversation, task: &str) -> String {
    format!(
        "/bots/{}/queued/{}?thread={}",
        encode(&conversation.bot),
        encode(task),
        encode(&conversation.thread),
    )
}

fn choose_model(api: &Api, bot: &str, body: Value) -> Result<Value, String> {
    let fields = body
        .as_object()
        .filter(|fields| !fields.is_empty())
        .ok_or("模型选择信息无效，请重新选择。")?;
    let valid = fields.iter().all(|(key, value)| match key.as_str() {
        "provider" => matches!(
            value.as_str(),
            Some("codex" | "claude" | "cursor" | "antigravity" | "opencode" | "gemini")
        ),
        "model" | "vendor" | "effort" | "speed" => {
            value.is_null()
                || value.as_str().is_some_and(|value| {
                    !value.is_empty() && value.len() <= 128 && !value.chars().any(char::is_control)
                })
        }
        _ => false,
    });
    if !valid || bot.is_empty() || bot.len() > 128 {
        return Err("模型选择信息无效，请重新选择。".into());
    }
    api.patch(&format!("/bots/{}", encode(bot)), body)
}

fn close_thread(
    api: &Api,
    target: &crate::composition::Conversation,
    confirmed: bool,
    bot: Option<&str>,
    thread: Option<&str>,
    chat: &Chat,
    mut removed: impl FnMut(String, Result<Value, String>),
) -> Result<(), String> {
    // A confirmed close names its own conversation. An unsaved draft must still be open.
    if bot != Some(target.bot.as_str())
        || target.thread.is_empty()
        || (!confirmed && thread != Some(target.thread.as_str()))
    {
        return Err("对话已经切换，请重新选择要关闭的分页。".into());
    }
    let threads = chat.body["threads"]
        .as_array()
        .ok_or("对话分页尚未读取，请稍后重试。")?;
    let saved = threads.iter().any(|tab| tab["id"] == target.thread);
    if saved && !confirmed {
        return Err("对话已保存，请确认后关闭。".into());
    }
    if saved {
        // Close the server thread before touching drafts so a refusal (e.g. 409 while a
        // background thread is still running) never destroys staged draft attachments.
        let reply = api.delete(
            &format!(
                "/bots/{}/threads/{}",
                encode(&target.bot),
                encode(&target.thread)
            ),
            None,
        )?;
        if reply["closed"] != target.thread {
            return Err("关闭结果尚不确定，请重新读取对话。".into());
        }
        // Best-effort draft cleanup once the thread is already closed on the server.
        if let Ok(files) = crate::attachments::load_drafts(api, &target.bot, Some(&target.thread)) {
            for file in files {
                let id = file["id"].as_str().expect("validated draft metadata");
                let reply = crate::attachments::remove(api, &target.bot, id);
                removed(id.to_owned(), reply);
            }
        }
        return Ok(());
    }
    // Unsent local tab: read its current drafts rather than deleting stale local IDs. A
    // failed cleanup keeps the tab open and its unremoved attachments recoverable.
    let files = crate::attachments::load_drafts(api, &target.bot, Some(&target.thread))?;
    for file in files {
        let id = file["id"].as_str().expect("validated draft metadata");
        let reply = crate::attachments::remove(api, &target.bot, id);
        let error = reply.as_ref().err().cloned();
        removed(id.to_owned(), reply);
        if let Some(error) = error {
            return Err(genmubot_client_core::i18n::t(
                "附件草稿尚未全部移除，对话仍保留。{0}",
                &[&genmubot_client_core::i18n::t_server(&error)],
            ));
        }
    }
    Ok(())
}

fn ensure_current(api: &Api, action: &HttpAction) -> Result<(), String> {
    if api.session() != Some(action.scope.session) || !api.is_current() {
        return Err("后台已经重启，请检查后手动重试。".into());
    }
    Ok(())
}
fn composition_request(api: &Api, action: HttpAction) -> Result<Value, String> {
    ensure_current(api, &action)?;
    match action.method {
        crate::composition::Method::Get => api.get(&action.path),
        crate::composition::Method::Post => {
            api.post(&action.path, action.body.unwrap_or_else(|| json!({})))
        }
        crate::composition::Method::Patch => {
            api.patch(&action.path, action.body.unwrap_or_else(|| json!({})))
        }
        crate::composition::Method::Delete => api.delete(&action.path, action.body),
    }
}
fn retry_request(
    snapshot: &crate::composition::SendSnapshot,
    retries: &mut HashMap<String, String>,
) -> Result<HttpAction, String> {
    let source = snapshot.source_entry.ok_or("原消息编号无效。")?;
    let request_id = retries
        .entry(format!("{}:{source}", snapshot.scope.conversation.bot))
        .or_insert_with(Api::request_id)
        .clone();
    snapshot.request(&request_id, &snapshot.scope)
}

/// The answered turn a Regenerate replaces: one to delete before sending, or one the message
/// names. The server swaps the answers as it accepts the message; an older host can only delete
/// the old turn first, and were the send to fail then, its words go back into the composer. Files
/// could not go back with them and are not sent twice, so a turn with files is kept beside the new
/// one.
fn replaced_turn<'a>(
    snapshot: &'a crate::composition::SendSnapshot,
    boot: &Value,
) -> (Option<&'a str>, Option<&'a str>) {
    let task = snapshot
        .replaces
        .as_deref()
        .filter(|_| snapshot.attachment_ids.is_empty());
    if crate::capabilities::node_answer_versions(boot) {
        (None, task)
    } else {
        (task, None)
    }
}

/// Panel reads that run off the main worker loop via `Uploads::read_panel`.
fn async_panel_read(path: &str) -> bool {
    crate::view::quick_action::reads(path)
        || path.starts_with("/skills?bot=")
        || matches!(
            path,
            crate::view::market::sheet::PATH | crate::view::market::sheet::TEMPLATES_PATH
        )
        || super::uploads::catalogue_read(path)
        || crate::hooks::default_hooks()
            .runtime()
            .panel_route(path)
            .async_read
        || crate::view::bot_details::preview::reads(path)
        || matches!(
            path,
            crate::view::vault::PATH
                | crate::view::vault::SHARED_PATH
                | crate::view::vault::PERSONAL_PATH
        )
        || crate::model::team_deployment_read(path)
        || crate::view::github_ci_read(path)
        || usage_read(path)
        || crate::model::development_readiness_read(path)
        || crate::model::dev_workbench_read(path)
}

fn team_reply_is_scoped(path: &str, inline: bool) -> bool {
    inline
        || crate::hooks::default_hooks()
            .runtime()
            .panel_route(path)
            .scoped_team_reply
        || crate::view::vault::replies(path)
        || path == crate::view::connector_widget::TEAM_SETTINGS
        || crate::model::team_deployment_read(path)
}

fn plain_read_is_scoped(path: &str) -> bool {
    crate::hooks::default_hooks()
        .runtime()
        .panel_route(path)
        .scoped_plain_read
        || matches!(
            path,
            crate::view::panels::storage::BACKUPS | crate::model::USAGE_BUDGET
        )
        || path == crate::view::panels::routines::PATH
        || crate::view::panels::routines::reads_runs(path)
        || crate::view::panels::routines::reads_bot_routines(path)
        || crate::model::reads_chat_shortcuts(path)
        || path.starts_with("/memory/history?")
}

fn usage_read(path: &str) -> bool {
    crate::hooks::default_hooks()
        .runtime()
        .panel_route(path)
        .usage_read
        || path == crate::model::USAGE_STORAGE
        // The budget can wait on other desktops' reports; it is read after runs (`poll_budget`).
        || path == crate::model::USAGE_BUDGET
        || path.starts_with(crate::model::USAGE_LIMITS)
        || crate::model::USAGE_RANGES
            .iter()
            .any(|(_, _, route)| *route == path)
}

/// A page the worker reads with a plain `GET`; any other `ReadPanel` is not wired up.
fn plain_read(path: &str) -> bool {
    crate::hooks::default_hooks().runtime().panel_route(path).plain_read
        || [
            "/genmu",
            crate::view::old_data::PATH,
            crate::view::panels::storage::PATH,
            crate::view::panels::storage::BACKUPS,
            crate::model::USAGE_BUDGET,
            "/settings",
            "/providers",
            "/connectors",
            crate::view::panels::connections::TEAM,
            crate::view::vault::PERSONAL_PATH,
            crate::view::panels::routines::PATH,
            crate::model::USAGE_LIMITS,
            crate::model::USAGE_TODAY,
            crate::model::WAITING,
        ]
        .contains(&path)
        // A team Bot's models, read from the company for an admin.
        || path.starts_with("/providers?bot=")
        || path.starts_with("/providers?computer=")
        // The computers a team Bot can run on, for an admin.
        || path.starts_with("/computers?bot=")
        // Another desktop's limits, on the screen edge's bar.
        || path.starts_with("/usage/limits?computer=")
        // An approval card's letters and folders: plain reads.
        || path.starts_with("/mail/")
        // Memory & persona snapshot history in Space.
        || path.starts_with("/memory/history?")
        || crate::view::panels::routines::reads_runs(path)
        || crate::view::panels::routines::reads_bot_routines(path)
        || crate::model::reads_chat_shortcuts(path)
        || usage_read(path)
}

/// Billing also needs a failure to release its button; a failed move drops its cached capability.
fn panel_reply(path: &str, result: &Result<Value, String>) -> Option<Result<Value, String>> {
    match result {
        Ok(value) => Some(Ok(value.clone())),
        Err(error) => crate::hooks::default_hooks()
            .runtime()
            .panel_route(path)
            .keeps_error
            .then(|| Err(error.clone())),
    }
}

pub(super) fn parse_search_results(
    mut response: Value,
) -> Result<crate::model::SearchResults, String> {
    let chat = if response["hits"].is_null() {
        Vec::new()
    } else {
        serde_json::from_value(response["hits"].take())
            .map_err(|_| "搜索结果无法读取，请重试。".to_owned())?
    };
    let space = serde_json::from_value(response["space"].take()).unwrap_or_default();
    let memory = serde_json::from_value(response["memory"].take()).unwrap_or_default();
    let widgets = serde_json::from_value(response["widgets"].take()).unwrap_or_default();
    Ok(crate::model::SearchResults {
        chat,
        space,
        memory,
        widgets,
    })
}

#[cfg(test)]
pub(super) fn run_finish_resume_with_main_after_closed(tab: &str) -> Vec<Event> {
    let (mut worker, events) = etag_tests::test_worker();
    let (_tx, rx) = mpsc::channel();
    worker.selected = Some("alpha".into());
    worker.thread = Some(tab.to_owned());
    worker.chat_view = 9;
    worker.chat_poll = Some(ChatPoll {
        read: ChatRead::MainAfterClosed(tab.to_owned()),
        reply: rx,
    });
    worker.finish_resume();
    assert!(worker.chat_poll.is_none());
    events.try_iter().collect()
}

#[cfg(test)]
pub(super) fn run_finish_resume_with_find_older(
    location: SearchLocation,
    serial: u64,
) -> Vec<Event> {
    let (mut worker, events) = etag_tests::test_worker();
    let (_tx, rx) = mpsc::channel();
    worker.selected = Some(location.scope.conversation.bot.clone());
    worker.chat_poll = Some(ChatPoll {
        read: ChatRead::Older(Some((location, serial))),
        reply: rx,
    });
    worker.finish_resume();
    assert!(worker.chat_poll.is_none());
    events.try_iter().collect()
}

#[cfg(test)]
pub(super) fn run_retry_send_completion_cycle(
    snapshot: &crate::composition::SendSnapshot,
) -> (String, String, String) {
    let (mut worker, _events) = etag_tests::test_worker();
    let first = retry_request(snapshot, &mut worker.retries).unwrap();
    let first_id = first.body.as_ref().unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Transient failure must retain the idempotency key for safe retry.
    let (_tx1, rx1) = mpsc::channel();
    worker.sending = Some(SendPoll {
        request_id: Some(first_id.clone()),
        scope: snapshot.scope.clone(),
        origin: SendOrigin::Composer,
        snapshot: None,
        operation: 1,
        sent: None,
        unsent: None,
        reply: rx1,
    });
    worker.complete_send(Err("network timeout".into()));
    let after_err = retry_request(snapshot, &mut worker.retries).unwrap();
    let after_err_id = after_err.body.as_ref().unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Successful send must clear the cached retry key so a 2nd Regenerate gets a new ID.
    let (_tx2, rx2) = mpsc::channel();
    worker.sending = Some(SendPoll {
        request_id: Some(after_err_id.clone()),
        scope: snapshot.scope.clone(),
        origin: SendOrigin::Composer,
        snapshot: None,
        operation: 2,
        sent: None,
        unsent: None,
        reply: rx2,
    });
    worker.complete_send(Ok(SendReceipt {
        task_id: "task-regen-1".into(),
        message: None,
        task: None,
    }));
    let second = retry_request(snapshot, &mut worker.retries).unwrap();
    let second_id = second.body.as_ref().unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_owned();
    (first_id, after_err_id, second_id)
}

#[cfg(all(test, unix))]
pub(super) fn run_mutation_job_against_ok_server(
    build_job: impl FnOnce(u32) -> MutationJob,
) -> (u32, Result<UiApply, String>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let home = tempfile::tempdir().unwrap();
    let (server, session) = crate::controller::tests::ready_backend(port, home.path());
    let mut raw_api = Api::new(port, server.clone(), Some(session));
    raw_api.csrf = "fixture-csrf-token".into();
    let api = Some(raw_api);
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_flag = stop.clone();
    let http_thread = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !stop_flag.load(std::sync::atomic::Ordering::Relaxed) && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut content_len = 0usize;
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        if line == "\r\n" || line == "\n" {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                        line.clear();
                    }
                    if content_len > 0 {
                        let mut body = vec![0u8; content_len];
                        let _ = reader.read_exact(&mut body);
                    }
                    let body = r#"{"ok":true,"csrf":"test-csrf"}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    let job = build_job(session);
    let mut chat = Chat::default();
    let mut cache = ChatCache::default();
    let mut create_attempt = None;
    let mut providers_watched = false;
    let mut refresh_providers = false;
    let mut cli_watch = CliStatusWatch::default();
    let hooks = crate::hooks::default_hooks();
    let emit = |_: Event| {};
    let mut ctx = MutationContext {
        api: &api,
        session,
        selected: Some("alpha"),
        thread: None,
        chat: &mut chat,
        cache: &mut cache,
        create_attempt: &mut create_attempt,
        providers_watched: &mut providers_watched,
        refresh_providers: &mut refresh_providers,
        cli_watch: &mut cli_watch,
        hooks: hooks.as_ref(),
        emit: &emit,
        lifecycle: MutationLifecycle::None,
    };
    let out = (job.execute)(&mut ctx);
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = http_thread.join();
    server.quit();
    (session, out)
}

#[cfg(test)]
#[path = "worker_tests.rs"]
mod tests;

#[cfg(all(test, unix))]
#[path = "worker_parity_tests.rs"]
mod parity_http_tests;

#[cfg(test)]
mod etag_tests {
    use super::*;

    /// Quitting after "Use this device" and before the main Bot is set up: the next launch
    /// still knows the setup is unfinished, and finishing or signing out forgets it.
    #[test]
    fn an_unfinished_local_setup_survives_a_relaunch_until_it_completes() {
        let profile = tempfile::tempdir().unwrap();
        let (mut worker, _events) = test_worker();
        worker.profile = Some(profile.path().to_owned());
        assert!(!local_setup_unfinished(Some(profile.path())));
        worker.set_local_setup(true);
        assert!(
            local_setup_unfinished(Some(profile.path())),
            "a relaunch reads it"
        );
        worker.set_local_setup(false);
        assert!(!local_setup_unfinished(Some(profile.path())));
        assert!(!worker.pending_local_setup);
        assert!(!local_setup_unfinished(None));
    }

    pub(super) fn test_worker() -> (
        Worker<impl Fn(Event) + Clone + Send + Sync + 'static>,
        mpsc::Receiver<Event>,
    ) {
        let (_cmd_tx, cmd_rx) = mpsc::channel();
        let (ev_tx, ev_rx) = mpsc::channel();
        let emit = move |event| {
            let _ = ev_tx.send(event);
        };
        let now = Instant::now();
        let worker = Worker {
            worker_id: 1,
            hooks: crate::hooks::default_hooks(),
            prefs: Preferences::default(),
            profile: None,
            port: 0,
            backend: Arc::new(Server::failed("test".into())),
            receive: cmd_rx,
            wake: Weak::new(),
            control: super::super::lifecycle::Control::default(),
            emit,
            api: None,
            setup_api: None,
            setup_attempted: false,
            preparing_local_host: false,
            workbench_open: true,
            workbench: None,
            previous_state: None,
            selected: Some("alpha".into()),
            thread: None,
            chat_view: 1,
            selected_is_room: false,
            chat: Chat::default(),
            chat_poll: None,
            cache: ChatCache::default(),
            sending: None,
            after_send: VecDeque::new(),
            pending_reads: HashMap::new(),
            retries: HashMap::new(),
            create_attempt: None,
            next_lists: now + Duration::from_secs(60),
            list_poll: None,
            cached_lists: None,
            onboarding_seed: None,
            pending_local_setup: false,
            list_connected: true,
            last_emitted_status: None,
            pending_list_domains: ListDomains::none(),
            pending_waiting_refresh: false,
            sync_wait_supported: true,
            sync_revisions: None,
            sync_waiter_bot: None,
            sync_waiter_chat_synced: false,
            sync_waiter_id: 0,
            sync_waiter_cancel: None,
            sync_waiter_desired_bot: None,
            sync_wait_rx: None,
            sync_wait_errors: 0,
            sync_wait_retry_at: None,
            next_chat: now + Duration::from_secs(60),
            was_shown: true,
            mentions: None,
            next_mentions: now,
            list_failures: 0,
            chat_failures: 0,
            preference_failures: 0,
            pending_preferences: None,
            shared_snapshot: None,
            shared_values: json!({}),
            providers_watched: false,
            refresh_providers: false,
            cli_watch: CliStatusWatch::default(),
            last_cli_stages: None,
            poll_pool: WorkerPool::with_limit("rune-test-poll-", 2),
            fanout_pool: Arc::new(WorkerPool::with_limit("rune-test-fanout-", 4)),
            uploads: super::super::uploads::Uploads::new(),
            uploads_active_until: None,
            next_command: None,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            next_swap: now,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            retirement: None,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            install_session: None,
        };
        (worker, ev_rx)
    }

    #[test]
    fn a_local_host_restarts_once_and_leaves_retry_available() {
        let (mut worker, _events) = test_worker();
        let mut opening = Ok(json!({"restart_required":true}));
        assert!(worker.needs_host_restart(&mut opening));
        assert!(!worker.needs_host_restart(&mut opening));
        assert!(opening.is_err());
        assert!(worker.needs_host_restart(&mut Ok(json!({"restart_required":true}))));
        assert!(!worker.needs_host_restart(&mut Ok(json!({}))));
    }

    /// Retry on the startup card starts a backend that failed to start; with nothing to
    /// start, the reason stays on screen.
    #[cfg(unix)]
    #[test]
    fn retry_starts_a_failed_backend_again() {
        use std::os::unix::fs::PermissionsExt;

        let (mut worker, events) = test_worker();
        assert!(matches!(
            worker.handle_onboarding(SetupRequest::Session { restore: true }),
            LoopStep::Poll
        ));
        assert!(events.try_iter().any(|event| matches!(
            event,
            Event::Onboarding(SetupResponse::Session(None, Err(reason), true)) if reason == "test"
        )));

        let home = tempfile::tempdir().unwrap();
        let script = home.path().join("child");
        // The first start ends at once without saying ready; the next is ready.
        std::fs::write(
            &script,
            "#!/bin/sh\nif [ ! -e \"$HOME/started\" ]; then touch \"$HOME/started\"; exit 1; fi\nprintf 'GENMUBOT_DESKTOP_READY\\n'\ncat >/dev/null\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        worker.backend = Arc::new(Server::start(
            script,
            52934,
            home.path().into(),
            home.path().join("log"),
            "fixture".into(),
        ));
        let wait = |backend: &Server, wanted: fn(&BackendState) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !wanted(&backend.state()) {
                assert!(Instant::now() < deadline, "{:?}", backend.state());
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait(&worker.backend, |state| {
            matches!(state, BackendState::Failed(_))
        });
        worker.previous_state = Some(worker.backend.state());
        assert!(matches!(
            worker.handle_onboarding(SetupRequest::Session { restore: true }),
            LoopStep::SkipPoll
        ));
        // The next pass reports the new start whatever it comes to.
        assert!(worker.previous_state.is_none());
        wait(&worker.backend, |state| {
            matches!(state, BackendState::Ready(_))
        });
        worker.backend.quit();
    }

    #[test]
    fn set_language_clears_list_active_and_parked_etags_and_schedules_chat_refresh() {
        let (mut worker, _events) = test_worker();
        let boot = json!({"owner": "u1", "primary": "p1"});
        let bots = vec![json!({"id": "alpha"}), json!({"id": "beta"})];
        worker.cache.update(Some(1), &boot, &bots, Some("alpha"));
        worker.cached_lists = Some(CachedLists {
            boot: boot.clone(),
            bots: bots.clone(),
            bots_etag: Some("W/\"bots-1\"".into()),
            groups: vec![json!({"id": "g1"})],
            groups_etag: Some("W/\"groups-1\"".into()),
            islands: vec![json!({"id": "i1"})],
            islands_etag: Some("W/\"islands-1\"".into()),
        });
        let mut parked_chat = Chat {
            body: json!({"entries": []}),
            cursor: 5,
            live_etag: Some(("/bots/beta/chat?after=5".into(), "W/\"beta-5\"".into())),
            ..Chat::default()
        };
        worker.cache.park(1, &mut parked_chat, Some("beta"), &None);
        assert!(
            worker
                .cache
                .parked_for("beta", None)
                .unwrap()
                .live_etag
                .is_some()
        );
        worker.chat.live_etag = Some(("/bots/alpha/chat?after=10".into(), "W/\"alpha-10\"".into()));

        let (_tx, rx) = mpsc::channel();
        worker.list_poll = Some(ListPoll {
            reply: rx,
            session: Some(1),
            deadline: Instant::now(),
            lists_current: true,
            preferences_current: true,
            seed: None,
        });
        let (_chat_tx, chat_rx) = mpsc::channel();
        worker.chat_poll = Some(ChatPoll {
            read: ChatRead::Live {
                deadline: Instant::now(),
                path: "/bots/alpha/chat?after=10".into(),
            },
            reply: chat_rx,
        });

        let before = Instant::now();
        worker.handle_action(1, Action::SetLanguage("en".into()));

        let cached = worker.cached_lists.as_ref().unwrap();
        assert_eq!(cached.bots_etag, None);
        assert_eq!(cached.groups_etag, None);
        assert_eq!(cached.islands_etag, None);
        assert_eq!(worker.chat.live_etag, None);
        assert_eq!(
            worker.cache.parked_for("beta", None).unwrap().live_etag,
            None
        );
        assert!(!worker.list_poll.as_ref().unwrap().lists_current);
        assert!(worker.chat_poll.is_none());
        assert_eq!(worker.pending_list_domains, ListDomains::all());
        assert!(worker.next_lists <= before + Duration::from_secs(1));
        assert!(worker.next_chat <= before + Duration::from_secs(1));

        // Resetting sync state also clears active and parked chat ETags.
        worker.chat.live_etag = Some(("/bots/alpha/chat?after=10".into(), "W/\"alpha-11\"".into()));
        worker.cache.parked_for_mut("beta", None).unwrap().live_etag =
            Some(("/bots/beta/chat?after=5".into(), "W/\"beta-6\"".into()));
        worker.reset_sync_state();
        assert!(worker.cached_lists.is_none());
        assert_eq!(worker.chat.live_etag, None);
        assert_eq!(
            worker.cache.parked_for("beta", None).unwrap().live_etag,
            None
        );

        // Restore default language so parallel/subsequent tests aren't affected.
        genmubot_client_core::i18n::set_language("zh-CN");
    }

    #[test]
    fn connector_reads_coalesce_only_within_a_bot_and_session_until_reply() {
        let (mut worker, events) = test_worker();
        // No API: even an immediate failure must come back on the async lane.
        let reads = [(1, "a"), (1, "b"), (1, "a"), (2, "a")];
        for _ in 0..2 {
            for (session, bot) in reads {
                worker.handle_read_panel(session, format!("/connectors?bot={bot}"));
            }
            assert!(events.try_recv().is_err());
            let mut seen = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(3);
            while seen.len() < 3 && Instant::now() < deadline {
                worker.drain_uploads();
                for reply in events.try_iter() {
                    let Event::PanelFor {
                        session,
                        path,
                        value: Err(_),
                    } = reply
                    else {
                        panic!("expected a session-scoped catalogue error");
                    };
                    seen.push((session, path));
                }
                std::thread::yield_now();
            }
            seen.sort();
            assert_eq!(
                seen,
                [(1, "a"), (1, "b"), (2, "a")]
                    .map(|(session, bot)| (session, format!("/connectors?bot={bot}")))
            );
        }
    }

    #[cfg(unix)]
    fn ready_test_api(port: u16) -> (tempfile::TempDir, Arc<Server>, u32, Api) {
        let home = tempfile::tempdir().unwrap();
        let (server, session) = crate::controller::tests::ready_backend(port, home.path());
        let api = Api::new(port, server.clone(), Some(session));
        (home, server, session, api)
    }

    #[cfg(unix)]
    #[test]
    fn a_partial_provider_page_finishes_on_the_same_node_without_another_click() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (_home, server, session, api) = ready_test_api(listener.local_addr().unwrap().port());
        let path = "/providers?computer=studio";
        let thread = std::thread::spawn(move || {
            for (suffix, pending) in [("&preview=0", 2), ("&preview=2", 1), ("", 0)] {
                let (mut socket, _) = listener.accept().unwrap();
                let request = BufReader::new(&socket).lines().next().unwrap().unwrap();
                assert!(
                    request.starts_with(&format!("GET /api{path}{suffix} ")),
                    "{request}"
                );
                let body = json!({"providers":[{"id":"codex","checking": pending > 1},
                    {"id":"claude","checking":pending > 0}]})
                .to_string();
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        let (mut worker, events) = test_worker();
        worker.backend = server.clone();
        worker.api = Some(api);
        worker.handle_read_panel(session, path.into());
        let deadline = Instant::now() + Duration::from_secs(5);
        for checking in [2, 1, 0] {
            loop {
                worker.poll_providers_refresh();
                if let Ok(Event::Panel { path: page, value }) = events.try_recv() {
                    assert_eq!(page, path);
                    assert_eq!(crate::model::providers_checking(&value.unwrap()), checking);
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert!(worker.cli_watch.pending.is_none());
        server.quit();
        thread.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn idle_remote_code_confirmation_completes_without_a_chat_or_list_update() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (_home, server, session, api) = ready_test_api(listener.local_addr().unwrap().port());
        let path = "/providers?computer=studio";
        let thread = std::thread::spawn(move || {
            for stage in ["signing_in", "gateway", "done"] {
                let (mut socket, _) = listener.accept().unwrap();
                let request = BufReader::new(&socket).lines().next().unwrap().unwrap();
                let target = if stage == "signing_in" {
                    "GET /api/providers?computer=studio&preview=0 "
                } else {
                    "GET /api/providers?computer=studio "
                };
                assert!(request.starts_with(target), "{request}");
                if stage == "gateway" {
                    write!(socket, "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                    continue;
                }
                let body = json!({"cli_jobs":[{"id":"j","provider":"claude","stage":stage,"confirming":stage=="signing_in"}]}).to_string();
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        let (mut worker, events) = test_worker();
        worker.backend = server.clone();
        worker.api = Some(api);
        worker.next_lists = Instant::now() + SYNC_FALLBACK_RESYNC;
        worker.next_chat = worker.next_lists;
        worker.handle_read_panel(session, path.into());
        let deadline = Instant::now() + Duration::from_secs(5);
        for expected in ["signing_in", "done"] {
            let reply = loop {
                worker.poll_providers_refresh();
                if let Ok(Event::Panel { path: page, value }) = events.try_recv() {
                    assert_eq!(page, path);
                    break value.unwrap();
                }
                assert!(Instant::now() < deadline, "no reply for {expected}");
                std::thread::sleep(Duration::from_millis(5));
            };
            assert_eq!(reply["cli_jobs"][0]["stage"], expected);
            if expected == "signing_in" {
                assert!(worker.idle_wait_timeout() <= Duration::from_millis(400));
                assert!(worker.cli_watch.pending.is_none());
            }
        }
        assert!(worker.cli_watch.next(Instant::now()).is_none());
        server.quit();
        thread.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn selective_list_read_returns_unchanged_on_304_and_updates_etag_on_200() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server_thread = std::thread::spawn(move || {
            let mut seen_inm = Vec::new();
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("")
                    .to_owned();
                let inm = req.lines().find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("if-none-match")
                        .then(|| v.trim().to_owned())
                });
                seen_inm.push((path.clone(), inm.clone()));
                let response = match (path.as_str(), inm.as_deref()) {
                    ("/api/bots", Some(r#"W/"b1""#)) => {
                        "HTTP/1.1 304 Not Modified\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_owned()
                    }
                    ("/api/bot-groups", Some(r#"W/"g1""#)) => {
                        let body = r#"{"groups":[{"id":"g2"}]}"#;
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: W/\"g2\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    ("/api/islands", Some(r#"W/"i1""#)) => {
                        "HTTP/1.1 304 Not Modified\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_owned()
                    }
                    other => panic!("unexpected request: {other:?}"),
                };
                stream.write_all(response.as_bytes()).unwrap();
            }
            seen_inm
        });

        let (_home, server, _session, mut api) = ready_test_api(port);
        let etags = ListEtags {
            bots: Some(r#"W/"b1""#.into()),
            groups: Some(r#"W/"g1""#.into()),
            islands: Some(r#"W/"i1""#.into()),
        };
        let fanout = WorkerPool::with_limit("rune-test-fanout-", 4);
        let delta = read_lists_selective(
            &mut api,
            ListDomains {
                boot: false,
                bots: true,
                groups: true,
                islands: true,
                prefs: false,
            },
            &etags,
            &fanout,
        )
        .unwrap();
        server.quit();

        assert!(delta.boot.is_none());
        assert!(matches!(delta.bots, ListField::Unchanged));
        assert!(matches!(delta.islands, ListField::Unchanged));
        match delta.groups {
            ListField::Updated(groups, etag) => {
                assert_eq!(groups, vec![json!({"id": "g2"})]);
                assert_eq!(etag.as_deref(), Some(r#"W/"g2""#));
            }
            ListField::Unchanged => panic!("expected updated groups"),
        }
        let seen = server_thread.join().unwrap();
        assert_eq!(seen.len(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn live_chat_poll_caches_etag_and_skips_prepare_on_304() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server_thread = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for step in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("")
                    .to_owned();
                let inm = req.lines().find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("if-none-match")
                        .then(|| v.trim().to_owned())
                });
                seen.push((path.clone(), inm.clone()));
                let response = match step {
                    0 => {
                        let body = r#"{"entries":[{"id":5,"kind":"user_message","content":"hi"}],"tasks":[],"next_cursor":5,"has_more":false,"actions":[],"threads":[],"reactions":[]}"#;
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: W/\"latest-5\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    1 => {
                        let body = r#"{"entries":[],"tasks":[],"next_cursor":5,"has_more":false,"actions":[],"threads":[],"reactions":[]}"#;
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: W/\"after-5\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    2 => {
                        assert_eq!(inm.as_deref(), Some(r#"W/"after-5""#));
                        "HTTP/1.1 304 Not Modified\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_owned()
                    }
                    _ => unreachable!(),
                };
                stream.write_all(response.as_bytes()).unwrap();
            }
            seen
        });

        let (_home, server, _session, api) = ready_test_api(port);
        let (mut worker, events) = test_worker();
        worker.api = Some(api);
        worker.selected = Some("alpha".into());

        // Step 0: initial latest=true advances cursor to 5 -> emits ChatPrepared, live_etag cleared (path changed).
        worker.next_chat = Instant::now();
        worker.poll_chat(true);
        let deadline = Instant::now() + Duration::from_secs(3);
        while worker.chat_poll.is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            worker.poll_chat(true);
        }
        assert!(matches!(events.try_recv(), Ok(Event::ChatPrepared { .. })));
        assert_eq!(worker.chat.cursor, 5);
        assert_eq!(worker.chat.live_etag, None);

        // Step 1: after=5 returns 200 unchanged with ETag -> stores live_etag for /bots/alpha/chat?after=5.
        worker.next_chat = Instant::now();
        worker.poll_chat(true);
        let deadline = Instant::now() + Duration::from_secs(3);
        while worker.chat_poll.is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            worker.poll_chat(true);
        }
        assert!(events.try_recv().is_err());
        assert_eq!(
            worker.chat.live_etag,
            Some(("/bots/alpha/chat?after=5".into(), r#"W/"after-5""#.into()))
        );

        // Step 2: after=5 sends If-None-Match: W/"after-5" -> receives 304, skips ChatPrepared, resets failures.
        worker.next_chat = Instant::now();
        worker.poll_chat(true);
        let deadline = Instant::now() + Duration::from_secs(3);
        while worker.chat_poll.is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            worker.poll_chat(true);
        }
        assert!(events.try_recv().is_err());
        assert_eq!(worker.chat_failures, 0);
        assert!(worker.next_chat > Instant::now());

        server.quit();
        let seen = server_thread.join().unwrap();
        assert_eq!(seen[0], ("/api/bots/alpha/chat?latest=true".into(), None));
        assert_eq!(seen[1], ("/api/bots/alpha/chat?after=5".into(), None));
        assert_eq!(
            seen[2],
            (
                "/api/bots/alpha/chat?after=5".into(),
                Some(r#"W/"after-5""#.into())
            )
        );
    }

    #[test]
    fn queued_and_consumed_sends_can_be_confirmed_before_the_post_returns() {
        let page = json!({
            "queued":[{"task":"q","request_id":"one","text":"again"}],
            "entries":[{"kind":"user_message","task_id":"f","request_id":"two","content":"again"},
                       {"kind":"task_event","task_id":"other","request_id":"three"}]
        });
        assert_eq!(synced_send(&page, "one").unwrap(), "q");
        assert_eq!(synced_send(&page, "two").unwrap(), "f");
        assert!(synced_send(&page, "three").is_none());
        assert!(synced_send(&page, "again").is_none());
    }

    #[test]
    fn an_older_send_ack_never_reopens_a_finished_or_waiting_turn() {
        let mut chat = Chat::default();
        let snapshot = crate::composition::SendSnapshot::capture(
            crate::composition::Scope::new(1, "alpha", None),
            "one",
            &[],
            Default::default(),
            Default::default(),
        )
        .unwrap();
        chat.merge(json!({"queued":[],"next_cursor":3,"entries":[{"id":3,"task_id":"t","kind":"user_message","content":"one"}],
            "tasks":[{"id":"t","bot_id":"alpha","status":"completed"}]}),false).unwrap();
        let receipt = SendReceipt {
            task_id: "t".into(),
            message: None,
            task: Some(json!({"id":"t","bot_id":"alpha","status":"running"})),
        };
        assert!(!chat.hydrate_sent(
            &snapshot.scope.conversation,
            false,
            &SendOrigin::Composer,
            &snapshot,
            &receipt
        ));
        assert_eq!(chat.tasks["t"]["status"], "completed");
        chat.tasks.get_mut("t").unwrap()["status"] = "running".into();
        chat.body["actions"] = json!([{"id":"q","task_id":"t","status":"pending"}]);
        assert!(!chat.can_poll_delta_only("alpha", None, false));
        chat.body["actions"][0]["status"] = "answered".into();
        assert!(chat.can_poll_delta_only("alpha", None, false));
    }

    #[test]
    fn a_recovered_queue_uses_the_server_target_and_flags() {
        for flags in [
            json!({"receiving":true}),
            json!({"held":true}),
            json!({"follow_up":"new"}),
            json!({}),
        ] {
            let mut chat = Chat::default();
            let snapshot = crate::composition::SendSnapshot::capture(
                crate::composition::Scope::new(1, "alpha", None),
                "one",
                &[],
                Default::default(),
                Default::default(),
            )
            .unwrap();
            let mut msg = flags.clone();
            msg["queue"] = true.into();
            let receipt = SendReceipt {
                task_id: "q".into(),
                message: Some(msg),
                task: Some(json!({"id":"q","bot_id":"alpha","status":"queued"})),
            };
            assert!(chat.hydrate_sent(
                &snapshot.scope.conversation,
                false,
                &SendOrigin::FollowUpComposer("old".into()),
                &snapshot,
                &receipt
            ));
            for name in ["held", "receiving", "follow_up"] {
                assert_eq!(chat.body["queued"][0][name], flags[name], "{name}, {flags}");
            }
            assert!(chat.entries.is_empty());
        }
    }

    #[test]
    fn deferred_receipts_stay_in_the_queue_until_the_chat_has_the_message() {
        for origin in [
            SendOrigin::Composer,
            SendOrigin::QueuedComposer,
            SendOrigin::FollowUpComposer("active".into()),
        ] {
            let mut chat = Chat::default();
            chat.merge(
                json!({"queued":[],"next_cursor":5,"has_more":false,"entries":[],
                "tasks":[{"id":"active","bot_id":"alpha","status":"running"}]}),
                false,
            )
            .unwrap();
            let snapshot = crate::composition::SendSnapshot::capture(
                crate::composition::Scope::new(1, "alpha", None),
                "and test it",
                &[],
                Default::default(),
                Default::default(),
            )
            .unwrap();
            let receipt = SendReceipt {
                task_id: "next".into(),
                message: (origin == SendOrigin::Composer).then(|| json!({"queue":true})),
                task: None,
            };
            let hydrate = |chat: &mut Chat| {
                chat.hydrate_sent(
                    &snapshot.scope.conversation,
                    false,
                    &origin,
                    &snapshot,
                    &receipt,
                )
            };
            assert!(hydrate(&mut chat));
            assert!(!hydrate(&mut chat));
            let view = chat.prepare("alpha", None, false);
            assert!(!view.messages.iter().any(|m| m["task_id"] == "next"));
            let queue = view.queued.unwrap();
            assert_eq!(queue.len(), 1);
            assert_eq!(queue[0].text, "and test it");
            assert_eq!(
                queue[0].follow_up.is_some(),
                matches!(origin, SendOrigin::FollowUpComposer(_))
            );
            let mut delta =
                json!({"delta_only":true,"next_cursor":5,"has_more":false,"entries":[]});
            assert!(!chat.accept(delta.clone(), false).unwrap());
            delta["queued"] = json!([{"task":"next","text":"and test it","has_attachments":false,"receiving":true}]);
            delta["supplement_task"] = json!("active");
            delta["follow_up"] = json!(true);
            assert!(chat.accept(delta.clone(), false).unwrap());
            let view = chat.prepare("alpha", None, false);
            assert!(view.queued.unwrap()[0].receiving);
            assert_eq!(view.supplement.as_deref(), Some("active"));
            assert_eq!(view.follow_up, Some(true));
            assert!(!chat.accept(delta.clone(), false).unwrap());
            delta["entries"] =
                json!([{"task_id":"next","kind":"user_message","content":"and test it","id":6}]);
            delta["next_cursor"] = json!(6);
            delta["queued"] = json!([]);
            assert!(chat.accept(delta, false).unwrap());
            assert!(!hydrate(&mut chat));
            let view = chat.prepare("alpha", None, false);
            assert!(view.queued.unwrap().is_empty());
            assert_eq!(
                view.messages
                    .iter()
                    .filter(|m| m["role"] == "user" && m["text"] == "and test it")
                    .count(),
                1
            );
        }
    }

    #[test]
    fn regenerate_deletes_first_only_on_a_host_that_cannot_keep_the_answer() {
        let mut snapshot = crate::composition::SendSnapshot::retry(
            Scope::new(1, "alpha", None),
            &json!({"id":1,"kind":"user_message","content":"Ask"}),
        )
        .unwrap();
        let new = json!({"node_capabilities":{"answer_versions":true}});
        assert_eq!(replaced_turn(&snapshot, &new), (None, None));
        snapshot.replaces = Some("old".into());
        assert_eq!(replaced_turn(&snapshot, &new), (None, Some("old")));
        assert_eq!(replaced_turn(&snapshot, &json!({})), (Some("old"), None));
        snapshot.attachment_ids = vec!["file".into()];
        assert_eq!(replaced_turn(&snapshot, &new), (None, None));
    }

    /// Answers switched there and back between two reads: the one shown was never reported gone,
    /// and comes again under new entry IDs.
    #[test]
    fn an_answer_shown_again_is_drawn_once() {
        let mut chat = Chat::default();
        let turn = |task: &str, id: i64| {
            json!([{"id":id,"kind":"user_message","task_id":task,"content":"Ask"},
                   {"id":id+1,"kind":"event","task_id":task,"event":{"kind":"output","data":
                       {"type":"item.completed","item":{"type":"agent_message","text":task}}}}])
        };
        let page = |task: &str, id: i64, gone: Value| {
            json!({"entries":turn(task, id),"next_cursor":id+1,"has_more":false,"forgotten":gone,
                   "answers":["a","b"],
                   "tasks":[{"id":task,"bot_id":"alpha","status":"completed"}]})
        };
        chat.merge(page("b", 1, json!(["a"])), false).unwrap();
        chat.merge(page("b", 5, json!(["a"])), false).unwrap();
        let shown = chat.prepare("alpha", None, false).messages;
        let users: Vec<_> = shown.iter().filter(|m| m["role"] == "user").collect();
        assert_eq!(users.len(), 1);
        assert_eq!(users[0]["answers"], json!(["a", "b"]));
        chat.merge(page("a", 9, json!(["b"])), false).unwrap();
        let shown = chat.prepare("alpha", None, false).messages;
        assert!(shown.iter().all(|m| m["task_id"] == "a") && shown.len() == 2);
        // A silent turn of the Bot's own settled the choice: nothing else in the page is new.
        let settled =
            json!({"entries":[],"next_cursor":10,"has_more":false,"forgotten":["b"],"answers":[]});
        assert!(chat.accept(settled, false).unwrap());
        let shown = chat.prepare("alpha", None, false).messages;
        assert!(shown.iter().all(|m| m["answers"].is_null()));
    }

    #[test]
    fn a_server_queue_replaces_a_provisional_bubble_until_its_prompt_page_arrives() {
        let mut chat = Chat::default();
        chat.merge(
            json!({"queued":[],"next_cursor":5,"has_more":false,
                "entries":[{"kind":"user_message","task_id":"a","provisional":true}],
                "tasks":[{"id":"a","bot_id":"alpha","status":"running"}]}),
            false,
        )
        .unwrap();
        let queue = json!([{"task":"a","text":"same","has_attachments":false},
                           {"task":"b","text":"same","has_attachments":false}]);
        chat.accept(
            json!({"delta_only":true,"next_cursor":5,"has_more":false,"queued":queue}),
            false,
        )
        .unwrap();
        assert!(chat.entries.is_empty());
        assert!(!chat.prepare("alpha", None, false).running);
        chat.accept(
            json!({"next_cursor":6,"has_more":true,"queued":[],"forgotten":["b"]}),
            false,
        )
        .unwrap();
        let waiting = chat.prepare("alpha", None, false).queued.unwrap();
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].task, "a");
        assert!(waiting[0].receiving);

        // Older hosts do not send queue metadata with the prompt.
        chat.accept(
            json!({"delta_only":true,"next_cursor":7,"has_more":false,
                "entries":[{"id":7,"kind":"user_message","task_id":"a","content":"same"}]}),
            false,
        )
        .unwrap();
        let view = chat.prepare("alpha", None, false);
        assert!(view.queued.unwrap().is_empty());
        assert_eq!(view.messages.len(), 1);
        assert_eq!(view.messages[0]["text"], "same");
    }

    #[test]
    fn post_hydration_and_delta_only_polling_preserve_metadata_and_merge_receipts() {
        let mut chat = Chat::default();
        chat.merge(
            json!({
                "entries": [
                    {"id": 5, "kind": "user_message", "task_id": "t-old", "content": "Hello"}
                ],
                "tasks": [
                    {"id": "t-old", "bot_id": "alpha", "status": "completed"}
                ],
                "next_cursor": 5,
                "has_more": false,
                "bot": {"id": "alpha", "name": "Alpha"},
                "threads": [{"id": "notes", "title": "Notes"}],
                "actions": [{"id": "act-1", "status": "resolved"}],
                "reactions": [{"entry_id": 5, "emoji": "👍"}],
                "queued": [],
                "background": {"active": 0},
                "follow_up": null,
                "supplement_task": null,
                "memory_receipts": {"t-old": {"memory_updated": true}}
            }),
            false,
        )
        .unwrap();
        assert_eq!(
            chat.live_path("alpha", None, false).as_deref(),
            Some("/bots/alpha/chat?after=5")
        );

        // Direct POST /messages hydration inserts provisional user entry + running task immediately.
        let scope = crate::composition::Scope::new(1, "alpha", None);
        let snapshot = crate::composition::SendSnapshot::capture(
            scope.clone(),
            "Stream fast",
            &[],
            Default::default(),
            Default::default(),
        )
        .unwrap();
        let receipt = SendReceipt {
            task_id: "t-fast".into(),
            message: Some(json!({
                "id": 6,
                "kind": "user_message",
                "task_id": "t-fast",
                "content": "Stream fast"
            })),
            task: Some(json!({
                "id": "t-fast",
                "bot_id": "alpha",
                "status": "running"
            })),
        };
        assert!(chat.hydrate_sent(
            &scope.conversation,
            false,
            &SendOrigin::Composer,
            &snapshot,
            &receipt,
        ));
        let prepared = chat.prepare("alpha", None, false);
        assert!(prepared.running);
        assert!(
            prepared
                .messages
                .iter()
                .any(|m| m["role"] == "user" && m["text"] == "Stream fast")
        );
        // Active running task switches live polling path to delta_only=true.
        assert_eq!(
            chat.live_path("alpha", None, false).as_deref(),
            Some("/bots/alpha/chat?after=5&delta_only=true")
        );

        // Ingest delta_only=true incremental response: preserves body metadata & merges memory_receipts.
        chat.merge(
            json!({
                "delta_only": true,
                "entries": [
                    {"id": 6, "kind": "user_message", "task_id": "t-fast", "content": "Stream fast"},
                    {"id": 7, "kind": "task_event", "task_id": "t-fast",
                     "event": {"kind": "output", "data": {"type": "stream_event",
                         "event": {"type": "content_block_delta", "index": 0,
                             "delta": {"type": "thinking_delta", "thinking": "Checking cache"}}}}},
                    {"id": 8, "kind": "task_event", "task_id": "t-fast",
                     "event": {"kind": "output", "data": {"type": "stream_event",
                         "event": {"type": "content_block_delta", "index": 0,
                             "delta": {"type": "thinking_delta", "thinking": " hit"}}}}}
                ],
                "tasks": [
                    {"id": "t-fast", "bot_id": "alpha", "status": "running"}
                ],
                "next_cursor": 8,
                "has_more": false,
                "memory_receipts": {"t-fast": {"memory_updated": true}}
            }),
            false,
        )
        .unwrap();
        assert_eq!(chat.cursor, 8);
        assert_eq!(chat.body["bot"]["name"], "Alpha");
        assert_eq!(chat.body["threads"][0]["id"], "notes");
        assert_eq!(chat.body["actions"][0]["id"], "act-1");
        assert_eq!(chat.body["reactions"][0]["emoji"], "👍");
        assert_eq!(
            chat.body["memory_receipts"]["t-old"]["memory_updated"],
            true
        );
        assert_eq!(
            chat.body["memory_receipts"]["t-fast"]["memory_updated"],
            true
        );
        // Provisional entry was replaced cleanly without duplicating user_message #6.
        let user_fast_count = chat
            .entries
            .iter()
            .filter(|e| e["kind"] == "user_message" && e["task_id"] == "t-fast")
            .count();
        assert_eq!(user_fast_count, 1);

        // What a full reply said about its details goes back with the next short poll, also when
        // nothing else in it was new, and a short reply keeps it.
        for (details, delta_only) in [(4, false), (5, false), (9, true)] {
            let mut reply = chat.body.clone();
            reply["entries"] = json!([]);
            reply["details"] = json!(details);
            if delta_only {
                reply = json!({"delta_only": true, "next_cursor": 8, "has_more": false});
            }
            assert!(!chat.accept(reply, false).unwrap());
            assert_eq!(
                chat.live_path("alpha", None, false),
                Some(format!(
                    "/bots/alpha/chat?after=8&delta_only=true&details={}",
                    details.min(5)
                ))
            );
        }

        // Once the server omits delta_only on completion, full metadata replacement resumes.
        chat.merge(
            json!({
                "entries": [],
                "tasks": [
                    {"id": "t-fast", "bot_id": "alpha", "status": "completed"}
                ],
                "next_cursor": 8,
                "has_more": false,
                "bot": {"id": "alpha", "name": "Alpha"},
                "threads": [],
                "actions": [],
                "reactions": []
            }),
            false,
        )
        .unwrap();
        assert_eq!(
            chat.live_path("alpha", None, false).as_deref(),
            Some("/bots/alpha/chat?after=8")
        );
    }
}
