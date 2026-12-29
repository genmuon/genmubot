//! Signed desktop updates: the Windows installer and the Mac app bundle. One manifest names
//! every platform's package for one version, so all desktops move together. Network, file and
//! signature work stays off Rune's UI thread.

use reqwest::{
    StatusCode,
    blocking::Client,
    header::{CONTENT_RANGE, RANGE},
};
use ring::digest::{Context, SHA256};
use std::{
    fmt::Write as _,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
    thread,
    time::Duration,
};
use url::Url;

use super::{signed::*, text};

mod hot;
pub use hot::Backend;

pub const CONFIG_NAME: &str = "desktop-updates.json";
/// This build's manifest key and package file suffix.
#[cfg(target_os = "macos")]
const PLATFORM: (&str, &str) = ("darwin-aarch64", "arm64.zip");
#[cfg(not(target_os = "macos"))]
const PLATFORM: (&str, &str) = ("windows-x86_64", "x64-setup.exe");
const STAGE_PREFIX: &str = "genmubot-update-";
/// `updates/failed`: the version the last install could not finish, and why. The Mac swap
/// script and the Windows setup write it before reopening the old app.
const FAILED_MARKER: &str = "failed";
const INSTALL_FAILED: &str = "The update could not be installed";
const START_FAILED: &str = "The new version did not start, so the previous version was kept";
const MAX_INSTALLER: u64 = 600 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Disabled,
    Idle,
    Checking,
    Current,
    Downloading(String),
    Ready(String),
    Installing(String),
    /// The check could not learn whether a newer version exists (offline, server down, bad
    /// manifest). The app opens anyway and keeps checking; only a known newer version blocks it.
    Unreachable(String),
    /// An attempted install failed. Keep the working version available with a visible Retry.
    KeptPrevious(String),
    Error(String),
}

type Version = [u16; 3];

pub(super) fn version_parts(value: &str) -> Option<Version> {
    let mut parts = value.split('.');
    let mut version = [0; 3];
    for part in &mut version {
        let text = parts.next()?;
        if text.is_empty()
            || (text.len() > 1 && text.starts_with('0'))
            || !text.bytes().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        *part = text.parse().ok()?;
    }
    parts.next().is_none().then_some(version)
}

#[derive(PartialEq, Eq)]
struct Asset {
    version: String,
    name: String,
    url: Url,
    hash: String,
    size: u64,
}

fn manifest(
    config: &Config,
    bytes: &[u8],
    sig: &[u8],
    current: Version,
) -> Result<Option<Asset>, String> {
    let data = verified(config, bytes, sig)?;
    if data["channel"] != CHANNEL {
        return Err("Unexpected update channel".into());
    }
    let version = data["version"].as_str().ok_or("Missing update version")?;
    if version_parts(version).ok_or("Invalid update version")? <= current {
        return Ok(None);
    }
    let name = format!("Genmubot-{version}-{}", PLATFORM.1);
    let url = config
        .feed
        .join(&format!("v{version}/{name}"))
        .map_err(|_| "Invalid update asset URL")?;
    let file = &data[PLATFORM.0];
    if file.is_null() {
        return Err("No update package for this computer".into());
    }
    if file["url"].as_str() != Some(url.as_str()) {
        return Err("Invalid update asset URL".into());
    }
    let hash = file["sha256"]
        .as_str()
        .filter(|s| hex_string(s))
        .ok_or("Invalid update hash")?;
    let size = file["size"]
        .as_u64()
        .filter(|size| (1..=MAX_INSTALLER).contains(size))
        .ok_or("Invalid update size")?;
    Ok(Some(Asset {
        version: version.into(),
        name,
        url,
        hash: hash.into(),
        size,
    }))
}

fn fetch_manifest(
    client: &Client,
    config: &Config,
    current: Version,
) -> Result<Option<Asset>, String> {
    let bytes = metadata(client, config.feed.clone())?;
    let mut signature = config.feed.clone();
    signature.set_path(&format!("{}.sig", signature.path()));
    let signature = metadata(client, signature)?;
    manifest(config, &bytes, &signature, current)
}

fn checked_copy(mut input: impl Read, mut output: impl Write, asset: &Asset) -> Result<(), String> {
    let mut sha = Context::new(&SHA256);
    let mut size = 0;
    let mut chunk = [0; 32 * 1024];
    loop {
        let n = input
            .read(&mut chunk)
            .map_err(|_| "Could not read update package")?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > asset.size {
            return Err("Update package size does not match its manifest".into());
        }
        sha.update(&chunk[..n]);
        output
            .write_all(&chunk[..n])
            .map_err(|_| "Could not save update package")?;
    }
    let mut hash = String::with_capacity(64);
    for byte in sha.finish().as_ref() {
        write!(hash, "{byte:02x}").expect("write to String");
    }
    if size != asset.size || hash != asset.hash {
        return Err("Update package does not match its manifest".into());
    }
    output
        .flush()
        .map_err(|_| "Could not save update package".into())
}

