pub mod access;
pub mod api_bridge;
pub mod approvals;
pub mod attachments;
pub mod backgrounds;
pub mod backup;
mod bootstrap;
pub mod bot_config;
pub mod bot_package;
pub mod bot_pulls;
pub mod bot_resources;
pub mod bot_tools;
pub mod bot_workbench;
pub mod bridge_extras;
mod bridge_shared;
pub mod cat;
pub mod channels;
#[path = "../../shared/chat_secrets.rs"]
pub mod chat_secrets;
pub mod checkpoints;
pub mod cli_setup;
pub mod codex_bridge;
pub mod computer;
pub mod connector_widgets;
pub mod connectors;
#[path = "../../shared/crash.rs"]
pub mod crash;
pub mod credentials;
pub mod db_pool;
pub mod desktop_preferences;
pub mod desktop_setup;
pub mod dev_context;
pub mod fleet;
pub mod gemini_bridge;
#[cfg(test)]
pub mod globals;
pub mod hooks;
pub mod http_client;
#[path = "middleware.rs"]
mod http_middleware;
pub mod islands;
pub mod limits;
pub mod local_chats;
pub mod mail;
pub mod mcp;
pub mod memory;
pub mod node;
pub mod oauth_html;
pub mod outlive;
#[allow(dead_code)]
#[path = "../../shared/packed.rs"]
pub mod packed;
pub mod personality;
mod pictures;
pub mod processes;
pub mod project_updates;
pub mod providers;
pub mod quota;
pub mod reactions;
pub mod readiness;
pub mod release;
pub mod report;
pub mod rooms;
mod routes;
pub mod routines;
pub mod runner;
pub mod schema;
pub mod search;
pub mod service;
pub mod settings;
pub mod setup;
pub mod skills;
pub mod space;
pub mod special;
pub mod storage;
pub mod sync_hub;
pub mod task_context;
pub mod time_util;
pub mod tool_proxy;

/// An administrator can require a filesystem boundary even for full-access bots.
/// Only the Linux runner currently supports this additional boundary.
pub(crate) fn isolate_workspaces() -> bool {
    cfg!(target_os = "linux")
        && std::env::var_os("GENMUBOT_ISOLATE_WORKSPACES").is_some_and(|v| v == "1")
}

/// Keep capability and filtered egress listeners separate from the application port.
pub(crate) fn auxiliary_loopback() -> std::net::Ipv4Addr {
    if isolate_workspaces() {
        std::net::Ipv4Addr::new(127, 0, 0, 2)
    } else {
        std::net::Ipv4Addr::LOCALHOST
    }
}

