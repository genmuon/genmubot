//! Per-run tool capability. Separate loopback-only listener, never a browser API exception.
use axum::{
    extract::{Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::sync::{watch, RwLock, RwLockReadGuard, RwLockWriteGuard};

const CALL_LIMIT: usize = 500;
const CALL_SECONDS: u64 = 120;
/// Of a call that started and was not answered.
const UNKNOWN: &str = "运行结果未知，请到外部系统确认后再继续";
/// Of a call that was still waiting behind another one of its run.
const NOT_STARTED: &str =
    "Another tool call of this run is still going, so this one was not started";
const ACKNOWLEDGE_TIMEOUT: Duration = Duration::from_secs(15);
pub const TEAM_RUN_TOOLS: &str = "tools.sock";

/// `dir/name` as a Unix socket's address, which holds about 100 bytes: a run's `in/` with a long
/// host folder and name is longer. On Linux it goes through `dir` held open, kept alive by the
/// returned file until the bind or connect is done.
#[cfg(unix)]
pub fn socket_at(dir: &Path, name: &str) -> std::io::Result<(Option<std::fs::File>, PathBuf)> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let held = std::fs::File::open(dir)?;
        let path = PathBuf::from(format!("/proc/self/fd/{}/{name}", held.as_raw_fd()));
        Ok((Some(held), path))
    }
    #[cfg(not(target_os = "linux"))]
    Ok((None, dir.join(name)))
}
/// How long one call may take: a permission card waits for a person to answer it.
fn limit(name: &str) -> Duration {
    if name == crate::approvals::permission::TOOL {
        crate::approvals::permission::WAIT + Duration::from_secs(30)
    } else if name == crate::computer::RUN_COMMAND {
        // A command on another computer may run as long as its own timeout says; no longer than
        // a permission card waits, which `reply_limit` covers.
        crate::computer::COMMAND_WAIT + Duration::from_secs(15)
    } else if name == crate::pictures::TOOL {
        crate::pictures::LIMIT
    } else {
        Duration::from_secs(CALL_SECONDS)
    }
}
/// What the proxy waits for an answer: the longest call, and a little more.
fn reply_limit() -> Duration {
    limit(crate::approvals::permission::TOOL) + Duration::from_secs(5)
}
const BODY_LIMIT: usize = 1024 * 1024;

pub type ToolFuture = Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;
pub type Executor = Arc<dyn Fn(String, Value) -> ToolFuture + Send + Sync>;
// Deliberately no Debug: capability tokens must never enter logs.
#[derive(Clone)]
pub struct ProxyConfig {
    pub endpoint: String,
    pub token: String,
}
#[derive(Deserialize)]
pub(crate) struct FollowUp {
    pub receipt: String,
    pub text: String,
}
/// A single outstanding read survives stdout activity. Dropping the CLI
/// drops its subscription too, including between two turns of a warm process.
#[derive(Default)]
pub(crate) struct TurnInput {
    proxy: Option<ProxyConfig>,
    read: Option<Pin<Box<dyn Future<Output = Option<FollowUp>> + Send>>>,
    receipt: Option<String>,
}

impl TurnInput {
    pub(crate) fn new(proxy: Option<ProxyConfig>) -> Self {
        Self {
            proxy,
            ..Self::default()
        }
    }
    pub(crate) fn enabled(&self) -> bool {
        self.proxy.is_some()
    }
    pub(crate) fn pending(&self) -> Option<&str> {
        self.receipt.as_deref()
    }
    pub(crate) async fn next(&mut self) -> FollowUp {
        if let Some(proxy) = &self.proxy {
            if self.receipt.is_none() {
                let read = self.read.get_or_insert_with(|| {
                    let proxy = proxy.clone();
                    Box::pin(async move { proxy.follow_up(true).await })
                });
                let input = read.await;
                self.read = None;
                if let Some(input) = input {
                    self.receipt = Some(input.receipt.clone());
                    return input;
                }
                self.proxy = None;
            }
        }
        std::future::pending().await
    }
    pub(crate) async fn finish(&mut self, accepted: bool) {
        if let (Some(proxy), Some(id)) = (&self.proxy, self.receipt.take()) {
            if proxy.acknowledge(&id, accepted).await != Some(true) || !accepted {
                self.proxy = None;
            }
        }
    }
}

struct Capability {
    token: String,
    host: String,
    shutdown: watch::Receiver<bool>,
    turn: TurnSource,
}

enum TurnSource {
    Single(Arc<ActiveTurn>),
    Warm(Arc<std::sync::RwLock<Option<Arc<ActiveTurn>>>>),
}

impl Capability {
    fn router(self) -> Router {
        let state = Arc::new(self);
        Router::new()
            .route("/list", post(list))
            .route("/call", post(call))
            .route("/checkpoint", post(checkpoint))
            .fallback(|| async { StatusCode::NOT_FOUND })
            .layer(axum::extract::DefaultBodyLimit::max(BODY_LIMIT))
            .layer(middleware::from_fn_with_state(state.clone(), guard))
            .with_state(state)
    }

    fn active_turn(&self) -> Option<Arc<ActiveTurn>> {
        if *self.shutdown.borrow() {
            return None;
        }
        let turn = match &self.turn {
            TurnSource::Single(turn) => turn.clone(),
            TurnSource::Warm(active) => active.read().unwrap().clone()?,
        };
        turn.is_active().then_some(turn)
    }
}

fn new_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

async fn loopback() -> Result<(tokio::net::TcpListener, String), String> {
    let listener = tokio::net::TcpListener::bind((crate::auxiliary_loopback(), 0))
        .await
        .map_err(|_| "Cannot bind tool capability listener")?;
    let host = listener
        .local_addr()
        .map_err(|_| "Cannot inspect tool capability listener")?
        .to_string();
    Ok((listener, host))
}

async fn serve<L: axum::serve::Listener>(
    listener: L,
    app: Router,
    mut revoked: watch::Receiver<bool>,
) where
    L::Addr: std::fmt::Debug,
{
    let _ = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = revoked.changed().await;
        })
        .await;
}

/// The server's own lines are Chinese and name the cause. Wrap other errors with the failed operation.
pub(crate) fn lease_error(error: String) -> String {
    if error
        .chars()
        .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
    {
        return error;
    }
    format!("Could not create the bot's tool connection: {error}")
}

