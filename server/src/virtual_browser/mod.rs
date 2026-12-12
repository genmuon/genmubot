//! Zero-bundle-bloat isolated background browser (`VirtualSurface`) and Remote Screen Takeover.
//!
//! - Auto-detects an already-installed system Chromium-family browser (`detect_system_browser`)
//!   with `GENMUBOT_BROWSER_PATH` override — zero Chromium bundled into the installer.
//! - Runs a single shared headless browser process with per-bot isolated CDP `BrowserContext`s
//!   and persistent Vault-protected storage in `<data_dir>/browser-profiles/<bot_id>/` (`0700`).
//! - Arbitrates bot actions vs human Remote Screen Takeover via `TakeoverGuard`
//!   (`watch::Sender<bool>` + `tokio::sync::Mutex<()>`) mirroring `server/src/computer.rs`.
//! - Automatically shuts down the shared browser process after `IDLE_BROWSER_SECS` (180s) of
//!   inactivity while preserving per-bot login cookies on disk.

pub mod bridge;
pub mod cdp;
mod proxy;
pub mod types;

pub use cdp::{
    BotStorageSnapshot, CdpClient, CdpError, CdpSession, DomSummary, PageInfo, Viewport,
};
pub use types::{BoxFuture, SurfaceCmd, SurfaceReplyPayload};

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{watch, Mutex as AsyncMutex};
use tokio::task::AbortHandle;
use uuid::Uuid;

/// 3-minute idle timeout before the shared headless browser process is automatically terminated.
pub const IDLE_BROWSER_SECS: u64 = 180;
/// 30-second takeover lease watchdog so an abandoned or crashed client never blocks the bot.
pub const TAKEOVER_LEASE_SECS: u64 = 30;
/// Environment variable overriding system browser auto-detection.
pub const BROWSER_PATH_ENV: &str = "GENMUBOT_BROWSER_PATH";
const BROWSER_PROFILES_DIR: &str = "browser-profiles";
const SHARED_HOST_PROFILE: &str = "_shared_host";
const STORAGE_FILE_NAME: &str = "storage.json";
const BROWSER_LAUNCH_TIMEOUT: Duration = Duration::from_secs(15);
const PERSIST_STORAGE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SurfaceError {
    BrowserNotFound,
    BrowserLaunch(String),
    Cdp(CdpError),
    InvalidBotId(String),
    TakeoverActive,
    TakeoverRequired,
    Forbidden(String),
    NotFound(String),
    Io(String),
}

impl std::fmt::Display for SurfaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BrowserNotFound => write!(
                f,
                "no Chromium-based browser found (install Chrome/Edge/Brave/Chromium or set {BROWSER_PATH_ENV})"
            ),
            Self::BrowserLaunch(msg) => write!(f, "failed to launch headless browser: {msg}"),
            Self::Cdp(err) => write!(f, "{err}"),
            Self::InvalidBotId(id) => write!(f, "invalid bot id for browser profile: {id}"),
            Self::TakeoverActive => {
                write!(f, "human owner holds takeover control; bot action cancelled")
            }
            Self::TakeoverRequired => {
                write!(f, "takeover must be acquired before sending owner input")
            }
            Self::Forbidden(msg) => write!(f, "surface action forbidden: {msg}"),
            Self::NotFound(id) => write!(f, "surface not found: {id}"),
            Self::Io(msg) => write!(f, "surface storage I/O error: {msg}"),
        }
    }
}

impl std::error::Error for SurfaceError {}

impl From<CdpError> for SurfaceError {
    fn from(value: CdpError) -> Self {
        Self::Cdp(value)
    }
}

impl From<std::io::Error> for SurfaceError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value.to_string())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VirtualBrowserStatus {
    pub surface_id: String,
    pub bot_id: String,
    pub url: String,
    pub title: String,
    pub held: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceInfo {
    pub surface_id: String,
    pub bot_id: String,
    pub browser_context_id: String,
    pub target_id: String,
    pub held: bool,
}

/// Cached O(1) check for whether a system Chromium-family browser is installed on this host.
pub fn browser_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| detect_system_browser().is_some())
}

/// Detects an already-installed system Chromium-family browser (Chrome, Edge, Brave, Chromium)
/// with `GENMUBOT_BROWSER_PATH` override. Never bundles Chromium into the installer.
pub fn detect_system_browser() -> Option<PathBuf> {
    let env_override = std::env::var(BROWSER_PATH_ENV).ok();
    detect_system_browser_with_override(env_override.as_deref())
}

/// Deterministic helper for browser detection with an explicit override path (testable without
/// mutating process-global environment variables).
pub fn detect_system_browser_with_override(override_path: Option<&str>) -> Option<PathBuf> {
    if let Some(raw) = override_path.map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = PathBuf::from(raw);
        if candidate.is_file() {
            return Some(candidate);
        }
        return None;
    }
    detect_platform_browser()
}

