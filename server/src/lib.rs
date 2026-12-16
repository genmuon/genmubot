pub mod access;
pub mod api_bridge;
pub mod approvals;
pub mod attachments;
pub mod backgrounds;
pub mod backup;
pub mod bot_config;
pub mod bot_package;
pub mod bot_pulls;
pub mod bot_tools;
pub mod bot_workbench;
pub mod bridge_extras;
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
pub mod islands;
pub mod limits;
pub mod local_chats;
pub mod mail;
pub mod market;
pub mod market_server;
pub mod mcp;
pub mod memory;
pub mod node;
pub mod oauth_html;
#[allow(dead_code)]
#[path = "../../shared/packed.rs"]
pub mod packed;
pub mod personality;
pub mod processes;
pub mod project_updates;
pub mod providers;
pub mod quota;
pub mod reactions;
pub mod readiness;
pub mod release;
pub mod report;
pub mod rooms;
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
pub mod upgrade;
pub mod usage;
pub mod vault;
pub mod virtual_browser;
use axum::{
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{HeaderMap, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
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
    pub market_hooks: Arc<dyn market_server::MarketHooks>,
    pub channels: Arc<channels::ChannelRegistry>,
    pub tool_provider: Arc<dyn bot_tools::ToolProvider>,
    pub space_ext: Arc<dyn space::SpaceExtension>,
}

impl ServerBundle {
    /// Pure OSS bundle with zero commercial hooks, adapters, or tools.
    pub fn oss() -> Self {
        Self {
            hooks: Arc::new(hooks::NoopServerHooks),
            market_hooks: Arc::new(market_server::NoopMarketHooks),
            channels: Arc::new(channels::ChannelRegistry::new()),
            tool_provider: Arc::new(bot_tools::NoopToolProvider),
            space_ext: Arc::new(space::NoopSpaceExtension),
        }
    }

    /// Creates a bundle with fresh per-`App` / per-`Market` stateful hook instances.
    pub fn fresh(&self) -> Self {
        Self {
            hooks: self.hooks.fork_fresh(),
            market_hooks: self.market_hooks.fork_fresh(),
            channels: self.channels.clone(),
            tool_provider: self.tool_provider.clone(),
            space_ext: self.space_ext.clone(),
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

pub fn default_server_hooks() -> Arc<dyn hooks::ServerHooks> {
    active_bundle().hooks.fork_fresh()
}

pub fn default_lifecycle_hooks() -> &'static dyn hooks::LifecycleHooks {
    active_bundle().hooks.lifecycle()
}

pub fn default_policy_hooks() -> &'static dyn hooks::PolicyHooks {
    active_bundle().hooks.policy()
}

pub fn default_market_hooks() -> Arc<dyn market_server::MarketHooks> {
    active_bundle().market_hooks.fork_fresh()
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
    /// session, so another account on this computer cannot act as the owner.
    pub launch: Option<String>,
    pub local_origins: Arc<Vec<String>>,
    pub stops: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
    pub live_previews: Arc<bot_workbench::preview::LivePreviews>,
    pub projects: Arc<Mutex<HashMap<std::path::PathBuf, Arc<tokio::sync::RwLock<()>>>>>,
    pub drain_lock: Arc<Mutex<()>>,
    pub connectors: Arc<connectors::Hub>,
    pub channels: Arc<channels::ChannelRegistry>,
    pub tool_provider: Arc<dyn bot_tools::ToolProvider>,
    pub space_ext: Arc<dyn space::SpaceExtension>,
    pub node_providers: Arc<credentials::Store>,
    pub usage: Arc<usage::Usage>,
    pub storage_scans: Arc<storage::Scans>,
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
    /// One welcome or claim of the cat at a time (`cat`).
    pub cat_claim: Arc<tokio::sync::Mutex<()>>,
    /// Exchange rates being asked for (`settings::rates`).
    pub rates_refreshing: Arc<AtomicBool>,
    pub desktop: bool,
    pub desktop_origin: Option<String>,
    pub desktop_primary: Option<desktop_setup::LocalPrimary>,
    pub space: Arc<space::Hub>,
    pub primary_replacement: bool,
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
                Err("The run stopped unexpectedly".into()),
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
        // A member's turn that ends may end its room's round: what was queued there goes next.
        let room = rooms::room_of(&self.app.db(), &self.id);
        if let Some(room) = room {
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
    if a.hooks.lifecycle().skip_db_on_shutdown(a) {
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
        interrupt_unfinished(
            &tx,
            "Server shutting down; worker cancellation requested",
            false,
        )?;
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
fn pause_for_storage_failure(a: &App, error: &rusqlite::Error) {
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
CREATE INDEX IF NOT EXISTS events_kind_created ON events(kind,created_at);
CREATE INDEX IF NOT EXISTS idx_events_bot_file_id ON events(json_extract(data,'$.file.id')) WHERE kind='bot_file';
CREATE INDEX IF NOT EXISTS idx_events_bot_file_bot ON events(json_extract(data,'$.file.bot_id')) WHERE kind='bot_file';
")?;
    task_context::init(c)?;
    bot_config::init(c)?;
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
    market::init(c)?;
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
    // A team's turns go on in their sandboxes and are taken back (`resume_runs`).
    interrupt_unfinished(
        &tx,
        "Server restarted; send a new message to continue",
        true,
    )?;
    tx.commit()
}

fn interrupt_unfinished(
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
pub fn store_event(c: &Connection, id: &str, kind: &str, data: Value) -> rusqlite::Result<i64> {
    insert_event(c, id, kind, &data)
}
fn insert_event(c: &Connection, id: &str, kind: &str, data: &Value) -> rusqlite::Result<i64> {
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
pub async fn bootstrap(State(a): State<App>) -> ApiResult {
    settings::place_currency(&a).await;
    let redirects: Vec<_> = a
        .origins()
        .iter()
        .filter(|o| !o.contains("localhost"))
        .map(|o| format!("{o}/api/oauth/callback"))
        .collect();
    let (owner_avatar, currency, rates, keep_awake, stay_online, entitlements) = {
        let c = a.read_db();
        (
            settings::owner_avatar(&c),
            settings::currency(&c),
            settings::rates(&a, &c),
            settings::keep_awake(&c),
            settings::stay_online(&c),
            quota::status(&a, &c)?,
        )
    };
    let in_team = a.hooks.policy().in_team(&a);
    let node_capabilities = json!({
        "terminal": computer::bot_shells(&a),
        "computer_use": !in_team,
        "remote_screen": !in_team,
        "local_chats": !in_team,
        "custom_vendors": true,
        "per_operation_approval": true,
        "personal_ssh": true,
        "widget_cards": true,
    });
    Ok(Json(
        json!({"platform":std::env::consts::OS,"requires_full":cfg!(windows),"csrf_token":a.csrf,"connectors":a.connectors.catalog(&a),"runners":runner::catalog(&a),"redirect_uris":redirects,"cli_jobs":a.cli.snapshot(),"cli_updates":cli_setup::updates(&a),"owner_avatar":owner_avatar,"currency":currency,"rates":rates,"keep_awake":keep_awake,"stay_online":stay_online,"entitlements":entitlements,"node_capabilities":node_capabilities}),
    ))
}
/// The one request that is still answered once this backend has stopped taking work.
pub const RETIRE: &str = "/api/desktop-setup/retire";

#[derive(Default, Deserialize)]
pub struct RetireQuery {
    #[serde(default)]
    status_only: bool,
}

/// Stops this computer's backend from taking work, if none is under way, so the app can put a
/// newer one in its place: no run or queued message, no CLI being installed, upgraded or signed
/// in. The look and the stop are one step under the database lock, where every run is admitted,
/// so nothing starts between this answer and the restart. Asked again, it says yes again.
pub async fn retire(
    State(a): State<App>,
    headers: HeaderMap,
    Query(query): Query<RetireQuery>,
) -> ApiResult {
    if !desktop_setup::direct_local(&a, &headers) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "只能在本设备上直接连接时停用后端".into(),
        ));
    }
    if query.status_only && !a.shutting_down.load(Ordering::SeqCst) {
        return Ok(Json(json!({"retired": false})));
    }
    Ok(Json(json!({"retired": retire_now(&a)?})))
}

/// The look and the stop in one step, for the app's backend swap and a team workbench's upgrade.
pub fn retire_now(a: &App) -> Result<bool, ApiError> {
    let c = a.db.lock().unwrap();
    if a.shutting_down.load(Ordering::SeqCst) {
        return Ok(true);
    }
    // Before a workbench is set up on this computer there is no task table: nothing runs.
    let tasks = schema::table_exists(&c, "tasks")?;
    let working = tasks
        && c.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE status IN ('running','queued'))",
            [],
            |r| r.get(0),
        )?;
    if working || !a.stops.lock().unwrap().is_empty() {
        return Ok(false);
    }
    if tasks {
        // Some internal producers enqueue directly: until this process ends, the database
        // itself turns every new run away.
        c.execute_batch(
            "CREATE TEMP TRIGGER IF NOT EXISTS retired BEFORE INSERT ON main.tasks
             BEGIN SELECT RAISE(ABORT,'Server is shutting down'); END;",
        )?;
    }
    if !a.cli.close() {
        let _ = c.execute_batch("DROP TRIGGER IF EXISTS retired");
        return Ok(false);
    }
    a.shutting_down.store(true, Ordering::SeqCst);
    a.sync.close();
    a.warm_pool.close();
    #[cfg(windows)]
    let _ = computer::release_input();
    Ok(true)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewBot {
    #[serde(default)]
    pub idempotency_key: Option<String>,
    pub name: String,
    /// Left out, a bot starts on what the main bot runs.
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub vendor: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default = "bot_config::shape")]
    pub avatar_shape: String,
    #[serde(default = "bot_config::emoji")]
    pub avatar_emoji: String,
    #[serde(default = "bot_config::angle")]
    pub avatar_angle: i64,
    #[serde(default)]
    pub avatar_body: String,
    #[serde(default)]
    pub avatar_face: String,
    #[serde(default)]
    pub avatar_material: String,
    #[serde(default)]
    pub purpose: String,
}
#[derive(Deserialize)]
pub struct Made {
    #[serde(default)]
    pub quiet: bool,
}
/// A Bot the owner makes says hello (`bot_config::greet`); the mail helper and a bought Bot don't,
/// nor one made with `?quiet=true` (the acceptance fixtures, which start every Bot fresh).
pub async fn new_bot(
    State(a): State<App>,
    Query(made): Query<Made>,
    Json(b): Json<NewBot>,
) -> ApiResult {
    let purpose = b.purpose.clone();
    let bot = bot_config::create(a.clone(), b).await?;
    if !made.quiet {
        bot_config::greet(&a, &bot, None, &purpose)?;
    }
    Ok(bot)
}
#[derive(Deserialize)]
struct After {
    #[serde(default)]
    after: i64,
}
fn task_bot(c: &Connection, id: &str) -> rusqlite::Result<Option<String>> {
    c.query_row("SELECT bot_id FROM tasks WHERE id=?1", [id], |r| r.get(0))
        .optional()
}
async fn events(State(a): State<App>, Path(id): Path<String>, Query(q): Query<After>) -> ApiResult {
    let c = a.read_db();
    let mut s=c.prepare("SELECT id,task_id,kind,data,created_at FROM events WHERE task_id=?1 AND id>?2 ORDER BY id LIMIT 500")?;
    let events=s.query_map(params![id,q.after],|r|{let data:String=r.get(3)?;Ok(json!({"id":r.get::<_,i64>(0)?,"task_id":r.get::<_,String>(1)?,"kind":r.get::<_,String>(2)?,"data":serde_json::from_str::<Value>(&data).unwrap_or(json!({"text":data})),"created_at":r.get::<_,String>(4)?}))})?.collect::<Result<Vec<_>,_>>()?;
    Ok(Json(json!({"events":events})))
}
fn mark_delegation_stopped(c: &Connection, task: &str) -> rusqlite::Result<()> {
    let marked: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE task_id=?1 AND kind='delegation_stopped')",
        [task],
        |r| r.get(0),
    )?;
    if !marked {
        event(
            c,
            task,
            "delegation_stopped",
            json!({"message":"Source and delegated work stopped by the owner"}),
        )?;
    }
    Ok(())
}
const STOP_REQUESTED: &str =
    "Stop requested; child termination is best effort, external effects cannot be undone";

fn halt(a: &App, c: &Connection, id: &str) -> rusqlite::Result<Vec<String>> {
    halt_with_reason(a, c, id, STOP_REQUESTED)
}

fn signal_stop(a: &App, task: &str) {
    if let Some(tx) = a.stops.lock().unwrap().get(task) {
        let _ = tx.send(true);
    }
}

pub fn halt_with_reason(
    a: &App,
    c: &Connection,
    id: &str,
    reason: &str,
) -> rusqlite::Result<Vec<String>> {
    halt_tasks(c, id, reason, |task| signal_stop(a, task))
}

fn halt_tasks(
    c: &Connection,
    id: &str,
    reason: &str,
    mut on_stop: impl FnMut(&str),
) -> rusqlite::Result<Vec<String>> {
    let mut family: std::collections::BTreeSet<String> =
        fleet::descendants(c, id)?.into_iter().collect();
    mark_delegation_stopped(c, id)?;
    family.insert(id.to_owned());
    let mut bots = Vec::new();
    for task in family {
        approvals::cancel_task(c, &task)?;
        let (bot, status): (String, String) = c.query_row(
            "SELECT bot_id,status FROM tasks WHERE id=?1",
            [&task],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if !["queued", "running"].contains(&status.as_str()) {
            continue;
        }
        on_stop(&task);
        c.execute("UPDATE tasks SET status='stopped',updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1",[&task])?;
        event(c, &task, "stopped", json!({"message":reason}))?;
        bots.push(bot);
    }
    for (parent, _) in fleet::lineage(c, id)? {
        if parent != id {
            event(
                c,
                &parent,
                "delegation_result",
                json!({"task_id":id,"status":"stopped"}),
            )?;
        }
    }
    Ok(bots)
}
pub async fn stop(State(a): State<App>, Path(id): Path<String>, headers: HeaderMap) -> ApiResult {
    let (stopped, bot, mut bots, thread) = {
        let c = a.db.lock().unwrap();
        let bot = task_bot(&c, &id)?.ok_or_else(|| unknown("找不到这个任务"))?;
        a.hooks.policy().not_someone_elses(
            &a,
            &c,
            &headers,
            &id,
            "这是别人那一轮，只有发起的人和负责人能停",
        )?;
        let tx = c.unchecked_transaction()?;
        let thread = if a.hooks.policy().shared(&a) {
            a.hooks
                .policy()
                .central_task_thread(&tx, &id)
                .unwrap_or_default()
        } else {
            String::new()
        };
        bot_workbench::hold_after_stop(&tx, &bot, &id)?;
        let mut bots = halt(&a, &tx, &id)?;
        bots.extend(rooms::hush(&a, &tx, &id)?);
        let stopped = task(&tx, &id)?;
        tx.commit()?;
        (stopped, bot, bots, thread)
    };
    bots.sort();
    bots.dedup();
    sync_hub::bump_chat_for_thread(&a, &bot, &thread);
    for b in &bots {
        if b != &bot {
            a.sync.bump_chat(b);
        }
    }
    a.sync.bump_bots();
    a.sync.bump_waiting();
    for bot in bots {
        bot_workbench::drain(&a, &bot);
    }
    Ok(Json(stopped))
}
// After a crash, init can point at an older session. Look up only the latest
// marker without copying or deserializing potentially large tool results.
fn last_batch_saved(c: &Connection, id: &str) -> rusqlite::Result<Option<bool>> {
    let latest: Option<(String, Option<bool>)> = c
        .prepare_cached(
            "SELECT json_extract(data,'$.type'),
                    CASE WHEN json_type(data,'$.checkpoint_saved') IN ('true','false')
                         THEN json_extract(data,'$.checkpoint_saved') END
             FROM events
             WHERE task_id=?1 AND kind='output'
               AND json_extract(data,'$.type') IN ('assistant','user')
             ORDER BY id DESC LIMIT 1",
        )?
        .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    Ok(match latest {
        Some((kind, _)) if kind == "assistant" => Some(false),
        Some((_, saved)) => saved,
        None => None,
    })
}
fn native_session(c: &Connection, id: &str) -> rusqlite::Result<Option<String>> {
    let (provider, _, _) = task_context::get(c, id)?;
    let mut query = c.prepare_cached("SELECT data FROM events WHERE task_id=?1 AND kind='output' AND json_extract(data,'$.type') IN ('thread.started','system','result') ORDER BY id DESC")?;
    for data in query.query_map([id], |r| r.get::<_, String>(0))? {
        if let Ok(v) = serde_json::from_str::<Value>(&data?) {
            if v["type"] == "system" && last_batch_saved(c, id)? == Some(false) {
                return Ok(None);
            }
            // Only an explicit missing checkpoint overrides init. A native CLI may
            // report a failed request even though it already started a live session.
            if v["type"] == "result" && v["session_id"] == "" {
                return Ok(None);
            }
            let candidate = if provider == "codex" && v["type"] == "thread.started" {
                v.get("thread_id")
            } else if (v["type"] == "system" || v["type"] == "result")
                // Claude reports a session it could not find under that same ID. Taking it would
                // resume the lost session again on every later message.
                && v["is_error"] != true
            {
                v.get("session_id")
            } else {
                None
            };
            if let Some(id) = candidate
                .and_then(Value::as_str)
                .filter(|s| runner::valid_session_id(s))
            {
                return Ok(Some(id.to_owned()));
            }
        }
    }
    Ok(None)
}
const CODEX_QUESTIONS: &str = "（运行环境说明，不用回复：这里没有 request_user_input 和 request_user_input_async 的界面，用了用户也看不到，不要用。要问用户时调 mcp__genmubot__ask_user，在 exec 里是 tools.mcp__genmubot__ask_user，问完结束这一轮。）\n\n";
pub fn launch(a: App, id: String) -> bool {
    let (stop_tx, stop_rx) = watch::channel(false);
    let bot = {
        // Register cancellation under the same lock used by stop: a stop
        // arriving between queue commit and worker registration must win.
        let c = a.db.lock().unwrap();
        if a.shutting_down.load(Ordering::SeqCst) {
            return false;
        }
        let Ok(Some(bot)) = bot_workbench::ready_bot(&c, &id) else {
            return false;
        };
        let mut stops = a.stops.lock().unwrap();
        let std::collections::hash_map::Entry::Vacant(slot) = stops.entry(id.clone()) else {
            return false;
        };
        slot.insert(stop_tx);
        drop(stops);
        a.live_previews.register(&id);
        bot
    };
    let tracking = a.clone();
    let handle = tokio::spawn(async move {
        let _registration = WorkerRegistration {
            app: a.clone(),
            id: id.clone(),
            bot: bot.clone(),
        };
        worker(&a, &id, &bot, stop_rx).await;
    });
    let mut handles = tracking
        .worker_handles
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    handles.retain(|h| !h.is_finished());
    handles.push(handle);
    true
}
/// The Genmubot tools a turn is given, and what runs them.
#[allow(clippy::too_many_arguments)]
pub async fn turn_tools(
    a: &App,
    bot: &str,
    id: &str,
    traded: bool,
    access: runner::Access,
    connectors: Option<Vec<String>>,
    computer_use: bool,
    on_server: bool,
) -> (Value, tool_proxy::Executor) {
    if cat::is(&a.read_db(), bot).unwrap_or(false) {
        let mut tools = bot_tools::cat_definitions();
        if runner::asks_permission(access, false, traded) {
            tools
                .as_array_mut()
                .unwrap()
                .push(approvals::permission::definition());
        }
        let execute = bot_tools::executor(
            a.clone(),
            bot.to_owned(),
            id.to_owned(),
            access,
            connectors,
            false,
            None,
        );
        return (tools, execute);
    }
    let team = !traded;
    let company_socket = if team {
        a.space_ext.available_socket(a).await
    } else {
        None
    };
    let mut tools = bot_tools::definitions_with_provider(
        a.tool_provider.as_ref(),
        computer_use,
        team,
        company_socket.is_some(),
        bot_tools::widgets_for_task(&a.read_db(), id),
    );
    if let Some(socket) = company_socket.as_deref() {
        if let Ok(me) = a.space_ext.ask_at(socket, "GET", "/company/me", None).await {
            if let Some(mods) = me["modules"].as_array() {
                let enabled: Vec<String> = mods
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                a.tool_provider.filter_for_modules(&mut tools, &enabled);
            }
        }
    }
    if a.hooks.policy().shared(a) || rooms::room_of(&a.read_db(), id).is_none() {
        tools
            .as_array_mut()
            .unwrap()
            .retain(|tool| tool["name"] != rooms::INVITATION);
    }
    if team && a.hooks.policy().shared(a) {
        bot_tools::describe_team_bot_tools(&mut tools);
        if a.space_ext.available_for_private_turn(a, bot, id).await {
            let write = a
                .space_ext
                .writable_turn(&a.read_db(), bot, id)
                .unwrap_or(false);
            bot_tools::describe_company_space_tools(&mut tools, write);
        }
        let tools = tools.as_array_mut().unwrap();
        tools.extend(bot_tools::deployment::setup_definition(a));
        if on_server && access != runner::Access::ReadOnly {
            tools.extend(bot_tools::deployment::import_definition(a));
            tools.extend(bot_tools::deployment::definition(a, bot));
        }
    }
    if runner::asks_permission(access, false, traded) {
        tools
            .as_array_mut()
            .unwrap()
            .push(approvals::permission::definition());
    }
    // The browser runs on this host with a per-Bot profile: personal installs only, with the same
    // permission as computer use, and not for runs on another computer.
    if access != runner::Access::ReadOnly
        && !traded
        && computer_use
        && on_server
        && !a.hooks.policy().in_team(a)
        && virtual_browser::browser_available()
    {
        tools
            .as_array_mut()
            .unwrap()
            .extend(virtual_browser::bridge::browser_tool_schemas());
    }
    let execute = bot_tools::executor(
        a.clone(),
        bot.to_owned(),
        id.to_owned(),
        access,
        connectors,
        team,
        company_socket,
    );
    (tools, execute)
}
/// A team's turns still going in their sandboxes when this workbench was loaded: each taken back
/// with its tools where its CLI left them, its output from where it was saved.
#[cfg(unix)]
pub fn resume_runs(a: &App) {
    let rows: Vec<(String, String, i64, i64, Option<String>)> = {
        let c = a.db.lock().unwrap();
        let rows = c
            .prepare(
                "SELECT r.task_id,r.run,r.kept_out,r.kept_err,r.caps FROM runs r
                 JOIN tasks t ON t.id=r.task_id WHERE t.status='running' AND r.node=?1",
            )
            .and_then(|mut q| {
                q.query_map([node::SERVER], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?
                .collect()
            });
        rows.unwrap_or_default()
    };
    for (id, run, out, err, caps) in rows {
        let (stop_tx, stop_rx) = watch::channel(false);
        let bot: String = {
            let c = a.db.lock().unwrap();
            let Ok(bot) = c.query_row("SELECT bot_id FROM tasks WHERE id=?1", [&id], |r| r.get(0))
            else {
                continue;
            };
            a.stops.lock().unwrap().insert(id.clone(), stop_tx);
            a.live_previews.register(&id);
            bot
        };
        let slot_author = a
            .hooks
            .policy()
            .shared(a)
            .then(|| a.hooks.policy().author_of(&a.db(), &id).ok().flatten())
            .flatten();
        let slot = a
            .hooks
            .execution()
            .hold_turn_slot(a, node::SERVER, slot_author.as_deref());
        let app = a.clone();
        let handle = tokio::spawn(async move {
            let _slot = slot;
            let _registration = WorkerRegistration {
                app: app.clone(),
                id: id.clone(),
                bot: bot.clone(),
            };
            let kept = (out as u64, err as u64);
            resume_run(&app, &id, &bot, &run, kept, caps, stop_rx).await;
        });
        let mut handles = a.worker_handles.lock().unwrap_or_else(|e| e.into_inner());
        handles.retain(|h| !h.is_finished());
        handles.push(handle);
    }
}
#[cfg(unix)]
async fn resume_run(
    a: &App,
    id: &str,
    bot: &str,
    run: &str,
    kept: (u64, u64),
    caps: Option<String>,
    stop_rx: watch::Receiver<bool>,
) {
    let context = {
        let c = a.db.lock().unwrap();
        (|| -> rusqlite::Result<_> {
            let (provider, project, _) = task_context::get(&c, id)?;
            let (access, connectors, computer_use) = c.query_row(
                "SELECT access,connectors,computer_use FROM task_access WHERE task_id=?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, bool>(2)?,
                    ))
                },
            )?;
            let vendor: Option<String> = c
                .query_row(
                    "SELECT json_extract(data,'$.vendor') FROM events WHERE task_id=?1 AND kind='running' ORDER BY id DESC LIMIT 1",
                    [id],
                    |r| r.get(0),
                )
                .unwrap_or(None);
            Ok((
                provider,
                project,
                market::traded(&c, bot).is_some(),
                runner::Access::parse(&access).unwrap_or(runner::Access::ReadOnly),
                connectors.and_then(|ids| serde_json::from_str(&ids).ok()),
                computer_use,
                vendor,
            ))
        })()
    };
    let (tx, writer) = spawn_writer(a, id);
    let result = async {
        let (provider, project, traded, access, connectors, computer_use, vendor) =
            context.map_err(|_| "Cannot take back this run".to_owned())?;
        // Under other limits than it started with, it ends: its mounts and sudo were theirs.
        let policy = a.hooks.policy().resumed_policy(a, caps.as_deref()).await?;
        if !actor_file_access(a, bot, id).is_ok_and(|live| live >= access) {
            return Err(hooks::TEAM_POLICY_CHANGED.into());
        }
        let dir = a
            .hooks
            .execution()
            .run_dir(a, run)
            .ok_or("Only a team runs in sandboxes")?;
        let token = tool_proxy::ProxyConfig::from_lease(
            &dir.join(hooks::TEAM_RUN_IN).join(hooks::TEAM_RUN_LEASE),
        )?
        .token;
        let (tools, execute) =
            turn_tools(a, bot, id, traded, access, connectors, computer_use, true).await;
        let lease = sandbox_lease(a, None, run, Some(token.clone()), tools, execute).await?;
        lease.revoke_on_stop(stop_rx.clone());
        let vendor_key = match vendor {
            Some(vendor) => providers::launch_vendor(a, &vendor)
                .await
                .ok()
                .map(|v| v.key),
            None => None,
        };
        let redact = upgrade::kept_values(&project)
            .into_iter()
            .chain(
                a.hooks
                    .execution()
                    .vault_redactions(&dir.join(hooks::TEAM_RUN_IN))
                    .map_err(|_| "Cannot read this run's redactions")?,
            )
            .chain([token])
            .chain(vendor_key)
            .filter(|s| !s.is_empty())
            .collect();
        let result = runner::follow(a, &provider, run, kept, redact, policy, stop_rx, tx).await;
        drop(lease);
        Ok::<_, String>((result, provider))
    }
    .await;
    let (result, provider, allow_compact_fallback) = match result {
        Ok((done, provider)) => (done, provider, true),
        Err(error) => (Err(error), String::new(), false),
    };
    end_sandbox(a, Some(id), run).await;
    settle_turn(
        a,
        id,
        bot,
        &provider,
        result,
        allow_compact_fallback,
        writer,
    )
    .await;
}
/// A team turn's run folder and its tools; with `record`, the task it is recorded for, so the
/// turn is taken back after a restart. `token`: the lease's, when taking back.
#[cfg(unix)]
async fn sandbox_lease(
    a: &App,
    record: Option<&str>,
    run: &str,
    token: Option<String>,
    tools: Value,
    execute: tool_proxy::Executor,
) -> Result<tool_proxy::ToolLease, String> {
    use std::os::unix::fs::DirBuilderExt;
    let dir = a
        .hooks
        .execution()
        .run_dir(a, run)
        .ok_or("Only a team runs in sandboxes")?;
    std::fs::DirBuilder::new()
        .mode(0o750)
        .recursive(true)
        .create(dir.join(hooks::TEAM_RUN_IN))
        .map_err(|_| "Cannot make the run's folder")?;
    if let Some(id) = record {
        a.db.lock()
            .unwrap()
            .execute(
                "INSERT INTO runs(task_id,run,node,caps) VALUES(?1,?2,?3,?4)",
                params![id, run, node::SERVER, a.hooks.policy().started_policy(a)],
            )
            .map_err(|_| "Cannot record the run")?;
    }
    tool_proxy::ToolLease::start_sandboxed(
        tools,
        execute,
        tool_proxy::Sandboxed { dir: &dir, token },
    )
    .await
}
#[cfg(unix)]
async fn end_sandbox(a: &App, id: Option<&str>, run: &str) {
    a.hooks.execution().end_run(a, run).await;
    // A shared workbench's review or quick reply had a home for that run alone. A link left in
    // its place is removed itself, never followed.
    if a.hooks.policy().shared(a) {
        for home in [format!("review-{run}"), format!("quick-{run}")] {
            let _ = std::fs::remove_dir_all(a.profile.home.join(home));
        }
    }
    if let Some(id) = id {
        let _ =
            a.db.lock()
                .unwrap()
                .execute("DELETE FROM runs WHERE task_id=?1", [id]);
    }
}
/// Where a turn's output goes to be saved.
pub fn spawn_writer(
    a: &App,
    id: &str,
) -> (
    tokio::sync::mpsc::Sender<(String, Value)>,
    tokio::task::JoinHandle<rusqlite::Result<()>>,
) {
    let (tx, rx) = tokio::sync::mpsc::channel::<(String, Value)>(128);
    let writer_app = a.clone();
    let writer_id = id.to_owned();
    let writer = tokio::spawn(async move {
        let saved = persist_output(&writer_app, &writer_id, rx).await;
        if saved.is_err() {
            // Stop the provider as soon as its output cannot be recorded.
            if let Some(stop) = writer_app.stops.lock().unwrap().get(&writer_id) {
                let _ = stop.send(true);
            }
        }
        saved
    });
    (tx, writer)
}
/// A stale CLI config must never be able to resolve a later run's lease.
pub fn lease_file(a: &App) -> std::path::PathBuf {
    let data = a.data_dir();
    std::path::absolute(&data)
        .unwrap_or(data)
        .join("leases")
        .join(format!("{}.json", uuid::Uuid::new_v4()))
}
const STREAM_BATCH_MAX_EVENTS: usize = 128;
const STREAM_BATCH_WINDOW: std::time::Duration = std::time::Duration::from_millis(50);