pub struct ToolLease {
    config: ProxyConfig,
    revoke: watch::Sender<bool>,
    // Only external CLIs and restartable sandboxes need a path. A fallback to a
    // CLI in the same turn can reuse it, even when the first model was an API.
    file: tokio::sync::OnceCell<tempfile::TempPath>,
    has_permission_prompt: bool,
}
/// Where a team run's tools listen: `runs/<run>/in/tools.sock`, reachable from its sandbox,
/// with the lease beside it. The same path and token after a restart, so the run's proxy finds it
/// again; `calls/` keeps each call's outcome so a repeated call is never run twice.
pub const UNIX: &str = "unix:";
#[cfg(unix)]
pub struct Sandboxed<'a> {
    pub dir: &'a Path,
    pub token: Option<String>,
}
impl ToolLease {
    pub async fn start(
        tools: Value,
        execute: Executor,
        file: Option<PathBuf>,
    ) -> Result<Self, String> {
        let (listener, host) = loopback().await?;
        let endpoint = format!("http://{host}");
        let (lease, app, revoked) = Self::new(tools, execute, host, endpoint, None, None);
        if let Some(path) = file {
            lease.write(path, 0o600, false).await?;
        }
        tokio::spawn(serve(listener, app, revoked));
        Ok(lease)
    }

    #[cfg(unix)]
    pub async fn start_sandboxed(
        tools: Value,
        execute: Executor,
        at: Sandboxed<'_>,
    ) -> Result<Self, String> {
        use std::os::unix::fs::PermissionsExt;
        let input = at.dir.join(crate::hooks::TEAM_RUN_IN);
        let socket = input.join(TEAM_RUN_TOOLS);
        let _ = std::fs::remove_file(&socket);
        let listener = socket_at(&input, TEAM_RUN_TOOLS)
            .and_then(|(_held, at)| tokio::net::UnixListener::bind(at))
            .map_err(|_| "Cannot bind tool capability listener")?;
        // The run's own account reaches it through the service's group.
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o660))
            .map_err(|_| "Cannot share tool capability listener")?;
        let calls = at.dir.join("calls");
        crate::service::private_dir(std::fs::DirBuilder::new().recursive(true))
            .create(&calls)
            .map_err(|_| "Cannot keep tool calls")?;
        let endpoint = format!("{UNIX}{}", socket.display());
        let (lease, app, revoked) = Self::new(
            tools,
            execute,
            "tools".into(),
            endpoint,
            at.token,
            Some(calls),
        );
        // The run directory owns this file so a restart can reconnect to it.
        lease
            .write(input.join(crate::hooks::TEAM_RUN_LEASE), 0o640, true)
            .await?;
        tokio::spawn(serve(listener, app, revoked));
        Ok(lease)
    }

    fn new(
        tools: Value,
        execute: Executor,
        host: String,
        endpoint: String,
        token: Option<String>,
        calls: Option<PathBuf>,
    ) -> (Self, Router, watch::Receiver<bool>) {
        let token = token.unwrap_or_else(new_token);
        let (revoke, revoked) = watch::channel(false);
        let has_permission_prompt = crate::approvals::permission::in_tools(&tools);
        let app = Capability {
            token: token.clone(),
            host,
            shutdown: revoked.clone(),
            turn: TurnSource::Single(ActiveTurn::new(tools, execute, revoked.clone(), calls)),
        }
        .router();
        let lease = Self {
            config: ProxyConfig { endpoint, token },
            revoke,
            file: Default::default(),
            has_permission_prompt,
        };
        (lease, app, revoked)
    }

    async fn write(&self, path: PathBuf, mode: u32, keep: bool) -> Result<&Path, String> {
        let file = self
            .file
            .get_or_try_init(|| async {
                let config = self.config.clone();
                // The worker owns the cleanup guard until the receiver takes it. A
                // cancelled write cannot leave a live CLI file behind.
                tokio::task::spawn_blocking(move || {
                    write_lease(&path, &config, mode)?;
                    let mut file = tempfile::TempPath::try_from_path(path)
                        .map_err(|_| "Cannot save capability lease")?;
                    file.disable_cleanup(keep);
                    Ok::<_, String>(file)
                })
                .await
                .map_err(|_| "Cannot write capability lease")?
            })
            .await?;
        Ok(file)
    }

    pub(crate) async fn cli_file(&self, app: &crate::App) -> Result<&Path, String> {
        if let Some(path) = self.file() {
            return Ok(path);
        }
        self.write(crate::lease_file(app), 0o600, false).await
    }

    pub fn config(&self) -> &ProxyConfig {
        &self.config
    }
    pub fn file(&self) -> Option<&Path> {
        self.file.get().map(|path| path.as_ref())
    }
    pub fn has_permission_prompt(&self) -> bool {
        self.has_permission_prompt
    }
    /// Revoke on stop immediately, rather than waiting for CLI process/output cleanup.
    pub fn revoke_on_stop(&self, mut stop: watch::Receiver<bool>) {
        let revoke = self.revoke.clone();
        let mut ended = self.revoke.subscribe();
        tokio::spawn(async move {
            if *stop.borrow() {
                let _ = revoke.send(true);
                return;
            }
            tokio::select! {
                _ = stop.changed() => { let _ = revoke.send(true); },
                _ = ended.changed() => {},
            }
        });
    }
}
impl Drop for ToolLease {
    fn drop(&mut self) {
        let _ = self.revoke.send(true);
    }
}

/// Strictly read-only Genmubot MCP tools that never mutate state, write files, or block on
/// human approvals/questions, so multiple calls may run concurrently under a shared read lock.
pub(crate) fn is_read_only_mcp_tool(name: &str) -> bool {
    let bare = name.strip_prefix("mcp__genmubot__").unwrap_or(name);
    matches!(
        bare,
        "connector_list"
            | "connector_tools"
            | "chat_search"
            | "shared_skill_read"
            | "routine_list"
            | "island_guide"
            | "island_list"
            | "island_read"
            | "space_list"
            | "space_search"
            | "space_read"
            | "browser_snapshot"
            | "browser_screenshot"
            | "computer_list"
            | "computer_screenshot"
    )
}