#[cfg(target_os = "macos")]
fn detect_platform_browser() -> Option<PathBuf> {
    const MAC_CANDIDATES: &[&str] = &[
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
    ];
    for candidate in MAC_CANDIDATES {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let home_dir = PathBuf::from(home);
        for candidate in MAC_CANDIDATES {
            let rel = candidate.trim_start_matches('/');
            let path = home_dir.join(rel);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    find_in_path(&[
        "google-chrome",
        "chromium",
        "chromium-browser",
        "brave-browser",
    ])
}

#[cfg(target_os = "linux")]
fn detect_platform_browser() -> Option<PathBuf> {
    const LINUX_NAMES: &[&str] = &[
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "brave-browser",
        "microsoft-edge",
        "microsoft-edge-stable",
    ];
    if let Some(found) = find_in_path(LINUX_NAMES) {
        return Some(found);
    }
    const EXTRA_DIRS: &[&str] = &["/usr/bin", "/usr/local/bin", "/snap/bin"];
    for dir in EXTRA_DIRS {
        for name in LINUX_NAMES {
            let path = Path::new(dir).join(name);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn detect_platform_browser() -> Option<PathBuf> {
    const WIN_REL: &[&str] = &[
        r"Google\Chrome\Application\chrome.exe",
        r"Microsoft\Edge\Application\msedge.exe",
        r"BraveSoftware\Brave-Browser\Application\brave.exe",
        r"Chromium\Application\chrome.exe",
    ];
    for env_key in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
        if let Ok(base) = std::env::var(env_key) {
            let base_dir = PathBuf::from(base);
            for rel in WIN_REL {
                let path = base_dir.join(rel);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
    }
    find_in_path(&["chrome.exe", "msedge.exe", "brave.exe"])
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn detect_platform_browser() -> Option<PathBuf> {
    find_in_path(&["google-chrome", "chromium", "chromium-browser"])
}

fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = crate::service::resolved_path()?;
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Per-surface takeover arbitrator mirroring Genmubot's `computer::Control` invariants:
///
/// - `held` (`watch::Sender<bool>`) signals immediate preemption of any in-flight bot action when
///   the human clicks Takeover (`AcquireTakeover`).
/// - `turn` (`tokio::sync::Mutex<()>`) serializes actions so owner inputs and bot actions never
///   interleave, and owner inputs are rejected unless `held == true`.
pub struct TakeoverGuard {
    held: watch::Sender<bool>,
    turn: AsyncMutex<()>,
}

impl Default for TakeoverGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl TakeoverGuard {
    pub fn new() -> Self {
        let (held, _rx) = watch::channel(false);
        Self {
            held,
            turn: AsyncMutex::new(()),
        }
    }

    pub fn is_held(&self) -> bool {
        *self.held.borrow()
    }

    /// Grants exclusive control to the human owner and immediately wakes all subscribers so any
    /// in-flight bot action cancels.
    pub fn acquire(&self) -> bool {
        let mut changed = false;
        self.held.send_if_modified(|val| {
            if !*val {
                *val = true;
                changed = true;
                true
            } else {
                false
            }
        });
        changed
    }

    /// Releases human takeover and returns control to the bot.
    pub fn release(&self) -> bool {
        let mut changed = false;
        self.held.send_if_modified(|val| {
            if *val {
                *val = false;
                changed = true;
                true
            } else {
                false
            }
        });
        changed
    }

    /// Executes a bot-initiated surface action. Immediately fails if takeover is active and
    /// preempts mid-flight if the human clicks Takeover while the action is queued or running.
    pub async fn run_bot_action<F, T>(&self, fut: F) -> Result<T, SurfaceError>
    where
        F: std::future::Future<Output = Result<T, SurfaceError>>,
    {
        let mut changed = self.held.subscribe();
        if *changed.borrow() {
            return Err(SurfaceError::TakeoverActive);
        }
        let queued = changed.clone();
        let operation = async {
            let _turn = self.turn.lock().await;
            if *self.held.borrow() || queued.has_changed().unwrap_or(true) {
                return Err(SurfaceError::TakeoverActive);
            }
            fut.await
        };
        tokio::select! {
            biased;
            _ = changed.changed() => Err(SurfaceError::TakeoverActive),
            result = operation => result,
        }
    }

    /// Executes a human owner input action. Rejected unless `held == true`, and serialized with
    /// `turn` so owner input never crosses a bot action.
    pub async fn run_owner_input<F, T>(&self, fut: F) -> Result<T, SurfaceError>
    where
        F: std::future::Future<Output = Result<T, SurfaceError>>,
    {
        let changed = self.held.subscribe();
        let _turn = self.turn.lock().await;
        let held = *self.held.borrow();
        if !held || changed.has_changed().unwrap_or(true) {
            return Err(SurfaceError::TakeoverRequired);
        }
        fut.await
    }
}

/// Unified trait for background virtual browser surfaces and Remote Screen Takeover.
pub trait SurfaceProvider: Send + Sync {
    #[cfg(test)]
    fn ensure_surface(
        &self,
        bot_id: &str,
        surface_id: &str,
    ) -> BoxFuture<'_, Result<SurfaceInfo, SurfaceError>>;

    fn execute_bot_command(
        &self,
        bot_id: &str,
        surface_id: &str,
        command: SurfaceCmd,
    ) -> BoxFuture<'_, Result<SurfaceReplyPayload, SurfaceError>>;

    fn execute_owner_command(
        &self,
        bot_id: &str,
        surface_id: &str,
        command: SurfaceCmd,
    ) -> BoxFuture<'_, Result<SurfaceReplyPayload, SurfaceError>>;

    fn get_dom_summary(
        &self,
        bot_id: &str,
        surface_id: &str,
    ) -> BoxFuture<'_, Result<DomSummary, SurfaceError>>;

    #[cfg(test)]
    fn is_takeover_held(&self, surface_id: &str) -> bool;

    #[cfg(test)]
    fn close_surface(&self, surface_id: &str) -> BoxFuture<'_, Result<(), SurfaceError>>;

    fn shutdown(&self) -> BoxFuture<'_, ()>;
}

#[derive(Clone, Debug)]
enum BrowserBackend {
    System {
        browser_path: Option<PathBuf>,
    },
    #[cfg(test)]
    RemoteCdp {
        ws_url: String,
    },
}

#[derive(Clone, Debug)]
pub struct VirtualSurfaceConfig {
    pub data_dir: PathBuf,
    pub idle_timeout: Duration,
    pub takeover_lease: Duration,
    pub viewport: Viewport,
    backend: BrowserBackend,
}

impl VirtualSurfaceConfig {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            idle_timeout: Duration::from_secs(IDLE_BROWSER_SECS),
            takeover_lease: Duration::from_secs(TAKEOVER_LEASE_SECS),
            viewport: Viewport::default(),
            backend: BrowserBackend::System { browser_path: None },
        }
    }

    #[cfg(test)]
    pub fn with_cdp_endpoint(mut self, ws_url: impl Into<String>) -> Self {
        self.backend = BrowserBackend::RemoteCdp {
            ws_url: ws_url.into(),
        };
        self
    }

    #[cfg(test)]
    pub fn with_idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = timeout;
        self
    }

    #[cfg(test)]
    pub fn with_takeover_lease(mut self, lease: Duration) -> Self {
        self.takeover_lease = lease;
        self
    }
}

struct SharedBrowserHost {
    generation: u64,
    client: Arc<CdpClient>,
    child: Option<Child>,
    proxy: Option<proxy::EgressProxy>,
}

struct SurfaceEntry {
    bot_id: String,
    surface_id: String,
    session: CdpSession,
    guard: Arc<TakeoverGuard>,
    page: Mutex<PageInfo>,
    last_owner_seen: Mutex<Instant>,
    lease_gen: AtomicU64,
    acquire_gen: AtomicU64,
}

impl SurfaceEntry {
    fn touch_owner(&self) {
        let mut last_seen = self
            .last_owner_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *last_seen = Instant::now();
        self.lease_gen.fetch_add(1, Ordering::SeqCst);
    }

    fn acquire_takeover(&self) {
        let mut last_seen = self
            .last_owner_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *last_seen = Instant::now();
        self.lease_gen.fetch_add(1, Ordering::SeqCst);
        self.acquire_gen.fetch_add(1, Ordering::SeqCst);
        self.guard.acquire();
    }

    fn snapshot_expired_lease(&self, takeover_lease: Duration) -> Option<u64> {
        let last_seen = self
            .last_owner_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.guard.is_held() && last_seen.elapsed() >= takeover_lease {
            Some(self.lease_gen.load(Ordering::SeqCst))
        } else {
            None
        }
    }

    fn release_if_expired(&self, expected_lease_gen: u64, takeover_lease: Duration) -> bool {
        let last_seen = self
            .last_owner_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.lease_gen.load(Ordering::SeqCst) == expected_lease_gen
            && self.guard.is_held()
            && last_seen.elapsed() >= takeover_lease
        {
            self.guard.release()
        } else {
            false
        }
    }

    fn snapshot_acquire_gen(&self) -> u64 {
        let _last_seen = self
            .last_owner_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.acquire_gen.load(Ordering::SeqCst)
    }

    fn release_if_acquire_gen(&self, expected_acquire_gen: u64) {
        let _last_seen = self
            .last_owner_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.acquire_gen.load(Ordering::SeqCst) == expected_acquire_gen {
            self.guard.release();
        }
    }

    fn update_page(&self, info: PageInfo) {
        *self.page.lock().unwrap_or_else(|e| e.into_inner()) = info;
    }

    fn update_url_title(&self, url: String, title: String) {
        let mut page = self.page.lock().unwrap_or_else(|e| e.into_inner());
        page.url = url;
        page.title = title;
    }

    fn status(&self) -> VirtualBrowserStatus {
        let page = self.page.lock().unwrap_or_else(|e| e.into_inner()).clone();
        VirtualBrowserStatus {
            surface_id: self.surface_id.clone(),
            bot_id: self.bot_id.clone(),
            url: page.url,
            title: page.title,
            held: self.guard.is_held(),
            can_go_back: page.can_go_back,
            can_go_forward: page.can_go_forward,
        }
    }
}

struct ActivityGuard {
    inner: Arc<VirtualSurfaceInner>,
}

impl ActivityGuard {
    fn enter(inner: Arc<VirtualSurfaceInner>) -> Self {
        inner.active_ops.fetch_add(1, Ordering::SeqCst);
        inner.touch_activity();
        Self { inner }
    }
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        self.inner.touch_activity();
        self.inner.active_ops.fetch_sub(1, Ordering::SeqCst);
    }
}

struct VirtualSurfaceInner {
    config: VirtualSurfaceConfig,
    host_lock: AsyncMutex<()>,
    host: Mutex<Option<SharedBrowserHost>>,
    host_gen: AtomicU64,
    surfaces: Mutex<HashMap<String, Arc<SurfaceEntry>>>,
    active_ops: AtomicUsize,
    last_activity: Mutex<Instant>,
    reaper: Mutex<Option<AbortHandle>>,
    reaper_running: AtomicBool,
}

impl VirtualSurfaceInner {
    fn touch_activity(&self) {
        *self.last_activity.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    fn ensure_reaper_started(self: &Arc<Self>) {
        let mut reaper = self.reaper.lock().unwrap_or_else(|e| e.into_inner());
        if self.reaper_running.load(Ordering::Acquire) {
            return;
        }
        if let Some(handle) = spawn_idle_reaper(
            Arc::downgrade(self),
            self.config.idle_timeout,
            self.config.takeover_lease,
        ) {
            self.reaper_running.store(true, Ordering::Release);
            *reaper = Some(handle);
        }
    }

    /// Exits the idle reaper task once no browser host is running, synchronized under `reaper`
    /// so a concurrent `ensure_host_client` + `ensure_reaper_started` can never lose its reaper.
    fn finish_reaper_if_idle(&self) -> bool {
        let mut reaper = self.reaper.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_browser_running() {
            return false;
        }
        *reaper = None;
        self.reaper_running.store(false, Ordering::Release);
        true
    }

    fn is_browser_running(&self) -> bool {
        let guard = self.host.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().is_some_and(|host| !host.client.is_closed())
    }

    fn any_takeover_held(&self) -> bool {
        self.surfaces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|entry| entry.guard.is_held())
    }

    fn bot_profile_dir(&self, bot_id: &str) -> Result<PathBuf, SurfaceError> {
        validate_bot_id(bot_id)?;
        Ok(self.config.data_dir.join(BROWSER_PROFILES_DIR).join(bot_id))
    }

    fn shared_host_dir(&self) -> PathBuf {
        self.config
            .data_dir
            .join(BROWSER_PROFILES_DIR)
            .join(SHARED_HOST_PROFILE)
    }

    async fn ensure_host_client(self: &Arc<Self>) -> Result<(Arc<CdpClient>, u64), SurfaceError> {
        {
            let guard = self.host.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((client, generation)) = guard
                .as_ref()
                .filter(|host| !host.client.is_closed())
                .map(|host| (host.client.clone(), host.generation))
            {
                drop(guard);
                self.ensure_reaper_started();
                return Ok((client, generation));
            }
        }

        let _lock = self.host_lock.lock().await;
        {
            let guard = self.host.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((client, generation)) = guard
                .as_ref()
                .filter(|host| !host.client.is_closed())
                .map(|host| (host.client.clone(), host.generation))
            {
                drop(guard);
                self.ensure_reaper_started();
                return Ok((client, generation));
            }
        }

        // Advance host generation before clearing stale entries so any in-flight surface creator
        // bound to the previous dead client cannot poison `surfaces` after reconnect.
        let new_generation = self.host_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.surfaces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();

        // Reap any replaced dead SharedBrowserHost child process and shut down its egress proxy.
        let old_host = self.host.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut old_host) = old_host {
            old_host.client.close();
            if let Some(mut child) = old_host.child.take() {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
            }
            if let Some(mut proxy) = old_host.proxy.take() {
                proxy.shutdown();
            }
        }

        let new_host = match &self.config.backend {
            #[cfg(test)]
            BrowserBackend::RemoteCdp { ws_url } => {
                let client = Arc::new(CdpClient::connect(ws_url).await?);
                SharedBrowserHost {
                    generation: new_generation,
                    client,
                    child: None,
                    proxy: None,
                }
            }
            BrowserBackend::System { browser_path } => {
                let binary = browser_path
                    .clone()
                    .or_else(detect_system_browser)
                    .ok_or(SurfaceError::BrowserNotFound)?;
                let user_data_dir = self.shared_host_dir();
                ensure_private_dir(&user_data_dir)?;
                launch_shared_browser(
                    &binary,
                    &user_data_dir,
                    self.config.viewport,
                    new_generation,
                )
                .await?
            }
        };

        let client = new_host.client.clone();
        *self.host.lock().unwrap_or_else(|e| e.into_inner()) = Some(new_host);
        self.touch_activity();
        self.ensure_reaper_started();
        Ok((client, new_generation))
    }

    async fn ensure_surface_entry(
        self: &Arc<Self>,
        bot_id: &str,
        surface_id: &str,
    ) -> Result<Arc<SurfaceEntry>, SurfaceError> {
        validate_bot_id(bot_id)?;
        if surface_id.trim().is_empty() {
            return Err(SurfaceError::NotFound("surface_id cannot be empty".into()));
        }

        let (client, host_gen) = self.ensure_host_client().await?;
        {
            let surfaces = self.surfaces.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = surfaces.get(surface_id) {
                if entry.bot_id != bot_id {
                    return Err(SurfaceError::Forbidden(format!(
                        "surface {surface_id} belongs to another bot"
                    )));
                }
                return Ok(entry.clone());
            }
        }

        // Prepare private per-bot profile storage directory (0700 on Unix).
        let profile_dir = self.bot_profile_dir(bot_id)?;
        ensure_private_dir(&profile_dir)?;

        // Create an isolated BrowserContext and page target on the shared browser process.
        let browser_context_id = client.create_browser_context().await?;
        let target_id = match client
            .create_target("about:blank", &browser_context_id, self.config.viewport)
            .await
        {
            Ok(id) => id,
            Err(err) => {
                let _ = client.dispose_browser_context(&browser_context_id).await;
                return Err(err.into());
            }
        };
        let session_id = match client.attach_to_target(&target_id).await {
            Ok(id) => id,
            Err(err) => {
                let _ = client.close_target(&target_id).await;
                let _ = client.dispose_browser_context(&browser_context_id).await;
                return Err(err.into());
            }
        };

        let session = CdpSession::new(
            client.clone(),
            browser_context_id,
            target_id,
            session_id,
            self.config.viewport,
        );
        if let Err(err) = session.init_page().await {
            let _ = session.close().await;
            return Err(err.into());
        }

        // Restore persisted login cookies/storage if present on disk.
        match load_bot_storage(&profile_dir) {
            Ok(Some(snapshot)) => {
                let _ = session.restore_storage(&snapshot).await;
            }
            Ok(None) => {}
            Err(err) => {
                let _ = session.close().await;
                return Err(err);
            }
        }

        let entry = Arc::new(SurfaceEntry {
            bot_id: bot_id.to_owned(),
            surface_id: surface_id.to_owned(),
            session,
            guard: Arc::new(TakeoverGuard::new()),
            page: Mutex::new(PageInfo {
                url: "about:blank".into(),
                ..PageInfo::default()
            }),
            last_owner_seen: Mutex::new(Instant::now()),
            lease_gen: AtomicU64::new(0),
            acquire_gen: AtomicU64::new(0),
        });

        enum InsertOutcome {
            Inserted(Arc<SurfaceEntry>),
            Existing(Arc<SurfaceEntry>),
            Forbidden,
            StaleHost,
        }

        let outcome = {
            let mut surfaces = self.surfaces.lock().unwrap_or_else(|e| e.into_inner());
            if client.is_closed() || self.host_gen.load(Ordering::SeqCst) != host_gen {
                InsertOutcome::StaleHost
            } else if let Some(existing) = surfaces.get(surface_id) {
                if existing.bot_id != bot_id {
                    InsertOutcome::Forbidden
                } else {
                    InsertOutcome::Existing(existing.clone())
                }
            } else {
                surfaces.insert(surface_id.to_owned(), entry.clone());
                InsertOutcome::Inserted(entry.clone())
            }
        };

        match outcome {
            InsertOutcome::Inserted(inserted) => Ok(inserted),
            InsertOutcome::Existing(existing) => {
                let _ = entry.session.close().await;
                Ok(existing)
            }
            InsertOutcome::Forbidden => {
                let _ = entry.session.close().await;
                Err(SurfaceError::Forbidden(format!(
                    "surface {surface_id} belongs to another bot"
                )))
            }
            InsertOutcome::StaleHost => {
                let _ = entry.session.close().await;
                Err(SurfaceError::Cdp(CdpError::Closed))
            }
        }
    }

    fn existing_surface_entry(
        &self,
        bot_id: &str,
        surface_id: &str,
    ) -> Result<Option<Arc<SurfaceEntry>>, SurfaceError> {
        validate_bot_id(bot_id)?;
        if !self.is_browser_running() {
            return Ok(None);
        }
        let surfaces = self.surfaces.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = surfaces.get(surface_id) else {
            return Ok(None);
        };
        if entry.bot_id != bot_id {
            return Err(SurfaceError::Forbidden(format!(
                "surface {surface_id} belongs to another bot"
            )));
        }
        Ok(Some(entry.clone()))
    }

    async fn persist_entry_storage(&self, entry: &SurfaceEntry) -> Result<(), SurfaceError> {
        let profile_dir = self.bot_profile_dir(&entry.bot_id)?;
        ensure_private_dir(&profile_dir)?;
        let snapshot = entry.session.export_storage().await?;
        save_bot_storage(&profile_dir, &snapshot)
    }

    async fn close_surface_entry(
        &self,
        surface_id: &str,
        expected_bot_id: Option<&str>,
        reject_if_held: bool,
    ) -> Result<(), SurfaceError> {
        let removed = {
            let mut surfaces = self.surfaces.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = surfaces.get(surface_id) {
                if let Some(bot_id) = expected_bot_id {
                    if existing.bot_id != bot_id {
                        return Err(SurfaceError::Forbidden(format!(
                            "surface {surface_id} belongs to another bot"
                        )));
                    }
                }
                if reject_if_held && existing.guard.is_held() {
                    return Err(SurfaceError::TakeoverActive);
                }
            }
            surfaces.remove(surface_id)
        };
        let Some(entry) = removed else {
            return Ok(());
        };
        let _ =
            tokio::time::timeout(PERSIST_STORAGE_TIMEOUT, self.persist_entry_storage(&entry)).await;
        let _ = entry.session.close().await;
        Ok(())
    }

    async fn shutdown_host(&self) {
        let _lock = self.host_lock.lock().await;
        // Bump host generation before draining so concurrent creators cannot insert stale entries.
        self.host_gen.fetch_add(1, Ordering::SeqCst);
        let entries: Vec<Arc<SurfaceEntry>> = self
            .surfaces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, entry)| entry)
            .collect();

        for entry in entries {
            let _ =
                tokio::time::timeout(PERSIST_STORAGE_TIMEOUT, self.persist_entry_storage(&entry))
                    .await;
            let _ = entry.session.close().await;
        }

        let host = self.host.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut host) = host {
            host.client.close();
            if let Some(mut child) = host.child.take() {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
            }
            if let Some(mut proxy) = host.proxy.take() {
                proxy.shutdown();
            }
        }
    }

    async fn reap_expired_takeovers(&self) {
        if self.config.takeover_lease.is_zero() {
            return;
        }
        let expired: Vec<(Arc<SurfaceEntry>, u64)> = {
            let surfaces = self.surfaces.lock().unwrap_or_else(|e| e.into_inner());
            surfaces
                .values()
                .filter_map(|entry| {
                    entry
                        .snapshot_expired_lease(self.config.takeover_lease)
                        .map(|lease_gen| (entry.clone(), lease_gen))
                })
                .collect()
        };
        for (entry, expected_gen) in expired {
            if entry.snapshot_expired_lease(self.config.takeover_lease) != Some(expected_gen) {
                continue;
            }
            let _ =
                tokio::time::timeout(PERSIST_STORAGE_TIMEOUT, self.persist_entry_storage(&entry))
                    .await;
            if entry.release_if_expired(expected_gen, self.config.takeover_lease) {
                self.touch_activity();
            }
        }
    }

    async fn maybe_reap_idle(&self) {
        if !self.is_browser_running() {
            return;
        }
        self.reap_expired_takeovers().await;
        if self.active_ops.load(Ordering::SeqCst) > 0 || self.any_takeover_held() {
            return;
        }
        let elapsed = self
            .last_activity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed();
        if !self.config.idle_timeout.is_zero() && elapsed >= self.config.idle_timeout {
            self.shutdown_host().await;
        }
    }
}