/// Appends at most `limit` bytes of a body; how many arrived, and whether it broke off.
fn append(mut input: impl Read, mut output: File, limit: u64) -> Result<(u64, bool), String> {
    let mut written = 0;
    let mut chunk = [0; 32 * 1024];
    loop {
        let n = match input.read(&mut chunk) {
            Ok(0) => return Ok((written, false)),
            Ok(n) => n,
            Err(_) => return Ok((written, true)),
        };
        if written + n as u64 > limit {
            return Err("Update package size does not match its manifest".into());
        }
        output
            .write_all(&chunk[..n])
            .map_err(|_| "Could not save update package")?;
        written += n as u64;
    }
}

/// Removes staged packages except `keep`'s folder.
fn clear_stages(root: &Path, keep: Option<&str>) {
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && name.starts_with(STAGE_PREFIX)
            && Some(name.as_ref()) != keep
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

struct Staged {
    config: Arc<Config>,
    asset: Asset,
    file: PathBuf,
}

impl Staged {
    /// The staged file is still the one the signed manifest names.
    fn intact(&self) -> Result<(), String> {
        let input = File::open(&self.file).map_err(|_| "Could not open staged update")?;
        checked_copy(input, std::io::sink(), &self.asset)
    }

    fn verify(&self) -> Result<(), String> {
        self.intact()?;
        verify_package(
            &self.file,
            self.config.certificate.as_deref(),
            &self.asset.version,
        )
    }
}

/// Taken from the GUI after preflight, then launched after the managed backend has stopped.
pub struct InstallRequest {
    /// None: the app only opens again, on the hot UI library it staged.
    staged: Option<Staged>,
    profile: PathBuf,
    port: u16,
    /// Reopen in the tray, as a start at login did.
    background: bool,
    automatic: bool,
}

impl InstallRequest {
    pub fn launch(self) -> Result<(), String> {
        self.launch_with(launch_package)
    }

    fn launch_with(
        self,
        launch: impl FnOnce(&Path, &str, &Path, u16, bool) -> Result<(), String>,
    ) -> Result<(), String> {
        let Some(staged) = &self.staged else {
            #[cfg(target_os = "macos")]
            return relaunch(&self.profile, self.port, self.background);
            #[cfg(not(target_os = "macos"))]
            return Err("No update installer was selected".into());
        };
        let result = (|| {
            // On a Mac launch_package unpacks and checks the very bundle it installs; checking it
            // here too would unpack the same file twice in a row.
            #[cfg(target_os = "macos")]
            staged.intact()?;
            #[cfg(not(target_os = "macos"))]
            staged.verify()?;
            // The installer may still read the package after this exits.
            launch(
                &staged.file,
                &staged.asset.version,
                &self.profile,
                self.port,
                self.background,
            )
        })();
        if result.is_err() {
            // The unchanged app must get past its startup gate when the user opens it again.
            let marker = self.profile.join("updates").join(FAILED_MARKER);
            let _ = fs::write(marker, format!("{}\ninstall\n", staged.asset.version));
        }
        result
    }
}

/// Set on the app opened again by `relaunch`: the process it replaces, still quitting.
#[cfg(target_os = "macos")]
const RELAUNCH_AFTER: &str = "GENMUBOT_RELAUNCH_AFTER";

/// Keep UI library activation in the test harness until backend startup and idle restart
/// are verified together. The installed launcher uses its bundled library in this phase.
#[cfg(target_os = "macos")]
pub(crate) const CLIENT_HOT_PREVIEW: bool = cfg!(test);

/// Opens this app again, with this process's environment, once this process is gone.
#[cfg(target_os = "macos")]
fn relaunch(profile: &Path, port: u16, background: bool) -> Result<(), String> {
    let failed = |_| "Could not open Genmubot again".to_owned();
    let mut command = std::process::Command::new(std::env::current_exe().map_err(failed)?);
    background_env(&mut command, background);
    command
        .env("GENMUBOT_RUNE_HOME", profile)
        .env("GENMUBOT_PORT", port.to_string())
        .env(RELAUNCH_AFTER, std::process::id().to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    command.spawn().map(drop).map_err(failed)
}

/// A relaunched app waits here, before it claims the profile, for the one it replaces.
#[cfg(target_os = "macos")]
pub fn wait_for_previous() {
    let Some(pid) = std::env::var(RELAUNCH_AFTER)
        .ok()
        .and_then(|pid| pid.parse::<i32>().ok())
        .filter(|pid| *pid > 0)
    else {
        return;
    };
    // SAFETY: called first thing at launch, before the app starts any thread.
    unsafe { std::env::remove_var(RELAUNCH_AFTER) };
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while process_exists(pid) && std::time::Instant::now() < deadline {
        thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(target_os = "macos")]
fn process_exists(pid: i32) -> bool {
    // SAFETY: signal 0 only checks the positive PID, without signaling it.
    let alive = unsafe { libc::kill(pid, 0) == 0 };
    alive || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

#[cfg(target_os = "macos")]
fn client_trial(root: &Path) -> Option<(i32, String)> {
    let trial = fs::read_to_string(root.join(hot::TRYING)).ok()?;
    let (pid, name) = trial.trim_end().split_once('\n')?;
    let pid = pid.parse::<i32>().ok().filter(|pid| *pid > 0)?;
    Some((pid, name.into()))
}

#[cfg(target_os = "macos")]
fn record_refusal(root: &Path, name: &str) -> Option<()> {
    fs::write(root.join(hot::CLIENT.refused), name).ok()?;
    fs::remove_file(root.join(hot::TRYING)).ok()
}

/// The bundled UI library selects a verified UI library and a compatible staged backend.
#[cfg(target_os = "macos")]
pub fn staged_client(profile: &Path, version: &str) -> Option<Backend> {
    let config = config_location().as_deref().and_then(load_config)?;
    select_client(&config, &profile.join("updates"), version)
}

#[cfg(target_os = "macos")]
fn select_client(config: &Config, root: &Path, version: &str) -> Option<Backend> {
    if let Some((pid, name)) = client_trial(root) {
        // A launcher may be loading the library before it takes the app's lifetime lock.
        if process_exists(pid) {
            return None;
        }
        record_refusal(root, &name)?;
    }
    let backend = hot::staged(config, root, version, &hot::BACKEND)?;
    let library = hot::staged(config, root, version, &hot::CLIENT)?;
    if library.build > backend.build {
        return None;
    }
    let name = hot::stage(&hot::CLIENT, version, library.build);
    fs::write(
        root.join(hot::TRYING),
        format!("{}\n{name}\n", std::process::id()),
    )
    .ok()?;
    Some(library)
}

/// Only the process that tried a UI library may accept or refuse its launch.
#[cfg(target_os = "macos")]
pub fn refuse_client(profile: &Path) {
    let root = profile.join("updates");
    if let Some((pid, name)) = client_trial(&root)
        && pid as u32 == std::process::id()
    {
        let _ = record_refusal(&root, &name);
    }
}

#[cfg(target_os = "macos")]
pub fn client_ran(profile: &Path) {
    let root = profile.join("updates");
    if client_trial(&root).is_some_and(|(pid, _)| pid as u32 == std::process::id()) {
        let _ = fs::remove_file(root.join(hot::TRYING));
    }
}

/// Starts the next app in the tray only when this one started there at login.
fn background_env(command: &mut std::process::Command, background: bool) {
    if background {
        command.env("GENMUBOT_RUNE_BACKGROUND", "1");
    } else {
        command.env_remove("GENMUBOT_RUNE_BACKGROUND");
    }
}

struct State {
    phase: Phase,
    ready: Option<Staged>,
    install: Option<InstallRequest>,
    /// A newer version was seen; later failures keep blocking until a check finds none.
    newer: bool,
    /// A version that downloaded but could not be verified or installed here, and why.
    /// Automatic checks report it again instead of downloading it; Retry clears it.
    failed: Option<(String, String)>,
    /// The failure an automatic recheck leaves on screen until it has an answer.
    held: Option<Phase>,
    /// The hot-updated backend to run, and when its manifest is next read.
    backend: Option<Backend>,
    next_backend: Option<std::time::Instant>,
    /// The build of the text pack that is over the bundled words now.
    text: Option<u32>,
    /// The newest staged hot UI library, and the build of the one running (None: the bundled).
    #[cfg(target_os = "macos")]
    client: Option<Backend>,
    #[cfg(target_os = "macos")]
    running_client: Option<u32>,
    /// When the running hot UI library has kept going long enough not to be refused.
    #[cfg(target_os = "macos")]
    client_settles: Option<std::time::Instant>,
}

#[derive(Clone)]
pub struct Updater {
    config: Option<Arc<Config>>,
    config_path: Option<PathBuf>,
    current: Version,
    profile: PathBuf,
    port: u16,
    state: Arc<Mutex<State>>,
    /// How much of the package being downloaded has arrived, 0–100.
    percent: Arc<AtomicU8>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

/// Counts what the download has read and wakes the window each whole percent.
struct Counted<'a, R> {
    inner: R,
    read: u64,
    total: u64,
    updater: &'a Updater,
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read += n as u64;
        let percent = (self.read.saturating_mul(100) / self.total.max(1)).min(100) as u8;
        if self.updater.percent.swap(percent, Ordering::Relaxed) != percent {
            (self.updater.wake)();
        }
        Ok(n)
    }
}

fn load_config(path: &Path) -> Option<Arc<Config>> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(MAX_METADATA + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_METADATA {
        return None;
    }
    Config::parse(&bytes).map(Arc::new)
}

impl Updater {
    pub fn open(
        profile: &Path,
        port: u16,
        version: &str,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let current = version_parts(version);
        let config_path = current.and_then(|_| config_location());
        let config = config_path.as_deref().and_then(load_config);
        let phase = if config.is_some() {
            Phase::Idle
        } else {
            Phase::Disabled
        };
        let failed = fs::read_to_string(profile.join("updates").join(FAILED_MARKER))
            .ok()
            .and_then(|text| {
                let mut lines = text.lines();
                let version = lines.next()?.to_owned();
                if version_parts(&version)? <= current? {
                    return None;
                }
                let reason = match lines.next() {
                    Some("start") => START_FAILED,
                    Some("install:3") => "Genmubot 需要 Microsoft Edge WebView2，装好后再试一次。",
                    Some("install:5") => {
                        "Genmubot 还没完全停下。请打开它，从托盘停止任务并退出，再重试。"
                    }
                    _ => INSTALL_FAILED,
                };
                Some((version, reason.to_owned()))
            });
        let backend = config.as_deref().and_then(|config| {
            hot::staged(config, &profile.join("updates"), version, &hot::BACKEND)
        });
        let text = config
            .as_deref()
            .and_then(|config| text::staged(config, &profile.join("updates"), version));
        #[cfg(target_os = "macos")]
        let client = config
            .as_deref()
            .filter(|_| CLIENT_HOT_PREVIEW)
            .and_then(|config| {
                hot::staged(config, &profile.join("updates"), version, &hot::CLIENT)
            });
        #[cfg(target_os = "macos")]
        let running_client = client
            .as_ref()
            .filter(|client| {
                client_trial(&profile.join("updates")).is_some_and(|(pid, name)| {
                    pid as u32 == std::process::id()
                        && name == hot::stage(&hot::CLIENT, version, client.build)
                })
            })
            .map(|client| client.build);
        Self {
            config,
            config_path,
            current: current.unwrap_or_default(),
            profile: profile.to_owned(),
            port,
            state: Arc::new(Mutex::new(State {
                phase,
                ready: None,
                install: None,
                newer: false,
                failed,
                held: None,
                backend,
                next_backend: None,
                text,
                #[cfg(target_os = "macos")]
                client,
                #[cfg(target_os = "macos")]
                running_client,
                #[cfg(target_os = "macos")]
                client_settles: running_client
                    .map(|_| std::time::Instant::now() + Duration::from_secs(15)),
            })),
            percent: Arc::default(),
            wake: Arc::new(wake),
        }
    }

    pub fn phase(&self) -> Phase {
        let state = self.state.lock().unwrap();
        match &state.held {
            Some(held) if state.phase == Phase::Checking => held.clone(),
            _ => state.phase.clone(),
        }
    }

    pub fn percent(&self) -> u8 {
        self.percent.load(Ordering::Relaxed)
    }

    fn publish(&self, phase: Phase) {
        self.state.lock().unwrap().phase = phase;
        (self.wake)();
    }

    /// A timer or focus check: a version that already failed here is not fetched again.
    pub fn check(&self) {
        self.start_check(false);
    }

    /// The user's Retry: tries a version that failed before, too.
    pub fn retry(&self) {
        self.start_check(true);
    }

    fn forget_failure(&self) {
        self.state.lock().unwrap().failed = None;
        let _ = fs::remove_file(self.profile.join("updates").join(FAILED_MARKER));
    }

    fn start_check(&self, manual: bool) {
        {
            let mut state = self.state.lock().unwrap();
            // Retry pressed while an automatic recheck runs behind the failure: that check is
            // shown.
            if manual && state.phase == Phase::Checking && state.held.take().is_some() {
                drop(state);
                self.forget_failure();
                (self.wake)();
                return;
            }
            if !matches!(
                state.phase,
                Phase::Disabled
                    | Phase::Idle
                    | Phase::Current
                    | Phase::Unreachable(_)
                    | Phase::KeptPrevious(_)
                    | Phase::Error(_)
            ) {
                return;
            }
            // A development build has nowhere to read a channel from and nothing to update.
            if self.config_path.is_none() && self.config.is_none() {
                return;
            }
            // An automatic recheck leaves a failure on screen until it has an answer.
            let held = (!manual
                && matches!(
                    state.phase,
                    Phase::Error(_) | Phase::Unreachable(_) | Phase::KeptPrevious(_)
                ))
            .then(|| state.phase.clone());
            state.held = held;
            state.phase = Phase::Checking;
        }
        if manual {
            self.forget_failure();
        }
        (self.wake)();
        let Some(config) = self.check_config() else {
            self.publish(Phase::Error(
                "Update configuration is missing or invalid".into(),
            ));
            return;
        };
        let updater = self.clone();
        thread::spawn(move || {
            let outcome = updater.fetch_update(&config);
            let current = matches!(outcome, Ok(None));
            updater.complete_check(outcome);
            // Only after the answer is out: the app never waits at its startup check for a
            // backend to download. It opens on the one it has and switches once idle.
            if current {
                updater.check_backend(&config);
            }
        });
    }

    fn check_config(&self) -> Option<Arc<Config>> {
        match self.config_path.as_deref() {
            Some(path) => load_config(path),
            None => self.config.clone(),
        }
    }

    fn complete_check(&self, outcome: Result<Option<Staged>, String>) {
        match outcome {
            Ok(Some(staged)) => {
                let version = staged.asset.version.clone();
                {
                    let mut state = self.state.lock().unwrap();
                    state.ready = Some(staged);
                    state.phase = Phase::Ready(version);
                }
                (self.wake)();
            }
            Ok(None) => {
                self.state.lock().unwrap().newer = false;
                self.publish(Phase::Current);
            }
            Err(error) => {
                eprintln!("Desktop update check failed: {error}");
                // Until some check has seen a newer version, the app may open.
                let phase = {
                    let state = self.state.lock().unwrap();
                    if state.newer {
                        Phase::Error(error)
                    } else if let Some((_, reason)) = &state.failed {
                        Phase::KeptPrevious(reason.clone())
                    } else {
                        Phase::Unreachable(error)
                    }
                };
                self.publish(phase);
            }
        }
    }

    fn fetch_update(&self, config: &Arc<Config>) -> Result<Option<Staged>, String> {
        let stage_root = self.profile.join("updates");
        fs::create_dir_all(&stage_root).map_err(|_| "Could not create update directory")?;
        let client = client()?;
        let asset = fetch_manifest(&client, config, self.current)?;
        let stage = asset
            .as_ref()
            .map(|asset| format!("{STAGE_PREFIX}{}", asset.version));
        clear_stages(&stage_root, stage.as_deref());
        let (Some(asset), Some(stage)) = (asset, stage) else {
            self.forget_failure();
            return Ok(None);
        };
        let failed = self.state.lock().unwrap().failed.clone();
        if let Some((version, error)) = failed
            && version == asset.version
        {
            return Err(error);
        }
        self.state.lock().unwrap().newer = true;
        // Whether this app can replace itself is known before anything is downloaded.
        preflight()?;
        self.percent.store(0, Ordering::Relaxed);
        self.publish(Phase::Downloading(asset.version.clone()));
        let directory = stage_root.join(stage);
        fs::create_dir_all(&directory).map_err(|_| "Could not stage update package")?;
        let file = directory.join(&asset.name);
        // A package downloaded earlier, and not installed yet, is used again.
        if !File::open(&file)
            .is_ok_and(|input| checked_copy(input, std::io::sink(), &asset).is_ok())
        {
            let part = directory.join(format!("{}.part", asset.name));
            self.download(&client, &asset, &part)?;
            fs::rename(&part, &file).map_err(|_| "Could not stage update package")?;
        }
        if let Err(error) = verify_package(&file, config.certificate.as_deref(), &asset.version) {
            self.state.lock().unwrap().failed = Some((asset.version.clone(), error.clone()));
            return Err(error);
        }
        Ok(Some(Staged {
            config: config.clone(),
            asset,
            file,
        }))
    }

    /// Downloads into `part`, continuing from what an earlier attempt left. Each attempt has
    /// DOWNLOAD_TIMEOUT; a slow link keeps going as long as every attempt brings more bytes.
    fn download(&self, client: &Client, asset: &Asset, part: &Path) -> Result<(), String> {
        loop {
            let have = fs::metadata(part).map_or(0, |metadata| metadata.len());
            if have >= asset.size {
                break;
            }
            let mut request = client.get(asset.url.clone()).timeout(DOWNLOAD_TIMEOUT);
            if have > 0 {
                request = request.header(RANGE, format!("bytes={have}-"));
            }
            let reply = send(request)?;
            let resumed = have > 0
                && reply.status() == StatusCode::PARTIAL_CONTENT
                && reply
                    .headers()
                    .get(CONTENT_RANGE)
                    .and_then(|range| range.to_str().ok())
                    .is_some_and(|range| range.starts_with(&format!("bytes {have}-")));
            if !resumed && reply.status() != StatusCode::OK {
                return Err(format!(
                    "Update server returned HTTP {}",
                    reply.status().as_u16()
                ));
            }
            let start = if resumed { have } else { 0 };
            let output = if resumed {
                OpenOptions::new().append(true).open(part)
            } else {
                File::create(part)
            }
            .map_err(|_| "Could not stage update package")?;
            let input = Counted {
                inner: reply,
                read: start,
                total: asset.size,
                updater: self,
            };
            let appended = append(input, output, asset.size - start);
            let (written, broke) = appended.inspect_err(|_| {
                let _ = fs::remove_file(part);
            })?;
            // A server that ignores Range starts over each time: only a longer saved file counts
            // as progress, or a connection that always drops at the same byte would retry forever.
            if start + written <= have {
                return Err(if broke {
                    "Could not read update package"
                } else {
                    "Update package does not match its manifest"
                }
                .into());
            }
        }
        let checked = File::open(part)
            .map_err(|_| "Could not open staged update".to_owned())
            .and_then(|input| checked_copy(input, std::io::sink(), asset));
        if checked.is_err() {
            let _ = fs::remove_file(part);
        }
        checked
    }

    /// Call at the startup gate or for an explicit restart. `background` reopens in the tray.
    pub fn request_install(&self, background: bool) {
        self.prepare_install(background, false, |_, staged| {
            staged.verify().map(|()| true)
        });
    }

    /// The idle backend already retired. Confirm the candidate remains published before quitting.
    pub fn request_automatic_install(&self, background: bool) {
        self.prepare_install(background, true, |updater, staged| {
            staged.verify()?;
            updater.still_published(&client()?, staged)
        });
    }

    fn still_published(&self, client: &Client, staged: &Staged) -> Result<bool, String> {
        let config = self
            .check_config()
            .ok_or("Update configuration is missing or invalid")?;
        Ok(config.certificate == staged.config.certificate
            && fetch_manifest(client, &config, self.current)?.as_ref() == Some(&staged.asset))
    }

    fn prepare_install(
        &self,
        background: bool,
        automatic: bool,
        preflight: impl FnOnce(&Self, &Staged) -> Result<bool, String> + Send + 'static,
    ) {
        let staged = {
            let mut state = self.state.lock().unwrap();
            let Some(staged) = state.ready.take() else {
                return;
            };
            state.phase = Phase::Installing(staged.asset.version.clone());
            staged
        };
        (self.wake)();
        let updater = self.clone();
        thread::spawn(move || match preflight(&updater, &staged) {
            Ok(true) => {
                updater.state.lock().unwrap().install = Some(InstallRequest {
                    staged: Some(staged),
                    profile: updater.profile.clone(),
                    port: updater.port,
                    background,
                    automatic,
                });
                (updater.wake)();
            }
            Ok(false) => updater.publish(Phase::Idle),
            Err(error) => {
                eprintln!("Desktop update preflight failed: {error}");
                updater.publish(Phase::Error(error));
            }
        });
    }

    pub fn take_install_request(
        &self,
        automatic_allowed: impl FnOnce() -> bool,
    ) -> Option<InstallRequest> {
        let mut state = self.state.lock().unwrap();
        let request = state.install.take()?;
        if request.automatic && !automatic_allowed() {
            // A restart onto a hot UI library is asked for again; a package waits as Ready.
            if let Some(staged) = request.staged {
                state.phase = Phase::Ready(staged.asset.version.clone());
                state.ready = Some(staged);
                drop(state);
                (self.wake)();
            }
            return None;
        }
        Some(request)
    }

    /// A hot UI library newer than the one running waits for the app to open again.
    #[cfg(target_os = "macos")]
    pub fn client_waiting(&self) -> bool {
        if !CLIENT_HOT_PREVIEW {
            return false;
        }
        let state = self.state.lock().unwrap();
        state.client.as_ref().is_some_and(|client| {
            state
                .backend
                .as_ref()
                .is_some_and(|backend| backend.build >= client.build)
                && state
                    .running_client
                    .is_none_or(|running| client.build > running)
        })
    }

    /// The idle backend already retired: the app quits and opens again on the new UI library.
    #[cfg(target_os = "macos")]
    pub fn request_relaunch(&self, background: bool) {
        self.state.lock().unwrap().install = Some(InstallRequest {
            staged: None,
            profile: self.profile.clone(),
            port: self.port,
            background,
            automatic: true,
        });
    }

    /// The hot UI library running has kept going for a while: it is not refused at the next
    /// launch, whatever ends this one.
    #[cfg(target_os = "macos")]
    pub fn client_settled(&self) {
        let mut state = self.state.lock().unwrap();
        if state
            .client_settles
            .is_some_and(|at| std::time::Instant::now() >= at)
        {
            state.client_settles = None;
            client_ran(&self.profile);
        }
    }
}

/// The installer's fixed ProductVersion resource, as `major.minor.patch`.
#[cfg(windows)]
fn product_version(file: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
    };
    let path: Vec<u16> = file.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: `path` is a live NUL-terminated UTF-16 string; the handle out-param is optional.
    let size = unsafe { GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut()) };
    if size == 0 {
        return None;
    }
    let mut data = vec![0u8; size as usize];
    // SAFETY: `data` is a live, writable buffer of exactly `size` bytes; `path` as above.
    if unsafe { GetFileVersionInfoW(path.as_ptr(), 0, size, data.as_mut_ptr().cast()) } == 0 {
        return None;
    }
    let root = [u16::from(b'\\'), 0];
    let mut info = std::ptr::null_mut();
    let mut length = 0;
    // SAFETY: `data` holds the version block just read, `root` is NUL-terminated, and `info`
    // and `length` are live out-params.
    if unsafe { VerQueryValueW(data.as_ptr().cast(), root.as_ptr(), &mut info, &mut length) } == 0
        || (length as usize) < size_of::<VS_FIXEDFILEINFO>()
    {
        return None;
    }
    let offset = info.addr().checked_sub(data.as_ptr().addr())?;
    let bytes = data.get(offset..)?.get(..size_of::<VS_FIXEDFILEINFO>())?;
    // SAFETY: the checked slice contains a whole integer-only record. The byte buffer
    // doesn't guarantee DWORD alignment, so don't borrow the record through a cast.
    let info = unsafe { bytes.as_ptr().cast::<VS_FIXEDFILEINFO>().read_unaligned() };
    let (high, low) = (info.dwProductVersionMS, info.dwProductVersionLS);
    (low & 0xffff == 0).then(|| format!("{}.{}.{}", high >> 16, high & 0xffff, low >> 16))
}

#[cfg(windows)]
fn verify_package(file: &Path, certificate: Option<&str>, version: &str) -> Result<(), String> {
    // Without a pinned signer there is nothing for PowerShell to check: the version is
    // read in process, so a blocked or slow PowerShell cannot hold the update. PowerShell
    // remains the fallback if Windows cannot read the resource.
    if certificate.is_none()
        && let Some(found) = product_version(file)
    {
        return (found == version)
            .then_some(())
            .ok_or_else(|| "Update installer product version does not match".into());
    }
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
        time::Instant,
    };
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .ok_or("Cannot find Windows PowerShell")?;
    let powershell = root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut code = String::from("$ErrorActionPreference = 'Stop'; ");
    if certificate.is_some() {
        code.push('\n');
        code.push_str(include_str!(
            "../../../scripts/windows-update-signature.ps1"
        ));
        code.push_str("\nWrite-UpdateSignerIdentity; ");
    }
    code.push_str("[Console]::WriteLine([Diagnostics.FileVersionInfo]::GetVersionInfo($env:GENMUBOT_UPDATE_FILE).ProductVersion)");
    let mut child = Command::new(powershell)
        .args(["-NoProfile", "-NonInteractive", "-Command", &code])
        .env("GENMUBOT_UPDATE_FILE", file)
        .env_remove("PSModulePath")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Could not start Windows installer verification")?;
    let stdout = child.stdout.take().expect("piped stdout");
    let reader = thread::spawn(move || {
        let mut output = String::new();
        stdout
            .take(4097)
            .read_to_string(&mut output)
            .map(|_| output)
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if start.elapsed() < META_TIMEOUT => thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let output = reader
        .join()
        .ok()
        .and_then(Result::ok)
        .filter(|text| text.len() <= 4096)
        .ok_or("Could not read Windows installer verification")?;
    if !status.is_some_and(|status| status.success()) {
        return Err("Windows could not verify the update installer".into());
    }
    validate_installer_identity(&output, certificate, version)
}

#[cfg(any(windows, test))]
fn validate_installer_identity(
    output: &str,
    certificate: Option<&str>,
    version: &str,
) -> Result<(), String> {
    let mut lines = output.lines();
    if let Some(name) = certificate
        && !lines.next().is_some_and(|line| {
            let expected: String = name.bytes().map(|b| format!("{b:02x}")).collect();
            line.eq_ignore_ascii_case(&expected)
        })
    {
        return Err("Update installer signing certificate does not match".into());
    }
    if lines.next() != Some(version) || lines.next().is_some() {
        return Err("Update installer product version does not match".into());
    }
    Ok(())
}

#[cfg(windows)]
fn launch_package(
    file: &Path,
    _version: &str,
    profile: &Path,
    port: u16,
    background: bool,
) -> Result<(), String> {
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};
    let mut command = Command::new(file);
    background_env(&mut command, background);
    command
        .args(["--updated", "/S", "--force-run"])
        .arg(format!("--updated-pid={}", std::process::id()))
        .env("GENMUBOT_RUNE_HOME", profile)
        .env("GENMUBOT_PORT", port.to_string())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Could not start the update installer".into())
        .map(drop)
}

/// The Personal Edition also ships as a Mac bundle or Windows executable. Its session
/// policy opts out of the signed update channel, including checks on focus and timers.
pub fn config_location() -> Option<PathBuf> {
    let hooks = crate::hooks::default_hooks();
    channel_path(
        &std::env::current_exe().ok()?,
        hooks.policy().startup_updates_enabled,
    )
}

fn channel_path(exe: &Path, enabled: bool) -> Option<PathBuf> {
    if !enabled {
        return None;
    }
    // An enabled channel must still report a missing or unreadable configuration.
    if cfg!(all(windows, target_arch = "x86_64")) {
        return Some(exe.with_file_name(CONFIG_NAME));
    }
    #[cfg(target_os = "macos")]
    if let Some(bundle) = mac::bundle_of(exe) {
        return Some(bundle.join("Contents/Resources").join(CONFIG_NAME));
    }
    None
}

#[cfg(target_os = "macos")]
fn preflight() -> Result<(), String> {
    mac::running().map(drop)
}

#[cfg(not(target_os = "macos"))]
fn preflight() -> Result<(), String> {
    Ok(())
}

#[cfg(target_os = "macos")]
fn verify_package(file: &Path, _: Option<&str>, version: &str) -> Result<(), String> {
    mac::unpack(file, version, &mac::running()?).map(drop)
}

#[cfg(target_os = "macos")]
fn launch_package(
    file: &Path,
    version: &str,
    profile: &Path,
    port: u16,
    background: bool,
) -> Result<(), String> {
    mac::launch(
        &mac::unpack(file, version, &mac::running()?)?,
        version,
        profile,
        port,
        background,
    )
}

#[cfg(not(any(windows, target_os = "macos")))]
fn verify_package(_: &Path, _: Option<&str>, _: &str) -> Result<(), String> {
    Err("Desktop updates are unavailable on this system".into())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn launch_package(_: &Path, _: &str, _: &Path, _: u16, _: bool) -> Result<(), String> {
    Err("Desktop updates are unavailable on this system".into())
}

/// Swaps the Mac bundle once the old app has exited, then opens the new one. The old bundle
/// is kept until the new one has run for 15 seconds without failing. If any step fails, the
/// old bundle opens again after `updates/failed` records the version, so it does not retry
/// on its own: the user's Retry does.
#[cfg(any(target_os = "macos", all(test, unix)))]
const MAC_SWAP: &str = r#"pid=$1 new=$2 target=$3 version=$4 marker=$5
while kill -0 "$pid" 2>/dev/null; do sleep 0.2; done
old() {
  mkdir -p "$(dirname "$marker")" && printf '%s\n%s\n' "$version" "$1" > "$marker"
  exec "$target/Contents/MacOS/GenmubotRune"
}
rm -rf "$target.new" "$target.old" || old install
/usr/bin/ditto "$new" "$target.new" || { rm -rf "$target.new"; old install; }
mv "$target" "$target.old" || { rm -rf "$target.new"; old install; }
mv "$target.new" "$target" || { mv "$target.old" "$target"; old install; }
"$target/Contents/MacOS/GenmubotRune" &
app=$!
i=0
while [ "$i" -lt 75 ] && kill -0 "$app" 2>/dev/null; do sleep 0.2; i=$((i + 1)); done
if kill -0 "$app" 2>/dev/null || wait "$app"; then rm -rf "$target.old"; exit 0; fi
mv "$target" "$target.bad" && mv "$target.old" "$target" && rm -rf "$target.bad" && old start
exec "$target/Contents/MacOS/GenmubotRune""#;

#[cfg(target_os = "macos")]
mod mac {
    use super::MAC_SWAP;
    use std::{
        fs,
        os::unix::process::CommandExt,
        path::{Path, PathBuf},
        process::{Command, Stdio},
    };

    const BUNDLE_ID: &str = "com.genmuon.genmubot";

    /// `X.app` for `X.app/Contents/MacOS/<binary>`.
    pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
        let macos = exe.parent()?;
        let contents = macos.parent()?;
        let bundle = contents.parent()?;
        (macos.file_name()? == "MacOS"
            && contents.file_name()? == "Contents"
            && bundle.extension()? == "app")
            .then(|| bundle.to_owned())
    }

    pub fn running() -> Result<PathBuf, String> {
        let exe = std::env::current_exe()
            .and_then(|exe| exe.canonicalize())
            .map_err(|_| "Genmubot must run from its app bundle to update")?;
        let bundle = bundle_of(&exe).ok_or("Genmubot must run from its app bundle to update")?;
        // Gatekeeper runs a quarantined download from a read-only copy until it is moved.
        if bundle.to_string_lossy().contains("/AppTranslocation/") {
            return Err(
                "Move Genmubot to the Applications folder, then open it again to update".into(),
            );
        }
        let folder = bundle
            .parent()
            .ok_or("Genmubot cannot replace itself in this folder")?;
        tempfile::Builder::new()
            .prefix(".genmubot-update-")
            .tempdir_in(folder)
            .map_err(|_| "Genmubot cannot replace itself in this folder")?;
        Ok(bundle)
    }

    fn ok(command: &mut Command) -> Option<std::process::Output> {
        command
            .stdin(Stdio::null())
            .output()
            .ok()
            .filter(|out| out.status.success())
    }

    fn plist(app: &Path, key: &str) -> Option<String> {
        let out = ok(Command::new("/usr/bin/plutil")
            .args(["-extract", key, "raw", "-o", "-"])
            .arg(app.join("Contents/Info.plist")))?;
        Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    /// The Developer ID team, or None for an ad-hoc signature.
    fn team(app: &Path) -> Result<Option<String>, String> {
        let out = ok(Command::new("/usr/bin/codesign")
            .args(["-d", "--verbose=2"])
            .arg(app))
        .ok_or("The update's code signature is invalid")?;
        Ok(super::team_line(&String::from_utf8_lossy(&out.stderr)))
    }

    /// Unzips next to the staged file and checks the bundle before anything replaces the app:
    /// a valid signature from the same team as the running app, its identifier and version.
    pub fn unpack(file: &Path, version: &str, running: &Path) -> Result<PathBuf, String> {
        let folder = file.with_extension("unpacked");
        let _ = fs::remove_dir_all(&folder);
        ok(Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .arg(file)
            .arg(&folder))
        .ok_or("The update package could not be opened")?;
        let entries: Vec<_> = fs::read_dir(&folder)
            .map_err(|_| "The update package could not be opened")?
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        if entries != ["Genmubot.app"] {
            return Err("Update bundle does not match its manifest".into());
        }
        let app = folder.join("Genmubot.app");
        ok(Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&app))
        .ok_or("The update's code signature is invalid")?;
        if plist(&app, "CFBundleIdentifier").as_deref() != Some(BUNDLE_ID)
            || plist(&app, "CFBundleShortVersionString").as_deref() != Some(version)
        {
            return Err("Update bundle does not match its manifest".into());
        }
        if team(&app)? != team(running)? {
            return Err("Update signing team does not match".into());
        }
        Ok(app)
    }

    pub fn launch(
        app: &Path,
        version: &str,
        profile: &Path,
        port: u16,
        background: bool,
    ) -> Result<(), String> {
        let target = running()?;
        let mut command = Command::new("/bin/sh");
        super::background_env(&mut command, background);
        command
            .args(["-c", MAC_SWAP, "genmubot-update"])
            .arg(std::process::id().to_string())
            .arg(app)
            .arg(target)
            .arg(version)
            .arg(profile.join("updates").join(super::FAILED_MARKER))
            .env("GENMUBOT_RUNE_HOME", profile)
            .env("GENMUBOT_PORT", port.to_string())
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "Could not start the update installer".into())
            .map(drop)
    }
}

/// `TeamIdentifier=` from `codesign -d --verbose=2`; ad-hoc signatures say "not set".
#[cfg(any(target_os = "macos", test))]
fn team_line(text: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.strip_prefix("TeamIdentifier="))
        .filter(|team| *team != "not set")
        .map(str::to_owned)
}

#[cfg(test)]
mod tests;