pub(crate) enum TurnPermit<'a> {
    None,
    #[allow(dead_code)]
    Read(RwLockReadGuard<'a, ()>),
    #[allow(dead_code)]
    Write(RwLockWriteGuard<'a, ()>),
}

// A permission card waiting on a person holds up none of the run's other calls.
// Strictly read-only MCP lookups share a read lock and run concurrently; mutating,
// approval, or question tools acquire the exclusive write lock.
pub(crate) async fn permit<'a>(busy: &'a RwLock<()>, name: &str) -> TurnPermit<'a> {
    if name == crate::approvals::permission::TOOL {
        TurnPermit::None
    } else if is_read_only_mcp_tool(name) {
        TurnPermit::Read(busy.read().await)
    } else {
        TurnPermit::Write(busy.write().await)
    }
}

struct ActiveTurn {
    tools: Value,
    execute: Executor,
    revoked: watch::Receiver<bool>,
    expires: Instant,
    calls: AtomicUsize,
    busy: RwLock<()>,
    /// A sandboxed run's `calls/`.
    kept: Option<PathBuf>,
}

impl ActiveTurn {
    fn new(
        tools: Value,
        execute: Executor,
        revoked: watch::Receiver<bool>,
        kept: Option<PathBuf>,
    ) -> Arc<Self> {
        Arc::new(Self {
            tools,
            execute,
            revoked,
            kept,
            // A run may spend hours waiting for a permission card.
            expires: Instant::now() + crate::runner::RUN_LIMIT + Duration::from_secs(3600),
            calls: AtomicUsize::new(0),
            busy: RwLock::new(()),
        })
    }

    fn is_active(&self) -> bool {
        !*self.revoked.borrow() && Instant::now() < self.expires
    }

    fn grants(&self, name: &str) -> bool {
        (name == crate::approvals::permission::TOOL
            && !self.tools.as_array().is_none_or(Vec::is_empty))
            || self
                .tools
                .as_array()
                .is_some_and(|tools| tools.iter().any(|tool| tool["name"] == name))
    }

    async fn invoke(
        &self,
        mut shutdown: watch::Receiver<bool>,
        name: String,
        arguments: Value,
    ) -> Result<Value, String> {
        let mut revoked = self.revoked.clone();
        tokio::select! {
            biased;
            _ = revoked.changed() => Err("revoked".into()),
            _ = shutdown.changed() => Err("revoked".into()),
            _ = tokio::time::sleep(self.expires.saturating_duration_since(Instant::now())) => Err("expired".into()),
            result = (self.execute)(name, arguments) => result,
        }
    }
}

fn clear_if_matching(active: &std::sync::RwLock<Option<Arc<ActiveTurn>>>, turn: &Arc<ActiveTurn>) {
    let mut slot = active.write().unwrap();
    if slot
        .as_ref()
        .is_some_and(|current| Arc::ptr_eq(current, turn))
    {
        *slot = None;
    }
}

/// Persistent loopback tool listener for a warm `codex app-server` slot.
/// Fails closed (`403 Forbidden`) whenever no turn is armed via [`TurnGuard`].
pub struct WarmToolLease {
    config: ProxyConfig,
    shutdown: watch::Sender<bool>,
    file: PathBuf,
    active: Arc<std::sync::RwLock<Option<Arc<ActiveTurn>>>>,
}

/// RAII guard that arms a [`WarmToolLease`] for one turn and disarms it immediately on drop.
pub struct TurnGuard<'a> {
    lease: &'a WarmToolLease,
    revoke: watch::Sender<bool>,
    turn: Arc<ActiveTurn>,
}

impl Drop for TurnGuard<'_> {
    fn drop(&mut self) {
        let _ = self.revoke.send(true);
        clear_if_matching(&self.lease.active, &self.turn);
    }
}

impl WarmToolLease {
    pub async fn start(leases_dir: &Path) -> Result<Self, String> {
        let (listener, host) = loopback().await?;
        let endpoint = format!("http://{host}");
        let token = new_token();
        let config = ProxyConfig {
            endpoint,
            token: token.clone(),
        };
        let file = leases_dir.join(format!("warm-{}.json", uuid::Uuid::new_v4()));
        write_lease(&file, &config, 0o600)?;

        let (shutdown, shutdown_rx) = watch::channel(false);
        let active = Arc::new(std::sync::RwLock::new(None));
        let app = Capability {
            token,
            host,
            shutdown: shutdown_rx.clone(),
            turn: TurnSource::Warm(active.clone()),
        }
        .router();
        tokio::spawn(serve(listener, app, shutdown_rx));
        Ok(Self {
            config,
            shutdown,
            file,
            active,
        })
    }

    pub fn token(&self) -> &str {
        &self.config.token
    }

    pub fn lease_path(&self) -> &Path {
        &self.file
    }

    pub fn arm(
        &self,
        tools: Value,
        execute: Executor,
        mut stop: watch::Receiver<bool>,
    ) -> TurnGuard<'_> {
        let (revoke, revoked) = watch::channel(false);
        let turn = ActiveTurn::new(tools, execute, revoked, None);
        if *stop.borrow() || *self.shutdown.borrow() {
            let _ = revoke.send(true);
            *self.active.write().unwrap() = None;
            return TurnGuard {
                lease: self,
                revoke,
                turn,
            };
        }
        *self.active.write().unwrap() = Some(turn.clone());
        let active = self.active.clone();
        let watched = Arc::downgrade(&turn);
        let stop_revoke = revoke.clone();
        let mut ended = revoke.subscribe();
        tokio::spawn(async move {
            if *stop.borrow() {
                let _ = stop_revoke.send(true);
                if let Some(expected) = watched.upgrade() {
                    clear_if_matching(&active, &expected);
                }
                return;
            }
            tokio::select! {
                _ = stop.changed() => {
                    let _ = stop_revoke.send(true);
                    if let Some(expected) = watched.upgrade() {
                        clear_if_matching(&active, &expected);
                    }
                }
                _ = ended.changed() => {}
            }
        });
        TurnGuard {
            lease: self,
            revoke,
            turn,
        }
    }

    /// Put an approval card through the currently armed turn's executor.
    pub async fn ask_permission(&self, tool_name: &str, input: Value) -> bool {
        self.config
            .call(
                crate::approvals::permission::TOOL,
                json!({"tool_name": tool_name, "input": input}),
            )
            .await
            .is_ok_and(|answer| answer["behavior"] == "allow")
    }
}

impl Drop for WarmToolLease {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        *self.active.write().unwrap() = None;
        let _ = std::fs::remove_file(&self.file);
    }
}