/// Manages a single shared headless system browser with per-bot isolated `BrowserContext`s,
/// Vault-protected persistent storage, Takeover arbitration, and 3-minute idle auto-shutdown.
pub struct VirtualSurfaceManager {
    inner: Arc<VirtualSurfaceInner>,
}

impl VirtualSurfaceManager {
    pub fn new(config: VirtualSurfaceConfig) -> Self {
        let inner = Arc::new(VirtualSurfaceInner {
            config,
            host_lock: AsyncMutex::new(()),
            host: Mutex::new(None),
            host_gen: AtomicU64::new(0),
            surfaces: Mutex::new(HashMap::new()),
            active_ops: AtomicUsize::new(0),
            last_activity: Mutex::new(Instant::now()),
            reaper: Mutex::new(None),
            reaper_running: AtomicBool::new(false),
        });

        Self { inner }
    }

    /// Creates a manager backed by the detected system browser with the default 3-minute idle
    /// auto-shutdown (`IDLE_BROWSER_SECS = 180`).
    pub fn with_data_dir(data_dir: impl Into<PathBuf>) -> Self {
        Self::new(VirtualSurfaceConfig::new(data_dir))
    }

    /// Gracefully persists per-bot browser cookies and shuts down the shared headless browser.
    pub async fn shutdown_all(&self) {
        SurfaceProvider::shutdown(self).await;
    }

    /// Returns the cached status of a bot's active virtual browser surface without ever lazily
    /// spawning Chromium.
    pub fn status_for(&self, bot_id: &str) -> Option<VirtualBrowserStatus> {
        if !self.inner.is_browser_running() {
            return None;
        }
        let surface_id = bridge::surface_id_for(bot_id);
        let surfaces = self
            .inner
            .surfaces
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        surfaces
            .get(&surface_id)
            .or_else(|| surfaces.values().find(|entry| entry.bot_id == bot_id))
            .map(|entry| entry.status())
    }

    /// Lists all active virtual browser surfaces sorted by `bot_id` without ever spawning Chromium.
    pub fn active_statuses(&self) -> Vec<(String, VirtualBrowserStatus)> {
        if !self.inner.is_browser_running() {
            return Vec::new();
        }
        let surfaces = self
            .inner
            .surfaces
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<(String, VirtualBrowserStatus)> = surfaces
            .values()
            .map(|entry| (entry.bot_id.clone(), entry.status()))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Refreshes the takeover lease heartbeat for `bot_id`'s active surface, if any.
    pub fn touch_owner(&self, bot_id: &str) {
        let surface_id = bridge::surface_id_for(bot_id);
        let surfaces = self
            .inner
            .surfaces
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = surfaces
            .get(&surface_id)
            .or_else(|| surfaces.values().find(|entry| entry.bot_id == bot_id))
        {
            entry.touch_owner();
        }
    }

    /// Creates a manager attached to a direct CDP WebSocket URL (for local mock CDP tests).
    #[cfg(test)]
    pub fn with_cdp_endpoint(
        data_dir: impl Into<PathBuf>,
        ws_url: impl Into<String>,
        idle_timeout: Duration,
    ) -> Self {
        Self::new(
            VirtualSurfaceConfig::new(data_dir)
                .with_cdp_endpoint(ws_url)
                .with_idle_timeout(idle_timeout),
        )
    }

    #[cfg(test)]
    pub fn is_browser_running(&self) -> bool {
        self.inner.is_browser_running()
    }

    #[cfg(test)]
    pub fn active_surface_count(&self) -> usize {
        self.inner
            .surfaces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    #[cfg(test)]
    pub fn bot_profile_dir(&self, bot_id: &str) -> Result<PathBuf, SurfaceError> {
        self.inner.bot_profile_dir(bot_id)
    }
}

impl Drop for VirtualSurfaceManager {
    fn drop(&mut self) {
        if let Some(handle) = self
            .inner
            .reaper
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            self.inner.reaper_running.store(false, Ordering::Release);
            handle.abort();
        }
        if let Some(mut host) = self
            .inner
            .host
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            host.client.close();
            if let Some(mut child) = host.child.take() {
                let _ = child.start_kill();
            }
            if let Some(mut proxy) = host.proxy.take() {
                proxy.shutdown();
            }
        }
    }
}