#[inline]
fn is_coalescible_stream_delta((kind, data): &(String, Value)) -> bool {
    kind == "output" && data["type"] == "stream_event"
}

pub async fn persist_output(
    a: &App,
    id: &str,
    mut rx: tokio::sync::mpsc::Receiver<(String, Value)>,
) -> rusqlite::Result<()> {
    let mut batch = Vec::new();
    let mut pictures = Vec::new();
    let mut preview = bot_workbench::preview::AssistantPreview::default();
    let mut task_targets: Option<(Option<String>, Option<String>, String)> = None;
    let mut last_stream_bots_bump: Option<std::time::Instant> = None;
    let mut pending_stream_bots_bump = false;
    let mut last_stream_commit: Option<tokio::time::Instant> = None;
    while rx.recv_many(&mut batch, STREAM_BATCH_MAX_EVENTS).await > 0 {
        // Leading-edge coalescing: the first stream delta (or any delta after >=50ms quiet)
        // flushes immediately for 0ms TTFT, while rapid bursts within 50ms of the previous
        // commit batch together so SQLite isn't hammered on every token. Non-delta events
        // (tool calls, final assistant text, status, EOF) always flush immediately.
        let pure_stream = batch.iter().all(is_coalescible_stream_delta);
        if pure_stream && batch.len() < STREAM_BATCH_MAX_EVENTS {
            if let Some(prev) = last_stream_commit {
                let deadline = prev + STREAM_BATCH_WINDOW;
                while batch.len() < STREAM_BATCH_MAX_EVENTS {
                    let Some(remaining) =
                        deadline.checked_duration_since(tokio::time::Instant::now())
                    else {
                        break;
                    };
                    if remaining.is_zero() {
                        break;
                    }
                    match tokio::time::timeout(remaining, rx.recv()).await {
                        Ok(Some(item)) => {
                            let is_delta = is_coalescible_stream_delta(&item);
                            batch.push(item);
                            if !is_delta {
                                break;
                            }
                        }
                        Ok(None) | Err(_) => break,
                    }
                }
            }
        }
        let batch_was_stream = batch.iter().any(is_coalescible_stream_delta);
        let (bot, room, thread, remote, preview_changed, preview_non_delta) = {
            let c = a.db.lock().unwrap();
            let tx = c.unchecked_transaction()?;
            let mut preview_event = None;
            let mut preview_non_delta = false;
            let mut first_skipped_entry: Option<i64> = None;
            let mut last_batch_entry: Option<i64> = None;
            let mut lines = None;
            let mut remote: Option<(String, i64)> = None;
            let mut reset = false;
            for (kind, data) in batch.drain(..) {
                // A backup engine takes over in the same sandbox: its lines count from the start.
                if kind == runner::LINES_RESET {
                    lines = None;
                    reset = true;
                    continue;
                }
                if kind == runner::REMOTE_BATCH {
                    let Some(number) = data["n"].as_i64() else {
                        continue;
                    };
                    // A retry can arrive before the first request returns. Only advance
                    // the persisted cursor for consecutive batches of this run.
                    let cursor = match &remote {
                        Some(cursor) => Some(cursor.clone()),
                        None => tx
                            .prepare_cached("SELECT run,batch FROM runs WHERE task_id=?1")?
                            .query_row([id], |row| {
                                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                            })
                            .optional()?,
                    };
                    let Some((run, saved)) = cursor else { continue };
                    if saved.checked_add(1) != Some(number) {
                        continue;
                    }
                    remote = Some((run, number));
                } else if kind == runner::LINES {
                    let n = data["n"].as_i64().unwrap_or_default();
                    let (out, err) = lines.get_or_insert((None, None));
                    *if data["stream"] == "output" { out } else { err } = Some(n);
                }
                for (kind, data) in event_parts(&kind, &data) {
                    if let Some(path) = picture(kind, data) {
                        pictures.push(path);
                    }
                    let is_stream_delta = kind == "output" && data["type"] == "stream_event";
                    let changed = kind == "output" && preview.observe(data);
                    let event = insert_event(&tx, id, kind, data)?;
                    // The task and its prompt cannot change within this transaction.
                    let entry = if last_batch_entry.is_none() {
                        bot_workbench::record_event(&tx, id, event, is_stream_delta)?
                    } else {
                        bot_workbench::append_event(&tx, event, is_stream_delta)?
                    };
                    if let Some(entry_id) = entry {
                        if is_stream_delta && first_skipped_entry.is_none() {
                            first_skipped_entry = Some(entry_id);
                        }
                        last_batch_entry = Some(entry_id);
                    }
                    if changed {
                        preview_event = Some(event);
                        if !is_stream_delta {
                            preview_non_delta = true;
                        }
                    }
                }
            }
            if let (Some(first), Some(last)) = (first_skipped_entry, last_batch_entry) {
                search::advance_entry_watermark(&tx, first, last)?;
            }
            if lines.is_none() && reset {
                lines = Some((Some(0), Some(0)));
            }
            if let Some((_, n)) = &remote {
                tx.execute("UPDATE runs SET batch=?2 WHERE task_id=?1", params![id, n])?;
            }
            // In the same commit as what they said: a run taken back skips exactly these.
            if let Some((out, err)) = lines {
                tx.execute(
                    "UPDATE runs SET kept_out=COALESCE(?2,kept_out),kept_err=COALESCE(?3,kept_err) WHERE task_id=?1",
                    params![id, out, err],
                )?;
            }
            tx.commit()?;
            if let Some(event) = preview_event {
                a.live_previews.publish(id, event, preview.line());
            }
            let (bot, room, thread) = task_targets.get_or_insert_with(|| {
                let thread = if a.hooks.policy().shared(a) {
                    a.hooks
                        .policy()
                        .central_task_thread(&c, id)
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                (
                    c.query_row("SELECT bot_id FROM tasks WHERE id=?1", [id], |r| r.get(0))
                        .ok(),
                    rooms::room_of(&c, id),
                    thread,
                )
            });
            (
                bot.clone(),
                room.clone(),
                thread.clone(),
                remote,
                preview_event.is_some(),
                preview_non_delta,
            )
        };
        last_stream_commit = if batch_was_stream {
            Some(tokio::time::Instant::now())
        } else {
            None
        };
        if let Some(bot_id) = &bot {
            sync_hub::bump_chat_for_thread(a, bot_id, &thread);
        }
        if let Some(room_id) = &room {
            a.sync.bump_chat(room_id);
        }
        if preview_changed {
            let now = std::time::Instant::now();
            let should_bump = preview_non_delta
                || last_stream_bots_bump.is_none_or(|last| {
                    now.duration_since(last) >= std::time::Duration::from_millis(300)
                });
            if should_bump {
                a.sync.bump_bots();
                last_stream_bots_bump = Some(now);
                pending_stream_bots_bump = false;
            } else {
                pending_stream_bots_bump = true;
            }
        }
        if let Some((run, saved)) = remote {
            a.hooks.execution().saved_batch(a, &run, saved as u64);
        }
        // Codex draws but never sends: what it drew goes in the chat as the bot's file.
        for path in pictures.drain(..) {
            if let Some(bot) = &bot {
                if let Err(e) = attachments::share(a, bot, id, &path).await {
                    {
                        let c = a.db.lock().unwrap();
                        event(&c, id, "warning", json!({ "text": e }))?;
                    }
                    sync_hub::bump_chat_for_thread(a, bot, &thread);
                    if let Some(room_id) = &room {
                        a.sync.bump_chat(room_id);
                    }
                }
            }
        }
    }
    if pending_stream_bots_bump {
        a.sync.bump_bots();
    }
    Ok(())
}
/// Borrow the events in a line or remote batch, or the individual event itself.
fn event_parts<'a>(kind: &'a str, data: &'a Value) -> impl Iterator<Item = (&'a str, &'a Value)> {
    let (single, batch) = if matches!(kind, runner::LINES | runner::REMOTE_BATCH) {
        (None, data["events"].as_array())
    } else {
        (Some((kind, data)), None)
    };
    single.into_iter().chain(
        batch
            .into_iter()
            .flatten()
            .filter_map(|it| Some((it[0].as_str()?, &it[1]))),
    )
}
/// One event as it was said: a bundle's own events, or itself.
pub fn unbundled(kind: &str, data: &Value) -> Vec<(String, Value)> {
    event_parts(kind, data)
        .map(|(kind, data)| (kind.to_owned(), data.clone()))
        .collect()
}
/// A backup engine only needs warnings and non-stream output.
fn handed_over(kind: &str, data: &Value) -> Vec<Value> {
    event_parts(kind, data)
        .filter(|(kind, data)| {
            *kind == "warning" || (*kind == "output" && data["type"] != "stream_event")
        })
        .map(|(_, data)| data.clone())
        .collect()
}
fn picture(kind: &str, data: &Value) -> Option<String> {
    let item = &data["item"];
    (kind == "output" && data["type"] == "item.completed" && item["type"] == "image_generation")
        .then(|| item["saved_path"].as_str().map(String::from))
        .flatten()
}
/// Pre-flight policy/offline/expired/permission/upgrade failures must surface as real errors
/// rather than silently completing in-place compaction with a fallback summary.
fn compact_fallback_allowed_for_error(error: &str) -> bool {
    if error == quota::STOPPED
        || error == runner::STOPPED
        || error == runner::UNAVAILABLE
        || error == providers::COMPANY_MODEL_REQUIRED
    {
        return false;
    }
    const NON_MODEL_MARKERS: &[&str] = &[
        "离线",
        "下架",
        "权限",
        "升级",
        "执行节点",
        "个人主服务器",
        "团队服务器",
        "隔离执行环境",
        "工作目录",
        "工具连接",
        "输出未能完整保存",
        "Persisted output drain",
        "Stopped before launch",
        "Offline",
    ];
    !NON_MODEL_MARKERS
        .iter()
        .any(|marker| error.contains(marker))
}

pub fn finish_task(
    a: &crate::App,
    c: &Connection,
    id: &str,
    result: Result<(), String>,
) -> rusqlite::Result<Option<(&'static str, Option<String>)>> {
    finish_task_with_fallback(a, c, id, result, true)
}