fn write_lease(path: &Path, config: &ProxyConfig, mode: u32) -> Result<(), String> {
    use std::io::Write;
    let dir = path.parent().ok_or("Lease path has no directory")?;
    std::fs::create_dir_all(dir).map_err(|_| "Cannot create lease directory")?;
    // NamedTempFile is 0600, so the capability is never briefly world-readable.
    let mut file =
        tempfile::NamedTempFile::new_in(dir).map_err(|_| "Cannot create capability lease")?;
    file.write_all(
        json!({"endpoint":config.endpoint,"token":config.token})
            .to_string()
            .as_bytes(),
    )
    .map_err(|_| "Cannot write capability lease")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(mode))
            .map_err(|_| "Cannot write capability lease")?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    file.persist(path)
        .map_err(|_| "Cannot save capability lease")?;
    Ok(())
}
async fn guard(State(state): State<Arc<Capability>>, mut request: Request, next: Next) -> Response {
    let headers = request.headers();
    // No browser requests, forwarded host, CORS, cookie authentication or proxy inheritance.
    let Some(turn) = state.active_turn().filter(|_| {
        !headers.contains_key("origin")
            && !headers.contains_key("sec-fetch-site")
            && headers.get("host").and_then(|h| h.to_str().ok()) == Some(state.host.as_str())
            && headers
                .get("authorization")
                .and_then(|h| h.to_str().ok())
                .and_then(|auth| auth.strip_prefix("Bearer "))
                == Some(state.token.as_str())
    }) else {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error":"Tool capability denied"})),
        )
            .into_response();
    };
    // Pin the turn before reading the body. A later turn must never inherit this request.
    request.extensions_mut().insert(turn);
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert("cache-control", "no-store".parse().unwrap());
    response
}
async fn list(axum::Extension(turn): axum::Extension<Arc<ActiveTurn>>) -> Response {
    Json(std::collections::BTreeMap::from([
        ("tools", &turn.tools),
        ("checkpoint", &Value::Bool(true)),
    ]))
    .into_response()
}

// Private transport for the pinned turn. Never expose this as a model tool.
pub const CHECKPOINT: &str = "@checkpoint";
async fn checkpoint(
    axum::Extension(turn): axum::Extension<Arc<ActiveTurn>>,
    Json(request): Json<Value>,
) -> Json<Value> {
    if !turn.is_active() {
        return Json(Value::Null);
    }
    let reply = turn
        .invoke(turn.revoked.clone(), CHECKPOINT.into(), request)
        .await;
    Json(reply.unwrap_or_default())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CallRequest {
    name: String,
    #[serde(default)]
    arguments: Value,
    /// The proxy's own number for the call, the same when it asks again after a restart.
    #[serde(default)]
    id: Option<String>,
}
/// What a sandboxed run's call came to, kept as `calls/<id>`: empty while it runs.
fn kept_call(state: &ActiveTurn, id: Option<&str>) -> Result<Option<PathBuf>, StatusCode> {
    let Some(dir) = &state.kept else {
        return Ok(None);
    };
    match id.filter(|id| uuid::Uuid::parse_str(id).is_ok()) {
        Some(id) => Ok(Some(dir.join(id))),
        None => Err(StatusCode::BAD_REQUEST),
    }
}
async fn call(
    State(state): State<Arc<Capability>>,
    axum::Extension(turn): axum::Extension<Arc<ActiveTurn>>,
    Json(request): Json<CallRequest>,
) -> Response {
    let (limit, began) = (limit(&request.name), AtomicBool::new(false));
    match tokio::time::timeout(limit, call_within(state, turn, request, &began)).await {
        Ok(response) => response,
        Err(_) => {
            let began = began.load(Ordering::Relaxed);
            let error = if began { UNKNOWN } else { NOT_STARTED };
            Json(json!({"ok":false,"error":error})).into_response()
        }
    }
}
async fn call_within(
    state: Arc<Capability>,
    turn: Arc<ActiveTurn>,
    request: CallRequest,
    began: &AtomicBool,
) -> Response {
    if !turn.is_active() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let _permit = permit(&turn.busy, &request.name).await;
    if !state
        .active_turn()
        .is_some_and(|live| Arc::ptr_eq(&live, &turn))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !turn.grants(&request.name) {
        return Json(json!({"ok":false,"error":"This tool was not granted to this run"}))
            .into_response();
    }
    let kept = match kept_call(&turn, request.id.as_deref()) {
        Ok(kept) => kept,
        Err(refused) => return refused.into_response(),
    };
    if let Some(path) = &kept {
        match tokio::fs::read(path).await {
            Ok(done) if !done.is_empty() => {
                return ([("content-type", "application/json")], done).into_response()
            }
            // Started before a restart and never answered: it may or may not have happened.
            Ok(_) => return Json(json!({"ok":false,"error":UNKNOWN})).into_response(),
            Err(_) => {
                if tokio::fs::write(path, b"").await.is_err() {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
            }
        }
    }
    if turn.calls.fetch_add(1, Ordering::Relaxed) >= CALL_LIMIT {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error":"Tool call limit reached for this run"})),
        )
            .into_response();
    }
    began.store(true, Ordering::Relaxed);
    let result = turn
        .invoke(state.shutdown.clone(), request.name, request.arguments)
        .await;
    let reply = match result {
        _ if !turn.is_active() || *state.shutdown.borrow() => {
            return StatusCode::FORBIDDEN.into_response()
        }
        Ok(value) => {
            let mut reply = json!({"ok":true});
            reply["result"] = value;
            reply
        }
        // Tools write their own messages and redact upstream text, so the bot can act on them.
        Err(message) => json!({"ok":false,"error":message}),
    };
    if let Some(path) = &kept {
        let _ = write_kept_call_atomic(path, reply.to_string().as_bytes()).await;
    }
    Json(reply).into_response()
}

async fn write_kept_call_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    if let Err(err) = tokio::fs::write(&tmp, bytes).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(err);
    }
    if let Err(err) = tokio::fs::rename(&tmp, path).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(err);
    }
    Ok(())
}
/// Proxy mode has no credential lookup; accepts only a numeric loopback endpoint generated above.
fn validate_endpoint(endpoint: &str) -> Result<(), String> {
    if let Some(socket) = endpoint.strip_prefix(UNIX) {
        let socket = Path::new(socket);
        return (socket.is_absolute()
            && socket.file_name() == Some(std::ffi::OsStr::new(TEAM_RUN_TOOLS)))
        .then_some(())
        .ok_or_else(|| "Invalid tool endpoint".into());
    }
    let url = reqwest::Url::parse(endpoint).map_err(|_| "Invalid tool endpoint")?;
    if url.scheme() != "http"
        || !(url.host_str() == Some("127.0.0.1")
            || (cfg!(target_os = "linux") && url.host_str() == Some("127.0.0.2")))
        || url.port().is_none()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Invalid tool endpoint".into());
    }
    Ok(())
}
fn parse_refused_error(status: StatusCode, bytes: &[u8]) -> String {
    serde_json::from_slice::<Value>(bytes)
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_owned))
        .filter(|msg| !msg.trim().is_empty())
        .unwrap_or_else(|| format!("Tool request refused ({})", status.as_u16()))
}