impl SurfaceProvider for VirtualSurfaceManager {
    #[cfg(test)]
    fn ensure_surface(
        &self,
        bot_id: &str,
        surface_id: &str,
    ) -> BoxFuture<'_, Result<SurfaceInfo, SurfaceError>> {
        let bot_id = bot_id.to_owned();
        let surface_id = surface_id.to_owned();
        Box::pin(async move {
            let _activity = ActivityGuard::enter(self.inner.clone());
            let entry = self
                .inner
                .ensure_surface_entry(&bot_id, &surface_id)
                .await?;
            Ok(SurfaceInfo {
                surface_id: entry.surface_id.clone(),
                bot_id: entry.bot_id.clone(),
                browser_context_id: entry.session.browser_context_id().to_owned(),
                target_id: entry.session.target_id().to_owned(),
                held: entry.guard.is_held(),
            })
        })
    }

    fn execute_bot_command(
        &self,
        bot_id: &str,
        surface_id: &str,
        command: SurfaceCmd,
    ) -> BoxFuture<'_, Result<SurfaceReplyPayload, SurfaceError>> {
        let bot_id = bot_id.to_owned();
        let surface_id = surface_id.to_owned();
        Box::pin(async move {
            let _activity = ActivityGuard::enter(self.inner.clone());
            match command {
                SurfaceCmd::AcquireTakeover | SurfaceCmd::ReleaseTakeover => {
                    return Err(SurfaceError::Forbidden(
                        "bots cannot acquire or release human takeover".into(),
                    ));
                }
                SurfaceCmd::Close => {
                    self.inner
                        .close_surface_entry(&surface_id, Some(&bot_id), true)
                        .await?;
                    return Ok(SurfaceReplyPayload::Ack {
                        url: None,
                        title: None,
                    });
                }
                _ => {}
            }

            let entry = self
                .inner
                .ensure_surface_entry(&bot_id, &surface_id)
                .await?;
            let entry_for_op = entry.clone();
            entry
                .guard
                .run_bot_action(async move {
                    match command {
                        SurfaceCmd::Navigate { url } => {
                            let nav = entry_for_op.session.navigate(&url).await?;
                            entry_for_op.update_page(PageInfo {
                                url: nav.url.clone(),
                                title: nav.title.clone().unwrap_or_default(),
                                can_go_back: nav.can_go_back,
                                can_go_forward: nav.can_go_forward,
                            });
                            Ok(SurfaceReplyPayload::Ack {
                                url: Some(nav.url),
                                title: nav.title,
                            })
                        }
                        SurfaceCmd::Back => {
                            let info = entry_for_op.session.go_back().await?;
                            entry_for_op.update_page(info.clone());
                            Ok(SurfaceReplyPayload::Ack {
                                url: Some(info.url),
                                title: (!info.title.is_empty()).then_some(info.title),
                            })
                        }
                        SurfaceCmd::Forward => {
                            let info = entry_for_op.session.go_forward().await?;
                            entry_for_op.update_page(info.clone());
                            Ok(SurfaceReplyPayload::Ack {
                                url: Some(info.url),
                                title: (!info.title.is_empty()).then_some(info.title),
                            })
                        }
                        SurfaceCmd::Reload => {
                            let info = entry_for_op.session.reload().await?;
                            entry_for_op.update_page(info.clone());
                            Ok(SurfaceReplyPayload::Ack {
                                url: Some(info.url),
                                title: (!info.title.is_empty()).then_some(info.title),
                            })
                        }
                        SurfaceCmd::Screenshot { seen_mark } => {
                            let shot = entry_for_op
                                .session
                                .screenshot_jpeg(seen_mark.as_deref())
                                .await?;
                            entry_for_op.update_page(shot.page_info);
                            Ok(SurfaceReplyPayload::Screenshot {
                                mark: shot.mark,
                                jpeg_base64: shot.jpeg_base64,
                            })
                        }
                        SurfaceCmd::Input { input } => {
                            entry_for_op.session.dispatch_input(&input).await?;
                            Ok(SurfaceReplyPayload::Ack {
                                url: None,
                                title: None,
                            })
                        }
                        SurfaceCmd::AcquireTakeover
                        | SurfaceCmd::ReleaseTakeover
                        | SurfaceCmd::Close => unreachable!(),
                    }
                })
                .await
        })
    }

    fn execute_owner_command(
        &self,
        bot_id: &str,
        surface_id: &str,
        command: SurfaceCmd,
    ) -> BoxFuture<'_, Result<SurfaceReplyPayload, SurfaceError>> {
        let bot_id = bot_id.to_owned();
        let surface_id = surface_id.to_owned();
        Box::pin(async move {
            let _activity = ActivityGuard::enter(self.inner.clone());
            match command {
                SurfaceCmd::Close => {
                    self.inner
                        .close_surface_entry(&surface_id, Some(&bot_id), false)
                        .await?;
                    return Ok(SurfaceReplyPayload::Ack {
                        url: None,
                        title: None,
                    });
                }
                SurfaceCmd::ReleaseTakeover => {
                    let Some(entry) = self.inner.existing_surface_entry(&bot_id, &surface_id)?
                    else {
                        return Ok(SurfaceReplyPayload::TakeoverState { held: false });
                    };
                    let acquire_gen = entry.snapshot_acquire_gen();
                    // Persist cookies/storage produced during human login before handing back to bot.
                    let _ = tokio::time::timeout(
                        PERSIST_STORAGE_TIMEOUT,
                        self.inner.persist_entry_storage(&entry),
                    )
                    .await;
                    entry.release_if_acquire_gen(acquire_gen);
                    return Ok(SurfaceReplyPayload::TakeoverState {
                        held: entry.guard.is_held(),
                    });
                }
                SurfaceCmd::Screenshot { seen_mark } => {
                    let Some(entry) = self.inner.existing_surface_entry(&bot_id, &surface_id)?
                    else {
                        return Err(SurfaceError::NotFound(surface_id));
                    };
                    entry.touch_owner();
                    let shot = entry.session.screenshot_jpeg(seen_mark.as_deref()).await?;
                    entry.update_page(shot.page_info);
                    return Ok(SurfaceReplyPayload::Screenshot {
                        mark: shot.mark,
                        jpeg_base64: shot.jpeg_base64,
                    });
                }
                SurfaceCmd::Input { .. }
                | SurfaceCmd::Navigate { .. }
                | SurfaceCmd::Back
                | SurfaceCmd::Forward
                | SurfaceCmd::Reload => {
                    let Some(entry) = self.inner.existing_surface_entry(&bot_id, &surface_id)?
                    else {
                        return Err(SurfaceError::TakeoverRequired);
                    };
                    entry.touch_owner();
                    let entry_for_op = entry.clone();
                    return entry
                        .guard
                        .run_owner_input(async move {
                            match command {
                                SurfaceCmd::Input { input } => {
                                    entry_for_op.session.dispatch_input(&input).await?;
                                    Ok(SurfaceReplyPayload::Ack {
                                        url: None,
                                        title: None,
                                    })
                                }
                                SurfaceCmd::Navigate { url } => {
                                    let nav = entry_for_op.session.navigate(&url).await?;
                                    entry_for_op.update_page(PageInfo {
                                        url: nav.url.clone(),
                                        title: nav.title.clone().unwrap_or_default(),
                                        can_go_back: nav.can_go_back,
                                        can_go_forward: nav.can_go_forward,
                                    });
                                    Ok(SurfaceReplyPayload::Ack {
                                        url: Some(nav.url),
                                        title: nav.title,
                                    })
                                }
                                SurfaceCmd::Back => {
                                    let info = entry_for_op.session.go_back().await?;
                                    entry_for_op.update_page(info.clone());
                                    Ok(SurfaceReplyPayload::Ack {
                                        url: Some(info.url),
                                        title: (!info.title.is_empty()).then_some(info.title),
                                    })
                                }
                                SurfaceCmd::Forward => {
                                    let info = entry_for_op.session.go_forward().await?;
                                    entry_for_op.update_page(info.clone());
                                    Ok(SurfaceReplyPayload::Ack {
                                        url: Some(info.url),
                                        title: (!info.title.is_empty()).then_some(info.title),
                                    })
                                }
                                SurfaceCmd::Reload => {
                                    let info = entry_for_op.session.reload().await?;
                                    entry_for_op.update_page(info.clone());
                                    Ok(SurfaceReplyPayload::Ack {
                                        url: Some(info.url),
                                        title: (!info.title.is_empty()).then_some(info.title),
                                    })
                                }
                                _ => unreachable!(),
                            }
                        })
                        .await;
                }
                SurfaceCmd::AcquireTakeover => {}
            }

            let entry = self
                .inner
                .ensure_surface_entry(&bot_id, &surface_id)
                .await?;
            match command {
                SurfaceCmd::AcquireTakeover => {
                    entry.acquire_takeover();
                    Ok(SurfaceReplyPayload::TakeoverState { held: true })
                }
                _ => unreachable!(),
            }
        })
    }

    fn get_dom_summary(
        &self,
        bot_id: &str,
        surface_id: &str,
    ) -> BoxFuture<'_, Result<DomSummary, SurfaceError>> {
        let bot_id = bot_id.to_owned();
        let surface_id = surface_id.to_owned();
        Box::pin(async move {
            let _activity = ActivityGuard::enter(self.inner.clone());
            let entry = self
                .inner
                .ensure_surface_entry(&bot_id, &surface_id)
                .await?;
            let entry_for_op = entry.clone();
            entry
                .guard
                .run_bot_action(async move {
                    let summary = entry_for_op.session.get_dom_summary().await?;
                    entry_for_op.update_url_title(summary.url.clone(), summary.title.clone());
                    Ok(summary)
                })
                .await
        })
    }

    #[cfg(test)]
    fn is_takeover_held(&self, surface_id: &str) -> bool {
        self.inner
            .surfaces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(surface_id)
            .is_some_and(|entry| entry.guard.is_held())
    }

    #[cfg(test)]
    fn close_surface(&self, surface_id: &str) -> BoxFuture<'_, Result<(), SurfaceError>> {
        let surface_id = surface_id.to_owned();
        Box::pin(async move {
            let _activity = ActivityGuard::enter(self.inner.clone());
            self.inner
                .close_surface_entry(&surface_id, None, false)
                .await
        })
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.inner.shutdown_host().await;
        })
    }
}

fn spawn_idle_reaper(
    weak_inner: Weak<VirtualSurfaceInner>,
    idle_timeout: Duration,
    takeover_lease: Duration,
) -> Option<AbortHandle> {
    let min_window = match (idle_timeout.is_zero(), takeover_lease.is_zero()) {
        (true, true) => return None,
        (true, false) => takeover_lease,
        (false, true) => idle_timeout,
        (false, false) => idle_timeout.min(takeover_lease),
    };
    let handle = tokio::runtime::Handle::try_current().ok()?;
    let tick = (min_window / 4).clamp(Duration::from_millis(20), Duration::from_secs(5));
    Some(
        handle
            .spawn(async move {
                let mut interval = tokio::time::interval(tick);
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                interval.tick().await;
                loop {
                    interval.tick().await;
                    let Some(inner) = weak_inner.upgrade() else {
                        break;
                    };
                    inner.maybe_reap_idle().await;
                    if inner.finish_reaper_if_idle() {
                        break;
                    }
                }
            })
            .abort_handle(),
    )
}

async fn launch_shared_browser(
    binary: &Path,
    user_data_dir: &Path,
    viewport: Viewport,
    generation: u64,
) -> Result<SharedBrowserHost, SurfaceError> {
    let proxy = proxy::EgressProxy::start().await.map_err(|e| {
        SurfaceError::BrowserLaunch(format!("failed to start SSRF egress proxy: {e}"))
    })?;

    let mut cmd = Command::new(binary);
    cmd.arg("--headless=new")
        .arg("--remote-debugging-port=0")
        .arg(format!("--user-data-dir={}", user_data_dir.display()))
        .arg(format!("--proxy-server={}", proxy.proxy_url()))
        .arg("--proxy-bypass-list=<-loopback>")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-background-networking")
        .arg("--disable-sync")
        .arg("--disable-extensions")
        .arg("--disable-gpu")
        .arg("--mute-audio")
        .arg(format!(
            "--window-size={},{}",
            viewport.width, viewport.height
        ))
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| SurfaceError::BrowserLaunch(format!("{}: {e}", binary.display())))?;

    let Some(stderr) = child.stderr.take() else {
        let _ = child.start_kill();
        let _ = child.wait().await;
        return Err(SurfaceError::BrowserLaunch(
            "browser stderr unavailable for CDP discovery".into(),
        ));
    };

    let ws_url = match discover_devtools_ws_url(stderr, user_data_dir).await {
        Ok(url) => url,
        Err(err) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(err);
        }
    };

    let client = match CdpClient::connect(&ws_url).await {
        Ok(client) => Arc::new(client),
        Err(err) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(err.into());
        }
    };

    Ok(SharedBrowserHost {
        generation,
        client,
        child: Some(child),
        proxy: Some(proxy),
    })
}