fn finish_task_with_fallback(
    a: &crate::App,
    c: &Connection,
    id: &str,
    result: Result<(), String>,
    allow_compact_fallback: bool,
) -> rusqlite::Result<Option<(&'static str, Option<String>)>> {
    let tx = c.unchecked_transaction()?;
    let (mut status, mut data) = match result {
        Ok(()) => (
            "completed",
            json!({"message":"Run and output saved successfully"}),
        ),
        Err(error) if error == quota::STOPPED || error == runner::STOPPED => {
            ("stopped", json!({"message":error}))
        }
        Err(error) => ("failed", json!({"message":error})),
    };
    // In-place context compaction degrades gracefully to structured extraction if the model call
    // fails (e.g. context overflow or rate limit) or returns an empty summary, while respecting
    // explicit user Stop and pre-flight policy/offline/permission errors.
    let error_eligible = status == "completed"
        || compact_fallback_allowed_for_error(data["message"].as_str().unwrap_or_default());
    if allow_compact_fallback
        && status != "stopped"
        && error_eligible
        && bot_workbench::turn_compact_mode(&tx, id)
    {
        let provider: String = tx
            .query_row(
                "SELECT COALESCE(tc.provider, b.provider)
                 FROM tasks t
                 JOIN bots b ON b.id = t.bot_id
                 LEFT JOIN task_context tc ON tc.task_id = t.id
                 WHERE t.id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap_or_default();
        let has_summary = status == "completed"
            && bot_workbench::last_reply(&tx, id, &provider)?
                .is_some_and(|reply| !reply.trim().is_empty());
        if !has_summary && bot_workbench::fallback_compact_summary(&tx, id)? {
            status = "completed";
            data["fallback"] = true.into();
            data["message"] = "Compacted with structured fallback summary".into();
        }
    }
    let changed = tx.execute("UPDATE tasks SET status=?2,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1 AND status IN ('queued','running')",params![id,status])?;
    if changed == 0 {
        return Ok(None);
    }
    routines::finish(&tx, id, status, &mut data)?;
    let deliver = matches!(status, "completed" | "failed") && data["routine_alert"] != false;
    event(&tx, id, status, data)?;
    if deliver {
        bot_workbench::receipts::delivered(a, &tx, id)?;
    }
    let relayed = fleet::relay::finished(&tx, id, status)?;
    let reported = if fleet::delegated(&tx, id) {
        let (provider, _, _) = task_context::get(&tx, id)?;
        fleet::back(a, &tx, id, status, &provider)?
    } else {
        None
    };
    let bot = task_bot(&tx, id)?;
    let room = rooms::room_of(&tx, id);
    let thread = if a.hooks.policy().shared(a) {
        a.hooks
            .policy()
            .central_task_thread(&tx, id)
            .unwrap_or_default()
    } else {
        String::new()
    };
    tx.commit()?;
    if let Some(bot) = bot {
        sync_hub::bump_chat_for_thread(a, &bot, &thread);
    }
    if let Some(room) = room {
        a.sync.bump_chat(&room);
    }
    if let Some(ref recipient) = reported {
        a.sync.bump_chat(recipient);
    }
    a.sync.bump_bots();
    if let Some(report) = relayed {
        fleet::relay::send_back(a, report);
    }
    Ok(Some((status, reported)))
}
/// What the engine is told: the notes, then the earlier turns when it starts over, then the message.
#[allow(clippy::too_many_arguments)]
fn turn_prompt(
    a: &crate::App,
    c: &Connection,
    task: &str,
    provider: &str,
    asked: &str,
    handoff: Option<&str>,
    resumed: bool,
    in_room: bool,
) -> String {
    let bot: String = c
        .query_row("SELECT bot_id FROM tasks WHERE id=?1", [task], |r| r.get(0))
        .unwrap_or_default();
    let disk = if bot_workbench::turn_compact_mode(c, task) {
        memory::NoteDiskData::default()
    } else {
        memory::NoteDiskPaths::from_conn(a, c, &bot)
            .map(memory::NoteDiskPaths::load)
            .unwrap_or_default()
    };
    turn_prompt_with_disk(
        a, c, task, provider, asked, handoff, resumed, in_room, &disk,
    )
}

#[allow(clippy::too_many_arguments)]
fn turn_prompt_with_disk(
    a: &crate::App,
    c: &Connection,
    task: &str,
    provider: &str,
    asked: &str,
    handoff: Option<&str>,
    resumed: bool,
    in_room: bool,
    disk: &memory::NoteDiskData,
) -> String {
    let bot: String = c
        .query_row("SELECT bot_id FROM tasks WHERE id=?1", [task], |r| r.get(0))
        .unwrap_or_default();
    let bot = bot.as_str();
    let mut prompt = format!("{}{asked}", handoff.unwrap_or(""));
    if bot_workbench::turn_compact_mode(c, task) {
        return prompt;
    }
    if let Ok(note) = reactions::note(c, bot, task) {
        prompt = format!("{note}{prompt}");
    }
    let thread = bot_workbench::thread_of(c, task);
    if let Ok(note) = memory::note_with_disk(
        a,
        c,
        bot,
        thread.as_deref().unwrap_or_default(),
        resumed,
        disk,
    ) {
        prompt = format!("{note}{prompt}");
    }
    // Codex offers its own question tools, which nothing here can show. They can't be switched
    // off, and `developer_instructions` never reaches a resumed thread, so this rides on the turn.
    if provider == "codex" && !in_room {
        prompt = format!("{CODEX_QUESTIONS}{prompt}");
    }
    if a.hooks.policy().shared(a) {
        prompt = format!(
            "此任务若有 GENMUBOT_VAULT_DIR，目录中的只读文件是管理员为当前团队 Bot 配置的密钥。按名称把文件交给需要认证的命令使用，不要读取内容到对话或把它复制到工作目录。环境变量未设置时，这次任务没有可用的团队保险箱文件。\n\n{prompt}"
        );
    }
    prompt
}
/// One resolved backup target for upstream auto-failover: either a CLI engine or an API vendor.
pub struct BackupTarget {
    pub provider: String,
    pub prompt: String,
    pub choice: bot_config::ModelChoice,
    pub vendor: Option<runner::Vendor>,
    pub vendor_name: Option<String>,
}

enum PlannedBackup {
    Cli(String),
    Vendor {
        id: String,
        runnable: providers::RunnableVendor,
    },
}

/// The engines/vendors, prompts and models to try in the owner's order when the bot's own engine
/// hits a rate limit or transient upstream outage. Each is a new session, so it gets the recent
/// turns like any handoff.
/// A remote target pairs its computer ID with whether it is also a personal primary.
#[allow(clippy::too_many_arguments)]
fn backup_run(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    task: &str,
    provider: &str,
    primary_vendor: Option<&str>,
    asked: &str,
    plan: &bot_workbench::RunPlan,
    in_room: bool,
    computer: Option<(&str, bool)>,
    order: Vec<String>,
) -> Vec<BackupTarget> {
    // Saved backups are personal CLIs or personal API vendors; company policy owns its own models
    // (on the server and on non-shared member work computers, matching `claim_and_plan_turn`).
    if a.hooks.policy().company_models(a) && (computer.is_none() || !a.hooks.policy().shared(a)) {
        return Vec::new();
    }
    if market::traded(c, bot).is_some() {
        return Vec::new();
    }
    let planned: Vec<PlannedBackup> = order
        .into_iter()
        .filter_map(|entry| {
            if let Some(vid) = entry.strip_prefix("vendor:") {
                if computer.is_some() || primary_vendor == Some(vid) {
                    return None;
                }
                let runnable = providers::vendor_for_run(a, c, vid)?;
                Some(PlannedBackup::Vendor {
                    id: vid.to_owned(),
                    runnable,
                })
            } else {
                if primary_vendor.is_none() && entry == provider {
                    return None;
                }
                if !runner::known_cli(&entry)
                    || (computer.is_none()
                        && (!runner::enabled(&entry) || !runner::cli_installed(a, &entry)))
                {
                    return None;
                }
                Some(PlannedBackup::Cli(entry))
            }
        })
        .collect();
    if planned.is_empty() {
        return Vec::new();
    }
    let handoff = match &plan.handoff {
        Some(handoff) => Some(handoff.clone()),
        None => bot_workbench::handoff(c, bot, task).ok().flatten(),
    };
    planned
        .into_iter()
        .map(|entry| match entry {
            PlannedBackup::Cli(to) => {
                let prompt =
                    turn_prompt(a, c, task, &to, asked, handoff.as_deref(), false, in_room);
                let mut choice = bot_config::ModelChoice {
                    // The first choice of the computer it runs on.
                    model: match computer {
                        Some((_, true)) if runner::machine_provider(&to) => None,
                        Some((computer, _)) => providers::preferred_on(c, computer, &to),
                        None => providers::preferred(c, &to),
                    },
                    ..Default::default()
                };
                if computer.is_none() {
                    providers::fit_choice(a, c, &to, &mut choice);
                }
                BackupTarget {
                    provider: to,
                    prompt,
                    choice,
                    vendor: None,
                    vendor_name: None,
                }
            }
            PlannedBackup::Vendor { id, runnable } => {
                let prompt = turn_prompt(
                    a,
                    c,
                    task,
                    &runnable.engine,
                    asked,
                    handoff.as_deref(),
                    false,
                    in_room,
                );
                let mut choice = bot_config::ModelChoice {
                    model: Some(runnable.model),
                    vendor: Some(id),
                    ..Default::default()
                };
                providers::fit_choice(a, c, &runnable.engine, &mut choice);
                let vendor_name = Some(runnable.vendor.name.clone());
                BackupTarget {
                    provider: runnable.engine,
                    prompt,
                    choice,
                    vendor: Some(runnable.vendor),
                    vendor_name,
                }
            }
        })
        .collect()
}

fn has_http_status_indicator(lower: &str, code: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "api error: ",
        "http ",
        "status ",
        "status: ",
        "status=",
        "error ",
        "error: ",
    ];
    let bytes = lower.as_bytes();
    for prefix in PREFIXES {
        let needle = format!("{prefix}{code}");
        let mut start = 0;
        while let Some(pos) = lower[start..].find(&needle) {
            let abs = start + pos;
            let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
            let after_idx = abs + needle.len();
            let after_ok = after_idx == bytes.len() || !bytes[after_idx].is_ascii_digit();
            if before_ok && after_ok {
                return true;
            }
            start = abs + 1;
        }
    }
    false
}

/// Returns the failover reason (`"limited"` or `"upstream_error"`) when an error is eligible
/// for automatic failover to the next backup target, or `None` for permanent/client/auth errors.
pub fn failover_reason(err: &str) -> Option<&'static str> {
    if err == runner::LIMITED {
        return Some("limited");
    }
    if err == runner::UPSTREAM_ERROR {
        return Some("upstream_error");
    }
    if err == runner::STOPPED || err == runner::KEY_REFUSED {
        return None;
    }
    let lower = err.to_ascii_lowercase();
    const PERMANENT_MARKERS: &[&str] = &[
        "invalid_api_key",
        "authentication",
        "unauthorized",
        "permission",
        "context_length",
        "maximum context",
        "content_filter",
        "response refused",
        "safety",
    ];
    if PERMANENT_MARKERS.iter().any(|m| lower.contains(m))
        || runner::stream::key_refused(err)
        || runner::stream::rejection(err).is_some()
        || ["400", "401", "403", "404"]
            .iter()
            .any(|code| has_http_status_indicator(&lower, code))
    {
        return None;
    }
    if lower.contains("rate_limit_error")
        || lower.contains("too many requests")
        || has_http_status_indicator(&lower, "429")
    {
        return Some("limited");
    }
    const UPSTREAM_MARKERS: &[&str] = &[
        "server_error",
        "overloaded_error",
        "bad gateway",
        "service unavailable",
        "gateway timeout",
        "stream timed out",
        "api error: network ",
    ];
    if UPSTREAM_MARKERS.iter().any(|m| lower.contains(m))
        || ["500", "502", "503", "504", "529"]
            .iter()
            .any(|code| has_http_status_indicator(&lower, code))
    {
        return Some("upstream_error");
    }
    None
}

/// Whether `err` represents a transient upstream/rate-limit failure eligible for auto-failover.
pub fn is_failover_eligible_error(err: &str) -> bool {
    failover_reason(err).is_some()
}

/// Who takes over once an engine's attempt has ended, if anyone: the owner's next backup, and only
/// when the attempt hit a rate limit or transient upstream outage and nobody stopped it.
pub fn next_backup<B>(
    result: &Result<(), String>,
    stopped: bool,
    reserve: &mut impl Iterator<Item = B>,
) -> Option<B> {
    let eligible = result
        .as_ref()
        .err()
        .is_some_and(|err| is_failover_eligible_error(err));
    (eligible && !stopped).then(|| reserve.next()).flatten()
}

/// What the chat is told of a takeover, like `running` says for the first engine. Names both the
/// vendor left (`from_vendor`) and the vendor taken over by (`to_vendor`), plus the failover reason.
fn fallback_event(
    from: &str,
    from_vendor: Option<&str>,
    to: &str,
    to_vendor: Option<&str>,
    choice: &bot_config::ModelChoice,
    reason: &str,
) -> Value {
    json!({
        "from": from,
        "from_vendor": from_vendor,
        "to": to,
        "to_vendor": to_vendor,
        "provider": to,
        "model": choice.model,
        "vendor": choice.vendor,
        "reason": reason,
    })
}
/// Tool errors can be inside the MCP text envelope, not just on the CLI event.
fn tool_outcome(value: &Value) -> &'static str {
    if value["is_error"] == true
        || value["isError"] == true
        || !value["error"].is_null()
        || value["exit_code"].as_i64().is_some_and(|code| code != 0)
        || value["status"].as_u64().is_some_and(|code| code >= 400)
        || matches!(
            value["status"].as_str(),
            Some("failed" | "error" | "denied")
        )
    {
        return "失败";
    }
    if value["status"]
        .as_str()
        .is_some_and(|status| !matches!(status, "completed" | "succeeded" | "success"))
    {
        return "待确认";
    }
    let mut outcome = "成功";
    for nested in value.get("result").into_iter().chain(value.get("content")) {
        let parts = nested
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(nested));
        for part in parts {
            let text = part.as_str().or_else(|| part["text"].as_str());
            let parsed = text.and_then(|text| serde_json::from_str::<Value>(text).ok());
            match tool_outcome(parsed.as_ref().unwrap_or(part)) {
                "待确认" => return "待确认",
                "失败" => outcome = "失败",
                _ => {}
            }
        }
    }
    outcome
}
const UNSAFE_FALLBACK: &str = "已停止自动切换：本轮有待确认的操作，或操作记录无法完整交接。请先检查执行记录和外部系统中的发送、创建或付款结果，再说明从哪一步继续；不要直接重试原请求。";

/// Keep every operation and its result intact before spending space on recent prose.
/// Missing results or omitted output cannot safely authorize replaying the original request.
#[cfg(test)]
fn done_so_far(seen: &[Value]) -> Result<Option<String>, String> {
    done_so_far_for(seen, "limited")
}

fn done_so_far_for(seen: &[Value], reason: &str) -> Result<Option<String>, String> {
    let mut hop: usize = 0;
    let mut calls: BTreeMap<(usize, &str), (usize, &Value, Option<&Value>)> = BTreeMap::new();
    let mut texts = Vec::new();
    for (order, v) in seen.iter().enumerate() {
        if v["truncated"] == true || v["type"].as_str().is_none() {
            return Err(UNSAFE_FALLBACK.into());
        }
        if matches!(
            v["type"].as_str(),
            Some("running" | "fallback" | "thread.started")
        ) || (v["type"] == "system" && v["subtype"] == "init")
        {
            hop += 1;
            continue;
        }
        if v["type"] == "assistant" {
            for block in v["message"]["content"].as_array().into_iter().flatten() {
                match block["type"].as_str() {
                    Some("tool_use") => {
                        let id = block["id"].as_str().ok_or(UNSAFE_FALLBACK)?;
                        calls.entry((hop, id)).or_insert((order, block, None));
                    }
                    Some("text") => {
                        texts.push(block["text"].as_str().unwrap_or(""));
                    }
                    Some("thinking" | "redacted_thinking") => {}
                    _ => return Err(UNSAFE_FALLBACK.into()),
                }
            }
        } else if v["type"] == "user" {
            for block in v["message"]["content"].as_array().into_iter().flatten() {
                if block["type"] == "tool_result" {
                    let id = block["tool_use_id"].as_str().ok_or(UNSAFE_FALLBACK)?;
                    let call = calls.get_mut(&(hop, id)).ok_or(UNSAFE_FALLBACK)?;
                    call.2 = Some(block);
                }
            }
        } else if v["type"] == "item.started" || v["type"] == "item.completed" {
            let item = &v["item"];
            let completed = v["type"] == "item.completed";
            match item["type"].as_str().unwrap_or("") {
                "agent_message" if completed => texts.push(item["text"].as_str().unwrap_or("")),
                "agent_message" => {}
                "reasoning" => {}
                "" => return Err(UNSAFE_FALLBACK.into()),
                _ => {
                    let id = item["id"].as_str().ok_or(UNSAFE_FALLBACK)?;
                    let call = calls.entry((hop, id)).or_insert((order, item, None));
                    call.2 = completed.then_some(item);
                }
            }
        } else if !matches!(
            v["type"].as_str(),
            Some("system" | "result" | "turn.started" | "turn.completed" | "turn.failed" | "error")
        ) {
            return Err(UNSAFE_FALLBACK.into());
        }
    }
    let mut done = String::new();
    let mut calls: Vec<_> = calls.into_values().collect();
    calls.sort_by_key(|(order, _, _)| *order);
    for (_, call, result) in calls {
        let result = result.ok_or(UNSAFE_FALLBACK)?;
        // Masking can hide status/error keys, including JSON inside MCP text. Neither
        // incomplete arguments nor results can safely tell a backup what already ran.
        if [call, result]
            .iter()
            .any(|value| value.to_string().contains("[REDACTED_CAPABILITY]"))
        {
            return Err(UNSAFE_FALLBACK.into());
        }
        let outcome = tool_outcome(result);
        if outcome == "待确认"
            || (call["type"] == "tool_use" && result.get("content").is_none())
            || (call["type"] == "mcp_tool_call" && outcome == "成功" && result["result"].is_null())
            || (call["type"] == "command_execution"
                && outcome == "成功"
                && result["exit_code"].as_i64().is_none())
            || (call["type"] == "file_change" && result["status"].is_null())
        {
            return Err(UNSAFE_FALLBACK.into());
        }
        let line = if call["type"] == "tool_use" {
            format!(
                "{outcome} 调用 {}（{}）：输入 {}；结果 {result}\n",
                call["name"].as_str().unwrap_or("?"),
                call["id"],
                call["input"]
            )
        } else {
            // Completion may omit the arguments that appeared in item.started.
            let mut operation = call.clone();
            if let (Some(operation), Some(result)) = (operation.as_object_mut(), result.as_object())
            {
                operation.extend(result.clone());
            }
            format!("{outcome}：{operation}\n")
        };
        if done.len() + line.len() > 8000 {
            return Err(UNSAFE_FALLBACK.into());
        }
        done.push_str(&line);
    }
    for text in texts.into_iter().rev() {
        let remaining = 8000 - done.len();
        if remaining < 16 {
            break;
        }
        let line = bot_workbench::clip(&format!("说：{text}"), remaining.min(600) - 4);
        done.push_str(&line);
        done.push('\n');
    }
    let lead = if reason == "upstream_error" {
        "另一个引擎做到一半遇到上游临时故障。"
    } else {
        "另一个引擎做到一半额度用完了。"
    };
    Ok((!done.is_empty()).then(|| {
        format!("{lead}下面先列工具操作及实际结果，再列最近的文字进展（从新到旧）。成功的操作不要再做一遍，尤其是发送、创建、付款。失败不代表没有副作用，重试前先核实外部状态；只从未完成且已核实的部分接着做：\n<done_so_far>\n{done}</done_so_far>")
    }))
}
/// The scheduler and the workspace lock must agree on which conversations can run together.
/// An exclusive task has no row. A parallel chat on the main tab has an empty tab ID.
fn parallel_chat_sql(task: &str, team: bool) -> String {
    let allowed = if team {
        "m.origin IN ('user','compact') AND m.author IS NOT NULL
         AND json_extract(m.payload,'$.team_admin') IS NOT 1"
    } else {
        "m.origin IN ('user','room','compact')
         AND NOT EXISTS(SELECT 1 FROM delegations d WHERE d.task_id=m.task_id)"
    };
    format!(
        "SELECT {} FROM bot_messages m WHERE m.task_id={task} AND {allowed}",
        bot_workbench::thread_sql("m.task_id"),
    )
}

/// An ordinary member chat can read the shared Bot workspace in parallel. Its writable
/// directory belongs to its own conversation, including a private subfolder on the main tab.
fn parallel_team_chat(c: &Connection, task: &str) -> rusqlite::Result<Option<String>> {
    c.prepare_cached(&parallel_chat_sql("?1", true))?
        .query_row([task], |row| row.get(0))
        .optional()
}