mod turn_engine;
#[path = "../../shared/turn_failure.rs"]
mod turn_failure;
pub mod upgrade;
pub mod usage;
pub mod vault;
#[path = "../../shared/vault_templates.rs"]
pub mod vault_templates;
pub mod virtual_browser;
#[cfg(test)]
use axum::{extract::Request, http::Method};
use axum::{
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
pub use rusqlite::Connection;
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tokio::sync::watch;
use uuid::Uuid;

pub use bootstrap::{
    app, app_with_bundle, block_on_current_thread, block_on_multi_thread, desktop_runtime_db, port,
    run_cli, service_router, solo_app,
};
pub use http_middleware::{
    apply_conditional_etag, compute_weak_etag, etag_matches, extract_if_none_match, gzip_response,
    supports_conditional_etag,
};
pub use routes::{
    bootstrap, business_router, forget_grants, halt_with_reason, new_bot, retire, retire_now,
    router, stop, unlist_connector, workbench_router, Made, NewBot, RetireQuery, RETIRE,
};
pub(crate) use routes::{
    connection_changed, halt, halt_tasks, mcp_callback, signal_stop, task_bot, STOP_REQUESTED,
};
#[cfg(test)]
use turn_engine::{
    acquire_project_lock, backup_target, claim_and_plan_turn, done_so_far, done_so_far_for,
    fallback_event, finish_task_with_fallback, handed_over, load_worker_task_meta, overlapped,
    parallel_team_chat, picture, prepare_turn_launch, tool_outcome, turn_prompt, unbundled,
    ClaimedTurn, ProjectLockGuard, TurnInput, WorkerTaskMeta, CODEX_QUESTIONS, UNSAFE_FALLBACK,
};
pub use turn_engine::{
    actor_file_access, failover_reason, finish_task, is_failover_eligible_error, launch,
    lease_file, next_backup, persist_output, project_lock_key, settle_turn, spawn_writer,
    turn_tools, worker,
};
#[cfg(unix)]
pub use turn_engine::{end_sandbox, sandbox_lease};
pub(crate) use turn_engine::{
    event_parts, has_http_status_indicator, last_batch_saved, native_session, parallel_chat_sql,
};

pub type ApiResult = Result<Json<Value>, ApiError>;
pub const STORAGE_FAILURE: &str =
    "任务结果无法保存。工作已暂停；请检查磁盘空间和权限，然后重启 Genmubot。";
#[derive(Debug)]
pub struct ApiError(pub StatusCode, pub String);
/// Refusals a client acts on, named so it never has to compare the translated words.
const ERROR_CODES: [(&str, &str); 3] = [
    ("请先登录团队账号", "team_signed_out"),
    ("没有权限打开这个工作台", "workbench_refused"),
    (hooks::AUTH_ATTEMPT_EXPIRED, "auth_attempt_expired"),
];

/// Pluggable extension bundle assembled by an edition binary (pure OSS or commercial Pro).
#[derive(Clone)]
pub struct ServerBundle {
    pub hooks: Arc<dyn hooks::ServerHooks>,
    pub channels: Arc<channels::ChannelRegistry>,
    pub company: Option<&'static dyn bot_tools::CompanyTools>,
}

impl ServerBundle {
    /// Pure OSS bundle with zero commercial hooks, adapters, or tools.
    pub fn oss() -> Self {
        Self {
            hooks: Arc::new(hooks::NoopServerHooks),
            channels: Arc::new(channels::ChannelRegistry::new()),
            company: None,
        }
    }
}

static ACTIVE_BUNDLE: std::sync::OnceLock<ServerBundle> = std::sync::OnceLock::new();

/// Installs the process-wide extension bundle (no-op if already installed).
pub fn install_bundle(bundle: ServerBundle) {
    let _ = ACTIVE_BUNDLE.set(bundle);
}

/// Returns the installed extension bundle, falling back to pure OSS defaults.
pub fn active_bundle() -> &'static ServerBundle {
    static OSS: std::sync::OnceLock<ServerBundle> = std::sync::OnceLock::new();
    ACTIVE_BUNDLE
        .get()
        .unwrap_or_else(|| OSS.get_or_init(ServerBundle::oss))
}