async fn discover_devtools_ws_url(
    stderr: tokio::process::ChildStderr,
    user_data_dir: &Path,
) -> Result<String, SurfaceError> {
    let mut reader = BufReader::new(stderr);
    let mut line = String::new();
    let deadline = tokio::time::Instant::now() + BROWSER_LAUNCH_TIMEOUT;

    loop {
        line.clear();
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            if let Some(url) = read_devtools_active_port(user_data_dir) {
                return Ok(url);
            }
            return Err(SurfaceError::BrowserLaunch(
                "timed out waiting for DevTools WebSocket URL".into(),
            ));
        }

        match tokio::time::timeout(remaining, reader.read_line(&mut line)).await {
            Ok(Ok(0)) => {
                if let Some(url) = read_devtools_active_port(user_data_dir) {
                    return Ok(url);
                }
                return Err(SurfaceError::BrowserLaunch(
                    "browser exited before publishing DevTools WebSocket URL".into(),
                ));
            }
            Ok(Ok(_)) => {
                if let Some(url) = parse_devtools_ws_line(&line) {
                    return Ok(url);
                }
            }
            Ok(Err(err)) => {
                return Err(SurfaceError::BrowserLaunch(format!(
                    "failed reading browser stderr: {err}"
                )));
            }
            Err(_) => {
                if let Some(url) = read_devtools_active_port(user_data_dir) {
                    return Ok(url);
                }
                return Err(SurfaceError::BrowserLaunch(
                    "timed out waiting for DevTools WebSocket URL".into(),
                ));
            }
        }
    }
}

fn parse_devtools_ws_line(line: &str) -> Option<String> {
    let idx = line.find("DevTools listening on ")?;
    let rest = line[idx + "DevTools listening on ".len()..].trim();
    if rest.starts_with("ws://") || rest.starts_with("wss://") {
        Some(rest.to_owned())
    } else {
        None
    }
}

fn read_devtools_active_port(user_data_dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(user_data_dir.join("DevToolsActivePort")).ok()?;
    let mut lines = raw.lines();
    let port: u16 = lines.next()?.trim().parse().ok()?;
    let path = lines.next()?.trim();
    if path.starts_with('/') {
        Some(format!("ws://127.0.0.1:{port}{path}"))
    } else {
        None
    }
}

fn validate_bot_id(bot_id: &str) -> Result<(), SurfaceError> {
    if bot_id.is_empty()
        || bot_id.len() > 128
        || bot_id == "."
        || bot_id == ".."
        || bot_id == SHARED_HOST_PROFILE
        || bot_id.contains("..")
        || !bot_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(SurfaceError::InvalidBotId(bot_id.to_owned()));
    }
    Ok(())
}

fn ensure_private_dir(dir: &Path) -> Result<(), SurfaceError> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn load_bot_storage(profile_dir: &Path) -> Result<Option<BotStorageSnapshot>, SurfaceError> {
    let path = profile_dir.join(STORAGE_FILE_NAME);
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = match options.open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let snapshot: BotStorageSnapshot =
        serde_json::from_reader(file).map_err(|e| SurfaceError::Io(e.to_string()))?;
    Ok(Some(snapshot))
}