fn paths_overlap(a: &std::path::Path, b: &std::path::Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// Another run of the Bot or in an overlapping workspace folder was going at some point after
/// event `since`: what changed in the folder meanwhile may be its work too, which a Withdraw of
/// this run must not put back.
fn overlapped(
    c: &Connection,
    workspace_root: &std::path::Path,
    bot: &str,
    project: &str,
    task: &str,
    since: i64,
) -> rusqlite::Result<bool> {
    let mut mine = None;
    // Start with live tasks and the event tail. Check for a run only once per changed
    // task, including runs that started before the checkpoint and have since finished.
    let mut q = c.prepare_cached(
        "WITH changed AS (
             SELECT DISTINCT task_id FROM events NOT INDEXED WHERE id>?2 AND task_id<>?1
         ), candidates AS (
             SELECT id FROM tasks WHERE status='running'
             UNION ALL
             SELECT task_id FROM changed c WHERE EXISTS(
                 SELECT 1 FROM events r INDEXED BY events_task_cursor
                 WHERE r.task_id=c.task_id AND r.kind='running')
         )
         SELECT DISTINCT o.bot_id, COALESCE(x.project,'') FROM candidates i
         CROSS JOIN tasks o ON o.id=i.id LEFT JOIN task_context x ON x.task_id=o.id
         WHERE o.id<>?1",
    )?;
    let rows = q.query_map(params![task, since], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (other_bot, other_project) = row?;
        if other_bot == bot {
            return Ok(true);
        }
        if !other_project.is_empty() {
            let other_key = project_lock_key(std::path::Path::new(&other_project), workspace_root);
            let key = mine.get_or_insert_with(|| {
                project_lock_key(std::path::Path::new(project), workspace_root)
            });
            if paths_overlap(key, &other_key) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub fn project_lock_key(
    project: &std::path::Path,
    workspace_root: &std::path::Path,
) -> std::path::PathBuf {
    let project = project
        .canonicalize()
        .unwrap_or_else(|_| project.to_owned());
    // Antigravity can discover a managed workspace's config from a child directory.
    if let Ok(root) = workspace_root.canonicalize() {
        if let Ok(relative) = project.strip_prefix(&root) {
            if let Some(workspace) = relative.components().next() {
                return root.join(workspace);
            }
        }
    }
    project
}

pub fn actor_file_access(a: &App, bot: &str, task: &str) -> Result<runner::Access, ApiError> {
    a.hooks
        .execution()
        .turn_file_access(a, bot, task)
        .unwrap_or(Ok(runner::Access::Full))
}

struct WorkerTaskMeta {
    provider: String,
    project: String,
    parallel_chat: bool,
    personal_parallel: bool,
    background: bool,
    backup_order: Vec<String>,
}

enum ProjectLockGuard {
    None,
    #[allow(dead_code)]
    Read(tokio::sync::OwnedRwLockReadGuard<()>),
    #[allow(dead_code)]
    Write(tokio::sync::OwnedRwLockWriteGuard<()>),
}

fn load_worker_task_meta(a: &App, id: &str, bot: &str) -> WorkerTaskMeta {
    let c = a.read_db();
    let parallel_chat = a.hooks.policy().shared(a)
        && parallel_team_chat(&c, id).is_ok_and(|thread| thread.is_some());
    // Personal Bot chat tabs run side by side under a shared folder read lock so exclusive
    // tasks and Withdraw (write lock) still serialize cleanly against every active tab.
    let personal_parallel = !a.hooks.policy().shared(a)
        && bot_workbench::personal_chat(&c, id).is_ok_and(|tab| tab.is_some());
    let background = fleet::background::title(&c, id).is_ok_and(|title| title.is_some());
    let backup_order = bot_config::backups(&c, bot);
    c.query_row(
        "SELECT provider,project FROM task_context WHERE task_id=?1",
        [id],
        |r| {
            Ok(WorkerTaskMeta {
                provider: r.get::<_, String>(0)?,
                project: r.get::<_, String>(1)?,
                parallel_chat,
                personal_parallel,
                background,
                backup_order,
            })
        },
    )
    .unwrap()
}

async fn acquire_project_lock(
    a: &App,
    meta: &WorkerTaskMeta,
    stop_rx: &mut watch::Receiver<bool>,
) -> Option<ProjectLockGuard> {
    let lock_key = project_lock_key(std::path::Path::new(&meta.project), &a.workspace_root);
    let lock = {
        a.projects
            .lock()
            .unwrap()
            .entry(lock_key)
            .or_insert_with(|| Arc::new(tokio::sync::RwLock::new(())))
            .clone()
    };
    // Antigravity reads temporary tool configuration from the workspace and its ancestors.
    // Hold the write side through cleanup, even if Antigravity is only a backup engine.
    let antigravity =
        meta.provider == "antigravity" || meta.backup_order.iter().any(|to| to == "antigravity");
    // Other background runs work beside the conversation that asked for them, without a lock.
    // Known limit: it can write the same files as a turn running at the same time, as two sessions
    // of one CLI in one folder would; a Withdraw meanwhile does not wait for it either.
    tokio::select! {
        guard = async {
            if antigravity {
                ProjectLockGuard::Write(lock.write_owned().await)
            } else if meta.background {
                ProjectLockGuard::None
            } else if meta.parallel_chat || meta.personal_parallel {
                ProjectLockGuard::Read(lock.read_owned().await)
            } else {
                ProjectLockGuard::Write(lock.write_owned().await)
            }
        } => Some(guard),
        _ = stop_rx.changed() => None,
    }
}

struct ClaimedTurn {
    plan: bot_workbench::RunPlan,
    asked: String,
    in_room: bool,
    access: runner::Access,
    bot_access: runner::Access,
    connectors: Option<Vec<String>>,
    computer_use: bool,
    managed: Option<std::path::PathBuf>,
    choice: bot_config::ModelChoice,
    mention_check: Result<bool, String>,
    resolved: Option<Result<(), String>>,
    plan_mode: bool,
    compact_mode: bool,
    keep_awake: bool,
    traded: Option<market::Traded>,
    over_cap: Option<String>,
    backup: Vec<BackupTarget>,
    computer: Option<String>,
    desktop_owner: Option<String>,
    team_author: Option<String>,
    desktop_error: Option<String>,
    fallback_to_server: bool,
    language: &'static str,
}

fn claim_and_plan_turn(
    a: &App,
    id: &str,
    bot: &str,
    meta: &mut WorkerTaskMeta,
    stop_rx: &watch::Receiver<bool>,
) -> Option<ClaimedTurn> {
    let actor_access = actor_file_access(a, bot, id).unwrap_or(runner::Access::ReadOnly);
    let team_desktop = if a.hooks.policy().shared(a) {
        let selected = {
            let c = a.read_db();
            a.hooks
                .execution()
                .chosen(a, &c, bot)
                .map(|computer| (computer, a.hooks.policy().author_of(&c, id).ok().flatten()))
        };
        selected.map(|(computer, author)| {
            let owner = a
                .hooks
                .execution()
                .team_node(a, &computer, bot, author.as_deref());
            (computer, author, owner)
        })
    } else {
        None
    };
    let c = a.db.lock().unwrap();
    if a.shutting_down.load(Ordering::SeqCst) || *stop_rx.borrow() || !a.hooks.policy().ready(a) {
        return None;
    }
    // A removed room member can be stopped by brief while its turn is still queued.
    let room = rooms::brief(a, &c, id).ok().flatten();
    if bot_workbench::ready_bot(&c, id).ok().flatten().as_deref() != Some(bot) {
        return None;
    }
    // Take the starting ceiling. Connector revocations can narrow it during the run.
    let (access, connectors) =
        bot_config::run_settings(&c, bot).unwrap_or((runner::Access::ReadOnly, Some(Vec::new())));
    let (mut access, mut connectors, mut computer_use) = match fleet::scope(
        &c,
        id,
        access,
        bot_config::connector_selection(a, connectors),
        bot_config::computer_use(&c, bot),
    ) {
        Ok(scope) => scope,
        Err(error) => {
            drop(c);
            pause_for_storage_failure(a, &error);
            return None;
        }
    };
    // The tools the run is given follow the same cap as the engine.
    access = a.hooks.policy().capped(a, access).min(actor_access);
    let selected = a
        .hooks
        .execution()
        .chosen(a, &c, bot)
        .filter(|_| market::traded(&c, bot).is_none());
    let shared = a.hooks.policy().shared(a);
    let (desktop_owner, team_author, desktop_error) =
        match team_desktop.filter(|(computer, _, _)| selected.as_ref() == Some(computer)) {
            Some((_, author, Ok(Some(owner)))) => (Some(owner), author, None),
            Some((_, _, Err(error))) => (None, None, Some(error)),
            _ => (
                selected
                    .as_deref()
                    .filter(|_| shared)
                    .and_then(|computer| a.hooks.execution().turn_owner(a, &c, computer, id)),
                None,
                None,
            ),
        };
    let computer = selected
        .as_ref()
        .filter(|_| !shared || desktop_owner.is_some() || desktop_error.is_some())
        .cloned();
    let isolated_desktop = team_author.is_some()
        || computer.as_deref().is_some_and(|computer| {
            a.hooks
                .execution()
                .desktop_owner_if(a, computer, |_, isolated| isolated)
                .is_some()
        });
    if team_author.is_some() {
        computer_use = false;
    }
    let fallback_to_server = selected.is_some() && computer.is_none();
    let company_models = a.hooks.policy().company_models(a);
    let company = company_models && (computer.is_none() || !shared);
    if !company && computer.is_none() && cat::refresh_vendor_fallback(a, &c, bot).is_ok() {
        if let Ok(updated_provider) =
            c.query_row("SELECT provider FROM bots WHERE id=?1", [bot], |r| {
                r.get::<_, String>(0)
            })
        {
            if updated_provider != meta.provider {
                meta.provider = updated_provider;
                let _ = task_context::select_queued_engine(&c, id, &meta.provider);
            }
        }
    }
    let generation = task_context::generation(&c, bot)
        .and_then(|generation| task_context::select_queued_generation(&c, id, generation));
    if let Err(error) = generation {
        drop(c);
        pause_for_storage_failure(a, &error);
        return None;
    }
    let execution = shared.then(|| {
        (
            computer.as_deref().unwrap_or(node::SERVER),
            desktop_owner.as_deref(),
        )
    });
    if fallback_to_server
        && a.hooks
            .policy()
            .central_limited_turn(a, &c, id)
            .unwrap_or(true)
    {
        computer_use = false;
        // An employee still has their configured file tier in the server's sandbox.
        if a.hooks
            .policy()
            .central_external_turn(&c, id)
            .unwrap_or(true)
        {
            access = runner::Access::ReadOnly;
        }
    }
    let thread = bot_workbench::thread_of(&c, id).unwrap_or_default();
    let mut choice = bot_workbench::thread_choice(a, &c, bot, &thread);
    if meta.provider == "gemini"
        && choice.vendor.is_none()
        && !shared
        && !company
        && selected.is_none()
    {
        match providers::restore_gemini_source(a, &c, bot) {
            Ok(true) => choice = bot_workbench::thread_choice(a, &c, bot, &thread),
            Ok(false) => {}
            Err(error) => {
                drop(c);
                pause_for_storage_failure(a, &error);
                return None;
            }
        }
    }
    if company && computer.is_some() {
        access = access.min(runner::Access::Workspace);
    }
    // An old company choice can have the same ID as a vendor installed on a desktop.
    // Only a choice made for this desktop can start its API vendor.
    if let (true, Some(computer), Some(vendor)) = (
        company_models && shared,
        computer.as_deref(),
        choice.vendor.as_deref(),
    ) {
        match bot_config::vendor_selected_on(&c, bot, computer, vendor) {
            Ok(true) => {}
            Ok(false) => {
                choice.vendor = None;
                choice.model = None;
            }
            Err(error) => {
                drop(c);
                pause_for_storage_failure(a, &error);
                return None;
            }
        }
    }
    let mentions = bot_workbench::mentions::for_run(a, &c, id);
    let mention_check = mentions
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|mentions| {
            let Some(mentions) = mentions else {
                return Ok(false);
            };
            mentions.validate_plugins(a, connectors.as_deref())?;
            if company {
                Ok(mentions.picks_model())
            } else {
                mentions.apply_model(&meta.provider, &mut choice)
            }
        });
    let host_subscription = isolated_desktop
        && !company
        && choice.vendor.is_none()
        && runner::machine_provider(&meta.provider);
    // The company catalogue still governs members' personal Bots on their execution nodes.
    let resolved = if company {
        Some(
            a.hooks
                .policy()
                .resolve_company_model(
                    a,
                    &c,
                    bot,
                    Some(&thread),
                    mentions
                        .as_ref()
                        .ok()
                        .and_then(|mentions| mentions.as_ref()),
                )
                .map(|(engine, model)| {
                    meta.provider = engine;
                    choice = model;
                }),
        )
    } else {
        if choice.model.is_none() {
            choice.model = match (&computer, &choice.vendor) {
                (Some(computer), None) if !host_subscription => {
                    providers::preferred_on(&c, computer, &meta.provider)
                }
                // Machine subscriptions and remote API vendors choose defaults on the node.
                (Some(_), _) => None,
                (None, Some(vendor)) => providers::initial_vendor_model(&c, vendor),
                (None, None) => providers::preferred(&c, &meta.provider),
            };
        }
        // Only this computer's CLIs say here what they list.
        if computer.is_none() {
            providers::fit_choice(a, &c, &meta.provider, &mut choice);
        }
        None
    };
    if isolated_desktop && !host_subscription {
        access = access.min(runner::Access::Workspace);
    }
    let bot_access = access;
    let plan_mode = bot_workbench::turn_plan_mode(&c, id);
    let compact_mode = bot_workbench::turn_compact_mode(&c, id);
    if plan_mode || compact_mode {
        access = runner::Access::ReadOnly;
        computer_use = false;
    }
    if compact_mode {
        connectors = Some(Vec::new());
    }
    // Worker registration keeps the Bot busy. Only a worker holding the project
    // lock may consume the editable prompt and start the turn.
    let saved = (|| -> rusqlite::Result<_> {
        let tx = c.unchecked_transaction()?;
        let plan = match &resolved {
            Some(Ok(())) => {
                let plan = bot_workbench::plan_start(
                    &tx,
                    bot,
                    id,
                    Some(&meta.provider),
                    choice.vendor.as_deref(),
                    execution,
                )?;
                task_context::select_queued_engine(&tx, id, &meta.provider)?;
                plan
            }
            Some(Err(_)) => bot_workbench::RunPlan::default(),
            None if host_subscription || team_author.is_some() => {
                bot_workbench::plan_without_cli_session(&tx, bot, id)?
            }
            None => {
                bot_workbench::plan_start(&tx, bot, id, None, choice.vendor.as_deref(), execution)?
            }
        };
        bot_workbench::freeze_queued_prompt(&tx, id)?;
        let prompt = tx.query_row(
            "SELECT prompt FROM task_execution_prompts WHERE task_id=?1",
            [id],
            |r| r.get::<_, String>(0),
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO task_access(task_id,access,connectors,computer_use) VALUES(?1,?2,?3,?4)",
            params![
                id,
                access.as_str(),
                connectors.as_ref().map(|ids| json!(ids).to_string()),
                computer_use
            ],
        )?;
        tx.execute(
            "UPDATE tasks SET status='running',updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1 AND status='queued'",
            [id],
        )?;
        let mut running = json!({"provider":meta.provider,"access":access.as_str(),"model":choice.model,"effort":choice.effort,"speed":choice.speed,"vendor":choice.vendor});
        if plan_mode {
            running["mode"] = "plan".into();
        }
        if host_subscription || team_author.is_some() {
            running["ephemeral_cli"] = true.into();
        }
        // Record the primary too: a personal Bot may move before its owner opens a failed turn.
        running["execution_node"] = computer.as_deref().unwrap_or(node::SERVER).into();
        if let Some(owner) = desktop_owner.as_deref() {
            running["execution_owner"] = owner.into();
        }
        event(&tx, id, "running", running)?;
        tx.commit()?;
        Ok((plan, prompt))
    })();
    let (plan, mut prompt) = match saved {
        Ok(started) => started,
        Err(error) => {
            drop(c);
            pause_for_storage_failure(a, &error);
            return None;
        }
    };
    let thread = if a.hooks.policy().shared(a) {
        a.hooks
            .policy()
            .central_task_thread(&c, id)
            .unwrap_or_default()
    } else {
        String::new()
    };
    sync_hub::bump_chat_for_thread(a, bot, &thread);
    if let Some(room_id) = rooms::room_of(&c, id) {
        a.sync.bump_chat(&room_id);
    }
    a.sync.bump_bots();
    let in_room = room.is_some();
    if let Some(room) = room {
        prompt = format!("{room}\n\n{prompt}");
    }
    if plan_mode {
        prompt = format!("{}{prompt}", bot_workbench::PLAN_MODE_PROMPT);
    }
    let asked = if compact_mode {
        prompt
    } else {
        match cat::is(&c, bot) {
            Ok(true) => {
                if let Some(account) = a.hooks.policy().account(a) {
                    let _ = cat::paint(&c, &account);
                }
                format!("{}{prompt}", cat::status(a, &c))
            }
            _ => prompt,
        }
    };
    let backup = backup_run(
        a,
        &c,
        bot,
        id,
        &meta.provider,
        choice.vendor.as_deref(),
        &asked,
        &plan,
        in_room,
        computer
            .as_deref()
            .map(|computer| (computer, isolated_desktop)),
        std::mem::take(&mut meta.backup_order),
    );
    let managed = bot_config::managed_project(a, &c, bot, &meta.project);
    Some(ClaimedTurn {
        plan,
        asked,
        in_room,
        access,
        bot_access,
        connectors,
        computer_use,
        managed,
        choice,
        mention_check,
        resolved,
        plan_mode,
        compact_mode,
        keep_awake: settings::keep_awake(&c),
        traded: market::traded(&c, bot),
        over_cap: fleet::over_cap(&c, bot, a.hooks.policy().shared(a)),
        backup,
        computer,
        desktop_owner,
        team_author,
        desktop_error,
        fallback_to_server,
        language: settings::language(&c).map_or("zh", |(code, _)| code),
    })
}

struct PreparedTurn {
    plan: bot_workbench::RunPlan,
    #[cfg_attr(not(unix), allow(dead_code))]
    asked: String,
    prompt: String,
    in_room: bool,
    access: runner::Access,
    bot_access: runner::Access,
    connectors: Option<Vec<String>>,
    computer_use: bool,
    managed: Option<std::path::PathBuf>,
    choice: bot_config::ModelChoice,
    plan_mode: bool,
    compact_mode: bool,
    keep_awake: bool,
    traded: Option<market::Traded>,
    backup: Vec<BackupTarget>,
    computer: Option<String>,
    desktop_owner: Option<String>,
    team_author: Option<String>,
    language: &'static str,
    vendor: Result<Option<runner::Vendor>, String>,
}

async fn prepare_turn_launch(
    a: &App,
    id: &str,
    bot: &str,
    provider: &str,
    mut claimed: ClaimedTurn,
) -> PreparedTurn {
    let (is_cat, disk_paths) = {
        let c = a.read_db();
        let is_cat = cat::is(&c, bot).unwrap_or(false);
        let disk_paths = if bot_workbench::turn_compact_mode(&c, id) {
            None
        } else {
            memory::NoteDiskPaths::from_conn(a, &c, bot).ok()
        };
        (is_cat, disk_paths)
    };
    let scrub_path = if runner::ENABLED && claimed.traded.is_some() {
        Some(claimed.managed.clone())
    } else {
        None
    };
    let app_io = a.clone();
    let bot_io = bot.to_owned();
    let (disk, workspace_check) = tokio::task::spawn_blocking(move || {
        if is_cat {
            let _ = cat::keep(&app_io.db(), &bot_io);
        }
        let disk = disk_paths
            .map(memory::NoteDiskPaths::load)
            .unwrap_or_default();
        let workspace_check = match scrub_path {
            Some(Some(path)) => market::scrub(&path)
                .map_err(|e| format!("Could not prepare the traded bot's workspace: {e}")),
            Some(None) => Err("The traded bot's workspace is unavailable".into()),
            None => Ok(()),
        };
        (disk, workspace_check)
    })
    .await
    .unwrap_or_else(|_| {
        (
            memory::NoteDiskData::default(),
            Err("The turn launch task failed".into()),
        )
    });
    let prompt = {
        let c = a.db.lock().unwrap();
        turn_prompt_with_disk(
            a,
            &c,
            id,
            provider,
            &claimed.asked,
            claimed.plan.handoff.as_deref(),
            claimed.plan.resume_id.is_some(),
            claimed.in_room,
            &disk,
        )
    };
    let launch_check = if let Some(error) = claimed.desktop_error {
        Err(error)
    } else if claimed.fallback_to_server && !cfg!(unix) {
        Err("这个团队服务没有隔离执行环境。".into())
    } else if claimed.computer.is_some() {
        // What that computer's platform allows, it says itself when it starts the run.
        if runner::known(provider) {
            Ok(())
        } else {
            Err(runner::UNAVAILABLE.into())
        }
    } else if a.cli.upgrading(provider) {
        Err("CLI 正在升级，请稍后重新发送消息。".into())
    } else {
        runner::check_launch_mode(
            provider,
            claimed.bot_access,
            claimed.choice.vendor.is_some(),
            claimed.traded.is_some(),
            false,
            claimed.plan_mode || claimed.compact_mode,
        )
        .map_err(str::to_owned)
    };
    let choice_check = if let Err(error) = launch_check {
        Err(error)
    } else if let Some(resolved) = claimed.resolved {
        resolved
    } else if claimed.computer.is_some() {
        // The desktop's own CLI says whether it has the model.
        Ok(())
    } else {
        let checked = if provider == "gemini" && claimed.choice.model.is_none() {
            Err(providers::GEMINI_SOURCE_REQUIRED.into())
        } else {
            providers::validate_choice(a, provider, &claimed.choice).await
        };
        if checked.is_ok() {
            providers::fit_choice(a, &a.read_db(), provider, &mut claimed.choice);
        }
        checked
    };
    let backup = if matches!(&claimed.mention_check, Ok(false)) {
        claimed.backup
    } else {
        Vec::new()
    };
    let choice_check = claimed.mention_check.map(|_| ()).and(choice_check);
    let vendor = match &claimed.choice.vendor {
        _ if workspace_check.is_err() => Err(workspace_check.unwrap_err()),
        _ if choice_check.is_err() => Err(choice_check.unwrap_err()),
        _ if claimed.over_cap.is_some() => Err(claimed.over_cap.unwrap()),
        _ if claimed.computer.is_some() && claimed.managed.is_none() => {
            Err("这个 Bot 用的是主服务器上已有的文件夹，只能在主服务器上运行。".into())
        }
        _ if claimed.traded.is_some_and(|t| t.paused) => {
            Err("平台下架了这个 Bot。要继续用，到 Bot 详情里点继续运行。".into())
        }
        Some(vendor_id) if claimed.computer.is_none() => {
            providers::launch_vendor(a, vendor_id).await.map(Some)
        }
        Some(_) => Ok(None),
        None => Ok(None),
    };
    PreparedTurn {
        plan: claimed.plan,
        asked: claimed.asked,
        prompt,
        in_room: claimed.in_room,
        access: claimed.access,
        bot_access: claimed.bot_access,
        connectors: claimed.connectors,
        computer_use: claimed.computer_use,
        managed: claimed.managed,
        choice: claimed.choice,
        plan_mode: claimed.plan_mode,
        compact_mode: claimed.compact_mode,
        keep_awake: claimed.keep_awake,
        traded: claimed.traded,
        backup,
        computer: claimed.computer,
        desktop_owner: claimed.desktop_owner,
        team_author: claimed.team_author,
        language: claimed.language,
        vendor,
    }
}

struct TurnCheckpoints {
    private_work: Option<(std::path::PathBuf, std::path::PathBuf)>,
    checkpoint: Option<(std::path::PathBuf, std::path::PathBuf)>,
    since: i64,
    before: Option<checkpoints::Snapshot>,
    watching: Option<checkpoints::Watch>,
    private_before: Option<checkpoints::Snapshot>,
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(unix), allow(unused_variables))]
async fn start_turn_checkpoints(
    a: &App,
    id: &str,
    bot: &str,
    data: &std::path::Path,
    meta: &WorkerTaskMeta,
    prepared: &PreparedTurn,
    team_workspace: bool,
    sandbox: Option<&str>,
) -> TurnCheckpoints {
    // A team member's editable files belong to this private conversation,
    // outside the shared Bot folder the engine starts from.
    #[cfg(unix)]
    let private_work = (team_workspace
        && sandbox.is_some()
        && prepared.access != runner::Access::ReadOnly
        && !meta.background)
        .then(|| {
            let db = a.read_db();
            let thread = bot_workbench::thread_of(&db, id).ok()?;
            if !a.hooks.policy().central_private_development_thread(&thread) {
                return None;
            }
            let home = a.hooks.execution().task_home_name(&db, bot, id).ok()?;
            let root = a.profile.home.join(home).join(attachments::WORK);
            Some((checkpoints::store(data, &root), root))
        })
        .flatten();
    #[cfg(not(unix))]
    let private_work: Option<(std::path::PathBuf, std::path::PathBuf)> = None;
    // Only a normal local turn can roll back changes in the Bot's folder.
    // Tests can use a system temp directory there instead of a project.
    let checkpoint = (private_work.is_none()
        && !meta.parallel_chat
        && !meta.background
        && prepared.traded.is_none()
        && prepared.computer.is_none()
        && !cfg!(test)
        && !a.hooks.test().is_some_and(|t| t.skip_checkpoints()))
    .then(|| {
        let root = std::path::PathBuf::from(&meta.project);
        (checkpoints::store(data, &root), root)
    });
    let (since, before, watching) = match &checkpoint {
        Some((store, root)) => {
            let since = a
                .read_db()
                .query_row("SELECT COALESCE(MAX(id),0) FROM events", [], |r| r.get(0))
                .unwrap_or_default();
            let every = std::time::Duration::from_secs(3);
            match checkpoints::watch_after_baseline(id, store.clone(), root.clone(), every).await {
                Some((before, watching)) => (since, Some(before), Some(watching)),
                None => (since, None, None),
            }
        }
        None => (0, None, None),
    };
    let private_before = match &private_work {
        Some((store, root)) => checkpoints::team_baseline(store.clone(), root.clone()).await,
        None => None,
    };
    TurnCheckpoints {
        private_work,
        checkpoint,
        since,
        before,
        watching,
        private_before,
    }
}

#[allow(clippy::too_many_arguments)]
async fn finish_turn_checkpoints(
    a: &App,
    id: &str,
    bot: &str,
    project: &str,
    sandbox: Option<&str>,
    again: &runner::Launch<'_>,
    mut cp: TurnCheckpoints,
    tx: &tokio::sync::mpsc::Sender<(String, Value)>,
) {
    if let Some(watching) = &mut cp.watching {
        watching.stop().await;
    }
    let (target, before, view_only) = match cp.private_work {
        Some(root) => (Some(root), cp.private_before.take(), true),
        None => (cp.checkpoint, cp.before.take(), false),
    };
    if let (Some((store, root)), Some(before)) = (target, before) {
        // The same keys the run's output hides, the provider's own included.
        let mut redact: Vec<String> = again
            .redact
            .iter()
            .cloned()
            .chain(again.vendor.map(|vendor| vendor.key.clone()))
            .collect();
        if let Some(input) = sandbox
            .and_then(|run| a.hooks.execution().run_dir(a, run))
            .map(|dir| dir.join(hooks::TEAM_RUN_IN))
        {
            if let Ok(tokens) = a.hooks.execution().vault_redactions(&input) {
                redact.extend(tokens);
            }
        }
        let changed = if view_only {
            checkpoints::team_report(store, root, before, redact).await
        } else {
            let sweep_store = store.clone();
            let result = tokio::task::spawn_blocking(move || {
                let after = checkpoints::take_without_sweep(&store, &root)?;
                let diff = checkpoints::changes(&store, &root, &before, &after, &redact);
                Some((diff, after))
            })
            .await
            .ok()
            .flatten();
            if let Some((diff, after)) = result {
                checkpoints::sweep_async(sweep_store, after);
                diff
            } else {
                None
            }
        };
        if let Some(mut changed) = changed {
            // Another tab's turn or another Bot in the same folder worked meanwhile.
            if !view_only
                && overlapped(&a.read_db(), &a.workspace_root, bot, project, id, cp.since)
                    .unwrap_or(true)
            {
                changed["view_only"] = true.into();
            }
            let _ = tx.send(("file_changes".into(), changed)).await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(unix), allow(unused_variables))]
async fn run_turn_engine_loop(
    a: &App,
    id: &str,
    bot: &str,
    provider: &str,
    project: &str,
    prepared: &PreparedTurn,
    vendor: Option<&runner::Vendor>,
    node: &node::Node,
    sandbox: Option<&str>,
    team_workspace: bool,
    remote_tools: Option<&Value>,
    execute: &tool_proxy::Executor,
    launch: runner::Launch<'_>,
    again: &runner::Launch<'_>,
    backup: Vec<BackupTarget>,
    stop_rx: &watch::Receiver<bool>,
    tx: &tokio::sync::mpsc::Sender<(String, Value)>,
) -> (Result<(), String>, Option<String>, bool) {
    // With a backup in reserve, the output passes through here on its way to be
    // saved, so a takeover knows what was done and its marker lands after all of it.
    // Backups take over in the owner's order for as long as each one fails over too.
    let mut reserve = backup.into_iter();
    let mut seen = Vec::new();
    // The backup target that took over last.
    let mut took: Option<BackupTarget> = None;
    // Display name of the vendor the current attempt ran on, updated across failover hops.
    let mut from_vendor = prepared
        .choice
        .vendor
        .as_deref()
        .and_then(|id| providers::vendor_name(&a.read_db(), id));
    let mut result;
    let mut engine_ran = false;
    loop {
        let (engine, selected) = took
            .as_ref()
            .map_or((provider, &prepared.choice), |target| {
                (target.provider.as_str(), &target.choice)
            });
        let checked = match prepared.computer {
            Some(_) => Ok(()),
            None => providers::check_company_launch(a, engine, selected),
        };
        if let Err(reason) = checked {
            result = Err(reason);
            break;
        }
        #[cfg(unix)]
        let private_prompt = match async {
            if prepared.compact_mode {
                return Ok::<_, String>(None);
            }
            let Some(run) = sandbox else {
                return Ok(None);
            };
            if !a
                .hooks
                .execution()
                .stage_vault(
                    a,
                    std::path::Path::new(project),
                    run,
                    false,
                    &launch.vault_keys,
                )
                .map_err(|e| format!("Cannot prepare this workload: {e}"))?
            {
                return Ok(None);
            }
            if took.is_some() {
                let c = a.db.lock().unwrap();
                let _ = bot_workbench::ephemeral_cli(&c, bot, id)
                    .map_err(|e| format!("Cannot record this workload: {e}"))?;
                return Ok(None);
            }
            let disk_paths = {
                let c = a.read_db();
                if bot_workbench::turn_compact_mode(&c, id) {
                    None
                } else {
                    memory::NoteDiskPaths::from_conn(a, &c, bot).ok()
                }
            };
            let disk = tokio::task::spawn_blocking(move || {
                disk_paths
                    .map(memory::NoteDiskPaths::load)
                    .unwrap_or_default()
            })
            .await
            .unwrap_or_default();
            let c = a.db.lock().unwrap();
            let plan = bot_workbench::ephemeral_cli(&c, bot, id)
                .map_err(|e| format!("Cannot record this workload: {e}"))?;
            Ok(Some(turn_prompt_with_disk(
                a,
                &c,
                id,
                engine,
                &prepared.asked,
                plan.handoff.as_deref(),
                false,
                prepared.in_room,
                &disk,
            )))
        }
        .await
        {
            Ok(prompt) => prompt,
            Err(error) => {
                result = Err(error);
                break;
            }
        };
        let last = reserve.len() == 0;
        let (sink, relay) = if last {
            (tx.clone(), None)
        } else {
            let (tap, mut taken) = tokio::sync::mpsc::channel::<(String, Value)>(128);
            let out = tx.clone();
            let relay = tokio::spawn(async move {
                let mut seen = Vec::new();
                while let Some((kind, data)) = taken.recv().await {
                    seen.extend(handed_over(&kind, &data));
                    if out.send((kind, data)).await.is_err() {
                        seen.push(json!({"truncated":true}));
                        break;
                    }
                }
                seen
            });
            (tap, Some(relay))
        };
        let mut now = match &took {
            None => launch.clone(),
            Some(target) => runner::Launch {
                provider: &target.provider,
                prompt: &target.prompt,
                resume_id: None,
                choice: &target.choice,
                vendor: target.vendor.as_ref(),
                ..again.clone()
            },
        };
        #[cfg(unix)]
        if let Some(private_prompt) = &private_prompt {
            now.prompt = private_prompt;
            now.resume_id = None;
        }
        let (prompt, mut directory);
        if !prepared.compact_mode {
            if runner::project_tools_unavailable(now.provider, now.managed_project.is_some()) {
                prompt = format!(
                    "（本次会话在用户已有的目录中运行，无法使用 Genmubot 工具。如果接入第三方 API 或 MCP 需要密钥，告诉用户本次不会弹出 Genmubot 安全输入框。不要让用户把密钥发在聊天里或去终端填写，也不要替用户改项目或全局凭据配置。普通 API 密钥可以在由 Genmubot 创建工作目录的 Bot 中用安全输入框填写；如果服务有 HTTPS MCP 地址，可以到「连接器」→「添加 MCP」配置，并用支持 Genmubot 工具的 Bot 调用。）\n\n{}",
                    now.prompt
                );
                now.prompt = &prompt;
            } else if !cat::is(&a.read_db(), bot).unwrap_or(false) {
                directory = bot_tools::connector_prompt(a, bot, id, prepared.connectors.clone());
                if team_workspace {
                    directory = format!("{}\n\n{directory}", hooks::SERVER_WORKSPACE_REQUIRED);
                }
                now.connector_directory = Some(&directory);
            }
        }
        engine_ran = true;
        let ran = node.run(
            a,
            id,
            bot,
            now,
            prepared.managed.as_deref(),
            remote_tools.cloned().unwrap_or_default(),
            prepared.language,
            execute.clone(),
            stop_rx.clone(),
            sink,
        );
        result = ran.await;
        // What the engine found of the owner's key shows in settings.
        // Company keys are the entry's to check; local key-optional vendors never mark KEY_REJECTED.
        let active_vendor = took
            .as_ref()
            .map_or(vendor, |target| target.vendor.as_ref());
        if let Some(active) = active_vendor
            .filter(|vendor| !vendor.company && !providers::is_local_vendor(&vendor.id))
        {
            providers::key_outcome(a, &active.id, active.version, &result);
        }
        if let Some(relay) = relay {
            if took.is_some() {
                seen.push(json!({"type": "fallback"}));
            }
            // A lost relay must not look like an empty, safe transcript.
            seen.extend(
                relay
                    .await
                    .unwrap_or_else(|_| vec![json!({"truncated":true})]),
            );
        }
        let stopped = *stop_rx.borrow();
        let Some(mut target) = next_backup(&result, stopped, &mut reserve) else {
            break;
        };
        let reason = result
            .as_ref()
            .err()
            .and_then(|err| failover_reason(err))
            .unwrap_or("limited");
        if let Some(vendor) = target
            .vendor
            .as_mut()
            .filter(|vendor| vendor.key.starts_with("op://"))
        {
            match a.connectors.store.resolve(a, &vendor.key).await {
                Ok(resolved) => vendor.key = resolved,
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }
        target.prompt = match done_so_far_for(&seen, reason) {
            Ok(done) => done.map_or(target.prompt.clone(), |done| {
                format!("{}\n\n{done}", target.prompt)
            }),
            Err(error) => {
                result = Err(error);
                break;
            }
        };
        let from = took
            .as_ref()
            .map_or_else(|| provider.to_owned(), |was| was.provider.clone());
        let uses_cli = target.vendor.as_ref().is_none_or(|v| {
            target.provider != "gemini"
                && !runner::use_api_bridge(
                    &target.provider,
                    Some(v),
                    runner::cli_installed(a, &target.provider),
                )
        });
        // If company models policy flipped on mid-turn, abort failover rather than reusing stale
        // personal target credentials or personal CLIs.
        let company_enforced = a.hooks.policy().company_models(a)
            && (prepared.computer.is_none() || !a.hooks.policy().shared(a));
        let moved = if company_enforced {
            false
        } else {
            let c = a.db.lock().unwrap();
            (!uses_cli || !a.cli.upgrading(&target.provider))
                && task_context::hand_to(&c, id, &target.provider).is_ok()
        };
        if !moved
            || tx
                .send((
                    "fallback".into(),
                    fallback_event(
                        &from,
                        from_vendor.as_deref(),
                        &target.provider,
                        target.vendor_name.as_deref(),
                        &target.choice,
                        reason,
                    ),
                ))
                .await
                .is_err()
        {
            break;
        }
        from_vendor = target.vendor_name.clone();
        if sandbox.is_some() {
            let _ = tx.send((runner::LINES_RESET.into(), Value::Null)).await;
        }
        took = Some(target);
    }
    (
        result,
        took.map(|target| target.provider),
        engine_ran && !*stop_rx.borrow(),
    )
}

#[allow(clippy::too_many_arguments)]
async fn execute_prepared_turn(
    a: &App,
    id: &str,
    bot: &str,
    meta: &mut WorkerTaskMeta,
    mut prepared: PreparedTurn,
    stop_rx: &watch::Receiver<bool>,
    tx: tokio::sync::mpsc::Sender<(String, Value)>,
) -> (Result<(), String>, Option<Option<hooks::Slot>>, bool) {
    let vendor = match std::mem::replace(&mut prepared.vendor, Ok(None)) {
        Ok(vendor) => vendor,
        Err(reason) => {
            drop(tx);
            return (Err(reason), None, false);
        }
    };
    let (mut tools, execute) = turn_tools(
        a,
        bot,
        id,
        prepared.traded.is_some(),
        prepared.access,
        prepared.connectors.clone(),
        prepared.computer_use,
        prepared.computer.is_none(),
    )
    .await;
    let team_workspace = prepared.team_author.is_some();
    if team_workspace
        && prepared.access != runner::Access::ReadOnly
        && !cat::is(&a.read_db(), bot).unwrap_or(false)
    {
        tools
            .as_array_mut()
            .unwrap()
            .extend(bot_tools::deployment::definition(a, bot));
    }
    // A run on another desktop (or a local warm Codex turn) needs the turn's tool schema list.
    let remote_tools = (prepared.computer.is_some()
        || (prepared.traded.is_none() && !a.hooks.policy().in_team(a)))
    .then(|| tools.clone());
    // In a team the turn runs in its own sandbox, its tools beside it.
    let node = node::Node::of(
        a,
        prepared.computer.as_deref(),
        prepared.desktop_owner.take(),
        prepared.team_author.take(),
    );
    let sandbox = node.sandbox();
    let slot_author = a
        .hooks
        .policy()
        .shared(a)
        .then(|| a.hooks.policy().author_of(&a.read_db(), id).ok().flatten())
        .flatten();
    // Waits its turn for a slot on that node, as long as it is not stopped meanwhile.
    let slot = node
        .slot_for(a, tx.clone(), stop_rx.clone(), slot_author.as_deref())
        .await;
    let live_cap = slot
        .as_ref()
        .and_then(|_| fleet::over_cap(&a.read_db(), bot, a.hooks.policy().shared(a)));
    if let Some(reason) = live_cap {
        drop(tx);
        return (Err(reason), slot, false);
    }
    let lease = match (sandbox, slot.is_some()) {
        (_, false) => Err(runner::STOPPED.to_owned()),
        // An individual's edited rule does not push a new ceiling to this workbench.
        (_, true) if !actor_file_access(a, bot, id).is_ok_and(|live| live >= prepared.access) => {
            Err("排队期间成员的文件权限已变化，请重新发送消息。".to_owned())
        }
        #[cfg(unix)]
        (Some(run), _) => sandbox_lease(a, Some(id), run, None, tools, execute.clone()).await,
        _ => tool_proxy::ToolLease::start(tools, execute.clone(), Some(lease_file(a))).await,
    };
    let lease = match lease {
        Ok(lease) => lease,
        Err(e) => {
            drop(tx);
            return (
                Err(format!("Could not create the bot's tool connection: {e}")),
                slot,
                false,
            );
        }
    };
    lease.revoke_on_stop(stop_rx.clone());
    let vault_keys = if prepared.in_room || prepared.traded.is_some() || prepared.compact_mode {
        Default::default()
    } else {
        let app_keys = a.clone();
        let bot_keys_id = bot.to_owned();
        let task_keys_id = id.to_owned();
        match tokio::task::spawn_blocking(move || {
            vault::bot_keys(&app_keys, &bot_keys_id, &task_keys_id)
        })
        .await
        .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "保险箱暂不可用".into()))
        {
            Ok(Ok(keys)) => keys,
            Ok(Err(error)) | Err(error) => {
                drop(tx);
                return (Err(error.1), slot, false);
            }
        }
    };
    let kept_project = meta.project.clone();
    let kept = tokio::task::spawn_blocking(move || upgrade::kept_values(&kept_project))
        .await
        .unwrap_or_default();
    let data = a.data_dir();
    let origins = a.origins();
    let launch = runner::Launch {
        app: a,
        bot_id: Some(bot),
        provider: &meta.provider,
        project: &meta.project,
        prompt: &prepared.prompt,
        connector_directory: (!prepared.compact_mode && team_workspace)
            .then_some(hooks::SERVER_WORKSPACE_REQUIRED),
        resume_id: prepared.plan.resume_id.as_deref(),
        access: if prepared.computer.is_none() {
            prepared.bot_access
        } else {
            prepared.access
        },
        choice: &prepared.choice,
        vendor: vendor.as_ref(),
        lease: lease.file(),
        permission_prompt: lease.has_permission_prompt(),
        redact: kept
            .into_iter()
            .chain(a.hooks.execution().vault_tokens(&vault_keys))
            .chain([lease.config().token.clone()])
            .collect(),
        vault_keys,
        managed_project: prepared.managed.as_deref(),
        review: false,
        plan_mode: prepared.plan_mode,
        compact_mode: prepared.compact_mode,
        traded: prepared.traded.map(|t| t.network),
        keep_awake: prepared.keep_awake,
        workspaces: &a.workspace_root,
        data: &data,
        origins: &origins,
        profile: &a.profile,
        run: sandbox,
        scoped_desktop_profile: None,
        team_desktop: false,
    };
    let again = launch.clone();
    let checkpoints =
        start_turn_checkpoints(a, id, bot, &data, meta, &prepared, team_workspace, sandbox).await;
    let _ = memory::capture_turn_baseline_async(a, bot, id).await;
    let backup = std::mem::take(&mut prepared.backup);
    let (result, took_provider, allow_compact_fallback) = run_turn_engine_loop(
        a,
        id,
        bot,
        &meta.provider,
        &meta.project,
        &prepared,
        vendor.as_ref(),
        &node,
        sandbox,
        team_workspace,
        remote_tools.as_ref(),
        &execute,
        launch,
        &again,
        backup,
        stop_rx,
        &tx,
    )
    .await;
    finish_turn_checkpoints(a, id, bot, &meta.project, sandbox, &again, checkpoints, &tx).await;
    drop(tx);
    if let Some(to) = took_provider {
        meta.provider = to;
    }
    drop(lease);
    #[cfg(unix)]
    if let Some(run) = sandbox {
        end_sandbox(a, Some(id), run).await;
    }
    (result, slot, allow_compact_fallback)
}

pub async fn worker(a: &App, id: &str, bot: &str, mut stop_rx: watch::Receiver<bool>) {
    tokio::select! {
        () = service::wait_terminal_path() => {},
        _ = stop_rx.changed() => return,
    }
    tokio::select! {
        () = a.hooks.execution().wait_for_move(a, bot) => {},
        _ = stop_rx.changed() => return,
    }
    let mut meta = load_worker_task_meta(a, id, bot);
    let Some(_project) = acquire_project_lock(a, &meta, &mut stop_rx).await else {
        return;
    };
    if *stop_rx.borrow() || !a.hooks.policy().ready(a) {
        return;
    }
    let Some(claimed) = claim_and_plan_turn(a, id, bot, &mut meta, &stop_rx) else {
        return;
    };
    let prepared = prepare_turn_launch(a, id, bot, &meta.provider, claimed).await;
    let (tx, writer) = spawn_writer(a, id);
    let (result, slot, allow_compact_fallback) =
        execute_prepared_turn(a, id, bot, &mut meta, prepared, &stop_rx, tx).await;
    // Release the slot only after the output writer has saved the final usage for the next turn.
    settle_turn(
        a,
        id,
        bot,
        &meta.provider,
        result,
        allow_compact_fallback,
        writer,
    )
    .await;
    drop(slot);
}
/// What a turn's end settles: its output saved, its memory, its status.
pub async fn settle_turn(
    a: &App,
    id: &str,
    bot: &str,
    provider: &str,
    mut result: Result<(), String>,
    mut allow_compact_fallback: bool,
    mut writer: tokio::task::JoinHandle<rusqlite::Result<()>>,
) {
    match tokio::time::timeout(std::time::Duration::from_secs(5), &mut writer).await {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(error))) => {
            eprintln!("Task output persistence failed: {error}");
            a.warm_pool.evict_bot(bot);
            result = Err("任务输出未能完整保存，本次任务失败。请检查磁盘空间和权限。".into());
            allow_compact_fallback = false;
        }
        _ => {
            writer.abort();
            a.warm_pool.evict_bot(bot);
            result = Err("Persisted output drain did not finish; inspect task events".into());
            allow_compact_fallback = false;
        }
    }
    let thread = bot_workbench::thread_of(&a.read_db(), id).unwrap_or_default();
    let _ = memory::record_turn_receipt_async(a, bot, &thread, id).await;
    let mut c = a.db.lock().unwrap();
    let _ = memory::settle(&c, bot, &thread);
    let status = match finish_task_with_fallback(a, &c, id, result, allow_compact_fallback) {
        Ok(status) => status,
        Err(error) => {
            drop(c);
            pause_for_storage_failure(a, &error);
            return;
        }
    };
    let mut reported = None;
    if let Some((_, recipient)) = status {
        reported = recipient;
        if !routines::settle(&c, id, provider) {
            rooms::react(&c, id, provider);
        }
        if let Err(e) = bot_workbench::drop_deltas(&c, Some(id)) {
            eprintln!("could not trim the finished run: {e}");
        }
    }
    let next = rooms::pass(a, &mut c, id);
    drop(c);
    if let Some(member) = next {
        bot_workbench::drain(a, &member);
    }
    if let Some(bot) = reported {
        bot_workbench::drain(a, &bot);
    }
}
/// A standing yes was given with one account signed in. A new key or a new sign-in may be another
/// account's, so each of them starts from asking again, as a disconnect does.
pub fn forget_grants(a: &App, connector: &str) -> rusqlite::Result<()> {
    // Replacing one shared login changes the identity behind all of its services.
    let services = json!(a.connectors.login_services(connector)).to_string();
    let c = a.db();
    let tx = c.unchecked_transaction()?;
    tx.execute(
        "DELETE FROM connector_grants WHERE connector IN (SELECT value FROM json_each(?1))",
        [&services],
    )?;
    let pending = {
        let mut q = tx.prepare(
            "SELECT id,task_id,bot_id FROM connector_actions
             WHERE status='pending' AND connector IN (SELECT value FROM json_each(?1))",
        )?;
        let rows = q.query_map([&services], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, task, _) in &pending {
        approvals::cancel_action(&tx, task, id)?;
    }
    tx.commit()?;
    drop(c);
    if !pending.is_empty() {
        a.sync.bump_waiting();
        a.sync.bump_bots();
        for bot in pending
            .into_iter()
            .map(|(_, _, bot)| bot)
            .collect::<std::collections::HashSet<_>>()
        {
            a.sync.bump_chat(&bot);
            bot_workbench::drain(a, &bot);
        }
    }
    Ok(())
}
/// Saving proves nothing, so anything complete enough to try is tried straight away.
async fn save_connector(
    State(a): State<App>,
    Path(id): Path<String>,
    Json(values): Json<Map<String, Value>>,
) -> ApiResult {
    a.connectors.save(&id, &values).map_err(bad)?;
    if id == "notion" {
        connector_widgets::clear_notion_cache(&a);
    }
    forget_grants(&a, &id)?;
    a.sync.bump_boot();
    if a.connectors.status(&a, &id).map_err(bad)?["status"] == "disconnected" {
        return a.connectors.status(&a, &id).map(Json).map_err(bad);
    }
    let result = a.connectors.verify(&a, &id).await.map(Json).map_err(bad);
    a.sync.bump_boot();
    result
}
async fn verify_connector(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    a.connectors.verify(&a, &id).await.map(Json).map_err(bad)
}
async fn install_connector_cli(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    a.connectors
        .install_cli(&a, &id)
        .await
        .map(Json)
        .map_err(bad)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddedConnector {
    name: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    transport: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Option<Vec<String>>,
    #[serde(default)]
    env: Option<BTreeMap<String, String>>,
}
fn shared_query_flag(query: &HashMap<String, String>) -> bool {
    query
        .get("shared")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}
/// An MCP server the owner names by its address or local stdio command.
async fn add_connector(
    State(a): State<App>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    Json(new): Json<AddedConnector>,
) -> ApiResult {
    let url = new.url.unwrap_or_default();
    let key = new.key.unwrap_or_default();
    let command = new.command.unwrap_or_default();
    let transport = new
        .transport
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let is_stdio = transport == Some("stdio")
        || (transport.is_none() && !command.trim().is_empty() && url.trim().is_empty());
    if is_stdio {
        if shared_query_flag(&query)
            || a.hooks.policy().shared(&a)
            || a.hooks.policy().member(&a).is_some()
        {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "团队里的连接器由管理员在权限页添加".into(),
            ));
        }
        let args = new.args.unwrap_or_default();
        let env = new.env.unwrap_or_default();
        let result = a
            .connectors
            .add_stdio(&a, &new.name, &command, &args, &env)
            .await
            .map(Json)
            .map_err(bad);
        if result.is_ok() {
            a.sync.bump_boot();
        }
        return result;
    }
    if a.hooks.policy().member(&a).is_some()
        && !(a.hooks.policy().shared(&a)
            && a.hooks.policy().admin(&headers)
            && a.hooks.policy().author(&a, &headers).is_some())
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "团队里的连接器由管理员在权限页添加".into(),
        ));
    }
    let result = a
        .connectors
        .add(&a, &new.name, &url, &key)
        .await
        .map(Json)
        .map_err(bad);
    if result.is_ok() {
        a.sync.bump_boot();
    }
    result
}
fn extract_import_config_raw(body: &str) -> Result<String, String> {
    if body.len() > 256 * 1024 + 1024 {
        return Err("Config JSON exceeds 256 KiB limit".into());
    }
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(body.trim()) {
        if map.len() == 1 {
            for key in ["raw", "json", "config", "content"] {
                if let Some(val) = map.get(key) {
                    if let Some(s) = val.as_str() {
                        return Ok(s.to_owned());
                    }
                    if val.is_object() && val.get("mcpServers").is_some() {
                        return serde_json::to_string(val)
                            .map_err(|_| "Invalid MCP JSON config".to_owned());
                    }
                }
            }
        }
    }
    Ok(body.to_owned())
}
/// Batch-imports MCP servers from a `claude_desktop_config.json`-style payload (personal mode only).
async fn import_connectors(
    State(a): State<App>,
    Query(query): Query<HashMap<String, String>>,
    body: String,
) -> ApiResult {
    if shared_query_flag(&query)
        || a.hooks.policy().shared(&a)
        || a.hooks.policy().member(&a).is_some()
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "团队里的连接器由管理员在权限页添加".into(),
        ));
    }
    let raw = extract_import_config_raw(&body).map_err(bad)?;
    let result = a.connectors.import_mcp_json(&a, &raw).await.map_err(bad)?;
    if result["added"].as_array().is_some_and(|a| !a.is_empty()) {
        a.sync.bump_boot();
    }
    Ok(Json(result))
}
async fn disconnect_connector(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    a.connectors.disconnect(&id).map_err(bad)?;
    if id == "notion" {
        connector_widgets::clear_notion_cache(&a);
    }
    forget_grants(&a, &id)?;
    a.sync.bump_boot();
    if let Ok(status) = a.connectors.status(&a, &id) {
        return Ok(Json(status));
    }
    unlist_connector(&a, &id)?;
    a.sync.bump_bots();
    Ok(Json(json!({"id":id,"removed":true})))
}
/// An added server is gone altogether, so nothing may keep pointing at it.
pub fn unlist_connector(a: &App, id: &str) -> rusqlite::Result<()> {
    a.db.lock().unwrap().execute(
        "UPDATE bot_metadata SET connectors=(SELECT json_group_array(value) FROM json_each(bot_metadata.connectors) WHERE value<>?1) WHERE connectors IS NOT NULL AND EXISTS(SELECT 1 FROM json_each(bot_metadata.connectors) WHERE value=?1)",
        [id],
    )?;
    Ok(())
}
/// Only a desktop session signs in: its own (`RemoteTarget`) or one the host forwards (`OAuthScope`).
async fn connect_connector(
    State(a): State<App>,
    Path(id): Path<String>,
    target: Option<axum::Extension<hooks::RemoteTarget>>,
    forwarded: Option<axum::Extension<hooks::OAuthScope>>,
    #[cfg(unix)] launch: Option<axum::Extension<hooks::GithubSession>>,
) -> ApiResult {
    if a.hooks.policy().shared(&a) && connectors::added(&id) {
        return Err(bad("团队自定义连接器请使用服务专用 API Key"));
    }
    let scope = match (forwarded, target) {
        (Some(scope), _) => scope.0,
        (_, Some(target)) => a.hooks.lifecycle().local_oauth_scope(&a, &target.0)?,
        (None, None) => a
            .hooks
            .lifecycle()
            .default_oauth_scope(&a)
            .ok_or_else(|| bad("请在 Genmubot 客户端里连接"))?,
    };
    #[cfg(unix)]
    if id == "github" && a.hooks.policy().shared(&a) {
        let axum::Extension(launch) =
            launch.ok_or_else(|| bad("请在团队连接器中启动 GitHub 授权"))?;
        return a
            .connectors
            .connect_team_github(&scope.origin, scope.parts(), launch.device(), |state| {
                launch.proof(state, &scope.origin)
            })
            .await
            .map(Json)
            .map_err(bad);
    }
    a.connectors
        .connect_desktop(&a, &id, &scope.origin, scope.parts(), scope.mcp_callback)
        .await
        .map(Json)
        .map_err(bad)
}
#[derive(Deserialize)]
struct OAuthReturn {
    code: Option<String>,
    state: Option<String>,
}
/// A hosted connector's sign-in comes back here; the real callback is under `/api`.
async fn mcp_callback(uri: axum::http::Uri) -> impl IntoResponse {
    (
        [
            (axum::http::header::CACHE_CONTROL, "no-store"),
            (axum::http::header::REFERRER_POLICY, "no-referrer"),
        ],
        Redirect::to(&match uri.query() {
            Some(query) => format!("/api/oauth/callback?{query}"),
            None => "/api/oauth/callback".to_owned(),
        }),
    )
}
async fn oauth_callback(
    State(a): State<App>,
    Query(back): Query<OAuthReturn>,
    headers: HeaderMap,
    target: Option<axum::Extension<hooks::RemoteTarget>>,
    forwarded: Option<axum::Extension<hooks::OAuthScope>>,
) -> Response {
    let language = settings::browser_language(&headers);
    let is_forwarded = forwarded.is_some();
    let scope = match (forwarded, target) {
        (Some(scope), _) => Ok(Some(scope.0)),
        (_, Some(target)) => a
            .hooks
            .lifecycle()
            .local_oauth_scope(&a, &target.0)
            .map(Some),
        (None, None) => Ok(a.hooks.lifecycle().default_oauth_scope(&a)),
    };
    // A mailbox's Microsoft sign-in comes back here too, under a state of its own.
    let code = back.code.as_deref().filter(|code| {
        !code.is_empty() && code.len() <= 8192 && !code.chars().any(char::is_control)
    });
    match scope {
        Err(_) => return oauth_html::oauth_receipt(language, false),
        Ok(Some(scope)) => {
            if let Some(state) = back.state.as_deref() {
                if let Some(done) = mail::microsoft::finish(&a, code, state, Some(&scope)).await {
                    return if is_forwarded {
                        Json(json!({"connected": done.then_some(mail::CONNECTOR)})).into_response()
                    } else {
                        oauth_html::oauth_receipt(language, done)
                    };
                }
            }
            let connected = match (back.code.as_deref(), back.state.as_deref()) {
                (Some(code), Some(state))
                    if !code.is_empty()
                        && code.len() <= 8192
                        && !code.chars().any(char::is_control) =>
                {
                    a.connectors
                        .finish_desktop(&a, code, state, &scope.origin, scope.parts(), || {
                            scope.current(&a)
                        })
                        .await
                        .ok()
                        .filter(|id| {
                            if *id == "notion" {
                                connector_widgets::clear_notion_cache(&a);
                            }
                            forget_grants(&a, id).is_ok()
                        })
                }
                (_, Some(state)) => {
                    a.connectors
                        .discard_desktop(state, &scope.origin, scope.parts());
                    None
                }
                _ => None,
            };
            // Desktop callbacks never send vendor errors, codes, state or tokens to a page/log.
            return if is_forwarded {
                Json(json!({"connected":connected})).into_response()
            } else {
                oauth_html::oauth_receipt(language, connected.is_some())
            };
        }
        Ok(None) => {}
    }
    // A mailbox's sign-in started without a desktop session; a connector's never is.
    if let Some(state) = back.state.as_deref() {
        if let Some(done) = mail::microsoft::finish(&a, code, state, None).await {
            return oauth_html::oauth_receipt(language, done);
        }
    }
    oauth_html::oauth_receipt(language, false)
}
async fn github_wait(
    State(a): State<App>,
    Path(state): Path<String>,
    #[cfg(unix)] forwarded: Option<axum::Extension<hooks::OAuthScope>>,
    #[cfg(unix)] session: Option<axum::Extension<hooks::GithubSession>>,
) -> ApiResult {
    #[cfg(unix)]
    let scope = forwarded
        .as_ref()
        .zip(session.as_ref())
        .map(|(scope, session)| (scope.origin.as_str(), scope.parts(), session.device()));
    #[cfg(not(unix))]
    let scope = None;
    let current = || {
        #[cfg(unix)]
        return session
            .as_ref()
            .is_some_and(|session| session.check().is_ok());
        #[cfg(not(unix))]
        false
    };
    a.connectors
        .github_wait(&a, &state, scope, current)
        .await
        .map(Json)
        .map_err(bad)
}
async fn github_installed(State(a): State<App>, headers: HeaderMap) -> Response {
    let language = settings::browser_language(&headers);
    // A desktop server has no browser workbench to land on.
    if a.desktop {
        oauth_html::oauth_receipt(language, true)
    } else {
        Redirect::to("/?connected=github").into_response()
    }
}
/// A vendor's sign-in coming back (a one-time state guards it), and anyone opening the app itself.
fn may_arrive_cross_site(req: &Request) -> bool {
    let path = req.uri().path();
    let dest = req
        .headers()
        .get("sec-fetch-dest")
        .and_then(|x| x.to_str().ok());
    path.starts_with("/api/oauth/")
        || (req.method() == Method::GET
            && match dest {
                Some("document") => !path.starts_with("/api/"),
                _ => false,
            })
}
/// Whether this request may reach this machine at all. Its reply if not.
fn reachable(a: &App, req: &Request) -> Option<Response> {
    if a.shutting_down.load(Ordering::SeqCst)
        && !a.storage_failed.load(Ordering::SeqCst)
        && req.uri().path() != RETIRE
    {
        return Some(
            ApiError(StatusCode::SERVICE_UNAVAILABLE, "服务器正在关闭".into()).into_response(),
        );
    }
    let host = req
        .headers()
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let origins = a.origins();
    // Microsoft matches a desktop app's redirect by the name `localhost`, so the browser comes
    // back from its sign-in page to the desktop listener under that name. Only that one request
    // may use it; from here on it counts as the listener's own address.
    let listener = a
        .desktop_origin
        .as_deref()
        .and_then(|origin| origin.strip_prefix("http://"))
        .filter(|listener| {
            oauth_html::oauth_callback(req)
                && listener
                    .strip_prefix("127.0.0.1:")
                    .is_some_and(|port| host == format!("localhost:{port}"))
        });
    let host = listener.unwrap_or(host);
    if !origins
        .iter()
        .any(|o| o.split_once("://").map(|(_, h)| h == host).unwrap_or(false))
    {
        return Some(
            ApiError(StatusCode::FORBIDDEN, "这个主机地址不在允许名单里".into()).into_response(),
        );
    }
    if !access::permits(host, req.headers(), a.desktop_origin.as_deref()) {
        return Some(
            ApiError(StatusCode::FORBIDDEN, "这个主机地址不在允许名单里".into()).into_response(),
        );
    }
    let path = req
        .extensions()
        .get::<axum::extract::OriginalUri>()
        .map_or(req.uri().path(), |uri| uri.0.path());
    if a.storage_failed.load(Ordering::SeqCst)
        && (path.starts_with("/api/")
            || path.starts_with("/market/v1/")
            || !matches!(*req.method(), Method::GET | Method::HEAD))
    {
        return Some(
            ApiError(StatusCode::SERVICE_UNAVAILABLE, STORAGE_FAILURE.into()).into_response(),
        );
    }
    None
}
pub fn supports_conditional_etag(method: &Method, path: &str) -> bool {
    if *method != Method::GET {
        return false;
    }
    matches!(path, "/api/bots" | "/api/islands" | "/api/bot-groups")
        || path
            .strip_prefix("/api/bots/")
            .and_then(|rest| rest.strip_suffix("/chat"))
            .is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

pub fn extract_if_none_match(headers: &axum::http::HeaderMap) -> Option<String> {
    let mut values = headers
        .get_all(axum::http::header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let first = values.next()?;
    let mut combined = first.to_owned();
    for next in values {
        combined.push_str(", ");
        combined.push_str(next);
    }
    Some(combined)
}

pub fn compute_weak_etag(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;

    let digest = Sha256::digest(bytes);
    let mut etag = String::with_capacity(3 + 32 + 1);
    etag.push_str("W/\"");
    for byte in &digest[..16] {
        let _ = write!(&mut etag, "{byte:02x}");
    }
    etag.push('"');
    etag
}

fn extract_opaque_etag(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let quoted = trimmed.strip_prefix("W/").unwrap_or(trimmed);
    if quoted.len() >= 2 && quoted.starts_with('"') && quoted.ends_with('"') {
        Some(quoted)
    } else {
        None
    }
}

/// RFC 9110 §13.1.2 weak `If-None-Match` comparison.
pub fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    let Some(target) = extract_opaque_etag(etag) else {
        return false;
    };
    let bytes = if_none_match.as_bytes();
    let mut in_quotes = false;
    let mut start = 0;
    for i in 0..=bytes.len() {
        if i < bytes.len() && bytes[i] == b'"' {
            in_quotes = !in_quotes;
            continue;
        }
        if i == bytes.len() || (!in_quotes && bytes[i] == b',') {
            let item = if_none_match[start..i].trim();
            if item == "*" || extract_opaque_etag(item) == Some(target) {
                return true;
            }
            start = i + 1;
        }
    }
    false
}

pub async fn apply_conditional_etag(res: Response, if_none_match: Option<&str>) -> Response {
    if res.status() != StatusCode::OK {
        return res;
    }
    let (mut parts, body) = res.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 32 << 20).await else {
        return ApiError(StatusCode::INTERNAL_SERVER_ERROR, "响应体过大".into()).into_response();
    };
    let etag = compute_weak_etag(&bytes);
    if let Ok(value) = axum::http::HeaderValue::from_str(&etag) {
        parts.headers.insert(axum::http::header::ETAG, value);
    }
    if if_none_match.is_some_and(|inm| etag_matches(inm, &etag)) {
        parts.status = StatusCode::NOT_MODIFIED;
        parts.headers.remove(axum::http::header::CONTENT_LENGTH);
        parts.headers.remove(axum::http::header::CONTENT_TYPE);
        return Response::from_parts(parts, axum::body::Body::empty());
    }
    Response::from_parts(parts, axum::body::Body::from(bytes))
}