impl ProxyConfig {
    pub fn from_lease(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|_| "Cannot read tool lease")?;
        let lease: Value = serde_json::from_slice(&bytes).map_err(|_| "Invalid tool lease")?;
        let endpoint = lease["endpoint"].as_str().ok_or("Invalid tool lease")?;
        let token = lease["token"].as_str().ok_or("Invalid tool lease")?;
        let config = Self {
            endpoint: endpoint.into(),
            token: token.into(),
        };
        config.validate()?;
        Ok(config)
    }
    pub(crate) fn validate(&self) -> Result<(), String> {
        validate_endpoint(&self.endpoint)?;
        if self.token.len() != 64 || !self.token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Invalid tool capability".into());
        }
        Ok(())
    }
    async fn post(&self, path: &str, body: Value) -> Result<Value, String> {
        validate_endpoint(&self.endpoint)?;
        #[cfg(unix)]
        if let Some(socket) = self.endpoint.strip_prefix(UNIX) {
            return self.post_unix(Path::new(socket), path, body).await;
        }
        let response = crate::http_client::no_proxy_no_redirect()
            .post(format!("{}{path}", self.endpoint))
            .timeout(reply_limit())
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .map_err(|_| "Tool capability unavailable")?;
        let status = response.status();
        if !status.is_success() {
            let bytes = response.bytes().await.unwrap_or_default();
            return Err(parse_refused_error(status, &bytes));
        }
        response
            .json()
            .await
            .map_err(|_| "Invalid tool response".into())
    }
    /// A sandboxed run's service may be restarting: it waits up to 5 minutes for it to be back.
    #[cfg(unix)]
    async fn post_unix(&self, socket: &Path, path: &str, body: Value) -> Result<Value, String> {
        use http_body_util::BodyExt;
        let body = body.to_string();
        let until = Instant::now() + Duration::from_secs(300);
        loop {
            let sent = async {
                let (dir, name) = (socket.parent()?, socket.file_name()?.to_str()?);
                let (_held, at) = socket_at(dir, name).ok()?;
                let stream = tokio::net::UnixStream::connect(at).await.ok()?;
                let (mut send, connection) =
                    hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
                        .await
                        .ok()?;
                tokio::spawn(connection);
                let request = hyper::Request::post(path)
                    .header("host", "tools")
                    .header("authorization", format!("Bearer {}", self.token))
                    .header("content-type", "application/json")
                    .body(http_body_util::Full::new(axum::body::Bytes::from(
                        body.clone(),
                    )))
                    .ok()?;
                let reply = tokio::time::timeout(reply_limit(), send.send_request(request))
                    .await
                    .ok()?
                    .ok()?;
                let status = reply.status();
                let bytes = http_body_util::Limited::new(reply.into_body(), 16 * BODY_LIMIT)
                    .collect()
                    .await
                    .ok()?
                    .to_bytes();
                Some((status, bytes))
            }
            .await;
            match sent {
                Some((status, bytes)) if status.is_success() => {
                    return serde_json::from_slice(&bytes)
                        .map_err(|_| "Invalid tool response".into())
                }
                // Refused while the service comes back: its lease is not up yet.
                Some((status, bytes))
                    if status != StatusCode::FORBIDDEN || Instant::now() > until =>
                {
                    return Err(parse_refused_error(status, &bytes))
                }
                None if Instant::now() > until => return Err("Tool capability unavailable".into()),
                _ => tokio::time::sleep(Duration::from_secs(2)).await,
            }
        }
    }
    pub async fn list(&self) -> Result<Value, String> {
        Ok(self.bridge_tools().await?.0)
    }
    pub(crate) async fn bridge_tools(&self) -> Result<(Value, bool), String> {
        let mut response = self.post("/list", json!({})).await?;
        Ok((response["tools"].take(), response["checkpoint"] == true))
    }
    pub(crate) async fn follow_up(&self, wait: bool) -> Option<FollowUp> {
        let timeout = Duration::from_secs(if wait { 65 } else { 2 });
        loop {
            let start = Instant::now();
            let offer =
                tokio::time::timeout(timeout, self.post("/checkpoint", json!({"wait":wait})))
                    .await
                    .ok()?
                    .ok()?;
            if !wait || !offer.is_null() || start.elapsed() < Duration::from_secs(1) {
                return serde_json::from_value(offer).ok();
            }
        }
    }
    pub(crate) async fn acknowledge(&self, receipt: &str, received: bool) -> Option<bool> {
        let key = if received { "received" } else { "declined" };
        let body = json!({(key):receipt});
        for _ in 0..2 {
            if let Ok(Ok(Value::Bool(answer))) =
                tokio::time::timeout(ACKNOWLEDGE_TIMEOUT, self.post("/checkpoint", body.clone()))
                    .await
            {
                return Some(answer);
            }
        }
        None
    }
    pub async fn call(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let id = uuid::Uuid::new_v4().to_string();
        let mut reply = self
            .post("/call", json!({"name":name,"arguments":arguments,"id":id}))
            .await?;
        if reply["ok"] == true {
            Ok(reply["result"].take())
        } else {
            Err(reply["error"].as_str().unwrap_or("Tool failed").to_owned())
        }
    }
}