fn save_bot_storage(profile_dir: &Path, snapshot: &BotStorageSnapshot) -> Result<(), SurfaceError> {
    ensure_private_dir(profile_dir)?;
    let bytes = serde_json::to_vec_pretty(snapshot).map_err(|e| SurfaceError::Io(e.to_string()))?;
    let part = profile_dir.join(format!(".storage.part.{}", Uuid::new_v4()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(&part)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&part, profile_dir.join(STORAGE_FILE_NAME))?;
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::types::{SurfaceButton, SurfaceInput};
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{json, Value};
    use std::sync::atomic::AtomicBool;
    use tokio::net::TcpListener;
    use tokio::sync::Notify;
    use tokio_tungstenite::tungstenite::Message;

    type HistoryStack = (usize, Vec<(i64, String, String)>);

    #[derive(Default)]
    struct MockCdpState {
        next_id: AtomicU64,
        contexts: Mutex<Vec<String>>,
        disposed_contexts: Mutex<Vec<String>>,
        navigated: Mutex<Vec<(String, String)>>,
        inputs: Mutex<Vec<(String, String, Value)>>,
        screenshot_b64: Mutex<String>,
        screenshot_calls: AtomicUsize,
        cookies_by_context: Mutex<HashMap<String, Vec<Value>>>,
        navigate_delay: Mutex<Option<Duration>>,
        navigate_started: Notify,
        get_cookies_delay: Mutex<Option<Duration>>,
        get_cookies_started: Notify,
        active_connections: AtomicUsize,
        enable_history: AtomicBool,
        real_chromium_navigate: AtomicBool,
        history: Mutex<HashMap<String, HistoryStack>>,
        reload_count: AtomicUsize,
        runtime_url_override: Mutex<Option<String>>,
    }

    pub struct MockCdpServer {
        ws_url: String,
        state: Arc<MockCdpState>,
        task: AbortHandle,
    }

    impl Drop for MockCdpServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    /// Starts a real-Chromium-style mock CDP server (supporting `Page.getNavigationHistory`,
    /// `Page.navigateToHistoryEntry`, `Page.reload`) and returns a connected manager for cross-module
    /// HTTP route tests.
    pub async fn start_mock_manager(
        data_dir: &Path,
    ) -> (MockCdpServer, Arc<VirtualSurfaceManager>) {
        let server = MockCdpServer::start_with_history().await;
        let manager = Arc::new(VirtualSurfaceManager::with_cdp_endpoint(
            data_dir,
            &server.ws_url,
            Duration::from_secs(IDLE_BROWSER_SECS),
        ));
        (server, manager)
    }

    impl MockCdpServer {
        async fn start_with_history() -> Self {
            let server = Self::start().await;
            server.state.enable_history.store(true, Ordering::SeqCst);
            server
                .state
                .real_chromium_navigate
                .store(true, Ordering::SeqCst);
            server
        }

        async fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let state = Arc::new(MockCdpState {
                screenshot_b64: Mutex::new("ZmFrZS1qcGVnLWZyYW1lLTE=".into()),
                ..Default::default()
            });
            let accept_state = state.clone();
            let task = tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let conn_state = accept_state.clone();
                    tokio::spawn(async move {
                        let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                            return;
                        };
                        conn_state.active_connections.fetch_add(1, Ordering::SeqCst);
                        let (sink, mut read) = ws.split();
                        let sink = Arc::new(tokio::sync::Mutex::new(sink));
                        while let Some(Ok(msg)) = read.next().await {
                            match msg {
                                Message::Text(text) => {
                                    let req: Value =
                                        serde_json::from_str(text.as_str()).unwrap_or_default();
                                    let id = req["id"].as_u64().unwrap_or(0);
                                    let method = req["method"].as_str().unwrap_or("").to_owned();
                                    let params = req["params"].clone();
                                    let session_id =
                                        req["sessionId"].as_str().unwrap_or_default().to_owned();

                                    let req_state = conn_state.clone();
                                    let req_sink = sink.clone();
                                    tokio::spawn(async move {
                                        let reply = handle_mock_cdp(
                                            &req_state,
                                            id,
                                            &method,
                                            &params,
                                            &session_id,
                                        )
                                        .await;
                                        let _ = req_sink
                                            .lock()
                                            .await
                                            .send(Message::text(reply.to_string()))
                                            .await;
                                    });
                                }
                                Message::Close(_) => break,
                                _ => {}
                            }
                        }
                        conn_state.active_connections.fetch_sub(1, Ordering::SeqCst);
                    });
                }
            })
            .abort_handle();

            Self {
                ws_url: format!("ws://{addr}/devtools/browser/mock"),
                state,
                task,
            }
        }
    }

    async fn handle_mock_cdp(
        state: &Arc<MockCdpState>,
        id: u64,
        method: &str,
        params: &Value,
        session_id: &str,
    ) -> Value {
        let result = match method {
            "Target.createBrowserContext" => {
                let seq = state.next_id.fetch_add(1, Ordering::SeqCst) + 1;
                let ctx_id = format!("ctx-{seq}");
                state.contexts.lock().unwrap().push(ctx_id.clone());
                json!({ "browserContextId": ctx_id })
            }
            "Target.disposeBrowserContext" => {
                if let Some(ctx_id) = params["browserContextId"].as_str() {
                    state
                        .disposed_contexts
                        .lock()
                        .unwrap()
                        .push(ctx_id.to_owned());
                }
                json!({})
            }
            "Target.createTarget" => {
                let seq = state.next_id.fetch_add(1, Ordering::SeqCst) + 1;
                json!({ "targetId": format!("target-{seq}") })
            }
            "Target.attachToTarget" => {
                let seq = state.next_id.fetch_add(1, Ordering::SeqCst) + 1;
                json!({ "sessionId": format!("session-{seq}") })
            }
            "Target.closeTarget"
            | "Page.enable"
            | "Runtime.enable"
            | "Fetch.enable"
            | "Fetch.continueRequest"
            | "Fetch.failRequest"
            | "Emulation.setDeviceMetricsOverride" => json!({}),
            "Page.navigate" => {
                let url = params["url"].as_str().unwrap_or_default().to_owned();
                state.navigate_started.notify_waiters();
                let delay = *state.navigate_delay.lock().unwrap();
                if let Some(delay) = delay {
                    tokio::time::sleep(delay).await;
                }
                state
                    .navigated
                    .lock()
                    .unwrap()
                    .push((session_id.to_owned(), url.clone()));
                if state.enable_history.load(Ordering::SeqCst) {
                    let entry_id = state.next_id.fetch_add(1, Ordering::SeqCst) as i64 + 1;
                    let title = format!("Title for {url}");
                    let mut histories = state.history.lock().unwrap();
                    let (idx, entries) = histories
                        .entry(session_id.to_owned())
                        .or_insert_with(|| (0, vec![(0, "about:blank".into(), String::new())]));
                    entries.truncate(*idx + 1);
                    entries.push((entry_id, url.clone(), title));
                    *idx = entries.len() - 1;
                }
                if state.real_chromium_navigate.load(Ordering::SeqCst) {
                    // Real Chromium Page.navigate only returns frameId/loaderId.
                    json!({
                        "frameId": "frame-1",
                        "loaderId": "loader-1"
                    })
                } else {
                    json!({
                        "frameId": "frame-1",
                        "url": url,
                        "title": "Mock Page"
                    })
                }
            }
            "Page.getNavigationHistory" if state.enable_history.load(Ordering::SeqCst) => {
                let mut histories = state.history.lock().unwrap();
                let (idx, entries) = histories
                    .entry(session_id.to_owned())
                    .or_insert_with(|| (0, vec![(0, "about:blank".into(), String::new())]));
                let json_entries: Vec<Value> = entries
                    .iter()
                    .map(|(eid, url, title)| json!({ "id": eid, "url": url, "title": title }))
                    .collect();
                json!({
                    "currentIndex": *idx,
                    "entries": json_entries,
                })
            }
            "Page.navigateToHistoryEntry" if state.enable_history.load(Ordering::SeqCst) => {
                let target_id = params["entryId"].as_i64().unwrap_or(-1);
                let mut histories = state.history.lock().unwrap();
                if let Some((idx, entries)) = histories.get_mut(session_id) {
                    if let Some(pos) = entries.iter().position(|(eid, _, _)| *eid == target_id) {
                        *idx = pos;
                    }
                }
                json!({})
            }
            "Page.reload" => {
                state.reload_count.fetch_add(1, Ordering::SeqCst);
                json!({})
            }
            "Page.captureScreenshot" => {
                state.screenshot_calls.fetch_add(1, Ordering::SeqCst);
                let data = state.screenshot_b64.lock().unwrap().clone();
                json!({ "data": data })
            }
            "Input.dispatchMouseEvent" | "Input.dispatchKeyEvent" | "Input.insertText" => {
                state.inputs.lock().unwrap().push((
                    session_id.to_owned(),
                    method.to_owned(),
                    params.clone(),
                ));
                json!({})
            }
            "Runtime.evaluate" => {
                let url = state
                    .runtime_url_override
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| "https://example.com/dashboard".into());
                json!({
                    "result": {
                        "type": "object",
                        "value": {
                            "url": url,
                            "title": "Dashboard",
                            "text": "Welcome to Dashboard Sign in",
                            "interactive": [
                                {
                                    "tag": "button",
                                    "role": "button",
                                    "label": "Sign in",
                                    "href": null,
                                    "input_type": null,
                                    "x": 0.5,
                                    "y": 0.25
                                }
                            ]
                        }
                    }
                })
            }
            "Storage.getCookies" => {
                state.get_cookies_started.notify_one();
                let delay = *state.get_cookies_delay.lock().unwrap();
                if let Some(delay) = delay {
                    tokio::time::sleep(delay).await;
                }
                let ctx_id = params["browserContextId"].as_str().unwrap_or_default();
                let cookies = state
                    .cookies_by_context
                    .lock()
                    .unwrap()
                    .get(ctx_id)
                    .cloned()
                    .unwrap_or_default();
                json!({ "cookies": cookies })
            }
            "Storage.setCookies" => {
                let ctx_id = params["browserContextId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let cookies = params["cookies"].as_array().cloned().unwrap_or_default();
                state
                    .cookies_by_context
                    .lock()
                    .unwrap()
                    .insert(ctx_id, cookies);
                json!({})
            }
            other => {
                return json!({
                    "id": id,
                    "error": {
                        "code": -32601,
                        "message": format!("method not mocked: {other}")
                    }
                });
            }
        };
        json!({ "id": id, "result": result })
    }

    #[tokio::test]
    async fn multi_bot_browser_context_isolation_and_storage_persistence() {
        let server = MockCdpServer::start().await;
        let data_dir = tempfile::tempdir().unwrap();
        let manager = VirtualSurfaceManager::with_cdp_endpoint(
            data_dir.path(),
            &server.ws_url,
            Duration::from_secs(IDLE_BROWSER_SECS),
        );

        let alpha = manager
            .ensure_surface("bot-alpha", "surf-alpha")
            .await
            .unwrap();
        let beta = manager
            .ensure_surface("bot-beta", "surf-beta")
            .await
            .unwrap();
        assert_ne!(alpha.browser_context_id, beta.browser_context_id);
        assert_eq!(server.state.contexts.lock().unwrap().len(), 2);

        // Cross-bot access to another bot's surface is forbidden.
        let err = manager
            .execute_bot_command(
                "bot-beta",
                "surf-alpha",
                SurfaceCmd::Navigate {
                    url: "https://example.com".into(),
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, SurfaceError::Forbidden(_)));

        // Seed a cookie in bot-alpha's BrowserContext, close surface, verify disk persistence.
        let cookie = json!({
            "name": "session_token",
            "value": "alpha-secret",
            "domain": "example.com",
            "path": "/"
        });
        server
            .state
            .cookies_by_context
            .lock()
            .unwrap()
            .insert(alpha.browser_context_id.clone(), vec![cookie.clone()]);

        manager.close_surface("surf-alpha").await.unwrap();
        assert!(server
            .state
            .disposed_contexts
            .lock()
            .unwrap()
            .contains(&alpha.browser_context_id));

        let profile_dir = manager.bot_profile_dir("bot-alpha").unwrap();
        assert!(profile_dir.join(STORAGE_FILE_NAME).is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(&profile_dir)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let file_mode = std::fs::metadata(profile_dir.join(STORAGE_FILE_NAME))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }

        // Re-opening bot-alpha creates a new BrowserContext and restores saved cookies.
        let reopened = manager
            .ensure_surface("bot-alpha", "surf-alpha-2")
            .await
            .unwrap();
        assert_ne!(reopened.browser_context_id, alpha.browser_context_id);
        let restored = server
            .state
            .cookies_by_context
            .lock()
            .unwrap()
            .get(&reopened.browser_context_id)
            .cloned()
            .unwrap_or_default();
        assert_eq!(restored, vec![cookie]);

        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn navigate_and_screenshot_sha256_mark_dedup() {
        let server = MockCdpServer::start().await;
        let data_dir = tempfile::tempdir().unwrap();
        let manager = VirtualSurfaceManager::with_cdp_endpoint(
            data_dir.path(),
            &server.ws_url,
            Duration::from_secs(IDLE_BROWSER_SECS),
        );

        let nav_reply = manager
            .execute_bot_command(
                "bot-nav",
                "surf-nav",
                SurfaceCmd::Navigate {
                    url: "https://example.com/login".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            nav_reply,
            SurfaceReplyPayload::Ack {
                url: Some("https://example.com/login".into()),
                title: Some("Mock Page".into()),
            }
        );
        assert!(server
            .state
            .navigated
            .lock()
            .unwrap()
            .iter()
            .any(|(_, url)| url == "https://example.com/login"));

        // First screenshot returns full base64 + 16-hex SHA-256 mark.
        let first = manager
            .execute_owner_command(
                "bot-nav",
                "surf-nav",
                SurfaceCmd::Screenshot { seen_mark: None },
            )
            .await
            .unwrap();
        let (mark1, b64_1) = match first {
            SurfaceReplyPayload::Screenshot { mark, jpeg_base64 } => (mark, jpeg_base64),
            other => panic!("unexpected reply: {other:?}"),
        };
        assert_eq!(mark1.len(), 16);
        assert_eq!(b64_1.as_deref(), Some("ZmFrZS1qcGVnLWZyYW1lLTE="));

        // Second screenshot with matching seen_mark deduplicates payload to None.
        let deduped = manager
            .execute_owner_command(
                "bot-nav",
                "surf-nav",
                SurfaceCmd::Screenshot {
                    seen_mark: Some(mark1.clone()),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            deduped,
            SurfaceReplyPayload::Screenshot {
                mark: mark1.clone(),
                jpeg_base64: None,
            }
        );

        // Once the screen changes, screenshot transmits the new base64 and new mark.
        *server.state.screenshot_b64.lock().unwrap() = "ZmFrZS1qcGVnLWZyYW1lLTI=".into();
        let updated = manager
            .execute_owner_command(
                "bot-nav",
                "surf-nav",
                SurfaceCmd::Screenshot {
                    seen_mark: Some(mark1.clone()),
                },
            )
            .await
            .unwrap();
        match updated {
            SurfaceReplyPayload::Screenshot { mark, jpeg_base64 } => {
                assert_ne!(mark, mark1);
                assert_eq!(jpeg_base64.as_deref(), Some("ZmFrZS1qcGVnLWZyYW1lLTI="));
            }
            other => panic!("unexpected reply: {other:?}"),
        }

        // Compact DOM snapshot for LLM web tools.
        let dom = manager
            .get_dom_summary("bot-nav", "surf-nav")
            .await
            .unwrap();
        assert_eq!(dom.title, "Dashboard");
        assert_eq!(dom.interactive.len(), 1);
        assert_eq!(dom.interactive[0].label, "Sign in");

        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn takeover_preempts_inflight_bot_action_and_persists_on_release() {
        let server = MockCdpServer::start().await;
        let data_dir = tempfile::tempdir().unwrap();
        let manager = Arc::new(VirtualSurfaceManager::with_cdp_endpoint(
            data_dir.path(),
            &server.ws_url,
            Duration::from_secs(IDLE_BROWSER_SECS),
        ));

        let info = manager
            .ensure_surface("bot-takeover", "surf-takeover")
            .await
            .unwrap();

        // Make navigation take 5 seconds so Takeover arrives mid-flight.
        *server.state.navigate_delay.lock().unwrap() = Some(Duration::from_secs(5));
        let notified = server.state.navigate_started.notified();

        let bot_mgr = manager.clone();
        let bot_task = tokio::spawn(async move {
            bot_mgr
                .execute_bot_command(
                    "bot-takeover",
                    "surf-takeover",
                    SurfaceCmd::Navigate {
                        url: "https://example.com/slow".into(),
                    },
                )
                .await
        });

        notified.await;

        // Human clicks Takeover: immediately cancels in-flight bot action.
        let acquired = manager
            .execute_owner_command("bot-takeover", "surf-takeover", SurfaceCmd::AcquireTakeover)
            .await
            .unwrap();
        assert_eq!(acquired, SurfaceReplyPayload::TakeoverState { held: true });
        assert!(manager.is_takeover_held("surf-takeover"));

        let bot_outcome = tokio::time::timeout(Duration::from_secs(1), bot_task)
            .await
            .expect("bot action must be preempted immediately")
            .unwrap();
        assert_eq!(bot_outcome, Err(SurfaceError::TakeoverActive));

        // While held, any new bot action is also rejected immediately.
        *server.state.navigate_delay.lock().unwrap() = None;
        let blocked = manager
            .execute_bot_command(
                "bot-takeover",
                "surf-takeover",
                SurfaceCmd::Navigate {
                    url: "https://example.com/blocked".into(),
                },
            )
            .await;
        assert_eq!(blocked, Err(SurfaceError::TakeoverActive));

        // Simulate human login setting a cookie during takeover, then releasing takeover.
        let login_cookie = json!({
            "name": "auth",
            "value": "human-logged-in",
            "domain": "example.com"
        });
        server
            .state
            .cookies_by_context
            .lock()
            .unwrap()
            .insert(info.browser_context_id.clone(), vec![login_cookie.clone()]);

        let released = manager
            .execute_owner_command("bot-takeover", "surf-takeover", SurfaceCmd::ReleaseTakeover)
            .await
            .unwrap();
        assert_eq!(released, SurfaceReplyPayload::TakeoverState { held: false });
        assert!(!manager.is_takeover_held("surf-takeover"));

        // Storage was exported and persisted on ReleaseTakeover.
        let profile_dir = manager.bot_profile_dir("bot-takeover").unwrap();
        let saved = load_bot_storage(&profile_dir).unwrap().unwrap();
        assert_eq!(saved.cookies, vec![login_cookie]);

        // Control returns cleanly to the bot.
        let resumed = manager
            .execute_bot_command(
                "bot-takeover",
                "surf-takeover",
                SurfaceCmd::Navigate {
                    url: "https://example.com/after-login".into(),
                },
            )
            .await
            .unwrap();
        assert!(matches!(resumed, SurfaceReplyPayload::Ack { .. }));

        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn owner_input_rejected_unless_held_and_maps_normalized_coords() {
        let server = MockCdpServer::start().await;
        let data_dir = tempfile::tempdir().unwrap();
        let manager = VirtualSurfaceManager::with_cdp_endpoint(
            data_dir.path(),
            &server.ws_url,
            Duration::from_secs(IDLE_BROWSER_SECS),
        );

        manager
            .ensure_surface("bot-input", "surf-input")
            .await
            .unwrap();

        // Owner input MUST be rejected unless held == true.
        let rejected = manager
            .execute_owner_command(
                "bot-input",
                "surf-input",
                SurfaceCmd::Input {
                    input: SurfaceInput::Click {
                        x: 0.5,
                        y: 0.25,
                        right: false,
                        button: None,
                        count: 1,
                    },
                },
            )
            .await;
        assert_eq!(rejected, Err(SurfaceError::TakeoverRequired));
        assert!(server.state.inputs.lock().unwrap().is_empty());

        // Acquire takeover, then send normalized click + text + key.
        manager
            .execute_owner_command("bot-input", "surf-input", SurfaceCmd::AcquireTakeover)
            .await
            .unwrap();

        manager
            .execute_owner_command(
                "bot-input",
                "surf-input",
                SurfaceCmd::Input {
                    input: SurfaceInput::Click {
                        x: 0.5,
                        y: 0.25,
                        right: false,
                        button: None,
                        count: 1,
                    },
                },
            )
            .await
            .unwrap();
        manager
            .execute_owner_command(
                "bot-input",
                "surf-input",
                SurfaceCmd::Input {
                    input: SurfaceInput::Text {
                        text: "hello@genmubot.com".into(),
                    },
                },
            )
            .await
            .unwrap();
        manager
            .execute_owner_command(
                "bot-input",
                "surf-input",
                SurfaceCmd::Input {
                    input: SurfaceInput::Key {
                        key: "Enter".into(),
                    },
                },
            )
            .await
            .unwrap();

        let inputs = server.state.inputs.lock().unwrap().clone();
        // Click sends mouseMoved + mousePressed + mouseReleased at (0.5*1280, 0.25*800) = (640, 200).
        let pressed = inputs
            .iter()
            .find(|(_, method, params)| {
                method == "Input.dispatchMouseEvent" && params["type"] == "mousePressed"
            })
            .expect("expected mousePressed event");
        assert_eq!(pressed.2["x"].as_f64(), Some(640.0));
        assert_eq!(pressed.2["y"].as_f64(), Some(200.0));
        assert_eq!(pressed.2["button"].as_str(), Some("left"));

        assert!(inputs.iter().any(|(_, method, params)| {
            method == "Input.insertText" && params["text"] == "hello@genmubot.com"
        }));
        assert!(inputs.iter().any(|(_, method, params)| {
            method == "Input.dispatchKeyEvent"
                && params["type"] == "rawKeyDown"
                && params["key"] == "Enter"
        }));

        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn idle_reaper_auto_shuts_down_browser_and_preserves_storage() {
        let server = MockCdpServer::start().await;
        let data_dir = tempfile::tempdir().unwrap();
        let manager = VirtualSurfaceManager::with_cdp_endpoint(
            data_dir.path(),
            &server.ws_url,
            Duration::from_millis(120),
        );

        let info = manager
            .ensure_surface("bot-idle", "surf-idle")
            .await
            .unwrap();
        assert!(manager.is_browser_running());

        let cookie = json!({
            "name": "persist_me",
            "value": "survived-idle-reap",
            "domain": "example.com"
        });
        server
            .state
            .cookies_by_context
            .lock()
            .unwrap()
            .insert(info.browser_context_id.clone(), vec![cookie.clone()]);

        // Wait for the background idle reaper to shut down the browser host.
        let deadline = Instant::now() + Duration::from_secs(2);
        while manager.is_browser_running() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            !manager.is_browser_running(),
            "idle reaper should have shut down the shared browser"
        );
        assert_eq!(manager.active_surface_count(), 0);
        let disconnect_deadline = Instant::now() + Duration::from_secs(1);
        while server.state.active_connections.load(Ordering::SeqCst) > 0
            && Instant::now() < disconnect_deadline
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(server.state.active_connections.load(Ordering::SeqCst), 0);

        // Persistent storage survived idle shutdown on disk.
        let profile_dir = manager.bot_profile_dir("bot-idle").unwrap();
        let saved = load_bot_storage(&profile_dir).unwrap().unwrap();
        assert_eq!(saved.cookies, vec![cookie.clone()]);

        // A new web task transparently reconnects and restores cookies.
        let restarted = manager
            .ensure_surface("bot-idle", "surf-idle")
            .await
            .unwrap();
        assert!(manager.is_browser_running());
        let restored = server
            .state
            .cookies_by_context
            .lock()
            .unwrap()
            .get(&restarted.browser_context_id)
            .cloned()
            .unwrap_or_default();
        assert_eq!(restored, vec![cookie]);

        manager.shutdown_all().await;
    }

    #[test]
    fn detect_system_browser_honors_override_and_rejects_missing() {
        let dir = tempfile::tempdir().unwrap();
        let fake_browser = dir.path().join("chrome-stub");
        std::fs::write(&fake_browser, b"#!/bin/sh\n").unwrap();

        let found = detect_system_browser_with_override(Some(fake_browser.to_str().unwrap()));
        assert_eq!(found, Some(fake_browser));

        let missing = dir.path().join("does-not-exist");
        let not_found = detect_system_browser_with_override(Some(missing.to_str().unwrap()));
        assert_eq!(not_found, None);
    }

    #[tokio::test]
    async fn navigation_history_back_forward_reload_and_owner_navigate() {
        let server = MockCdpServer::start_with_history().await;
        let data_dir = tempfile::tempdir().unwrap();
        let manager = VirtualSurfaceManager::with_cdp_endpoint(
            data_dir.path(),
            &server.ws_url,
            Duration::from_secs(IDLE_BROWSER_SECS),
        );

        // Status before any surface exists must be None without spawning Chromium.
        assert!(manager.status_for("bot-h").is_none());
        assert!(!manager.is_browser_running());

        let surface_id = bridge::surface_id_for("bot-h");
        let nav1 = manager
            .execute_bot_command(
                "bot-h",
                &surface_id,
                SurfaceCmd::Navigate {
                    url: "https://example.com/one".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            nav1,
            SurfaceReplyPayload::Ack {
                url: Some("https://example.com/one".into()),
                title: Some("Title for https://example.com/one".into()),
            }
        );

        let st1 = manager.status_for("bot-h").unwrap();
        assert_eq!(st1.url, "https://example.com/one");
        assert_eq!(st1.title, "Title for https://example.com/one");
        assert!(st1.can_go_back); // about:blank is entry 0
        assert!(!st1.can_go_forward);
        assert!(!st1.held);

        // Owner navigate / back / forward / reload are rejected unless takeover is held.
        for cmd in [
            SurfaceCmd::Navigate {
                url: "https://example.com/two".into(),
            },
            SurfaceCmd::Back,
            SurfaceCmd::Forward,
            SurfaceCmd::Reload,
        ] {
            let err = manager
                .execute_owner_command("bot-h", &surface_id, cmd)
                .await
                .unwrap_err();
            assert_eq!(err, SurfaceError::TakeoverRequired);
        }

        // Acquire takeover and navigate to a second URL as owner.
        manager
            .execute_owner_command("bot-h", &surface_id, SurfaceCmd::AcquireTakeover)
            .await
            .unwrap();
        manager
            .execute_owner_command(
                "bot-h",
                &surface_id,
                SurfaceCmd::Navigate {
                    url: "https://example.com/two".into(),
                },
            )
            .await
            .unwrap();
        let st2 = manager.status_for("bot-h").unwrap();
        assert_eq!(st2.url, "https://example.com/two");
        assert!(st2.can_go_back);
        assert!(!st2.can_go_forward);
        assert!(st2.held);

        // Go back -> returns to /one with can_go_forward = true.
        let back = manager
            .execute_owner_command("bot-h", &surface_id, SurfaceCmd::Back)
            .await
            .unwrap();
        assert_eq!(
            back,
            SurfaceReplyPayload::Ack {
                url: Some("https://example.com/one".into()),
                title: Some("Title for https://example.com/one".into()),
            }
        );
        let st_back = manager.status_for("bot-h").unwrap();
        assert_eq!(st_back.url, "https://example.com/one");
        assert!(st_back.can_go_back);
        assert!(st_back.can_go_forward);

        // Go forward -> returns to /two.
        manager
            .execute_owner_command("bot-h", &surface_id, SurfaceCmd::Forward)
            .await
            .unwrap();
        let st_fwd = manager.status_for("bot-h").unwrap();
        assert_eq!(st_fwd.url, "https://example.com/two");
        assert!(st_fwd.can_go_back);
        assert!(!st_fwd.can_go_forward);

        // Reload increments reload_count and preserves URL.
        manager
            .execute_owner_command("bot-h", &surface_id, SurfaceCmd::Reload)
            .await
            .unwrap();
        assert_eq!(server.state.reload_count.load(Ordering::SeqCst), 1);
        assert_eq!(
            manager.status_for("bot-h").unwrap().url,
            "https://example.com/two"
        );

        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn redirect_ssrf_blocks_screenshot_dom_summary_and_history_back() {
        let server = MockCdpServer::start_with_history().await;
        let data_dir = tempfile::tempdir().unwrap();
        let manager = VirtualSurfaceManager::with_cdp_endpoint(
            data_dir.path(),
            &server.ws_url,
            Duration::from_secs(IDLE_BROWSER_SECS),
        );

        let surface_id = bridge::surface_id_for("bot-ssrf");
        manager
            .execute_bot_command(
                "bot-ssrf",
                &surface_id,
                SurfaceCmd::Navigate {
                    url: "https://example.com/safe".into(),
                },
            )
            .await
            .unwrap();

        // Simulate a server-side redirect or click-through onto disallowed URLs.
        for forbidden_url in [
            "file:///etc/passwd",
            "chrome://settings",
            "devtools://devtools/bundled/inspector.html",
            "http://127.0.0.1:4317/api/bots",
        ] {
            {
                let mut histories = server.state.history.lock().unwrap();
                for (idx, entries) in histories.values_mut() {
                    entries[*idx].1 = forbidden_url.to_owned();
                }
            }
            *server.state.runtime_url_override.lock().unwrap() = Some(forbidden_url.to_owned());

            let calls_before = server.state.screenshot_calls.load(Ordering::SeqCst);
            let shot_err = manager
                .execute_owner_command(
                    "bot-ssrf",
                    &surface_id,
                    SurfaceCmd::Screenshot { seen_mark: None },
                )
                .await
                .unwrap_err();
            assert!(
                matches!(shot_err, SurfaceError::Cdp(CdpError::InvalidInput(_))),
                "screenshot must reject {forbidden_url}, got {shot_err:?}"
            );
            assert_eq!(
                server.state.screenshot_calls.load(Ordering::SeqCst),
                calls_before,
                "Page.captureScreenshot must not be called for {forbidden_url}"
            );

            let dom_err = manager
                .get_dom_summary("bot-ssrf", &surface_id)
                .await
                .unwrap_err();
            assert!(
                matches!(dom_err, SurfaceError::Cdp(CdpError::InvalidInput(_))),
                "get_dom_summary must reject {forbidden_url}, got {dom_err:?}"
            );
            assert!(
                server
                    .state
                    .navigated
                    .lock()
                    .unwrap()
                    .last()
                    .is_some_and(|(_, u)| u == "about:blank"),
                "observing disallowed URL {forbidden_url} must reset tab to about:blank"
            );
        }

        // Now set history to [http://127.0.0.1:4317/api/bots, https://example.com/safe] at idx 1,
        // and verify Back rejects the poisoned previous history entry BEFORE navigating.
        {
            let mut histories = server.state.history.lock().unwrap();
            for (idx, entries) in histories.values_mut() {
                *entries = vec![
                    (10, "http://127.0.0.1:4317/api/bots".into(), "Local".into()),
                    (11, "https://example.com/safe".into(), "Safe".into()),
                ];
                *idx = 1;
            }
        }
        manager
            .execute_owner_command("bot-ssrf", &surface_id, SurfaceCmd::AcquireTakeover)
            .await
            .unwrap();
        let back_err = manager
            .execute_owner_command("bot-ssrf", &surface_id, SurfaceCmd::Back)
            .await
            .unwrap_err();
        assert!(matches!(
            back_err,
            SurfaceError::Cdp(CdpError::InvalidInput(_))
        ));

        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn takeover_lease_auto_releases_and_persists_cookies() {
        let server = MockCdpServer::start().await;
        let data_dir = tempfile::tempdir().unwrap();
        let manager = VirtualSurfaceManager::new(
            VirtualSurfaceConfig::new(data_dir.path())
                .with_cdp_endpoint(&server.ws_url)
                .with_idle_timeout(Duration::from_secs(60))
                .with_takeover_lease(Duration::from_millis(120)),
        );

        let info = manager
            .ensure_surface("bot-lease", "virtual:bot-lease")
            .await
            .unwrap();
        manager
            .execute_owner_command(
                "bot-lease",
                "virtual:bot-lease",
                SurfaceCmd::AcquireTakeover,
            )
            .await
            .unwrap();
        assert!(manager.is_takeover_held("virtual:bot-lease"));

        let cookie = json!({
            "name": "lease_cookie",
            "value": "saved-on-timeout",
            "domain": "example.com"
        });
        server
            .state
            .cookies_by_context
            .lock()
            .unwrap()
            .insert(info.browser_context_id.clone(), vec![cookie.clone()]);

        // Wait for the takeover lease watchdog to auto-release and persist cookies.
        let deadline = Instant::now() + Duration::from_secs(2);
        while manager.is_takeover_held("virtual:bot-lease") && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !manager.is_takeover_held("virtual:bot-lease"),
            "abandoned takeover should auto-release after lease expiry"
        );

        let profile_dir = manager.bot_profile_dir("bot-lease").unwrap();
        let saved = load_bot_storage(&profile_dir).unwrap().unwrap();
        assert_eq!(saved.cookies, vec![cookie]);

        // Bot actions work again immediately after lease auto-release.
        let res = manager
            .execute_bot_command(
                "bot-lease",
                "virtual:bot-lease",
                SurfaceCmd::Navigate {
                    url: "https://example.com/resumed".into(),
                },
            )
            .await
            .unwrap();
        assert!(matches!(res, SurfaceReplyPayload::Ack { .. }));

        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn extended_owner_inputs_dispatch_move_middle_smooth_scroll_and_key_hold() {
        let server = MockCdpServer::start().await;
        let data_dir = tempfile::tempdir().unwrap();
        let manager = VirtualSurfaceManager::with_cdp_endpoint(
            data_dir.path(),
            &server.ws_url,
            Duration::from_secs(IDLE_BROWSER_SECS),
        );

        let surface_id = bridge::surface_id_for("bot-ext");
        manager
            .execute_owner_command("bot-ext", &surface_id, SurfaceCmd::AcquireTakeover)
            .await
            .unwrap();

        for input in [
            SurfaceInput::Move { x: 0.25, y: 0.5 },
            SurfaceInput::MouseDown {
                x: 0.5,
                y: 0.5,
                button: SurfaceButton::Middle,
                count: 1,
                modifiers: vec!["ctrl".into()],
            },
            SurfaceInput::MouseUp {
                x: 0.5,
                y: 0.5,
                button: SurfaceButton::Middle,
                modifiers: vec!["ctrl".into()],
            },
            SurfaceInput::Scroll {
                x: 0.5,
                y: 0.5,
                dx: -10.0,
                dy: 25.0,
                smooth: true,
                modifiers: vec!["shift".into()],
            },
            SurfaceInput::KeyDown {
                key: "delete".into(),
            },
            SurfaceInput::KeyUp {
                key: "delete".into(),
            },
        ] {
            manager
                .execute_owner_command("bot-ext", &surface_id, SurfaceCmd::Input { input })
                .await
                .unwrap();
        }

        let inputs = server.state.inputs.lock().unwrap().clone();
        assert!(inputs.iter().any(|(_, m, p)| {
            m == "Input.dispatchMouseEvent"
                && p["type"] == "mousePressed"
                && p["button"] == "middle"
                && p["buttons"] == 4
                && p["modifiers"] == 2
        }));
        assert!(inputs.iter().any(|(_, m, p)| {
            m == "Input.dispatchMouseEvent"
                && p["type"] == "mouseWheel"
                && p["deltaX"] == -10.0
                && p["deltaY"] == 25.0
                && p["modifiers"] == 8
        }));
        assert!(inputs.iter().any(|(_, m, p)| {
            m == "Input.dispatchKeyEvent"
                && p["type"] == "rawKeyDown"
                && p["key"] == "Backspace"
                && p["windowsVirtualKeyCode"] == 8
        }));
        assert!(inputs.iter().any(|(_, m, p)| {
            m == "Input.dispatchKeyEvent"
                && p["type"] == "keyUp"
                && p["key"] == "Backspace"
                && p["windowsVirtualKeyCode"] == 8
        }));

        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn renewed_and_reacquired_lease_is_not_revoked_by_stale_reaper_or_release() {
        let server = MockCdpServer::start().await;
        let data_dir = tempfile::tempdir().unwrap();
        let manager = Arc::new(VirtualSurfaceManager::new(
            VirtualSurfaceConfig::new(data_dir.path())
                .with_cdp_endpoint(&server.ws_url)
                .with_idle_timeout(Duration::from_secs(60))
                .with_takeover_lease(Duration::from_secs(2)),
        ));

        let surface_id = bridge::surface_id_for("bot-gen");
        manager
            .execute_owner_command("bot-gen", &surface_id, SurfaceCmd::AcquireTakeover)
            .await
            .unwrap();
        assert!(manager.is_takeover_held(&surface_id));

        // 1. Reaper TOCTOU: force the lease to look expired, slow down Storage.getCookies,
        // then renew via touch_owner mid-persist. The stale reaper must NOT revoke the lease.
        {
            let surfaces = manager.inner.surfaces.lock().unwrap();
            let entry = surfaces.get(&surface_id).unwrap();
            if let Some(expired_at) = Instant::now().checked_sub(Duration::from_secs(5)) {
                *entry.last_owner_seen.lock().unwrap() = expired_at;
            }
        }
        *server.state.get_cookies_delay.lock().unwrap() = Some(Duration::from_millis(150));
        let reap_started = server.state.get_cookies_started.notified();
        let inner_for_reap = manager.inner.clone();
        let reap_task = tokio::spawn(async move {
            inner_for_reap.reap_expired_takeovers().await;
        });
        reap_started.await;

        manager.touch_owner("bot-gen");
        reap_task.await.unwrap();
        assert!(
            manager.is_takeover_held(&surface_id),
            "renewed lease must not be revoked by a stale reaper generation"
        );

        // 2. ReleaseTakeover TOCTOU: start ReleaseTakeover while Storage.getCookies is slow,
        // then re-acquire takeover mid-persist. The stale ReleaseTakeover must NOT revoke it.
        let release_started = server.state.get_cookies_started.notified();
        let mgr_for_release = manager.clone();
        let sid_for_release = surface_id.clone();
        let release_task = tokio::spawn(async move {
            mgr_for_release
                .execute_owner_command("bot-gen", &sid_for_release, SurfaceCmd::ReleaseTakeover)
                .await
        });
        release_started.await;

        manager
            .execute_owner_command("bot-gen", &surface_id, SurfaceCmd::AcquireTakeover)
            .await
            .unwrap();
        let release_reply = release_task.await.unwrap().unwrap();
        assert_eq!(
            release_reply,
            SurfaceReplyPayload::TakeoverState { held: true }
        );
        assert!(
            manager.is_takeover_held(&surface_id),
            "re-acquired takeover must not be revoked by an older ReleaseTakeover"
        );

        *server.state.get_cookies_delay.lock().unwrap() = None;
        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn owner_screenshot_does_not_spawn_bot_close_guards_takeover_and_status_preserves_lease()
    {
        let server = MockCdpServer::start_with_history().await;
        let data_dir = tempfile::tempdir().unwrap();
        let manager = VirtualSurfaceManager::with_cdp_endpoint(
            data_dir.path(),
            &server.ws_url,
            Duration::from_secs(IDLE_BROWSER_SECS),
        );

        let surface_id = bridge::surface_id_for("bot-p2");

        // Owner Screenshot on a closed/nonexistent surface must return NotFound without spawning.
        let err = manager
            .execute_owner_command(
                "bot-p2",
                &surface_id,
                SurfaceCmd::Screenshot { seen_mark: None },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, SurfaceError::NotFound(_)));
        assert!(!manager.is_browser_running());

        // handle_screen maps missing surface to active=false without spawning.
        let scr = bridge::handle_screen(&manager, "bot-p2", None, false)
            .await
            .unwrap();
        assert_eq!(scr, json!({ "active": false, "mark": "" }));
        assert!(!manager.is_browser_running());

        // Acquire takeover, verify read-only status does NOT bump lease_gen.
        manager
            .execute_owner_command("bot-p2", &surface_id, SurfaceCmd::AcquireTakeover)
            .await
            .unwrap();
        let gen_before = {
            let surfaces = manager.inner.surfaces.lock().unwrap();
            surfaces
                .get(&surface_id)
                .unwrap()
                .lease_gen
                .load(Ordering::SeqCst)
        };
        let st = bridge::handle_browser(&manager, "bot-p2", "status", None)
            .await
            .unwrap();
        assert_eq!(st["active"], true);
        let gen_after = {
            let surfaces = manager.inner.surfaces.lock().unwrap();
            surfaces
                .get(&surface_id)
                .unwrap()
                .lease_gen
                .load(Ordering::SeqCst)
        };
        assert_eq!(
            gen_before, gen_after,
            "read-only status action must not refresh takeover lease"
        );

        // Bot SurfaceCmd::Close must be rejected while takeover is held.
        let close_err = manager
            .execute_bot_command("bot-p2", &surface_id, SurfaceCmd::Close)
            .await
            .unwrap_err();
        assert_eq!(close_err, SurfaceError::TakeoverActive);
        assert!(manager.is_takeover_held(&surface_id));

        // Owner Close succeeds even while held, and subsequent owner Screenshot returns NotFound.
        manager
            .execute_owner_command("bot-p2", &surface_id, SurfaceCmd::Close)
            .await
            .unwrap();
        let after_close = manager
            .execute_owner_command(
                "bot-p2",
                &surface_id,
                SurfaceCmd::Screenshot { seen_mark: None },
            )
            .await
            .unwrap_err();
        assert!(matches!(after_close, SurfaceError::NotFound(_)));

        manager.shutdown_all().await;
    }
}