fn etag_request_scope_hash(headers: &axum::http::HeaderMap) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut pairs: Vec<(&str, &[u8])> = headers
        .iter()
        .filter_map(|(name, value)| {
            let n = name.as_str();
            if n == "authorization" || n == "cookie" || n.starts_with("x-") {
                Some((n, value.as_bytes()))
            } else {
                None
            }
        })
        .collect();
    pairs.sort_unstable();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    pairs.len().hash(&mut hasher);
    for (name, value) in pairs {
        name.hash(&mut hasher);
        0xffu8.hash(&mut hasher);
        value.hash(&mut hasher);
        0xfeu8.hash(&mut hasher);
    }
    hasher.finish()
}

fn stops_fingerprint(stops: &Mutex<HashMap<String, watch::Sender<bool>>>) -> u64 {
    use std::hash::{Hash, Hasher};
    let map = stops.lock().unwrap_or_else(|e| e.into_inner());
    if map.is_empty() {
        return 0;
    }
    let mut acc = (map.len() as u64).rotate_left(32) | 1;
    for key in map.keys() {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut h);
        acc ^= h.finish();
    }
    acc
}

fn conditional_etag_stamp(
    a: &App,
    path: &str,
) -> Option<(sync_hub::EtagStamp, Option<std::time::Duration>)> {
    match path {
        "/api/bot-groups" => {
            let (db_gen, db_changes) = a.read_db.db_change_token(&a.db);
            Some((
                sync_hub::EtagStamp {
                    db_gen,
                    db_changes,
                    rev_a: a.sync.groups_revision(),
                    rev_b: 0,
                    rev_c: 0,
                    rev_d: 0,
                    rev_e: 0,
                },
                None,
            ))
        }
        "/api/islands" => {
            let (db_gen, db_changes) = a.read_db.db_change_token(&a.db);
            Some((
                sync_hub::EtagStamp {
                    db_gen,
                    db_changes,
                    rev_a: a.sync.islands_revision(),
                    rev_b: a.schedule_errors.revision(),
                    rev_c: a.connectors.store.revision(),
                    rev_d: 0,
                    rev_e: 0,
                },
                None,
            ))
        }
        "/api/bots" => {
            if a.hooks.policy().in_team(a) || a.hooks.policy().shared(a) || !a.reminders.is_empty()
            {
                return None;
            }
            let (db_gen, db_changes) = a.read_db.db_change_token(&a.db);
            Some((
                sync_hub::EtagStamp {
                    db_gen,
                    db_changes,
                    rev_a: a.sync.bots_revision(),
                    rev_b: a.sync.waiting_revision(),
                    rev_c: a.sync.boot_revision() ^ a.sync.groups_revision().rotate_left(32),
                    rev_d: a.live_previews.revision(),
                    rev_e: bot_config::soul_cache_revision()
                        ^ stops_fingerprint(&a.stops).rotate_left(17),
                },
                Some(std::time::Duration::from_secs(30)),
            ))
        }
        _ => {
            let bot_id = path
                .strip_prefix("/api/bots/")
                .and_then(|rest| rest.strip_suffix("/chat"))
                .filter(|id| !id.is_empty() && !id.contains('/'))?;
            if a.hooks.policy().in_team(a) || a.hooks.policy().shared(a) {
                return None;
            }
            if a.virtual_browser.status_for(bot_id).is_some() {
                return None;
            }
            let (db_gen, db_changes) = a.read_db.db_change_token(&a.db);
            Some((
                sync_hub::EtagStamp {
                    db_gen,
                    db_changes,
                    rev_a: a.sync.chat_revision(bot_id),
                    rev_b: a.sync.bots_revision(),
                    rev_c: a.sync.waiting_revision(),
                    rev_d: bot_config::soul_cache_revision(),
                    rev_e: stops_fingerprint(&a.stops),
                },
                Some(std::time::Duration::from_secs(30)),
            ))
        }
    }
}

