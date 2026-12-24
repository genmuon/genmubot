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
pub use types::{SurfaceCmd, SurfaceReplyPayload};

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
    InputUnconfirmed,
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
            Self::InputUnconfirmed => f.write_str(
                "Browser input outcome unknown. Use browser_read or browser_screenshot to check the page before acting again. Do not resubmit unless you confirm it failed.",
            ),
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
    // The account's own home: a desktop backend's HOME is the app's isolated profile.
    let profile = crate::service::Profile::from_env();
    for candidate in MAC_CANDIDATES {
        let path = profile.cli_home().join(candidate.trim_start_matches('/'));
        if path.is_file() {
            return Some(path);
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
        self.set_held(true)
    }

    /// Releases human takeover and returns control to the bot.
    pub fn release(&self) -> bool {
        self.set_held(false)
    }

    fn set_held(&self, held: bool) -> bool {
        self.held.send_if_modified(|current| {
            let changed = *current != held;
            *current = held;
            changed
        })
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
    _profile: Option<HostProfile>,
}

impl SharedBrowserHost {
    async fn stop(mut self) {
        self.client.close();
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
        }
        if let Some(mut proxy) = self.proxy.take() {
            proxy.shutdown();
        }
    }
}

/// One launch's own browser folder. A browser that outlived its server keeps its folder, and a
/// second one started there would only hand over to it and its dead proxy.
struct HostProfile {
    // Held while the browser is in use, and let go however the server ends. Released before
    // `dir` is removed.
    _lock: std::fs::File,
    dir: tempfile::TempDir,
}