pub fn default_lifecycle_hooks() -> &'static dyn hooks::LifecycleHooks {
    active_bundle().hooks.lifecycle()
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = json!({"error":self.1});
        if let Some((_, code)) = ERROR_CODES.iter().find(|(text, _)| *text == self.1) {
            body["code"] = json!(code);
        }
        (self.0, Json(body)).into_response()
    }
}
impl From<rusqlite::Error> for ApiError {
    fn from(e: rusqlite::Error) -> Self {
        if matches!(e, rusqlite::Error::QueryReturnedNoRows) {
            return Self(StatusCode::NOT_FOUND, "找不到这条记录".into());
        }
        eprintln!("database error: {e}");
        Self(StatusCode::INTERNAL_SERVER_ERROR, "数据库操作失败".into())
    }
}
pub fn bad(s: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, s.into())
}
pub fn unknown(s: &str) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, s.into())
}
pub fn conflict(s: &str) -> ApiError {
    ApiError(StatusCode::CONFLICT, s.into())
}
#[derive(Clone)]
pub struct App {
    pub db: Arc<Mutex<Connection>>,
    pub read_db: db_pool::ReadDbPool,
    pub sync: Arc<sync_hub::SyncHub>,
    pub warm_pool: Arc<runner::warm_pool::WarmPool>,
    pub currency_placed: Arc<tokio::sync::OnceCell<()>>,
    #[cfg(test)]
    pub currency_trace_url: Option<String>,
    #[cfg(test)]
    pub catalog_override: Option<Value>,
    pub shutting_down: Arc<AtomicBool>,
    /// The desktop app that started this backend is gone (`outlive`).
    pub outlived: Arc<AtomicBool>,
    pub storage_failed: Arc<AtomicBool>,
    pub workers_done: Arc<tokio::sync::Notify>,
    pub worker_handles: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    pub workspace_root: Arc<std::path::PathBuf>,
    /// The data folder. The Bots' folders may be in the space instead (`space::root`), so it is
    /// kept apart; left empty (tests), it is the folder holding `workspace_root`.
    pub data: Arc<std::path::PathBuf>,
    pub bot_creation: Arc<tokio::sync::Mutex<()>>,
    pub plan_reads: Arc<tokio::sync::Mutex<()>>,
    pub csrf: String,
    /// Set by the app that started this backend. Only a request carrying it gets the desktop
    /// session. The rest of the loopback API does not ask for it: see docs/security.md, Network.
    pub launch: Option<String>,
    pub local_origins: Arc<Vec<String>>,
    pub stops: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
    pub live_previews: Arc<bot_workbench::preview::LivePreviews>,
    pub projects: Arc<Mutex<HashMap<std::path::PathBuf, Arc<tokio::sync::RwLock<()>>>>>,
    pub drain_lock: Arc<Mutex<()>>,
    pub connectors: Arc<connectors::Hub>,
    pub channels: Arc<channels::ChannelRegistry>,
    pub company: Option<&'static dyn bot_tools::CompanyTools>,
    pub node_providers: Arc<credentials::Store>,
    pub usage: Arc<usage::Usage>,
    pub storage_scans: Arc<storage::Scans>,
    pub backup_transfers: Arc<backup::Transfers>,
    pub limits: Arc<limits::Limits>,
    pub computers: Arc<computer::Hub>,
    /// Isolated background browser surfaces (`virtual_browser`).
    pub virtual_browser: Arc<virtual_browser::VirtualSurfaceManager>,
    pub reminders: Arc<islands::Reminders>,
    pub notion_cache: Arc<Mutex<connector_widgets::NotionCache>>,
    pub schedule_errors: Arc<islands::ScheduleErrors>,
    pub cli: Arc<cli_setup::Jobs>,
    pub probes: Arc<providers::Probes>,
    /// Where this person's home and CLI folders are (`service::Profile`).
    pub profile: Arc<service::Profile>,
    pub mail_attempts: Arc<mail::microsoft::Attempts>,
    pub hooks: Arc<dyn hooks::ServerHooks>,
    /// Whose team workbench this is, its owner's and the team Bots' included. None outside a team;
    /// set when the workbench opens and never changed.
    pub team_user: Option<Arc<str>>,
    /// One welcome or claim of the cat at a time (`cat`).
    pub cat_claim: Arc<tokio::sync::Mutex<()>>,
    /// Exchange rates being asked for (`settings::rates`).
    pub rates_refreshing: Arc<AtomicBool>,
    pub desktop: bool,
    pub desktop_origin: Option<String>,
    pub desktop_primary: Option<desktop_setup::LocalPrimary>,
    /// This process has a workbench of its own. A desktop that only shows another one has none.
    pub business: bool,
    pub space: Arc<space::Hub>,
    pub cached_language: CachedLanguage,
}
pub type CachedLanguage = Arc<std::sync::RwLock<Option<(u64, Option<&'static str>)>>>;
impl App {
    pub fn data_dir(&self) -> std::path::PathBuf {
        if self.data.as_os_str().is_empty() {
            self.workspace_root
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_default()
        } else {
            (*self.data).clone()
        }
    }
    /// The database, also after a panic left its lock poisoned: SQLite rolled back whatever that
    /// panic was doing, and taking it here clears the poison for every other caller too.
    pub fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|poisoned| {
            self.db.clear_poison();
            poisoned.into_inner()
        })
    }
    /// A read-only database handle: uses a pooled WAL reader on file-backed DBs so read
    /// queries do not contend on the writer mutex, and falls back to `db()` for `:memory:`.
    pub fn read_db(&self) -> db_pool::ReadGuard<'_> {
        self.read_db.acquire(&self.db)
    }
    pub fn set_db(&mut self, c: Connection) {
        self.read_db.reset();
        self.read_db = if self.desktop {
            db_pool::ReadDbPool::for_desktop(&c)
        } else {
            db_pool::ReadDbPool::from_connection(&c)
        };
        self.db = Arc::new(Mutex::new(c));
        self.cached_language = Default::default();
    }
    pub fn origins(&self) -> Vec<String> {
        let mut all = (*self.local_origins).clone();
        if let Some(origin) = &self.desktop_origin {
            if !all.contains(origin) {
                all.push(origin.clone());
            }
        }
        all
    }
    /// Whether this is a team's workbench: a member's or the one the team Bots share.
    pub fn in_team(&self) -> bool {
        self.team_user.is_some()
    }
    /// Whether this is the workbench the team Bots share.
    pub fn shared(&self) -> bool {
        self.team_user.as_deref() == Some(hooks::CENTRAL_WORKBENCH)
    }
    pub fn export_only_error(&self) -> Option<ApiError> {
        self.hooks
            .execution()
            .export_only_reason(self)
            .map(|reason| ApiError(StatusCode::PAYMENT_REQUIRED, reason.into()))
    }
    pub fn require_admission(&self) -> Result<(), ApiError> {
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err(ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "工作台正在重新载入，请稍后再试".into(),
            ));
        }
        self.export_only_error().map_or(Ok(()), Err)
    }
    pub fn accepting_work(&self) -> bool {
        !self.shutting_down.load(Ordering::SeqCst)
            && self.hooks.policy().ready(self)
            && self.hooks.execution().export_only_reason(self).is_none()
    }
    /// Whether work nobody asked for just now may start: a routine, new mail, a followed pull
    /// request, a widget's own schedule. Once the app quit it waits for the next one, so the
    /// backend ends with the work that was under way (`outlive`).
    pub fn starting_work(&self) -> bool {
        self.accepting_work() && (!self.outlived.load(Ordering::SeqCst) || self.sync.has_waiters())
    }
    /// For what does not wait until the workbench has its limits: a message someone sends, and
    /// work with no task row (a widget's or an approval's).
    pub fn admit_unqueued(&self) -> Result<(), ApiError> {
        self.require_admission()?;
        self.hooks.policy().require_policy(self)
    }
}
pub(crate) fn effective_task_thread(a: &App, c: &Connection, task_id: &str) -> String {
    if a.shared() {
        bot_workbench::asking_thread(c, task_id).unwrap_or_default()
    } else {
        String::new()
    }
}