async fn conditional_etag(State(a): State<App>, req: Request, next: Next) -> Response {
    if !supports_conditional_etag(req.method(), req.uri().path()) {
        return next.run(req).await;
    }
    let path = req.uri().path().to_owned();
    let query = req.uri().query().unwrap_or("").to_owned();
    let scope_hash = etag_request_scope_hash(req.headers());
    let if_none_match = extract_if_none_match(req.headers());
    let stamp_before = conditional_etag_stamp(&a, &path);

    if let (Some((ref stamp, max_age)), Some(inm)) = (&stamp_before, if_none_match.as_deref()) {
        let key = sync_hub::EtagRouteKey {
            path: path.clone(),
            query: query.clone(),
            scope_hash,
        };
        if let Some(cached_etag) = a.sync.lookup_etag(&key, stamp, *max_age) {
            if etag_matches(inm, &cached_etag) {
                let mut builder = Response::builder().status(StatusCode::NOT_MODIFIED);
                if let Ok(value) = axum::http::HeaderValue::from_str(&cached_etag) {
                    builder = builder.header(axum::http::header::ETAG, value);
                }
                if let Ok(res) = builder.body(axum::body::Body::empty()) {
                    return res;
                }
            }
        }
    }

    let res = next.run(req).await;
    let res = apply_conditional_etag(res, if_none_match.as_deref()).await;
    if matches!(res.status(), StatusCode::OK | StatusCode::NOT_MODIFIED) {
        if let (Some((stamp_before, _)), Some(etag)) = (
            stamp_before,
            res.headers()
                .get(axum::http::header::ETAG)
                .and_then(|v| v.to_str().ok()),
        ) {
            if let Some((stamp_after, _)) = conditional_etag_stamp(&a, &path) {
                if stamp_before == stamp_after {
                    a.sync.store_etag(
                        sync_hub::EtagRouteKey {
                            path,
                            query,
                            scope_hash,
                        },
                        stamp_before,
                        etag.to_owned(),
                    );
                }
            }
        }
    }
    res
}