impl HostProfile {
    fn new(profiles: &Path) -> std::io::Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix(SHARED_HOST_PROFILE)
            .tempdir_in(profiles)?;
        Ok(Self {
            _lock: Self::lock(dir.path())?,
            dir,
        })
    }

    fn lock(dir: &Path) -> std::io::Result<std::fs::File> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("in-use.lock"))?;
        file.try_lock()?;
        Ok(file)
    }

    /// Closes the browsers of servers that ended without closing them, and removes their folders.
    /// The address in a folder holds an ID only that folder's browser answers to.
    async fn sweep(profiles: &Path) {
        let Ok(entries) = std::fs::read_dir(profiles) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with(SHARED_HOST_PROFILE) {
                continue;
            }
            let dir = entry.path();
            let Ok(lock) = Self::lock(&dir) else {
                continue;
            };
            if let Some(url) = read_devtools_active_port(&dir) {
                match CdpClient::connect_with_timeout(&url, Duration::from_secs(3)).await {
                    Ok(client) => {
                        let _ = client
                            .send("Browser.close", serde_json::json!({}), None)
                            .await;
                    }
                    // Still there but stuck: keep its address for the next launch.
                    Err(CdpError::Timeout(_)) => continue,
                    Err(_) => {}
                }
            }
            drop(lock);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

struct SurfaceEntry {
    bot_id: String,
    surface_id: String,
    session: CdpSession,
    input_unconfirmed: AtomicBool,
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

    /// The takeover guard serializes bot commands. Mark the input *before*
    /// dispatch so cancellation between a page submission and its reply is
    /// handled just like a timeout. Owner input and passive previews are separate.
    async fn execute_bot(&self, command: SurfaceCmd) -> Result<SurfaceReplyPayload, SurfaceError> {
        let input = matches!(command, SurfaceCmd::Input { .. });
        if input && self.input_unconfirmed.swap(true, Ordering::Relaxed) {
            return Err(SurfaceError::InputUnconfirmed);
        }
        let result = self.execute(command).await;
        if input
            && matches!(
                result,
                Err(SurfaceError::Cdp(
                    CdpError::Timeout(_) | CdpError::Closed | CdpError::InvalidResponse(_)
                ))
            )
        {
            return Err(SurfaceError::InputUnconfirmed);
        }
        if input
            || matches!(
                result,
                Ok(SurfaceReplyPayload::Screenshot {
                    jpeg_base64: Some(_),
                    ..
                })
            )
        {
            self.input_unconfirmed.store(false, Ordering::Relaxed);
        }
        result
    }

    /// Callers retain their distinct takeover rules. Only successful page operations
    /// update the cached URL, title and history controls.
    async fn execute(&self, command: SurfaceCmd) -> Result<SurfaceReplyPayload, SurfaceError> {
        let info = match command {
            SurfaceCmd::Navigate { url } => {
                let nav = self.session.navigate(&url).await?;
                PageInfo {
                    url: nav.url,
                    title: nav.title.unwrap_or_default(),
                    can_go_back: nav.can_go_back,
                    can_go_forward: nav.can_go_forward,
                }
            }
            SurfaceCmd::Back => self.session.go_back().await?,
            SurfaceCmd::Forward => self.session.go_forward().await?,
            SurfaceCmd::Reload => self.session.reload().await?,
            SurfaceCmd::Screenshot { seen_mark } => {
                let shot = self.session.screenshot_jpeg(seen_mark.as_deref()).await?;
                self.update_page(shot.page_info);
                return Ok(SurfaceReplyPayload::Screenshot {
                    mark: shot.mark,
                    jpeg_base64: shot.jpeg_base64,
                });
            }
            SurfaceCmd::Input { input } => {
                self.session.dispatch_input(&input).await?;
                return Ok(SurfaceReplyPayload::Ack {
                    url: None,
                    title: None,
                });
            }
            SurfaceCmd::AcquireTakeover | SurfaceCmd::ReleaseTakeover | SurfaceCmd::Close => {
                unreachable!("lifecycle commands are handled by the surface manager")
            }
        };
        self.update_page(info.clone());
        Ok(SurfaceReplyPayload::Ack {
            url: Some(info.url),
            title: (!info.title.is_empty()).then_some(info.title),
        })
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
        Ok(self.profiles_dir().join(bot_id))
    }

    fn profiles_dir(&self) -> PathBuf {
        self.config.data_dir.join(BROWSER_PROFILES_DIR)
    }

    async fn ensure_host_client(self: &Arc<Self>) -> Result<(Arc<CdpClient>, u64), SurfaceError> {
        let connected = || {
            self.host
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .filter(|host| !host.client.is_closed())
                .map(|host| (host.client.clone(), host.generation))
        };
        if let Some(host) = connected() {
            self.ensure_reaper_started();
            return Ok(host);
        }

        let _lock = self.host_lock.lock().await;
        if let Some(host) = connected() {
            self.ensure_reaper_started();
            return Ok(host);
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
        if let Some(old_host) = old_host {
            old_host.stop().await;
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
                    _profile: None,
                }
            }
            BrowserBackend::System { browser_path } => {
                let binary = browser_path
                    .clone()
                    .or_else(detect_system_browser)
                    .ok_or(SurfaceError::BrowserNotFound)?;
                launch_shared_browser(
                    &binary,
                    &self.profiles_dir(),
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
            input_unconfirmed: AtomicBool::new(false),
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
        if let Some(host) = host {
            host.stop().await;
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
        self.shutdown().await;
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

    pub fn bot_profile_dir(&self, bot_id: &str) -> Result<PathBuf, SurfaceError> {
        self.inner.bot_profile_dir(bot_id)
    }

    #[cfg(test)]
    pub async fn ensure_surface(
        &self,
        bot_id: &str,
        surface_id: &str,
    ) -> Result<SurfaceInfo, SurfaceError> {
        let _activity = ActivityGuard::enter(self.inner.clone());
        let entry = self.inner.ensure_surface_entry(bot_id, surface_id).await?;
        Ok(SurfaceInfo {
            surface_id: entry.surface_id.clone(),
            bot_id: entry.bot_id.clone(),
            browser_context_id: entry.session.browser_context_id().to_owned(),
            target_id: entry.session.target_id().to_owned(),
            held: entry.guard.is_held(),
        })
    }

    pub async fn execute_bot_command(
        &self,
        bot_id: &str,
        surface_id: &str,
        command: SurfaceCmd,
    ) -> Result<SurfaceReplyPayload, SurfaceError> {
        let _activity = ActivityGuard::enter(self.inner.clone());
        match command {
            SurfaceCmd::AcquireTakeover | SurfaceCmd::ReleaseTakeover => {
                return Err(SurfaceError::Forbidden(
                    "bots cannot acquire or release human takeover".into(),
                ));
            }
            SurfaceCmd::Close => {
                self.inner
                    .close_surface_entry(surface_id, Some(bot_id), true)
                    .await?;
                return Ok(SurfaceReplyPayload::Ack {
                    url: None,
                    title: None,
                });
            }
            _ => {}
        }

        let entry = self.inner.ensure_surface_entry(bot_id, surface_id).await?;
        entry.guard.run_bot_action(entry.execute_bot(command)).await
    }

    pub async fn execute_owner_command(
        &self,
        bot_id: &str,
        surface_id: &str,
        command: SurfaceCmd,
    ) -> Result<SurfaceReplyPayload, SurfaceError> {
        let _activity = ActivityGuard::enter(self.inner.clone());
        match command {
            SurfaceCmd::Close => {
                self.inner
                    .close_surface_entry(surface_id, Some(bot_id), false)
                    .await?;
                Ok(SurfaceReplyPayload::Ack {
                    url: None,
                    title: None,
                })
            }
            SurfaceCmd::AcquireTakeover => {
                let entry = self.inner.ensure_surface_entry(bot_id, surface_id).await?;
                entry.acquire_takeover();
                Ok(SurfaceReplyPayload::TakeoverState { held: true })
            }
            SurfaceCmd::ReleaseTakeover => {
                let Some(entry) = self.inner.existing_surface_entry(bot_id, surface_id)? else {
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
                Ok(SurfaceReplyPayload::TakeoverState {
                    held: entry.guard.is_held(),
                })
            }
            SurfaceCmd::Screenshot { .. } => {
                let Some(entry) = self.inner.existing_surface_entry(bot_id, surface_id)? else {
                    return Err(SurfaceError::NotFound(surface_id.to_owned()));
                };
                entry.touch_owner();
                entry.execute(command).await
            }
            SurfaceCmd::Input { .. }
            | SurfaceCmd::Navigate { .. }
            | SurfaceCmd::Back
            | SurfaceCmd::Forward
            | SurfaceCmd::Reload => {
                let Some(entry) = self.inner.existing_surface_entry(bot_id, surface_id)? else {
                    return Err(SurfaceError::TakeoverRequired);
                };
                entry.touch_owner();
                entry.guard.run_owner_input(entry.execute(command)).await
            }
        }
    }

    pub async fn get_dom_summary(
        &self,
        bot_id: &str,
        surface_id: &str,
    ) -> Result<DomSummary, SurfaceError> {
        let _activity = ActivityGuard::enter(self.inner.clone());
        let entry = self.inner.ensure_surface_entry(bot_id, surface_id).await?;
        entry
            .guard
            .run_bot_action(async {
                let summary = entry.session.get_dom_summary().await?;
                entry.input_unconfirmed.store(false, Ordering::Relaxed);
                entry.update_url_title(summary.url.clone(), summary.title.clone());
                Ok(summary)
            })
            .await
    }

    #[cfg(test)]
    pub fn is_takeover_held(&self, surface_id: &str) -> bool {
        self.inner
            .surfaces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(surface_id)
            .is_some_and(|entry| entry.guard.is_held())
    }

    pub async fn close_surface(&self, surface_id: &str) -> Result<(), SurfaceError> {
        let _activity = ActivityGuard::enter(self.inner.clone());
        self.inner
            .close_surface_entry(surface_id, None, false)
            .await
    }

    pub async fn shutdown(&self) {
        self.inner.shutdown_host().await;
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
    profiles: &Path,
    viewport: Viewport,
    generation: u64,
) -> Result<SharedBrowserHost, SurfaceError> {
    ensure_private_dir(profiles)?;
    HostProfile::sweep(profiles).await;
    let profile = HostProfile::new(profiles)?;
    let user_data_dir = profile.dir.path();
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
        _profile: Some(profile),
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
        || bot_id.starts_with(SHARED_HOST_PROFILE)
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
pub mod tests;