#[cfg(test)]
pub async fn fixture_lease(file: Option<PathBuf>) -> ToolLease {
    let execute: Executor = Arc::new(|name, arguments| {
        Box::pin(async move {
            if name == "fail" {
                return Err("readable failure".into());
            }
            if name == "shot" {
                return Ok(
                    json!({"mcp_content":[{"type":"image","data":"eA==","mimeType":"image/jpeg"}]}),
                );
            }
            Ok(json!({"tool":name,"arguments":arguments}))
        })
    });
    ToolLease::start(
        json!([{"name":"echo"},{"name":"fail"},{"name":"shot"}]),
        execute,
        file,
    )
    .await
    .unwrap()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) async fn live_input() -> (ToolLease, tokio::sync::mpsc::UnboundedReceiver<Value>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let execute: Executor = Arc::new(move |name, body| {
            assert_eq!(name, CHECKPOINT);
            let sent = tx.send(body.clone());
            Box::pin(async move {
                sent.unwrap();
                Ok(if body["wait"] == true {
                    json!({"receipt":"674f1c80-e5d2-4331-88f9-bfc23a1d6cf8","text":"second"})
                } else {
                    Value::Bool(true)
                })
            })
        });
        (
            ToolLease::start(json!([]), execute, None).await.unwrap(),
            rx,
        )
    }

    /// The service stopping drops its side of a sandboxed run's lease; the run, its folder and
    /// the lease it is taken back with stay.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_sandboxed_lease_file_outlives_the_service() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join(crate::hooks::TEAM_RUN_IN)).unwrap();
        let execute: Executor = Arc::new(|_, _| Box::pin(async { Ok(json!({})) }));
        let lease = ToolLease::start_sandboxed(
            json!([{"name":"echo"}]),
            execute,
            Sandboxed {
                dir: d.path(),
                token: None,
            },
        )
        .await
        .unwrap();
        let file = lease.file().unwrap().to_owned();
        drop(lease);
        assert!(ProxyConfig::from_lease(&file).is_ok());
    }
    fn slow() -> Executor {
        Arc::new(|_, _| {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(60)).await;
                Ok(json!({"late":true}))
            })
        })
    }
    #[tokio::test]
    async fn loopback_scope_denial_and_revocation() {
        let execute: Executor = Arc::new(|_, _| Box::pin(async { Ok(json!({"id":"fixture"})) }));
        let lease = ToolLease::start(json!([{"name":"echo"}]), execute, None)
            .await
            .unwrap();
        let config = lease.config().clone();
        assert_eq!(config.list().await.unwrap()[0]["name"], "echo");
        assert_eq!(
            config
                .call("echo", json!({"connector":"github"}))
                .await
                .unwrap()["id"],
            "fixture"
        );
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for (token, origin) in [("wrong", false), (config.token.as_str(), true)] {
            let mut request = client
                .post(format!("{}/list", config.endpoint))
                .bearer_auth(token)
                .json(&json!({}));
            if origin {
                request = request.header("Origin", "http://127.0.0.1:4317");
            }
            assert_eq!(
                request.send().await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
        }
        drop(lease);
        assert!(config.list().await.is_err());
    }
    #[tokio::test]
    async fn a_cli_fallback_materializes_one_private_file_for_the_turn() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = crate::solo_app();
        app.data = Arc::new(dir.path().to_path_buf());
        let lease = fixture_lease(None).await;
        let leases = dir.path().join("leases");
        assert!(!leases.exists());
        let (first, next) = tokio::join!(lease.cli_file(&app), lease.cli_file(&app));
        let file = first.unwrap().to_owned();
        assert_eq!(next.unwrap(), file);
        assert_eq!(std::fs::read_dir(&leases).unwrap().count(), 1);
        let config = ProxyConfig::from_lease(&file).unwrap();
        assert!(config.token == lease.config().token);
        assert!(config.list().await.is_ok());
        drop(lease);
        assert!(!file.exists());
        assert!(config.list().await.is_err());
    }

    #[test]
    fn a_cancelled_lease_write_does_not_block_or_leave_a_file() {
        use futures_util::FutureExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("leases").join("turn.json");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let lease = fixture_lease(None).await;
            // Keep the only disk worker busy while polling and dropping the write.
            let (release, wait) = std::sync::mpsc::channel::<()>();
            let held = tokio::task::spawn_blocking(move || {
                let _ = wait.recv();
            });
            let write = lease.write(path.clone(), 0o600, false);
            assert!(write.now_or_never().is_none());
            drop(release);
            held.await.unwrap();
            tokio::task::spawn_blocking(|| ()).await.unwrap();
        });
        assert!(path.parent().unwrap().is_dir());
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn lease_file_is_private_and_removed_with_the_lease() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("leases").join("bot.json");
        let lease = fixture_lease(Some(path.clone())).await;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let config = ProxyConfig::from_lease(&path).unwrap();
        assert_eq!(config.token, lease.config().token);
        assert_eq!(config.list().await.unwrap()[0]["name"], "echo");
        drop(lease);
        assert!(!path.exists());
    }
    #[tokio::test]
    async fn tool_errors_reach_the_bot_as_readable_text() {
        let lease = fixture_lease(None).await;
        let config = lease.config();
        assert_eq!(
            config.call("fail", json!({})).await.unwrap_err(),
            "readable failure"
        );
        assert_eq!(
            config.call("echo", json!({"a":1})).await.unwrap()["arguments"]["a"],
            1
        );
    }
    #[tokio::test]
    async fn a_call_out_of_time_says_that_it_may_have_happened() {
        let (began, entered) = tokio::sync::oneshot::channel();
        let began = std::sync::Mutex::new(Some(began));
        let execute: Executor = Arc::new(move |_, _| {
            let _ = began.lock().unwrap().take().unwrap().send(());
            Box::pin(std::future::pending())
        });
        let lease = ToolLease::start(json!([{"name":"x"}]), execute, None)
            .await
            .unwrap();
        let config = lease.config().clone();
        let call = tokio::spawn(async move { config.call("x", json!({})).await });
        entered.await.unwrap();
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(CALL_SECONDS)).await;
        tokio::time::resume();
        assert_eq!(call.await.unwrap().unwrap_err(), UNKNOWN);
    }
    #[tokio::test(start_paused = true)]
    async fn a_call_that_never_began_is_not_said_to_have_happened() {
        let long = crate::computer::RUN_COMMAND;
        let (_revoke, revoked) = watch::channel(false);
        let tools = json!([{"name":long},{"name":"x"}]);
        let execute: Executor = Arc::new(|_, _| Box::pin(std::future::pending()));
        let turn = ActiveTurn::new(tools, execute, revoked.clone(), None);
        let state = Arc::new(Capability {
            token: String::new(),
            host: String::new(),
            shutdown: revoked,
            turn: TurnSource::Single(turn.clone()),
        });
        let ask = |name: &str| {
            let (name, arguments, id) = (name.to_owned(), Value::Null, None);
            let request = CallRequest {
                name,
                arguments,
                id,
            };
            let asked = call(
                State(state.clone()),
                axum::Extension(turn.clone()),
                Json(request),
            );
            async {
                let body = asked.await.into_body();
                let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
                serde_json::from_slice::<Value>(&body).unwrap()["error"].clone()
            }
        };
        let (running, waiting) = tokio::join!(ask(long), ask("x"));
        assert_eq!((running, waiting), (json!(UNKNOWN), json!(NOT_STARTED)));
    }
    #[tokio::test]
    async fn revocation_cancels_inflight_call() {
        let lease = ToolLease::start(json!([{"name":"x"}]), slow(), None)
            .await
            .unwrap();
        let config = lease.config().clone();
        let operation = tokio::spawn(async move { config.call("x", json!({})).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(lease);
        assert!(tokio::time::timeout(Duration::from_secs(2), operation)
            .await
            .unwrap()
            .unwrap()
            .is_err());
    }
    #[tokio::test]
    async fn a_tool_not_granted_to_the_run_never_reaches_the_executor() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let execute: Executor = Arc::new(move |_, _| {
            counted.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(json!({})) })
        });
        let lease = ToolLease::start(json!([]), execute, None).await.unwrap();
        assert!(lease
            .config()
            .call("routine_create", json!({}))
            .await
            .is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
    #[tokio::test]
    async fn stop_signal_revokes_before_lease_drop() {
        let lease = fixture_lease(None).await;
        let (tx, stop) = watch::channel(false);
        lease.revoke_on_stop(stop);
        tx.send(true).unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(lease.config().list().await.is_err());
    }
    #[test]
    fn endpoints_are_narrow() {
        for url in [
            "https://evil.test",
            "http://localhost:123",
            "http://127.0.0.1:123/?q=x",
            "http://127.0.0.3:41000",
            "http://127.0.0.2:41000/other",
            "http://127.0.0.1:123/other",
            "http://u:p@127.0.0.1:123",
        ] {
            assert!(validate_endpoint(url).is_err());
        }
        assert!(validate_endpoint("http://127.0.0.1:123").is_ok());
    }
    #[test]
    fn leases_must_match_the_generated_shape() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("l.json");
        for lease in [
            json!({"endpoint":"https://evil.test","token":"a".repeat(64)}),
            json!({"endpoint":"http://127.0.0.1:1","token":"short"}),
            json!({"token":"a".repeat(64)}),
        ] {
            std::fs::write(&path, lease.to_string()).unwrap();
            assert!(ProxyConfig::from_lease(&path).is_err());
        }
        assert!(ProxyConfig::from_lease(&d.path().join("missing")).is_err());
    }

    #[tokio::test]
    async fn warm_tool_lease_fails_closed_when_unarmed_and_disarms_on_guard_drop() {
        let dir = tempfile::tempdir().unwrap();
        let leases = dir.path().join("leases");
        let lease = WarmToolLease::start(&leases).await.unwrap();
        let lease_path = lease.lease_path().to_owned();
        assert!(lease_path.exists());
        assert!(lease_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("warm-") && n.ends_with(".json")));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&lease_path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let config = ProxyConfig::from_lease(&lease_path).unwrap();
        assert_eq!(config.token, lease.token());

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let post_status = |path: &str, body: Value| {
            let client = client.clone();
            let url = format!("{}{path}", config.endpoint);
            let token = config.token.clone();
            async move {
                client
                    .post(url)
                    .bearer_auth(token)
                    .json(&body)
                    .send()
                    .await
                    .unwrap()
                    .status()
            }
        };

        // Unarmed: /list and /call both fail closed with 403 Forbidden.
        assert_eq!(post_status("/list", json!({})).await, StatusCode::FORBIDDEN);
        assert_eq!(
            post_status("/call", json!({"name":"echo","arguments":{}})).await,
            StatusCode::FORBIDDEN
        );
        assert!(!lease.ask_permission("Bash", json!({})).await);

        // Armed via TurnGuard: /list, /call and ask_permission all succeed.
        let execute: Executor = Arc::new(|name, args| {
            Box::pin(async move {
                if name == crate::approvals::permission::TOOL {
                    return Ok(
                        json!({"behavior": if args["tool_name"] == "Bash" { "allow" } else { "deny" }}),
                    );
                }
                Ok(json!({"tool": name, "args": args}))
            })
        });
        let tools = json!([
            {"name": "echo"},
            {"name": crate::approvals::permission::TOOL}
        ]);
        let (stop_tx, stop_rx) = watch::channel(false);
        {
            let _guard = lease.arm(tools.clone(), execute.clone(), stop_rx.clone());
            assert_eq!(config.list().await.unwrap()[0]["name"], "echo");
            assert!(config.call("unlisted", json!({})).await.is_err());
            assert_eq!(
                config.call("echo", json!({"v": 1})).await.unwrap()["args"]["v"],
                1
            );
            assert!(lease.ask_permission("Bash", json!({"command": "ls"})).await);
            assert!(!lease.ask_permission("Files", json!({})).await);
        }

        // Immediately after TurnGuard drops: /list & /call return 403 Forbidden again.
        assert_eq!(post_status("/list", json!({})).await, StatusCode::FORBIDDEN);
        assert_eq!(
            post_status("/call", json!({"name":"echo","arguments":{}})).await,
            StatusCode::FORBIDDEN
        );
        assert!(!lease.ask_permission("Bash", json!({})).await);

        // Stop signal revokes an armed turn immediately before TurnGuard drops.
        {
            let _guard = lease.arm(tools, execute, stop_rx);
            assert_eq!(config.list().await.unwrap()[0]["name"], "echo");
            stop_tx.send(true).unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert_eq!(post_status("/list", json!({})).await, StatusCode::FORBIDDEN);
            assert_eq!(
                post_status("/call", json!({"name":"echo","arguments":{}})).await,
                StatusCode::FORBIDDEN
            );
        }

        // Dropping WarmToolLease removes the warm lease file cleanly.
        drop(lease);
        assert!(!lease_path.exists());
    }

    #[tokio::test]
    async fn acknowledge_tolerates_lock_contention_and_unix_socket_restart_blip() {
        let execute: Executor = Arc::new(|name, body| {
            assert_eq!(name, CHECKPOINT);
            Box::pin(async move {
                // Simulate >1s SQLite write-lock contention that previously timed out at 1s.
                tokio::time::sleep(Duration::from_millis(1350)).await;
                Ok(Value::Bool(body["received"].is_string()))
            })
        });
        let lease = ToolLease::start(json!([]), execute, None).await.unwrap();
        assert_eq!(
            lease.config().acknowledge("receipt-1", true).await,
            Some(true)
        );
        drop(lease);

        #[cfg(unix)]
        {
            let dir = tempfile::tempdir().unwrap();
            let input = dir.path().join(crate::hooks::TEAM_RUN_IN);
            std::fs::create_dir(&input).unwrap();
            let first_exec: Executor = Arc::new(|_, _| Box::pin(async { Ok(Value::Bool(true)) }));
            let first = ToolLease::start_sandboxed(
                json!([]),
                first_exec,
                Sandboxed {
                    dir: dir.path(),
                    token: None,
                },
            )
            .await
            .unwrap();
            let lease_file = first.file().unwrap().to_owned();
            let cfg = ProxyConfig::from_lease(&lease_file).unwrap();
            let saved_token = cfg.token.clone();
            // Simulate service restart: drop listener and remove socket briefly, then bring it back
            // after 2.2s (spanning a `post_unix` reconnect sleep within the 15s acknowledge budget).
            drop(first);
            let _ = std::fs::remove_file(input.join(TEAM_RUN_TOOLS));
            let dir_path = dir.path().to_owned();
            let restarter = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(450)).await;
                let second_exec: Executor = Arc::new(|name, body| {
                    assert_eq!(name, CHECKPOINT);
                    Box::pin(async move { Ok(Value::Bool(body["received"] == "receipt-unix")) })
                });
                ToolLease::start_sandboxed(
                    json!([]),
                    second_exec,
                    Sandboxed {
                        dir: &dir_path,
                        token: Some(saved_token),
                    },
                )
                .await
                .unwrap()
            });
            assert_eq!(cfg.acknowledge("receipt-unix", true).await, Some(true));
            let _restarted = restarter.await.unwrap();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sandboxed_call_outcome_is_cached_atomically_without_temp_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(crate::hooks::TEAM_RUN_IN)).unwrap();
        let runs = Arc::new(AtomicUsize::new(0));
        let counted = runs.clone();
        let execute: Executor = Arc::new(move |name, args| {
            let counted = counted.clone();
            Box::pin(async move {
                let n = counted.fetch_add(1, Ordering::SeqCst) + 1;
                Ok(json!({"tool": name, "n": n, "args": args}))
            })
        });
        let lease = ToolLease::start_sandboxed(
            json!([{"name": "deploy"}]),
            execute,
            Sandboxed {
                dir: dir.path(),
                token: None,
            },
        )
        .await
        .unwrap();
        let cfg = lease.config().clone();
        let call_id = uuid::Uuid::new_v4().to_string();
        let first = cfg
            .post(
                "/call",
                json!({"name": "deploy", "arguments": {"env": "staging"}, "id": call_id}),
            )
            .await
            .unwrap();
        assert_eq!(first["ok"], true);
        assert_eq!(first["result"]["n"], 1);

        // Repeat with the same call ID returns cached bytes without re-invoking the executor.
        let second = cfg
            .post(
                "/call",
                json!({"name": "deploy", "arguments": {"env": "staging"}, "id": call_id}),
            )
            .await
            .unwrap();
        assert_eq!(second, first);
        assert_eq!(runs.load(Ordering::SeqCst), 1);

        // Verify `calls/` holds only `<call_id>` with complete valid JSON and no leftover `.tmp-*` files.
        let entries: Vec<String> = std::fs::read_dir(dir.path().join("calls"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(entries, vec![call_id.clone()]);
        let cached: Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("calls").join(call_id)).unwrap())
                .unwrap();
        assert_eq!(cached, first);
    }

    #[tokio::test]
    async fn read_only_mcp_tools_run_concurrently_while_writes_are_serialized() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_read_concurrency = Arc::new(AtomicUsize::new(0));
        let write_overlap = Arc::new(AtomicUsize::new(0));
        let f_in = in_flight.clone();
        let f_max = max_read_concurrency.clone();
        let f_wo = write_overlap.clone();
        let execute: Executor = Arc::new(move |name, _args| {
            let f_in = f_in.clone();
            let f_max = f_max.clone();
            let f_wo = f_wo.clone();
            Box::pin(async move {
                let now = f_in.fetch_add(1, Ordering::SeqCst) + 1;
                if is_read_only_mcp_tool(&name) {
                    f_max.fetch_max(now, Ordering::SeqCst);
                } else if now > 1 {
                    f_wo.fetch_add(1, Ordering::SeqCst);
                }
                tokio::time::sleep(Duration::from_millis(80)).await;
                f_in.fetch_sub(1, Ordering::SeqCst);
                Ok(json!({"tool": name}))
            })
        });
        let lease = ToolLease::start(
            json!([
                {"name": "space_read"},
                {"name": "chat_search"},
                {"name": "island_list"},
                {"name": "space_write"}
            ]),
            execute,
            None,
        )
        .await
        .unwrap();
        let cfg = lease.config().clone();
        let (r1, r2, r3) = tokio::join!(
            cfg.call("space_read", json!({})),
            cfg.call("chat_search", json!({})),
            cfg.call("island_list", json!({})),
        );
        assert!(r1.is_ok() && r2.is_ok() && r3.is_ok());
        assert!(
            max_read_concurrency.load(Ordering::SeqCst) >= 2,
            "read-only MCP calls should execute concurrently"
        );

        let (w1, w2, r4) = tokio::join!(
            cfg.call("space_write", json!({})),
            cfg.call("space_write", json!({})),
            cfg.call("space_read", json!({})),
        );
        assert!(w1.is_ok() && w2.is_ok() && r4.is_ok());
        assert_eq!(
            write_overlap.load(Ordering::SeqCst),
            0,
            "mutating MCP calls must never overlap with any other call"
        );
    }
}