// Registration outlives every resource held by a task (child, capability lease,
// output writer, project lock). Shutdown waits until all registrations drop.
pub struct WorkerRegistration {
    pub app: App,
    pub id: String,
    pub bot: String,
}
impl Drop for WorkerRegistration {
    fn drop(&mut self) {
        let mut reported = None;
        // A worker that dies must not leave its bot blocked behind a task still `running`.
        if std::thread::panicking() {
            self.app.db.clear_poison();
            let c = self.app.db.lock().unwrap_or_else(|e| e.into_inner());
            let saved = finish_task(
                &self.app,
                &c,
                &self.id,
                Err("任务意外中断，请重试。".into()),
            );
            drop(c);
            match saved {
                Ok(Some((_, recipient))) => reported = recipient,
                Err(error) => pause_for_storage_failure(&self.app, &error),
                _ => {}
            }
        }
        self.app.live_previews.finish(&self.id);
        self.app
            .stops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
        self.app.workers_done.notify_waiters();
        // Registration is gone, so the next queued message finds the bot idle.
        bot_workbench::drain(&self.app, &self.bot);
        if let Some(bot) = reported {
            bot_workbench::drain(&self.app, &bot);
        }
        // Check with read_db first so 1:1 turns never acquire the global writer mutex on drop.
        let room = rooms::room_of(&self.app.read_db(), &self.id);
        if let Some(room) = room {
            // A panic or a turn rejected before launch skips normal room handoff.
            let next = {
                let mut c = self.app.db();
                rooms::coordination::interrupted(&self.app, &mut c, &room, &self.id)
            };
            for member in next {
                bot_workbench::drain(&self.app, &member);
            }
            bot_workbench::drain(&self.app, &room);
        }
    }
}
pub fn begin_shutdown(a: &App) {
    a.sync.close();
    a.warm_pool.close();
    // Before the database lock: the shared memory saves through it.
    a.space.live.flush();
    a.read_db.reset();
    if !a.business {
        a.shutting_down.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        let _ = computer::release_input();
        return;
    }
    // Serialize shutdown admission with launch's queued-state/registration check.
    let c = a.db.lock().unwrap_or_else(|e| e.into_inner());
    a.shutting_down.store(true, Ordering::SeqCst);
    #[cfg(windows)]
    let _ = computer::release_input();
    let saved = (|| -> rusqlite::Result<()> {
        let tx = c.unchecked_transaction()?;
        interrupt_unfinished(&tx, "服务正在关闭，任务已中断。", false)?;
        tx.commit()
    })();
    if let Err(e) = saved {
        eprintln!("Could not persist shutdown state: {e}");
    }
    for tx in a.stops.lock().unwrap_or_else(|e| e.into_inner()).values() {
        let _ = tx.send(true);
    }
}
// If even the failure state cannot be saved, stop work and report the fault through
// the API. A restart after repairing storage clears this in-memory failure flag.
pub(crate) fn pause_for_storage_failure(a: &App, error: &rusqlite::Error) {
    eprintln!("Task persistence failed; work paused: {error}");
    a.storage_failed.store(true, Ordering::SeqCst);
    begin_shutdown(a);
}
pub async fn wait_workers(a: &App) {
    loop {
        let done = a.workers_done.notified();
        tokio::pin!(done);
        done.as_mut().enable();
        if !a.stops.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            done.await;
            continue;
        }
        let handles =
            std::mem::take(&mut *a.worker_handles.lock().unwrap_or_else(|e| e.into_inner()));
        if handles.is_empty() {
            return;
        }
        // A finishing worker may hand on to the next queued message, so look again.
        for handle in handles {
            if let Err(e) = handle.await {
                eprintln!("Worker ended unexpectedly during shutdown: {e}");
            }
        }
    }
}
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler registration failed");
        tokio::select! {_=tokio::signal::ctrl_c()=>{},_=term.recv()=>{}}
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
pub fn init_db(c: &Connection) -> rusqlite::Result<()> {
    // The Bot list alone keeps about twenty statements for each row it reads (every 2.5 s);
    // the default of 16 would throw them out before the next row.
    c.set_prepared_statement_cache_capacity(128);
    // Older data is upgraded, with a backup, where the server opens its data folder.
    schema::upgrade(c, |from| {
        Err(format!(
            "data version {from} must be upgraded where its folder can be backed up"
        ))
    })?;
    c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA journal_size_limit=8388608; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000; PRAGMA cache_size=-8192; PRAGMA temp_store=MEMORY; PRAGMA mmap_size=67108864;
CREATE TABLE IF NOT EXISTS bots(id TEXT PRIMARY KEY,name TEXT NOT NULL,provider TEXT NOT NULL,project TEXT NOT NULL,created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')));
CREATE TABLE IF NOT EXISTS tasks(id TEXT PRIMARY KEY,bot_id TEXT NOT NULL REFERENCES bots(id),prompt TEXT NOT NULL,status TEXT NOT NULL,idempotency_key TEXT NOT NULL UNIQUE,created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')));
CREATE TABLE IF NOT EXISTS task_access(task_id TEXT PRIMARY KEY REFERENCES tasks(id),access TEXT NOT NULL,connectors TEXT,computer_use INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS bot_requests(key TEXT PRIMARY KEY,bot_id TEXT NOT NULL REFERENCES bots(id),payload TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS events(id INTEGER PRIMARY KEY AUTOINCREMENT,task_id TEXT NOT NULL REFERENCES tasks(id),kind TEXT NOT NULL,data TEXT NOT NULL,created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')));
CREATE INDEX IF NOT EXISTS tasks_bot_created ON tasks(bot_id,created_at);
CREATE INDEX IF NOT EXISTS tasks_bot_status ON tasks(bot_id,status);
CREATE INDEX IF NOT EXISTS tasks_queued ON tasks(bot_id,created_at) WHERE status='queued';
CREATE INDEX IF NOT EXISTS idx_tasks_status_updated ON tasks(status, updated_at);
CREATE INDEX IF NOT EXISTS idx_tasks_bot_updated ON tasks(bot_id, updated_at);
CREATE INDEX IF NOT EXISTS events_task_cursor ON events(task_id,id);
CREATE INDEX IF NOT EXISTS idx_events_bot_file_id ON events(json_extract(data,'$.file.id')) WHERE kind='bot_file';
CREATE INDEX IF NOT EXISTS idx_events_bot_file_bot ON events(json_extract(data,'$.file.bot_id')) WHERE kind='bot_file';
")?;
    c.execute_batch(schema::EVENT_INDEXES)?;
    task_context::init(c)?;
    bot_config::init(c)?;
    bot_resources::init(c)?;
    rooms::init(c)?;
    bot_workbench::init(c)?;
    search::init(c)?;
    providers::init(c)?;
    reactions::init(c)?;
    settings::init(c)?;
    default_lifecycle_hooks().init_db(c)?;
    attachments::init(c)?;
    approvals::init(c)?;
    bot_tools::git::init(c)?;
    routines::init(c)?;
    channels::init(c)?;
    islands::init(c)?;
    computer::init(c)?;
    fleet::init(c)?;
    bot_pulls::follow::init(c)?;
    quota::init(c)?;
    node::init(c)?;
    memory::init(c)?;
    skills::init(c)?;
    c.pragma_update(None, "user_version", schema::CURRENT)?;
    approvals::sweep(c)?;
    let tx = c.unchecked_transaction()?;
    // A team's turns go on in their sandboxes and are taken back (`LifecycleHooks::start`).
    interrupt_unfinished(&tx, "服务已重启，请发送新消息继续。", true)?;
    tx.commit()
}

pub(crate) fn interrupt_unfinished(
    c: &Connection,
    message: &str,
    keep_sandboxed: bool,
) -> rusqlite::Result<()> {
    let interrupted = c
        .prepare(
            "UPDATE tasks SET status='interrupted',updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
             WHERE (status='running' AND NOT (?1 AND EXISTS (SELECT 1 FROM runs r WHERE r.task_id=tasks.id)))
             OR (status='queued' AND NOT EXISTS (
                 SELECT 1 FROM bot_messages m WHERE m.task_id=tasks.id AND m.continuation='queued'
                 AND json_type(m.payload,'$.queued_prompt')='object'
             )) RETURNING id",
        )?
        .query_map([keep_sandboxed], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for id in interrupted {
        c.execute("DELETE FROM turn_memory_baselines WHERE task_id=?1", [&id])?;
        event(c, &id, "interrupted", json!({"message":message}))?;
    }
    c.execute(
        "DELETE FROM turn_memory_baselines
         WHERE task_id NOT IN (SELECT id FROM tasks WHERE status IN ('running','queued'))",
        [],
    )?;
    Ok(())
}
pub fn event(c: &Connection, id: &str, kind: &str, data: Value) -> rusqlite::Result<()> {
    let event_id = store_event(c, id, kind, data)?;
    bot_workbench::record(c, id, event_id)
}
/// Save an event without indexing it as a chat entry.
pub fn store_event(c: &Connection, id: &str, kind: &str, mut data: Value) -> rusqlite::Result<i64> {
    // Preflight failures can end a turn before the worker starts.
    if kind == "failed" && data.is_object() && data.get("failure_code").is_none() {
        data["failure_code"] = json!(turn_failure::TurnFailure::saved(&data));
    }
    insert_event(c, id, kind, &data)
}
pub(crate) fn insert_event(
    c: &Connection,
    id: &str,
    kind: &str,
    data: &Value,
) -> rusqlite::Result<i64> {
    c.prepare_cached("INSERT INTO events(task_id,kind,data) VALUES(?1,?2,?3)")?
        .execute(params![id, kind, data.to_string()])?;
    Ok(c.last_insert_rowid())
}
const TASK_SELECT: &str = "SELECT t.id,t.bot_id,t.prompt,t.status,t.created_at,t.updated_at,tc.provider,tc.project,ta.access
    FROM tasks t JOIN task_context tc ON tc.task_id=t.id
    LEFT JOIN task_access ta ON ta.task_id=t.id";

fn task_row(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_,String>(0)?,
        "bot_id": r.get::<_,String>(1)?,
        "prompt": r.get::<_,String>(2)?,
        "status": r.get::<_,String>(3)?,
        "created_at": r.get::<_,String>(4)?,
        "updated_at": r.get::<_,String>(5)?,
        "provider": r.get::<_,String>(6)?,
        "project": r.get::<_,String>(7)?,
        "access": r.get::<_,Option<String>>(8)?,
    }))
}

pub fn task(c: &Connection, id: &str) -> rusqlite::Result<Value> {
    let mut value = c
        .prepare_cached(&format!("{TASK_SELECT} WHERE t.id=?1"))?
        .query_row([id], task_row)?;
    value["active_descendants"] = json!(fleet::active_descendants(c, id)?);
    if let Some(files) = checkpoints::live(id) {
        value["changing"] = files;
    }
    Ok(value)
}

pub fn tasks_batch(c: &Connection, ids: &[&str]) -> rusqlite::Result<Vec<Value>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = c.prepare_cached(&format!(
        "{TASK_SELECT} WHERE t.id IN (SELECT value FROM json_each(?1))"
    ))?;
    let mut by_id = HashMap::with_capacity(ids.len());
    let mut rows = stmt.query([serde_json::to_string(ids).unwrap()])?;
    while let Some(r) = rows.next()? {
        by_id.insert(r.get::<_, String>(0)?, task_row(r)?);
    }
    let descendants = fleet::active_descendants_batch(c, ids)?;
    let mut live = checkpoints::live_batch(ids);
    let mut out = Vec::with_capacity(ids.len());
    for &id in ids {
        let mut value = by_id
            .remove(id)
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        value["active_descendants"] = json!(descendants.get(id).copied().unwrap_or(0));
        if let Some(files) = live.remove(id) {
            value["changing"] = files;
        }
        out.push(value);
    }
    Ok(out)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod m4_perf_tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn prepare_turn_launch_does_not_hold_db_lock_across_disk_io() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("wal-prepare.sqlite3");
        let conn = Connection::open(&db_path).unwrap();
        init_db(&conn).unwrap();
        let project = dir.path().join("workspace");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("MEMORY.md"), "Remembered fact").unwrap();
        std::fs::write(project.join("AGENTS.md"), "# Persona").unwrap();
        conn.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b1','Bot One','codex',?1)",
            [project.to_str().unwrap()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b1',?1)",
            [project.to_str().unwrap()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t1','b1','hello','running','k1')",
            [],
        )
        .unwrap();
        let a = app(conn);

        let claimed = ClaimedTurn {
            plan: bot_workbench::RunPlan::default(),
            asked: "hello".into(),
            in_room: false,
            access: runner::Access::Workspace,
            bot_access: runner::Access::Workspace,
            connectors: None,
            computer_use: false,
            managed: Some(project.clone()),
            choice: bot_config::ModelChoice::default(),
            blocked: None,
            company: true,
            plan_mode: false,
            compact_mode: false,
            keep_awake: false,
            backup: Vec::new(),
            isolated_desktop: false,
            computer: None,
            desktop_owner: None,
            team_author: None,
            language: "zh",
        };

        let prepared = prepare_turn_launch(&a, "b1", "codex", claimed)
            .await
            .unwrap();
        let input = TurnInput::capture(&a, &a.db(), "b1", "t1", prepared.disk, false);
        let prompt = input.render(&prepared.claimed.asked, None);
        assert!(prompt.contains("Remembered fact"));
        assert!(prompt.contains("hello"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn watch_after_baseline_captures_before_immediate_edit() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path().to_path_buf();
        for i in 0..10 {
            std::fs::write(root.join(format!("item-{i}.txt")), format!("v0-{i}\n")).unwrap();
        }
        let store = checkpoints::store(data.path(), &root);
        let (before, mut watching) = checkpoints::watch_after_baseline(
            "t-baseline-first",
            store.clone(),
            root.clone(),
            std::time::Duration::from_millis(20),
        )
        .await
        .expect("baseline snapshot");
        // An immediate edit right after watch_after_baseline returns must be captured as a change.
        std::fs::write(root.join("item-0.txt"), "v1-0\n").unwrap();
        watching.stop().await;
        let after = checkpoints::take_without_sweep(&store, &root).unwrap();
        let diff = checkpoints::changes(&store, &root, &before, &after, &[]).unwrap();
        assert_eq!(diff["files"].as_array().unwrap().len(), 1);
        assert_eq!(diff["files"][0]["path"], "item-0.txt");
    }
}