async fn guard(State(a): State<App>, req: Request, next: Next) -> Response {
    if let Some(refused) = reachable(&a, &req) {
        return refused;
    }
    let origins = a.origins();
    if let Some(origin) = req.headers().get("origin") {
        if !origin
            .to_str()
            .map(|o| origins.iter().any(|x| x == o))
            .unwrap_or(false)
        {
            return ApiError(StatusCode::FORBIDDEN, "这个来源不在允许名单里".into())
                .into_response();
        }
    }
    if !may_arrive_cross_site(&req)
        && req
            .headers()
            .get("sec-fetch-site")
            .and_then(|x| x.to_str().ok())
            == Some("cross-site")
    {
        return ApiError(StatusCode::FORBIDDEN, "已拦下跨站请求".into()).into_response();
    }
    let remote = req.extensions().get::<hooks::RemoteTarget>().cloned();
    let csrf = remote.as_ref().map_or(&a.csrf, |target| &target.csrf);
    if (remote.is_some()
        || vault::path_is_personal(req.uri().path())
        || (req.method() != Method::GET && req.method() != Method::HEAD))
        && !(a.desktop && oauth_html::oauth_callback(&req))
        && req
            .headers()
            .get("x-csrf-token")
            .and_then(|x| x.to_str().ok())
            != Some(csrf)
    {
        return ApiError(StatusCode::FORBIDDEN, "CSRF 令牌缺失或无效".into()).into_response();
    }
    // SQLite rolled back whatever a panic was doing, so one bad request must not end every other.
    a.db.clear_poison();
    // The app says which language it shows; bots write to the owner in it, routines included.
    // Reads count too: after a switch the client may only poll bootstrap. A web page on another
    // site cannot send this header without passing CORS.
    if let Some((code, _)) = req
        .headers()
        .get("x-genmubot-language")
        .and_then(|x| x.to_str().ok())
        .and_then(|code| {
            settings::LANGUAGES
                .iter()
                .find(|(c, _)| *c == code)
                .copied()
        })
        .filter(|_| {
            a.hooks
                .lifecycle()
                .should_persist_language(&a, remote.is_some())
        })
    {
        let epoch = settings::language_epoch();
        let cached_matches = matches!(
            *a.cached_language.read().unwrap_or_else(|e| e.into_inner()),
            Some((seen_epoch, Some(lang))) if seen_epoch == epoch && lang == code
        );
        if !cached_matches {
            let mut bumped = false;
            {
                let c = a.db();
                let before_epoch = settings::language_epoch();
                let current = settings::language(&c).map(|(c, _)| c);
                if current != Some(code) {
                    if settings::set_language(&c, code).is_ok() {
                        let after_epoch = settings::language_epoch();
                        *a.cached_language.write().unwrap_or_else(|e| e.into_inner()) =
                            Some((after_epoch, Some(code)));
                        bumped = true;
                    }
                } else if settings::language_epoch() == before_epoch {
                    *a.cached_language.write().unwrap_or_else(|e| e.into_inner()) =
                        Some((before_epoch, current));
                }
            }
            if bumped {
                a.sync.bump_prefs();
            }
        }
    }
    let selected = remote.clone();
    let github_launch = a.desktop && a.hooks.lifecycle().is_team_github_browser(&req);
    let mut res = if let Some(target) = remote.filter(|target| !target.local) {
        a.hooks.lifecycle().forward_remote(&a, target, req).await
    } else {
        next.run(req).await
    };
    if let Some(target) = selected {
        if !a.hooks.lifecycle().is_remote_target_current(&a, &target)
            || a.hooks.policy().account(&a).as_deref() != Some(&target.owner)
        {
            return ApiError(StatusCode::UNAUTHORIZED, "主服务器会话已结束".into()).into_response();
        }
    }
    let page = res
        .headers()
        .get("content-type")
        .is_some_and(|x| x.as_bytes().starts_with(b"text/html"));
    // Only the app's own page runs as the app: a reply opened in a browser gets no origin of its own.
    if !page {
        res.headers_mut()
            .insert("content-security-policy", "sandbox".parse().unwrap());
    }
    res.headers_mut()
        .entry("cache-control")
        .or_insert("no-store".parse().unwrap());
    res.headers_mut()
        .insert("x-content-type-options", "nosniff".parse().unwrap());
    // The local GitHub launcher sends its origin with its form POST. Other routes keep
    // suppressing referrers, including every response forwarded from a workbench.
    let policy = if github_launch {
        "origin"
    } else {
        "no-referrer"
    };
    res.headers_mut()
        .insert("referrer-policy", policy.parse().unwrap());
    res
}
pub fn router(a: App) -> Router {
    workbench_router(a, Router::new())
}
pub fn workbench_router(a: App, extra: Router<App>) -> Router {
    business_router(
        &a,
        extra.merge(a.hooks.lifecycle().extra_workbench_routes()),
    )
    .route("/api/bootstrap", get(bootstrap))
    .layer(middleware::from_fn_with_state(a.clone(), guard))
    .with_state(a)
}
pub fn business_router(a: &App, extra: Router<App>) -> Router<App> {
    extra
        .merge(fleet::routes())
        .merge(channels::routes(&a.channels))
        .merge(space::routes())
        .merge(skills::routes())
        .merge(desktop_preferences::routes())
        .merge(quota::routes())
        .merge(mail::routes())
        .merge(a.hooks.lifecycle().extra_business_routes())
        .merge(vault::routes())
        .route("/api/sync/wait", get(sync_hub::wait_route))
        .route(
            "/api/readiness",
            get(|State(a): State<App>| async move { Json(readiness::inspect(&a)) }),
        )
        .route(
            "/api/{*rest}",
            axum::routing::any(|| async {
                ApiError(StatusCode::NOT_FOUND, "未知的 API 地址".into())
            }),
        )
        .route("/api/bots", get(bot_workbench::listed).post(new_bot))
        .route("/api/cat", post(cat::claim))
        .route(
            "/api/bots/{id}",
            get(bot_workbench::detail)
                .patch(bot_config::patch)
                .delete(bot_config::delete),
        )
        .route(
            "/api/bots/{id}/with-files",
            axum::routing::delete(bot_config::delete_with_files),
        )
        .route(
            "/api/bot-groups",
            get(bot_config::groups).post(bot_config::create_group),
        )
        .route(
            "/api/bot-groups/{id}",
            axum::routing::delete(bot_config::delete_group),
        )
        .route("/api/bots/{id}/chat", get(bot_workbench::chat_route))
        .route(
            "/api/bots/{id}/development-readiness",
            get(readiness::development),
        )
        .route("/api/bots/{id}/read", post(bot_workbench::receipts::read))
        .route("/api/bots/{id}/processes", get(processes::list))
        .route("/api/bots/{id}/pulls", get(bot_pulls::list))
        .route(
            "/api/bots/{id}/turns/{task}/github-ci",
            get(bot_pulls::ci::route),
        )
        .route("/api/bots/{id}/processes/{pid}/stop", post(processes::stop))
        .route(
            "/api/bots/{id}/turns/{task}",
            axum::routing::delete(bot_workbench::forget),
        )
        .route(
            "/api/bots/{id}/turns/{task}/revert",
            post(checkpoints::revert_route),
        )
        .route(
            "/api/bots/{id}/turns/{task}/reapply",
            post(checkpoints::reapply_route),
        )
        .route("/api/bots/{id}/turns/{task}/retry", post(rooms::retry))
        .route(
            "/api/bots/{id}/messages",
            post(bot_workbench::send_route).get(bot_workbench::receipt),
        )
        .route(
            "/api/bots/{id}/queued/{task}",
            axum::routing::patch(bot_workbench::edit_queued).delete(bot_workbench::cancel_queued),
        )
        .route(
            "/api/bots/{id}/threads",
            get(bot_workbench::threads::list_route),
        )
        .route(
            "/api/bots/{id}/threads/handoff",
            post(bot_workbench::handoff_thread),
        )
        .route(
            "/api/bots/{id}/threads/compact",
            post(bot_workbench::compact_thread),
        )
        .route(
            "/api/bots/{id}/threads/fork",
            post(bot_workbench::fork_thread),
        )
        .route(
            "/api/bots/{id}/threads/{thread}",
            axum::routing::delete(bot_workbench::close_thread)
                .patch(bot_workbench::pick_thread_model),
        )
        .route(
            "/api/bots/{id}/threads/{thread}/meta",
            axum::routing::patch(bot_workbench::threads::set_meta),
        )
        .route(
            "/api/bots/{id}/bookmarks",
            get(bot_workbench::bookmarks::list).post(bot_workbench::bookmarks::add),
        )
        .route(
            "/api/bots/{id}/bookmarks/{entry_id}",
            axum::routing::delete(bot_workbench::bookmarks::remove),
        )
        .route(
            "/api/bots/{id}/export",
            get(bot_workbench::export::get_export),
        )
        .route(
            "/api/bots/{id}/export-space",
            post(bot_workbench::export::export_to_space),
        )
        .route("/api/bots/{id}/reactions", post(reactions::set))
        .route("/api/rooms", post(rooms::create))
        .route("/api/rooms/{id}/members", post(rooms::set_members))
        .route(
            "/api/rooms/{id}/mode",
            axum::routing::patch(rooms::set_mode),
        )
        .route("/api/rooms/{id}/summarize", post(rooms::summarize))
        .route(
            "/api/bots/{id}/attachments",
            get(attachments::list_route)
                .post(attachments::upload_route)
                .layer(DefaultBodyLimit::max(attachments::FILE_LIMIT)),
        )
        .route(
            "/api/bots/{id}/attachments/{attachment_id}",
            axum::routing::delete(attachments::delete),
        )
        .route(
            "/api/bots/{id}/attachments/{attachment_id}/download",
            get(attachments::download),
        )
        .route(
            "/api/bots/{id}/background",
            get(backgrounds::get)
                .post(backgrounds::set)
                .delete(backgrounds::clear)
                .layer(DefaultBodyLimit::max(backgrounds::SIZE_LIMIT)),
        )
        .route("/api/bots/{id}/files", get(attachments::files))
        .route(
            "/api/bots/{id}/files/search",
            get(attachments::workspace_files::search),
        )
        .route("/api/bots/{id}/skills", get(dev_context::skills))
        .route("/api/bots/{id}/dev-context", get(dev_context::dev_context))
        .route("/api/dev-overview", get(dev_context::dev_overview))
        .route("/api/team/dev-overview", get(dev_context::dev_overview))
        .route(
            "/api/bots/{id}/turns/{task}/steps",
            get(dev_context::turn_steps),
        )
        .route(
            "/api/bots/{id}/files/download",
            get(attachments::file_download),
        )
        .route(
            "/api/bots/{id}/files/attach",
            post(attachments::draft_from_workspace),
        )
        .route(
            "/api/bots/{id}/routines",
            get(routines::list_route).post(routines::watch_route),
        )
        .route(
            "/api/routines",
            get(routines::all_route).post(routines::create_route),
        )
        .route(
            "/api/routines/{id}",
            axum::routing::patch(routines::set_enabled).delete(routines::delete_route),
        )
        .route("/api/routines/{id}/run", post(routines::run_now))
        .route("/api/routines/{id}/retry", post(routines::retry_now))
        .route("/api/routines/{id}/runs", get(routines::runs))
        .route("/api/search", get(search::search))
        .route("/api/bots/{id}/memory", get(memory::get_bot))
        .route("/api/bots/{id}/memory/compact", post(memory::compact))
        .route(
            "/api/bots/{id}/soul",
            get(memory::get_soul).post(memory::set_soul_route),
        )
        .route("/api/bots/{id}/personality", post(personality::set))
        .route("/api/memory", get(memory::get_shared))
        .route("/api/memory/history", get(memory::history))
        .route("/api/memory/restore", post(memory::restore))
        .route("/api/islands", get(islands::list_route))
        .route(
            "/api/islands/{id}",
            axum::routing::delete(islands::delete_route).patch(islands::change),
        )
        .route("/api/islands/mail", post(mail::create_route))
        .route("/api/islands/connector", post(connector_widgets::create))
        .route(
            "/api/connector-widgets/calendar",
            get(connector_widgets::calendar),
        )
        .route(
            "/api/connector-widgets/calendar/events",
            post(connector_widgets::calendar_create),
        )
        .route(
            "/api/connector-widgets/calendar/rsvp",
            post(connector_widgets::calendar_rsvp),
        )
        .route(
            "/api/connector-widgets/notion",
            get(connector_widgets::notion),
        )
        .route(
            "/api/connector-widgets/notion/page",
            get(connector_widgets::notion_page).post(connector_widgets::notion_save),
        )
        .route(
            "/api/connector-widgets/notion/page/delete",
            post(connector_widgets::notion_delete),
        )
        .route("/api/mail/{island}/login", post(mail::login_route))
        .route("/api/mail/{island}/logout", post(mail::logout_route))
        .route(
            "/api/mail/{island}/settings",
            axum::routing::patch(mail::settings_route),
        )
        .route("/api/mail/{island}/bot", post(mail::bot_route))
        .route(
            "/api/mail/{island}/raw/{id}/{n}",
            get(mail::attachment_route),
        )
        .route(
            "/api/mail/{island}/{*rest}",
            get(mail::owner_route)
                .post(mail::owner_route)
                .patch(mail::owner_route)
                .delete(mail::owner_route)
                // The attachments in base64, with room for the words.
                .layer(DefaultBodyLimit::max(
                    mail::FILES_LIMIT / 3 * 4 + 8 * 1024 * 1024,
                )),
        )
        .route("/api/islands/{id}/code", get(islands::code))
        .route(
            "/api/islands/{id}/data",
            get(islands::data_route)
                .post(islands::keep)
                .layer(DefaultBodyLimit::max(islands::DATA_LIMIT)),
        )
        .route(
            "/api/islands/{id}/sources/{name}",
            post(islands::source_route),
        )
        .route("/api/islands/{id}/image", post(islands::image))
        .route("/api/islands/{id}/approve", post(islands::approve))
        .route(
            "/api/islands/{id}/secrets/{name}",
            axum::routing::put(islands::put_secret).delete(islands::delete_secret),
        )
        .route("/api/islands/{id}/request", post(islands::request))
        .route("/api/tasks/{id}/events", get(events))
        .route("/api/tasks/{id}/stop", post(stop))
        .route("/api/actions/waiting", get(approvals::waiting))
        .route("/api/actions/batch", post(approvals::batch_route))
        .route("/api/actions/{id}/approve", post(approvals::approve_route))
        .route("/api/actions/{id}/edit", post(approvals::edit_route))
        .route("/api/actions/{id}/reject", post(approvals::reject_route))
        .route("/api/actions/{id}/answer", post(approvals::answer_route))
        .route(
            "/api/connectors/{id}/credentials",
            post(save_connector).delete(disconnect_connector),
        )
        .route(
            "/api/connectors",
            get(|State(a): State<App>| async move {
                Json(json!({"connectors": a.connectors.catalog(&a)}))
            })
            .post(add_connector),
        )
        .route("/api/connectors/import", post(import_connectors))
        .route("/api/connectors/{id}/verify", post(verify_connector))
        .route("/api/connectors/{id}/install", post(install_connector_cli))
        .route("/api/connectors/{id}/connect", post(connect_connector))
        .route("/api/oauth/callback", get(oauth_callback))
        .route("/api/connectors/github/wait/{state}", post(github_wait))
        // The same verified list as the project-updates picker; the client reads only `name`.
        .route(
            "/api/connectors/github/repositories",
            get(project_updates::repositories),
        )
        .route("/api/project-updates", get(project_updates::get))
        .route("/api/project-updates/pull", get(project_updates::pull))
        .route(
            "/api/project-updates/pull/preview",
            get(project_updates::pull_preview),
        )
        .route(
            "/api/project-updates/pull/files",
            get(project_updates::pull_files),
        )
        .route(
            "/api/project-updates/pull/review",
            post(project_updates::pull_review),
        )
        .route(
            "/api/project-updates/pull/comment",
            post(project_updates::pull_comment),
        )
        .route(
            "/api/project-updates/pull/merge",
            post(project_updates::pull_merge),
        )
        .route(
            "/api/project-updates/repositories",
            get(project_updates::repositories),
        )
        .route(
            "/api/developer/preview-provider",
            get(bot_pulls::preview::personal_read)
                .put(bot_pulls::preview::personal_save)
                .delete(bot_pulls::preview::personal_remove),
        )
        .route("/api/oauth/github/installed", get(github_installed))
        .route("/api/local-chats", get(local_chats::list))
        .route(
            "/api/local-chats/upgrade/preview",
            post(upgrade::preview).layer(DefaultBodyLimit::max(upgrade::REQUEST_LIMIT)),
        )
        .route(
            "/api/local-chats/upgrade",
            post(upgrade::upgrade).layer(DefaultBodyLimit::max(upgrade::REQUEST_LIMIT)),
        )
        .route("/api/usage", get(usage::route))
        .route("/api/usage/export", get(usage::export_csv))
        .route(
            "/api/usage/budget",
            get(usage::get_budget).put(usage::put_budget),
        )
        .route("/api/usage/limits", get(limits::route))
        .route(storage::ROUTE, get(storage::route))
        .route(
            "/api/backups",
            get(backup::list_route).post(backup::create_route),
        )
        .route(
            "/api/backups/{id}",
            axum::routing::delete(backup::delete_route),
        )
        .route("/api/settings", get(settings::get).patch(settings::patch))
        .route("/api/providers", get(providers::list))
        .merge(providers::management(a))
        .route("/api/computers", get(computer::list))
        .route(
            "/api/computers/{id}/control",
            get(computer::control_status).post(computer::control),
        )
        .route("/api/computers/{id}/screen", post(computer::screen))
        .route("/api/computers/{id}/input", post(computer::input))
        .route("/api/computers/{id}/terminal", post(computer::terminal))
        .route("/api/computers/{id}/stream", post(computer::stream))
        .route("/api/computers/{id}/direct", post(computer::direct))
        .route("/api/computers/{id}/displays", post(computer::displays))
        .route(
            "/api/computers/{id}/clipboard",
            post(computer::clipboard).layer(DefaultBodyLimit::max(4 << 20)),
        )
        .route("/api/computers/{id}/power", post(computer::power))
        .route(
            "/api/computers/{id}/files",
            post(computer::files_route).layer(DefaultBodyLimit::max(2 << 20)),
        )
        .route("/api/computers/{id}/ping", post(computer::ping))
        .route("/api/computers/{id}/browser", post(computer::browser))
        .route(
            "/api/computers/relay-stream/{token}",
            post(computer::relay_stream).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/computers/poll", post(computer::poll))
        .route(
            "/api/computers/result",
            post(computer::finish).layer(DefaultBodyLimit::max(computer::RESULT_LIMIT)),
        )
        .route(
            "/api/computers/{id}/permissions",
            post(computer::permissions),
        )
        .route(
            "/api/bots/{id}/computer-grants",
            axum::routing::delete(computer::revoke),
        )
        .route(
            "/api/bots/{id}/tool-grants",
            axum::routing::delete(approvals::revoke),
        )
        .route("/api/market/status", get(market::status))
        .route("/api/market/signin", post(market::sign_in))
        .route("/api/market/do/{*path}", post(market::act))
        .route("/api/market/listings", get(market::listings))
        .route("/api/market/listings/{id}", get(market::listing))
        .route("/api/market/me", get(market::me))
        .route(
            "/api/market/licenses/{id}/install",
            post(market::install_license),
        )
        .route(
            "/api/market/bots/{id}/update",
            get(market::update_preview).post(market::update),
        )
        .route(
            "/api/market/bots/{id}",
            axum::routing::patch(market::set_network),
        )
        .route("/api/market/bots/{id}/resume", post(market::resume))
        .route("/api/market/package/preview", post(market::preview))
        .route("/api/market/package/publish", post(market::publish))
        .route("/api/market/package/export", post(market::export))
        .route(
            "/api/market/package/import",
            post(market::import).layer(DefaultBodyLimit::max(bot_package::PACKAGE_LIMIT + 4096)),
        )
        .layer(middleware::from_fn_with_state(a.clone(), conditional_etag))
        .layer(middleware::from_fn(gzip_response))
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
}

const GZIP_MIN_BYTES: usize = 1024;

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get_all(axum::http::header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|part| {
            let mut pieces = part.trim().split(';');
            let Some(encoding) = pieces.next().map(str::trim) else {
                return false;
            };
            if !encoding.eq_ignore_ascii_case("gzip") {
                return false;
            }
            for param in pieces {
                if let Some((k, v)) = param.trim().split_once('=') {
                    if k.trim().eq_ignore_ascii_case("q")
                        && v.trim().parse::<f32>().ok().is_some_and(|q| q <= 0.0)
                    {
                        return false;
                    }
                }
            }
            true
        })
}

/// Compresses buffered `application/json` responses >= 1 KiB with gzip when the client
/// advertises `Accept-Encoding: gzip`. Uses `Body::size_hint().exact()` so streaming/SSE
/// responses and tiny payloads bypass with zero buffering or allocation overhead.
pub async fn gzip_response(req: Request<axum::body::Body>, next: Next) -> Response {
    use axum::body::Body;
    use axum::http::{header, HeaderValue};

    let want_gzip = accepts_gzip(req.headers());
    let response = next.run(req).await;
    if !want_gzip || !response.status().is_success() {
        return response;
    }
    if response.headers().contains_key(header::CONTENT_ENCODING)
        || response.headers().contains_key(header::CONTENT_RANGE)
    {
        return response;
    }
    let is_json = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            ct.split(';')
                .next()
                .map(str::trim)
                .is_some_and(|mime| mime.eq_ignore_ascii_case("application/json"))
        });
    if !is_json {
        return response;
    }
    let Some(exact_len) = axum::body::HttpBody::size_hint(response.body()).exact() else {
        return response;
    };
    let Ok(exact_len) = usize::try_from(exact_len) else {
        return response;
    };
    if exact_len < GZIP_MIN_BYTES {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(raw) = axum::body::to_bytes(body, exact_len.saturating_add(1)).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut encoder = flate2::write::GzEncoder::new(
        Vec::with_capacity(raw.len() / 4),
        flate2::Compression::fast(),
    );
    let compressed = if std::io::Write::write_all(&mut encoder, &raw).is_ok() {
        encoder.finish().ok()
    } else {
        None
    };
    if let Some(gz) = compressed {
        if gz.len() < raw.len() {
            parts
                .headers
                .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            if let Ok(len) = HeaderValue::from_str(&gz.len().to_string()) {
                parts.headers.insert(header::CONTENT_LENGTH, len);
            } else {
                parts.headers.remove(header::CONTENT_LENGTH);
            }
            let has_vary_ae = parts
                .headers
                .get_all(header::VARY)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .flat_map(|v| v.split(','))
                .any(|tok| tok.trim().eq_ignore_ascii_case("accept-encoding"));
            if !has_vary_ae {
                parts
                    .headers
                    .append(header::VARY, HeaderValue::from_static("accept-encoding"));
            }
            return Response::from_parts(parts, Body::from(gz));
        }
    }
    Response::from_parts(parts, Body::from(raw))
}

/// Loopback only. Lets a test instance run beside the one in use.
pub fn port() -> u16 {
    std::env::var("GENMUBOT_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(4317)
}
pub fn desktop_runtime_db() -> rusqlite::Result<Connection> {
    let db = Connection::open_in_memory()?;
    providers::init(&db)?;
    Ok(db)
}

pub fn start_desktop_execution(a: &App) {
    // A local primary can also take work for the team selected in the desktop app.
    if cfg!(any(target_os = "macos", windows, target_os = "linux")) && a.desktop {
        a.hooks.execution().spawn_desktop(a.clone());
    }
}

/// Tests: a desktop workbench on an empty in-memory database.
pub fn solo_app() -> App {
    app(Connection::open_in_memory().unwrap())
}
pub fn app(c: Connection) -> App {
    app_with_bundle(c, active_bundle().fresh())
}
pub fn app_with_bundle(c: Connection, bundle: ServerBundle) -> App {
    let origins = vec![
        format!("http://localhost:{}", port()),
        format!("http://127.0.0.1:{}", port()),
    ];
    let read_db = db_pool::ReadDbPool::from_connection(&c);
    let ServerBundle {
        hooks,
        market_hooks: _,
        channels,
        tool_provider,
        space_ext,
    } = bundle;
    let hook_test_connectors = hooks
        .test()
        .is_some_and(|t| t.allow_connector_test_overrides());
    let primary_replacement = hooks.lifecycle().primary_replacement_default();
    App {
        db: Arc::new(Mutex::new(c)),
        read_db,
        sync: Arc::new(sync_hub::SyncHub::new()),
        warm_pool: Arc::new(runner::warm_pool::WarmPool::new()),
        currency_placed: Default::default(),
        #[cfg(test)]
        currency_trace_url: None,
        #[cfg(test)]
        catalog_override: None,
        shutting_down: Default::default(),
        storage_failed: Default::default(),
        workers_done: Default::default(),
        worker_handles: Default::default(),
        workspace_root: Arc::new(std::path::PathBuf::from("data/bot-workspaces")),
        data: Default::default(),
        space: Arc::new(space::Hub::new(
            std::path::PathBuf::from("data/Genmubot"),
            std::path::PathBuf::from(hooks::TEAM_FILES),
        )),
        primary_replacement,
        bot_creation: Default::default(),
        plan_reads: Default::default(),
        csrf: Uuid::new_v4().to_string(),
        // Bots' CLIs don't inherit it: runner strips every GENMUBOT_ variable.
        launch: std::env::var("GENMUBOT_DESKTOP_TOKEN")
            .ok()
            .filter(|t| !t.is_empty()),
        local_origins: Arc::new(origins),
        stops: Default::default(),
        live_previews: Default::default(),
        projects: Default::default(),
        drain_lock: Default::default(),
        connectors: Arc::new(connectors::Hub::new_for_app(
            credentials::Store::memory(),
            hook_test_connectors,
        )),
        channels,
        tool_provider,
        space_ext,
        node_providers: Arc::new(credentials::Store::memory()),
        limits: Default::default(),
        usage: Arc::new(usage::Usage::new(
            ":memory:".into(),
            Vec::new(),
            Default::default(),
        )),
        storage_scans: Default::default(),
        computers: Arc::new(computer::Hub::new(std::path::PathBuf::new())),
        virtual_browser: Arc::new(virtual_browser::VirtualSurfaceManager::with_data_dir(
            std::path::PathBuf::new(),
        )),
        reminders: Default::default(),
        notion_cache: Default::default(),
        schedule_errors: Default::default(),
        cli: Default::default(),
        probes: Default::default(),
        profile: Arc::new(service::Profile::from_env()),
        mail_attempts: Default::default(),
        hooks,
        cat_claim: Default::default(),
        rates_refreshing: Default::default(),
        desktop: false,
        desktop_origin: None,
        desktop_primary: None,
        cached_language: Default::default(),
    }
}
/// Assemble the listening service so the embedded market keeps its own reachability/auth guard.
pub fn service_router(
    a: App,
    data: &std::path::Path,
) -> Result<Router, Box<dyn std::error::Error>> {
    let extra = if a.desktop {
        desktop_setup::routes()
    } else {
        Router::new()
    };
    let workbench = workbench_router(a.clone(), extra);
    let workbench = a.hooks.lifecycle().apply_desktop_gate(&a, workbench);
    // Outside the guards: it only turns the browser around to the guarded callback.
    let workbench = workbench.route(connectors::MCP_CALLBACK, get(mcp_callback));
    // Market API calls loop back from the primary, outside the native workbench selection gate.
    // Viewers have no business database and must never open an embedded market.
    // Skip opening the unused local `market.sqlite3` when a remote market URL is configured.
    let open_market = a.hooks.lifecycle().should_open_embedded_market(&a);
    Ok(if open_market && market::remote().is_none() {
        workbench.nest("/market", market::embedded(&a, &data.join("market"))?)
    } else {
        workbench
    })
}

async fn bind_listener(_desktop: bool, port: u16) -> std::io::Result<tokio::net::TcpListener> {
    #[cfg(windows)]
    if _desktop {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{
            setsockopt, WSAGetLastError, SOCKET_ERROR, SOL_SOCKET, SO_EXCLUSIVEADDRUSE,
        };
        let socket = tokio::net::TcpSocket::new_v4()?;
        // WinSock's default bind can be overridden by another socket using SO_REUSEADDR.
        // The desktop can trust the ready signal only for an exclusive listener.
        let enabled = 1_i32;
        // SAFETY: the raw socket belongs to `socket`, which is alive for the call; the option
        // value points at `enabled`, a live i32 whose size is passed alongside it.
        let result = unsafe {
            setsockopt(
                socket.as_raw_socket() as _,
                SOL_SOCKET,
                SO_EXCLUSIVEADDRUSE,
                (&raw const enabled).cast(),
                size_of_val(&enabled) as i32,
            )
        };
        if result == SOCKET_ERROR {
            // SAFETY: WSAGetLastError only reads this thread's last WinSock error.
            return Err(std::io::Error::from_raw_os_error(unsafe {
                WSAGetLastError()
            }));
        }
        socket.bind(([127, 0, 0, 1], port).into())?;
        return socket.listen(128);
    }
    tokio::net::TcpListener::bind(("127.0.0.1", port)).await
}

pub fn block_on_current_thread<F: std::future::Future>(future: F) -> std::io::Result<F::Output> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(future))
}

pub fn block_on_multi_thread<F: std::future::Future>(
    desktop: bool,
    future: F,
) -> std::io::Result<F::Output> {
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    if desktop {
        let desktop_workers =
            std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 4));
        builder
            .worker_threads(desktop_workers)
            .max_blocking_threads(16);
    }
    Ok(builder.enable_all().build()?.block_on(future))
}

pub fn run_cli(bundle: ServerBundle) -> Result<(), Box<dyn std::error::Error>> {
    install_bundle(bundle);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let desktop = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--version"] => {
            println!("{}", release::version());
            return Ok(());
        }
        ["--build-info"] => {
            println!("{}", release::info());
            return Ok(());
        }
        [] => false,
        ["--desktop"] => true,
        ["check"] => match setup::check_command() {
            Ok(said) => {
                println!("{said}");
                return Ok(());
            }
            Err(problem) => {
                eprintln!("{problem}");
                std::process::exit(1);
            }
        },
        ["api-bridge", ..] => return block_on_current_thread(api_bridge::run(&args[1..]))?,
        ["codex-bridge", ..] => return block_on_current_thread(codex_bridge::run(&args[1..]))?,
        ["gemini-bridge", ..] => return block_on_current_thread(gemini_bridge::run(&args[1..]))?,
        [cli_setup::OPENCODE_KEY] => {
            return block_on_current_thread(cli_setup::opencode_key_command())?;
        }
        [cli_setup::OPENCODE_LOGOUT] => {
            return block_on_current_thread(cli_setup::opencode_logout_command())?;
        }
        #[cfg(target_os = "linux")]
        ["team-usage-opencode", since] => return usage::emit_worker_opencode(since),
        #[cfg(windows)]
        ["opencode-bridge", ..] => {
            return block_on_current_thread(runner::windows::native_bridge(
                "opencode",
                &args[1..],
            ))?;
        }
        #[cfg(windows)]
        ["claude-bridge", ..] => {
            return block_on_current_thread(runner::windows::native_bridge("claude", &args[1..]))?;
        }
        #[cfg(windows)]
        ["cursor-bridge", ..] => {
            return block_on_current_thread(runner::windows::native_bridge("cursor", &args[1..]))?;
        }
        #[cfg(windows)]
        ["antigravity-bridge", ..] => {
            return block_on_current_thread(runner::windows::native_bridge(
                "antigravity",
                &args[1..],
            ))?;
        }
        #[cfg(windows)]
        ["--internal-windows-cli-setup", op] => {
            return block_on_current_thread(cli_setup::windows_setup(op))?;
        }
        #[cfg(windows)]
        [computer::WINDOWS_DEVICE_SHELL] => {
            return block_on_current_thread(computer::windows_device_shell())?;
        }
        ["mcp-proxy", "--lease", lease] => {
            block_on_current_thread(mcp::run_proxy(std::path::Path::new(lease)))??;
            return Ok(());
        }
        _ => {
            if let Some(result) = default_lifecycle_hooks().try_cli(&args) {
                return result;
            }
            return Err(default_lifecycle_hooks().cli_usage().into());
        }
    };
    block_on_multi_thread(desktop, run_server(desktop))?
}

async fn run_server(desktop: bool) -> Result<(), Box<dyn std::error::Error>> {
    // The desktop app sends the notes, so only the server it runs keeps them. A debug build's
    // panics are the developer's own.
    if desktop && !cfg!(debug_assertions) {
        crash::install(
            "server",
            env!("CARGO_PKG_VERSION"),
            crash::dir(&service::home()),
        );
    }
    let listener = {
        Some(match bind_listener(desktop, port()).await {
            Ok(listener) => listener,
            Err(error) => {
                if desktop && error.kind() == std::io::ErrorKind::AddrInUse {
                    println!("GENMUBOT_DESKTOP_PORT_IN_USE");
                }
                return Err(error.into());
            }
        })
    };
    // Keep the desktop port reserved if HTTP stops before the process finishes draining.
    // A native connection checked against a live child must still belong to that child.
    let (listener, _desktop_port) = match listener {
        Some(listener) if desktop => {
            let listener = listener.into_std()?;
            let held = listener.try_clone()?;
            (
                Some(tokio::net::TcpListener::from_std(listener)?),
                Some(held),
            )
        }
        listener => (listener, None),
    };
    let data = service::data_dir()?;
    let database = data.join("genmubot.sqlite3");
    #[cfg(unix)]
    let db_file_id = |path: &std::path::Path| -> Option<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
    };
    let mut preopened_db: Option<Connection> = None;
    #[cfg(unix)]
    let mut preopened_id: Option<(u64, u64)> = None;
    if database.try_exists()? {
        // Open read-write when possible (without SQLITE_OPEN_CREATE) so `schema::check` stays
        // strictly read-only on refusal while avoiding a second SQLite open during startup.
        match Connection::open_with_flags(&database, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE) {
            Ok(c) => {
                schema::check(&c)?;
                #[cfg(unix)]
                {
                    preopened_id = db_file_id(&database);
                }
                preopened_db = Some(c);
            }
            Err(_) => {
                let c = Connection::open_with_flags(
                    &database,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                )?;
                schema::check(&c)?;
            }
        }
    }
    service::make_data_dir()?;
    // Keep the lock through worker shutdown, even after the listener closes.
    let _data_lock = match service::lock_data(&data) {
        Ok(lock) => lock,
        Err(error) => {
            if desktop && error.kind() == std::io::ErrorKind::WouldBlock {
                println!("GENMUBOT_DESKTOP_DATA_IN_USE");
            }
            return Err(error.into());
        }
    };
    // Probe sandbox readiness (`bwrap` subprocess) on the blocking pool concurrently with DB init.
    let problem_task = (!desktop).then(|| tokio::task::spawn_blocking(|| setup::problem(true)));
    runner::clear_local_vault_runs(&data)?;
    // A viewer answers provider requests with in-memory choices. The workbench database
    // only opens for business use once the broker confirms this installation is the primary.
    let mut a = app(desktop_runtime_db()?);
    a.desktop = desktop;
    a.desktop_origin = listener
        .as_ref()
        .filter(|_| desktop)
        .map(|listener| {
            listener
                .local_addr()
                .map(|addr| format!("http://127.0.0.1:{}", addr.port()))
        })
        .transpose()?;
    a.workspace_root = Arc::new(data.join("bot-workspaces"));
    a.data = Arc::new(data.clone());
    a.space = Arc::new(space::Hub::kept(
        space::root::chosen(&data, &a.profile.home),
        std::path::PathBuf::from(hooks::TEAM_FILES),
        data.join("space-keep"),
    ));
    // Headless hosts serve desktop clients too; nothing connects until the owner shares it.
    let hooks = a.hooks.clone();
    hooks.lifecycle().configure_remote_host(&mut a);
    let hook_test = a
        .hooks
        .test()
        .is_some_and(|t| t.allow_connector_test_overrides());
    a.connectors = Arc::new(connectors::Hub::new_for_app(
        credentials::Store::open(data.join("credentials.json"))?,
        hook_test,
    ));
    if desktop {
        // Node keys stay with the machine, separately from a primary backup or migration.
        a.node_providers = Arc::new(credentials::Store::open(data.join("node-providers.json"))?);
    }
    hooks.lifecycle().recover_primary_move(&a, &data).await;
    hooks.lifecycle().verify_desktop_primary(&mut a).await?;
    let business = hooks.lifecycle().is_business_mode(&a);
    // A hot-updated backend runs from the data directory; the helper stays in the app.
    let installed = std::env::current_exe()?;
    let computers = computer::Hub::new(std::env::var_os("GENMUBOT_BUNDLE_BIN").map_or_else(
        || {
            installed
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .into()
        },
        Into::into,
    ));
    #[cfg(target_os = "macos")]
    let computers = if desktop {
        computers.with_desktop_socket(data.join(format!("cu-{}.sock", std::process::id())))
    } else {
        computers
    };
    a.computers = Arc::new(computers);
    // A viewer-only desktop uses local CLI usage data without opening a business database.
    if cfg!(any(target_os = "macos", windows, target_os = "linux")) && desktop && !business {
        // The primary asks what this computer's CLIs used, its own runs included.
        a.usage = Arc::new(usage::Usage::local(
            data.join("usage.sqlite3"),
            a.shutting_down.clone(),
            &a.profile,
        ));
        // A Bot may run here too: its CLI needs what a primary gives its own.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            service::spawn_terminal_path(None);
            #[cfg(target_os = "macos")]
            service::link_keychains();
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        service::add_cli_path();
    }
    if business {
        let c = match preopened_db.take() {
            #[cfg(unix)]
            Some(c) if preopened_id.is_some() && preopened_id == db_file_id(&database) => c,
            #[cfg(not(unix))]
            Some(c) => c,
            _ => Connection::open(&database)?,
        };
        schema::upgrade(&c, |from| {
            let label = format!("before-v{}-from-v{from}", schema::CURRENT);
            backup::take(
                &data,
                &data.join("bot-workspaces"),
                &backup::dir(),
                &label,
                backup::Scope::Databases,
            )
            .map(drop)
            .map_err(|e| e.to_string())
        })?;
        init_db(&c)?;
        // Seeds written before the app said its language, or before seeds had one.
        if let Some((code, _)) = settings::language(&c) {
            memory::localize(&c, code)?;
        }
        // Reject unsupported workspaces before touching their running state.
        // A hard kill leaves vendor-bearing leases behind. A viewer never edits host data.
        let _ = std::fs::remove_dir_all(data.join("leases"));
        let root = space::root::settle(&c, &data, &a.profile.home, desktop);
        a.workspace_root = Arc::new(root.join(space::root::BOTS));
        a.space = Arc::new(space::Hub::kept(
            root,
            std::path::PathBuf::from(hooks::TEAM_FILES),
            data.join("space-keep"),
        ));
        a.set_db(c);
        a.virtual_browser = Arc::new(virtual_browser::VirtualSurfaceManager::with_data_dir(&data));
        a.usage = Arc::new(usage::Usage::local(
            data.join("usage.sqlite3"),
            a.shutting_down.clone(),
            &a.profile,
        ));
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if desktop {
            let warm_app = a.clone();
            service::spawn_terminal_path(Some(Box::new(move |changed| {
                if changed {
                    providers::warm(&warm_app);
                    warm_app.sync.bump_boot();
                }
            })));
            #[cfg(target_os = "macos")]
            service::link_keychains();
        } else {
            service::add_cli_path();
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        service::add_cli_path();
        a.hooks.lifecycle().ensure_main_bot_on_start(&a).await?;
        a.limits.refresh(&a);
        providers::warm(&a);
        runner::warm_pool::WarmPool::start_reaper(&a.warm_pool);
        backup::spawn_daily(
            data.clone(),
            (*a.workspace_root).clone(),
            backup::dir(),
            a.shutting_down.clone(),
        );
        a.hooks.execution().spawn_backups(a.clone());
        // Another machine took this server's place while it was off or before it stopped itself:
        // its data stays, and what would answer the same channels and routines twice is not run.
        let replaced = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            a.hooks.lifecycle().is_replaced_headless(&a),
        )
        .await
        .unwrap_or(false);
        if replaced {
            eprintln!("这个 GenmuID 的主服务器已经换成别的机器：这台不再运行定时任务、渠道和邮件。要换回这台，重新运行 genmubot login。");
        } else {
            bot_workbench::resume_waiting(&a)?;
            routines::spawn_scheduler(a.clone());
            mail::spawn_watch(a.clone());
            bot_pulls::follow::spawn(a.clone());
            islands::spawn_scheduler(a.clone());
            channels::spawn_all(&a);
        }
        node::take_back(&a);
        market::spawn_watcher(a.clone());
        a.hooks.lifecycle().start_background_tasks(&a, replaced)?;
    } else {
        drop(preopened_db);
    }
    // Hosting a local workbench no longer excludes viewing another one. The agent
    // stays idle until this desktop has an authenticated remote target.
    if cfg!(any(target_os = "macos", windows, target_os = "linux")) && desktop {
        computer::spawn_agent(a.clone());
    }
    start_desktop_execution(&a);
    let listener = listener.ok_or("Genmubot has no listener")?;
    let shutdown = a.clone();
    // A NAS or Linux server: say plainly when the CLIs' sandboxes cannot work here, and offer the
    // browser setup until it is set up (deploy/nas/README.md).
    if let Some(task) = problem_task {
        let problem = task.await.ok().flatten();
        if let Some(problem) = &problem {
            eprintln!("{problem}");
        }
        // Bound alone is not set up: the primary may not have been designated yet.
        let set_up = setup::is_done(&data) && a.hooks.lifecycle().is_remote_host_bound(&a);
        if let Some(port) = setup::port().filter(|_| !set_up) {
            let (a, data) = (a.clone(), data.clone());
            tokio::spawn(async move {
                let finish = a.hooks.lifecycle().setup_finish();
                if let Err(error) = setup::serve(a, port, data, problem, finish).await {
                    eprintln!("The setup page stopped: {error}");
                }
            });
        }
    }
    let workbench = service_router(a.clone(), &data)?;
    let http = workbench.into_make_service_with_connect_info::<std::net::SocketAddr>();
    if desktop {
        use std::io::Write;
        // Stdout belongs to the desktop parent. Signal only once bind and setup both succeeded.
        let mut signal = std::io::stdout().lock();
        signal.write_all(b"GENMUBOT_DESKTOP_READY\n")?;
        signal.flush()?;
        eprintln!("Genmubot listening on http://127.0.0.1:{}", port());
    } else {
        println!("Genmubot listening on http://127.0.0.1:{}", port());
    }
    if business {
        let sweep_app = a.clone();
        tokio::spawn(async move {
            let _ = tokio::task::spawn_blocking(move || {
                if sweep_app.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                let c = sweep_app.db();
                if let Err(e) = bot_workbench::drop_deltas(&c, None) {
                    eprintln!("Could not sweep old stream deltas: {e}");
                }
            })
            .await;
        });
    }
    let result = axum::serve(listener, http)
        .with_graceful_shutdown(async move {
            if desktop {
                // The parent never writes here; closing the pipe (including a parent crash)
                // wakes the read. Don't race Tokio's blocking stdin read against another signal.
                use tokio::io::AsyncReadExt;
                let _ = tokio::io::stdin().read(&mut [0]).await;
            } else {
                shutdown_signal().await;
            }
            begin_shutdown(&shutdown);
            shutdown.hooks.lifecycle().clear_remote_target(&shutdown);
            shutdown.hooks.lifecycle().stop_remote_host(&shutdown).await;
        })
        .await;
    // Also cancel workers if the HTTP server exits due to an error.
    begin_shutdown(&a);
    a.hooks.lifecycle().clear_remote_target(&a);
    a.hooks.lifecycle().stop_remote_host(&a).await;
    wait_workers(&a).await;
    a.read_db.reset();
    a.warm_pool.evict_all();
    a.virtual_browser.shutdown_all().await;
    result?;
    Ok(())
}
#[cfg(test)]
mod tests;

#[cfg(test)]
mod m4_perf_tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn prepare_turn_launch_does_not_hold_db_lock_across_disk_io_or_scrub() {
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
            mention_check: Ok(false),
            resolved: Some(Ok(())),
            plan_mode: false,
            compact_mode: false,
            keep_awake: false,
            traded: None,
            over_cap: None,
            backup: Vec::new(),
            computer: None,
            desktop_owner: None,
            team_author: None,
            desktop_error: None,
            fallback_to_server: false,
            language: "zh",
        };

        let prepared = prepare_turn_launch(&a, "t1", "b1", "codex", claimed).await;
        assert!(prepared.prompt.contains("Remembered fact"));
        assert!(prepared.prompt.contains("hello"));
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
