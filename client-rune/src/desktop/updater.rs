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
                    Some("install:5") => "请先在托盘里退出 Genmubot，再重试。",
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
    // SAFETY: on success `info` points inside `data`, which outlives this borrow, and `length`
    // covers a whole `VS_FIXEDFILEINFO`. It sits DWORD-aligned in the block, and `data` is a
    // system-allocator heap buffer (no custom allocator here), so the read is aligned.
    let info = unsafe { &*(info as *const VS_FIXEDFILEINFO) };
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
        hooks.session().startup_updates_enabled(),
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
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use reqwest::redirect::Policy;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::Value;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::TempDir;

    const FEED: &str = "https://updates.example.com/desktop/stable/latest.json";
    const HASH: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

    fn asset_url() -> String {
        format!(
            "https://updates.example.com/desktop/stable/v0.3.1/Genmubot-0.3.1-{}",
            PLATFORM.1
        )
    }

    fn fixture() -> (Ed25519KeyPair, Value) {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let mut spki = ED25519_SPKI.to_vec();
        spki.extend_from_slice(pair.public_key().as_ref());
        let pem = format!(
            "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
            STANDARD.encode(spki)
        );
        (
            pair,
            json!({"feedUrl":FEED,"manifestPublicKey":pem,"backupPublicKey":backup_pem(),"certificateSubject":null}),
        )
    }

    fn backup() -> Ed25519KeyPair {
        Ed25519KeyPair::from_seed_unchecked(&[9; 32]).unwrap()
    }

    fn backup_pem() -> String {
        let mut spki = ED25519_SPKI.to_vec();
        spki.extend_from_slice(backup().public_key().as_ref());
        format!(
            "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
            STANDARD.encode(spki)
        )
    }

    fn signed(pair: &Ed25519KeyPair, version: &str, url: &str) -> (Vec<u8>, Vec<u8>) {
        let mut data = json!({"channel":"stable","version":version});
        data[PLATFORM.0] = json!({"url":url,"sha256":HASH,"size":5});
        let bytes = serde_json::to_vec(&data).unwrap();
        let sig = STANDARD.encode(pair.sign(&bytes)).into_bytes();
        (bytes, sig)
    }

    fn observing_updater() -> (Updater, TempDir, Arc<AtomicUsize>) {
        let (_, raw) = fixture();
        let mut config = Config::parse(&serde_json::to_vec(&raw).unwrap()).unwrap();
        // A broken in-flight guard must still never contact an external host.
        config.feed = Url::parse("http://127.0.0.1:0/stable/latest.json").unwrap();
        let profile = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let wake_calls = calls.clone();
        (
            Updater {
                config: Some(Arc::new(config)),
                config_path: None,
                current: [0, 3, 0],
                profile: profile.path().to_owned(),
                port: 4438,
                state: Arc::new(Mutex::new(State {
                    phase: Phase::Checking,
                    ready: None,
                    install: None,
                    newer: false,
                    failed: None,
                    held: None,
                    backend: None,
                    next_backend: None,
                    text: None,
                    #[cfg(target_os = "macos")]
                    client: None,
                    #[cfg(target_os = "macos")]
                    running_client: None,
                    #[cfg(target_os = "macos")]
                    client_settles: None,
                })),
                percent: Arc::default(),
                wake: Arc::new(move || {
                    wake_calls.fetch_add(1, Ordering::SeqCst);
                }),
            },
            profile,
            calls,
        )
    }

    fn staged_fixture(root: &Path, bytes: &[u8]) -> Staged {
        let (pair, raw) = fixture();
        let config = Arc::new(Config::parse(&serde_json::to_vec(&raw).unwrap()).unwrap());
        let (body, signature) = signed(&pair, "0.3.1", &asset_url());
        let asset = manifest(&config, &body, &signature, [0, 3, 0])
            .unwrap()
            .unwrap();
        let file = root.join(&asset.name);
        fs::write(&file, bytes).unwrap();
        Staged {
            config,
            asset,
            file,
        }
    }

    fn hot_manifest(
        pair: &Ed25519KeyPair,
        feed: &str,
        build: u32,
        body: &[u8],
    ) -> (Vec<u8>, Vec<u8>) {
        let mut hash = String::new();
        for byte in ring::digest::digest(&SHA256, body).as_ref() {
            write!(hash, "{byte:02x}").unwrap();
        }
        let url = Url::parse(feed)
            .unwrap()
            .join(&format!("v0.3.0/backend-{build}/{}", hot::PLATFORM.1))
            .unwrap();
        let mut data = json!({"channel":"stable","kind":"backend","base":"0.3.0","build":build});
        data[hot::PLATFORM.0] = json!({"url":url.as_str(),"sha256":hash,"size":body.len()});
        let bytes = serde_json::to_vec(&data).unwrap();
        let sig = STANDARD.encode(pair.sign(&bytes)).into_bytes();
        (bytes, sig)
    }

    #[test]
    fn a_backend_manifest_must_be_signed_for_this_version_and_name_its_exact_file() {
        let (pair, raw) = fixture();
        let config = Config::parse(&serde_json::to_vec(&raw).unwrap()).unwrap();
        let (bytes, sig) = hot_manifest(&pair, FEED, 2, b"hello");
        let (build, asset) = hot::named(&config, &bytes, &sig, "0.3.0", &hot::BACKEND)
            .unwrap()
            .unwrap();
        assert_eq!(build, 2);
        assert_eq!(
            asset.url.as_str(),
            format!(
                "https://updates.example.com/desktop/stable/v0.3.0/backend-2/{}",
                hot::PLATFORM.1
            )
        );
        // Built for another app version: not an error, just not for this app.
        assert!(
            hot::named(&config, &bytes, &sig, "0.3.1", &hot::BACKEND)
                .unwrap()
                .is_none()
        );
        let stranger = Ed25519KeyPair::from_seed_unchecked(&[3; 32]).unwrap();
        let (bytes, sig) = hot_manifest(&stranger, FEED, 2, b"hello");
        assert_eq!(
            hot::named(&config, &bytes, &sig, "0.3.0", &hot::BACKEND)
                .err()
                .unwrap(),
            "Invalid update signature"
        );
        // A signed file from somewhere else under the same host is still refused.
        let (bytes, sig) = hot_manifest(
            &pair,
            "https://updates.example.com/other/latest.json",
            2,
            b"hello",
        );
        assert_eq!(
            hot::named(&config, &bytes, &sig, "0.3.0", &hot::BACKEND)
                .err()
                .unwrap(),
            "Invalid update asset URL"
        );
        // Neither manifest passes for the other kind.
        let (package, package_sig) = signed(&pair, "0.3.1", &asset_url());
        assert!(hot::named(&config, &package, &package_sig, "0.3.0", &hot::BACKEND).is_err());
        let (bytes, sig) = hot_manifest(&pair, FEED, 2, b"hello");
        assert!(manifest(&config, &bytes, &sig, [0, 3, 0]).is_err());
    }

    /// A feed on this computer: publishing replaces one map entry, and missing paths return 404.
    fn serve(listener: std::net::TcpListener) -> Arc<Mutex<HashMap<String, Vec<u8>>>> {
        let published = Arc::new(Mutex::new(HashMap::<String, Vec<u8>>::new()));
        let live = published.clone();
        thread::spawn(move || {
            for socket in listener.incoming() {
                let mut socket = socket.unwrap();
                let mut request = [0; 4096];
                let n = socket.read(&mut request).unwrap();
                let text = String::from_utf8_lossy(&request[..n]).into_owned();
                let path = text.split(' ').nth(1).unwrap_or_default();
                let content = live.lock().unwrap().get(path).cloned();
                match content {
                    Some(content) => {
                        write!(
                            socket,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            content.len()
                        )
                        .unwrap();
                        socket.write_all(&content).unwrap();
                    }
                    _ => socket
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .unwrap(),
                }
            }
        });
        published
    }

    #[test]
    fn text_packs_install_and_withdraw_independently_for_each_version() {
        use genmubot_client_core::i18n;
        use std::net::TcpListener;
        let _guard = crate::desktop::TEXT_OVERLAY_TEST_LOCK.lock().unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let feed = format!(
            "http://{}/stable/latest.json",
            listener.local_addr().unwrap()
        );
        let (pair, raw) = fixture();
        let mut config = Config::parse(&serde_json::to_vec(&raw).unwrap()).unwrap();
        config.feed = Url::parse(&feed).unwrap();
        // A line no other test reads: the words are shared by the whole test run.
        let key = "只给文字热更测试用的一句";
        let envelope = |data: Value| {
            // The signature covers these exact bytes, including whitespace.
            let payload = format!("  {data}\n");
            let signature = STANDARD.encode(pair.sign(payload.as_bytes()));
            json!({"payload": payload, "signature": signature})
        };
        let pack = |base: &str, build: u32| {
            envelope(json!({
                "channel":"stable","kind":"text","base":base,"build":build,
                "zh":{"ui":{key:format!("第 {build} 版")}},
                "en":{"ui":{key:format!("Build {build}")}},
                "ja":{"ui":{key:format!("ビルド {build}")}},
            }))
        };
        let old_path = "/stable/v0.3.0/text.json";
        let new_path = "/stable/v0.3.1/text.json";
        let old_pack = pack("0.3.0", 2);
        let new_pack = pack("0.3.1", 1);
        let published = serve(listener);
        let publish = |path: &str, value: &Value| {
            published
                .lock()
                .unwrap()
                .insert(path.to_owned(), serde_json::to_vec(value).unwrap());
        };
        let (updater, profile, calls) = observing_updater();
        let client = Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .build()
            .unwrap();
        let old_root = profile.path().join("updates");
        let old_file = old_root.join("text.json");
        let new_profile = tempfile::tempdir().unwrap();
        let new_root = new_profile.path().join("updates");
        i18n::init(None);
        let shown = || i18n::t(key, &[]);
        // Nothing published: the usual case, and nothing changes.
        updater.fetch_text(&client, &config).unwrap();
        assert_eq!((shown(), calls.load(Ordering::SeqCst)), (key.to_owned(), 0));
        publish(old_path, &old_pack);
        updater.fetch_text(&client, &config).unwrap();
        assert!(shown().contains('2'), "{}", shown());
        assert_eq!(i18n::hot(key), Some(shown()));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // Both an unchanged build and a lower signed build leave the old client alone.
        updater.fetch_text(&client, &config).unwrap();
        publish(old_path, &pack("0.3.0", 1));
        updater.fetch_text(&client, &config).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(shown().contains('2'));

        let mut bad_signature = old_pack.clone();
        bad_signature["signature"] = pack("0.3.0", 3)["signature"].clone();
        let mut changed_payload = old_pack.clone();
        changed_payload["payload"] =
            Value::String(format!("{} ", old_pack["payload"].as_str().unwrap()));
        let invalid = [
            ("another version", &new_pack),
            ("bad signature", &bad_signature),
            ("changed payload bytes", &changed_payload),
        ];
        let accepted = fs::read(&old_file).unwrap();
        for (name, candidate) in invalid {
            publish(old_path, candidate);
            assert!(updater.fetch_text(&client, &config).is_err(), "{name}");
            assert_eq!(fs::read(&old_file).unwrap(), accepted, "{name}");
            assert!(shown().contains('2'), "{name}");
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        publish(old_path, &old_pack);
        publish(new_path, &new_pack);
        updater.fetch_text(&client, &config).unwrap();
        assert!(shown().contains('2'));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            text::fetch(&client, &config, &new_root, "0.3.1", None),
            Ok(Some(1))
        );
        assert!(shown().contains('1'));
        assert_eq!(fs::read(&old_file).unwrap(), accepted);

        // The next start reads it from disk, checked against the keys again.
        i18n::overlay(None);
        assert_eq!(text::staged(&config, &old_root, "0.3.0"), Some(2));
        published.lock().unwrap().remove(new_path);
        updater.fetch_text(&client, &config).unwrap();
        assert!(shown().contains('2'));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Taken down: the words that came with the app are back, and nothing is kept.
        published.lock().unwrap().remove(old_path);
        updater.fetch_text(&client, &config).unwrap();
        assert_eq!((shown(), calls.load(Ordering::SeqCst)), (key.to_owned(), 2));
        assert_eq!(i18n::hot(key), None);
        assert!(!old_file.exists());
        assert_eq!(text::staged(&config, &old_root, "0.3.0"), None);
        // Keep the cached pack only if the whole object passes the same checks as a download.
        for (name, candidate) in invalid {
            fs::write(&old_file, serde_json::to_vec(candidate).unwrap()).unwrap();
            assert_eq!(text::staged(&config, &old_root, "0.3.0"), None, "{name}");
            assert!(!old_file.exists(), "{name}");
            assert_eq!(shown(), key, "{name}");
        }
        let mut oversized = accepted;
        oversized.resize(1024 * 1024 + 1, b' ');
        fs::write(&old_file, &oversized).unwrap();
        assert_eq!(text::staged(&config, &old_root, "0.3.0"), None);
        assert!(!old_file.exists());
        published
            .lock()
            .unwrap()
            .insert(old_path.to_owned(), oversized);
        assert!(updater.fetch_text(&client, &config).is_err());
        assert_eq!(shown(), key);

        // Signed, but not a text pack for this channel.
        for wrong in [
            json!({"channel":"beta","kind":"text","base":"0.3.0","build":1}),
            json!({"channel":"stable","kind":"backend","base":"0.3.0","build":1}),
            json!({"channel":"stable","kind":"text","base":"0.3.0","build":0}),
        ] {
            let bytes = serde_json::to_vec(&envelope(wrong.clone())).unwrap();
            assert!(text::named(&config, &bytes, "0.3.0").is_err(), "{wrong}");
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_published_ui_library_is_staged_and_waits_for_the_app_to_open_again() {
        use std::net::TcpListener;
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let feed = format!(
            "http://{}/stable/latest.json",
            listener.local_addr().unwrap()
        );
        let (pair, raw) = fixture();
        let mut config = Config::parse(&serde_json::to_vec(&raw).unwrap()).unwrap();
        config.feed = Url::parse(&feed).unwrap();
        let (backend, library) = (b"backend".to_vec(), b"ui library".to_vec());
        let entry = |body: &[u8], file: &str| {
            let mut hash = String::new();
            for byte in ring::digest::digest(&SHA256, body).as_ref() {
                write!(hash, "{byte:02x}").unwrap();
            }
            let url = config
                .feed
                .join(&format!("v0.3.0/backend-2/{file}"))
                .unwrap();
            json!({"url":url.as_str(),"sha256":hash,"size":body.len()})
        };
        let mut data = json!({"channel":"stable","kind":"backend","base":"0.3.0","build":2});
        data[hot::PLATFORM.0] = entry(&backend, hot::PLATFORM.1);
        data["darwin-aarch64-ui"] = entry(&library, hot::CLIENT.file);
        let bytes = serde_json::to_vec(&data).unwrap();
        let sig = STANDARD.encode(pair.sign(&bytes)).into_bytes();
        let published = serve(listener);
        published.lock().unwrap().extend([
            ("/stable/hot.json".to_owned(), bytes),
            ("/stable/hot.json.sig".to_owned(), sig),
            (
                format!("/stable/v0.3.0/backend-2/{}", hot::CLIENT.file),
                library.clone(),
            ),
        ]);
        let (updater, profile, _) = observing_updater();
        let client = Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .build()
            .unwrap();
        let root = profile.path().join("updates");
        let staged = || hot::staged(&config, &root, "0.3.0", &hot::CLIENT);

        // A missing backend cannot leave a UI queued or selected on a cold launch.
        let file = root.join("client-0.3.0-2").join(hot::CLIENT.file);
        assert!(updater.fetch_backend(&client, &config).is_err());
        assert!(!file.exists());
        assert!(!updater.client_waiting());
        assert_eq!(select_client(&config, &root, "0.3.0"), None);

        // Staged beside a verified backend. The UI cannot cause a restart before settle.
        published.lock().unwrap().insert(
            format!("/stable/v0.3.0/backend-2/{}", hot::PLATFORM.1),
            backend,
        );
        let fetched = updater.fetch_backend(&client, &config);
        assert!(!updater.client_waiting());
        updater.settle(fetched);
        assert_eq!(fs::read(&file).unwrap(), library);
        assert_eq!(staged().map(|staged| staged.file), Some(file.clone()));
        assert!(updater.client_waiting());
        // Once the app runs on it, nothing waits.
        updater.state.lock().unwrap().running_client = Some(2);
        assert!(!updater.client_waiting());

        // A second launcher must not turn a live trial into a refusal.
        let profile = profile.path();
        assert_eq!(
            select_client(&config, &root, "0.3.0").map(|staged| staged.file),
            Some(file.clone()),
        );
        assert_eq!(select_client(&config, &root, "0.3.0"), None);
        assert!(!root.join(hot::CLIENT.refused).exists());
        assert!(root.join(hot::TRYING).exists());

        // A trial whose process has exited cannot keep launching a broken library.
        let mut failed = std::process::Command::new("false").spawn().unwrap();
        let pid = failed.id();
        assert!(!failed.wait().unwrap().success());
        fs::write(root.join(hot::TRYING), format!("{pid}\nclient-0.3.0-2\n")).unwrap();
        assert_eq!(select_client(&config, &root, "0.3.0"), None);
        assert_eq!(staged(), None);
        assert!(!file.exists());
        updater.state.lock().unwrap().client = None;
        updater.settle(updater.fetch_backend(&client, &config));
        assert!(!file.exists());
        // One that ran is not refused.
        fs::remove_file(root.join(hot::CLIENT.refused)).unwrap();
        updater.settle(updater.fetch_backend(&client, &config));
        fs::write(
            root.join(hot::TRYING),
            format!("{}\nclient-0.3.0-2\n", std::process::id()),
        )
        .unwrap();
        client_ran(profile);
        refuse_client(profile);
        assert_eq!(staged().map(|staged| staged.file), Some(file.clone()));

        // Taken down: given up, and nothing waits for the app to open again.
        updater.state.lock().unwrap().running_client = None;
        assert!(updater.client_waiting());
        published.lock().unwrap().clear();
        updater.settle(updater.fetch_backend(&client, &config));
        assert!(!updater.client_waiting());
        assert_eq!(staged(), None);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_relaunch_waits_for_the_process_it_replaces() {
        let mut child = std::process::Command::new("sleep")
            .arg("1")
            .spawn()
            .unwrap();
        let started = std::time::Instant::now();
        // SAFETY: tests that read this variable run nowhere else.
        unsafe { std::env::set_var(RELAUNCH_AFTER, child.id().to_string()) };
        let reaper = thread::spawn(move || child.wait());
        wait_for_previous();
        assert!(std::env::var_os(RELAUNCH_AFTER).is_none());
        assert!(started.elapsed() >= Duration::from_millis(800));
        reaper.join().unwrap().unwrap();
    }

    #[test]
    fn a_published_backend_is_downloaded_staged_and_dropped_once_it_no_longer_matches() {
        use std::net::TcpListener;
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let feed = format!(
            "http://{}/stable/latest.json",
            listener.local_addr().unwrap()
        );
        let (pair, raw) = fixture();
        let mut config = Config::parse(&serde_json::to_vec(&raw).unwrap()).unwrap();
        config.feed = Url::parse(&feed).unwrap();
        let body = b"#!/bin/sh\necho backend\n".to_vec();
        let (bytes, sig) = hot_manifest(&pair, &feed, 2, &body);
        let files = [
            ("/stable/hot.json".to_owned(), bytes),
            ("/stable/hot.json.sig".to_owned(), sig),
            (
                format!("/stable/v0.3.0/backend-2/{}", hot::PLATFORM.1),
                body.clone(),
            ),
        ];
        // Published only after the first, empty check.
        let published = serve(listener);
        let (updater, profile, calls) = observing_updater();
        let client = Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .build()
            .unwrap();
        let root = profile.path().join("updates");
        let new = |offer| match offer {
            Ok(hot::Offer::New(backend)) => backend,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            updater.fetch_backend(&client, &config),
            Ok(hot::Offer::Nothing)
        );
        published.lock().unwrap().extend(files);
        let backend = new(updater.fetch_backend(&client, &config));
        assert_eq!(backend.build, 2);
        assert_eq!(
            backend.file,
            root.join("backend-0.3.0-2").join(hot::PLATFORM.1)
        );
        assert_eq!(fs::read(&backend.file).unwrap(), body);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&backend.file).unwrap().permissions().mode() & 0o777,
                0o755
            );
        }
        // The next start finds it again, and clears what other versions left behind.
        fs::create_dir_all(root.join("backend-0.2.9-7")).unwrap();
        assert_eq!(
            hot::staged(&config, &root, "0.3.0", &hot::BACKEND),
            Some(backend.clone())
        );
        assert!(!root.join("backend-0.2.9-7").exists());
        // Already running it: nothing to fetch.
        updater.state.lock().unwrap().backend = Some(backend.clone());
        assert_eq!(
            updater.fetch_backend(&client, &config),
            Ok(hot::Offer::Unchanged)
        );
        // One that did not start here is neither staged nor fetched again.
        fs::write(root.join(hot::REFUSED), "backend-0.3.0-2").unwrap();
        assert_eq!(hot::staged(&config, &root, "0.3.0", &hot::BACKEND), None);
        assert!(!backend.file.exists());
        updater.state.lock().unwrap().backend = None;
        assert_eq!(
            updater.fetch_backend(&client, &config),
            Ok(hot::Offer::Unchanged)
        );
        // A check that ran, here one refused for not being HTTPS, is due again in ten minutes:
        // only a running one keeps the next away for longer.
        updater.check_backend(&config);
        let next = updater.state.lock().unwrap().next_backend.unwrap();
        assert!(next <= std::time::Instant::now() + hot::EVERY);
        // A staged file that changed on disk is not run.
        fs::remove_file(root.join(hot::REFUSED)).unwrap();
        let backend = new(updater.fetch_backend(&client, &config));
        fs::write(&backend.file, b"#!/bin/sh\necho changed\n").unwrap();
        assert_eq!(hot::staged(&config, &root, "0.3.0", &hot::BACKEND), None);
        assert!(!backend.file.exists());
        // Taken down while one is downloaded and waiting: it is given up and the app is told.
        // Its program stays for a backend that may be running from it; the next start, which
        // no longer takes it for a staged backend, removes the folder. The marker of a
        // refused one stays.
        updater.settle(updater.fetch_backend(&client, &config));
        let waiting = updater.backend().unwrap();
        fs::write(root.join(hot::REFUSED), "backend-0.3.0-1").unwrap();
        let woken = calls.load(Ordering::SeqCst);
        published.lock().unwrap().clear();
        updater.settle(updater.fetch_backend(&client, &config));
        assert_eq!(updater.backend(), None);
        assert_eq!(calls.load(Ordering::SeqCst), woken + 1);
        assert!(waiting.file.exists());
        assert_eq!(hot::staged(&config, &root, "0.3.0", &hot::BACKEND), None);
        assert!(!waiting.file.parent().unwrap().exists());
        assert!(root.join(hot::REFUSED).exists());
        // Nothing here and nothing offered: the usual case stays quiet.
        updater.settle(updater.fetch_backend(&client, &config));
        assert_eq!(calls.load(Ordering::SeqCst), woken + 1);
    }

    #[test]
    fn packaged_personal_builds_have_no_update_channel() {
        let exe = Path::new("Genmubot Personal.app/Contents/MacOS/GenmubotRune");
        assert_eq!(channel_path(exe, false), None);
        #[cfg(target_os = "macos")]
        assert_eq!(
            channel_path(exe, true),
            Some(PathBuf::from("Genmubot Personal.app/Contents/Resources").join(CONFIG_NAME))
        );
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            let exe = Path::new("Genmubot Personal/GenmubotRune.exe");
            assert_eq!(channel_path(exe, false), None);
            assert_eq!(
                channel_path(exe, true),
                Some(exe.with_file_name(CONFIG_NAME))
            );
        }
        let profile = tempfile::tempdir().unwrap();
        let updater = Updater::open(profile.path(), 4438, "1.0.0", || {});
        updater.check();
        assert_eq!(updater.phase(), Phase::Disabled);
    }

    #[test]
    fn a_missing_configuration_fails_closed_and_retry_reads_a_repaired_file() {
        let (mut updater, profile, calls) = observing_updater();
        updater.config = None;
        let path = profile.path().join(CONFIG_NAME);
        updater.config_path = Some(path.clone());
        updater.state.lock().unwrap().phase = Phase::Disabled;
        updater.check();
        assert_eq!(
            updater.phase(),
            Phase::Error("Update configuration is missing or invalid".into())
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(updater.take_install_request(|| true).is_none());
        assert!(updater.check_config().is_none());

        fs::write(&path, b"not valid configuration").unwrap();
        assert!(updater.check_config().is_none());
        let (_, raw) = fixture();
        fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
        let recovered = updater.check_config().unwrap();
        assert_eq!(recovered.feed.as_str(), FEED);
        // The failed initial read was not cached. Every explicit retry with no
        // initial configuration reads the installed file again, without restart.
        updater.config = Some(recovered.clone());
        fs::write(&path, b"not valid configuration").unwrap();
        assert!(updater.check_config().is_none());
        assert_eq!(recovered.feed.as_str(), FEED);
    }

    #[test]
    fn an_automatic_recheck_keeps_the_failure_on_screen_and_a_retry_shows_checking() {
        let (mut updater, profile, _) = observing_updater();
        // With no readable configuration start_check publishes its error on this thread.
        updater.config = None;
        updater.config_path = Some(profile.path().join(CONFIG_NAME));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (probe, log) = (updater.clone(), seen.clone());
        updater.wake = Arc::new(move || log.lock().unwrap().push(probe.phase()));
        let failed = Phase::Error("Update server returned HTTP 404".into());

        updater.state.lock().unwrap().phase = failed.clone();
        updater.check();
        assert_eq!(seen.lock().unwrap()[0], failed);
        // The recheck's own answer replaces the held failure.
        assert_eq!(
            updater.phase(),
            Phase::Error("Update configuration is missing or invalid".into())
        );

        seen.lock().unwrap().clear();
        updater.state.lock().unwrap().phase = failed.clone();
        updater.retry();
        assert_eq!(seen.lock().unwrap()[0], Phase::Checking);

        {
            let mut state = updater.state.lock().unwrap();
            state.phase = Phase::Checking;
            state.held = Some(failed.clone());
        }
        assert_eq!(updater.phase(), failed);
        updater.retry();
        assert_eq!(updater.phase(), Phase::Checking);
        assert!(updater.state.lock().unwrap().held.is_none());
    }

    #[test]
    fn a_staged_package_that_changed_on_disk_is_not_launched() {
        let directory = tempfile::tempdir().unwrap();
        let request = InstallRequest {
            staged: Some(staged_fixture(directory.path(), b"jello")),
            profile: directory.path().to_owned(),
            port: 4438,
            background: false,
            automatic: false,
        };
        assert_eq!(
            request.launch().unwrap_err(),
            "Update package does not match its manifest"
        );
    }

    #[test]
    fn foreground_during_preflight_keeps_the_update_ready_and_manual_restart_works() {
        use std::sync::mpsc;
        let (mut updater, profile, _) = observing_updater();
        let (wakeup, changed) = mpsc::channel();
        updater.wake = Arc::new(move || wakeup.send(()).unwrap());
        updater.complete_check(Ok(Some(staged_fixture(profile.path(), b"hello"))));
        let wake = || changed.recv_timeout(Duration::from_secs(5)).unwrap();
        wake();

        let (resume, preflight) = mpsc::channel();
        updater.prepare_install(false, true, move |_, staged| {
            preflight.recv_timeout(Duration::from_secs(5)).unwrap();
            staged.intact().map(|()| true)
        });
        wake();
        assert_eq!(updater.phase(), Phase::Installing("0.3.1".into()));
        assert!(updater.take_install_request(|| true).is_none());
        let focused = true;
        resume.send(()).unwrap();
        wake();
        assert!(updater.take_install_request(|| !focused).is_none());
        assert_eq!(updater.phase(), Phase::Ready("0.3.1".into()));
        wake();

        updater.prepare_install(false, false, |_, staged| staged.intact().map(|()| true));
        wake();
        wake();
        assert!(updater.take_install_request(|| !focused).is_some());
    }

    #[test]
    fn automatic_install_rechecks_the_signed_candidate() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let published = serve(listener);
        let (mut updater, profile, _) = observing_updater();
        let config = Arc::get_mut(updater.config.as_mut().unwrap()).unwrap();
        config.feed = Url::parse(&format!("http://{address}/stable/latest.json")).unwrap();
        let url = config
            .feed
            .join(&format!("v0.3.1/Genmubot-0.3.1-{}", PLATFORM.1))
            .unwrap();
        let (pair, _) = fixture();
        let (bytes, signature) = signed(&pair, "0.3.1", url.as_str());
        let asset = manifest(config, &bytes, &signature, updater.current)
            .unwrap()
            .unwrap();
        let staged = Staged {
            file: profile.path().join(&asset.name),
            config: updater.config.clone().unwrap(),
            asset,
        };
        let publish = |bytes, signature| {
            let mut published = published.lock().unwrap();
            published.insert("/stable/latest.json".into(), bytes);
            published.insert("/stable/latest.json.sig".into(), signature);
        };
        let client = Client::builder().redirect(Policy::none()).build().unwrap();
        assert!(updater.still_published(&client, &staged).is_err());
        publish(bytes.clone(), signature);
        assert_eq!(updater.still_published(&client, &staged), Ok(true));

        let (withdrawn, sig) = signed(&pair, "0.3.0", "");
        publish(withdrawn.clone(), sig);
        assert_eq!(updater.still_published(&client, &staged), Ok(false));
        let mut replacement: Value = serde_json::from_slice(&bytes).unwrap();
        replacement[PLATFORM.0]["size"] = json!(6);
        let bytes = serde_json::to_vec(&replacement).unwrap();
        let sig = STANDARD.encode(pair.sign(&bytes)).into_bytes();
        publish(bytes, sig);
        assert_eq!(updater.still_published(&client, &staged), Ok(false));

        publish(withdrawn, b"invalid-signature".to_vec());
        assert!(updater.still_published(&client, &staged).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn installer_launch_failure_leaves_the_old_bundle_and_profile_reopenable() {
        let profile = tempfile::tempdir().unwrap();
        let app = tempfile::tempdir().unwrap();
        let old = app.path().join("Genmubot.app/Contents/MacOS/GenmubotRune");
        fs::create_dir_all(old.parent().unwrap()).unwrap();
        fs::copy("/usr/bin/true", &old).unwrap();
        let data = profile.path().join("draft.json");
        fs::write(&data, b"saved draft").unwrap();
        let update_dir = profile.path().join("updates");
        fs::create_dir(&update_dir).unwrap();
        let request = InstallRequest {
            staged: Some(staged_fixture(&update_dir, b"hello")),
            profile: profile.path().to_owned(),
            port: 4438,
            background: false,
            automatic: true,
        };
        assert_eq!(
            request.launch_with(|_, _, _, _, _| Err("Could not start the update installer".into())),
            Err("Could not start the update installer".into())
        );
        assert!(std::process::Command::new(&old).status().unwrap().success());
        assert_eq!(fs::read(&data).unwrap(), b"saved draft");
        let reopened = Updater::open(profile.path(), 4438, "0.3.0", || {});
        assert_eq!(
            reopened.state.lock().unwrap().failed,
            Some(("0.3.1".into(), INSTALL_FAILED.into()))
        );
    }

    #[test]
    fn installed_configuration_rejects_oversized_content() {
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path().join(CONFIG_NAME);
        fs::write(&path, vec![b' '; MAX_METADATA as usize + 1]).unwrap();
        assert!(load_config(&path).is_none());
    }

    #[test]
    fn a_downloaded_check_result_wakes_the_ui_with_ready_without_another_click() {
        let (updater, _profile, calls) = observing_updater();
        let (pair, raw) = fixture();
        let config = Config::parse(&serde_json::to_vec(&raw).unwrap()).unwrap();
        let (bytes, signature) = signed(&pair, "0.3.1", &asset_url());
        let asset = manifest(&config, &bytes, &signature, [0, 3, 0])
            .unwrap()
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join(&asset.name);
        checked_copy(
            b"hello".as_slice(),
            File::create_new(&file).unwrap(),
            &asset,
        )
        .unwrap();
        updater.publish(Phase::Downloading(asset.version.clone()));
        assert_eq!(updater.phase(), Phase::Downloading("0.3.1".into()));
        updater.complete_check(Ok(Some(Staged {
            config: Arc::new(config),
            asset,
            file: file.clone(),
        })));
        assert_eq!(updater.phase(), Phase::Ready("0.3.1".into()));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(fs::read(&file).unwrap(), b"hello");
        assert!(updater.take_install_request(|| true).is_none());
        // Polling/focus checks must not replace or redownload an already ready installer.
        updater.check();
        assert_eq!(updater.phase(), Phase::Ready("0.3.1".into()));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            updater.state.lock().unwrap().ready.as_ref().unwrap().file,
            file
        );
        assert_eq!(
            updater
                .state
                .lock()
                .unwrap()
                .ready
                .as_ref()
                .unwrap()
                .config
                .feed
                .as_str(),
            FEED,
            "the staged installer retains the configuration that verified its download"
        );
    }

    #[test]
    fn a_failed_check_exposes_its_reason_and_wakes_the_ui_without_installing() {
        let (updater, _profile, calls) = observing_updater();
        updater.complete_check(Err("Update server returned HTTP 404".into()));
        // No newer version is known, so the app may open and keep checking.
        assert_eq!(
            updater.phase(),
            Phase::Unreachable("Update server returned HTTP 404".into())
        );
        // Once a newer version was seen, failures keep blocking, even a later retry that
        // cannot reach the server, until a check finds nothing newer.
        updater.state.lock().unwrap().newer = true;
        for _ in 0..2 {
            updater.complete_check(Err("Update server returned HTTP 404".into()));
            assert_eq!(
                updater.phase(),
                Phase::Error("Update server returned HTTP 404".into())
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert!(updater.state.lock().unwrap().ready.is_none());
        updater.request_install(false);
        assert!(updater.take_install_request(|| true).is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        updater.complete_check(Ok(None));
        updater.complete_check(Err("offline".into()));
        assert_eq!(updater.phase(), Phase::Unreachable("offline".into()));
    }

    #[test]
    fn an_up_to_date_check_wakes_the_ui_and_has_no_install_request() {
        let (updater, _profile, calls) = observing_updater();
        updater.complete_check(Ok(None));
        assert_eq!(updater.phase(), Phase::Current);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(updater.state.lock().unwrap().ready.is_none());
        assert!(updater.take_install_request(|| true).is_none());
    }

    #[test]
    fn local_http_status_timeout_and_connection_failures_have_safe_diagnostics() {
        use std::net::TcpListener;
        use std::sync::mpsc;
        let client = Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .redirect(Policy::none())
            .build()
            .unwrap();
        for status in [401, 404, 503] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let url = Url::parse(&format!(
                "http://{}/private-fixture-path",
                listener.local_addr().unwrap()
            ))
            .unwrap();
            let server = thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = [0; 4096];
                let _ = socket.read(&mut request).unwrap();
                write!(socket, "HTTP/1.1 {status} Test\r\nContent-Length: 12\r\nConnection: close\r\n\r\nprivate-body").unwrap();
            });
            let error = fetch(&client, url, Duration::from_secs(2)).unwrap_err();
            assert_eq!(error, format!("Update server returned HTTP {status}"));
            server.join().unwrap();
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let (release, waiting) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = [0; 4096];
            let _ = socket.read(&mut request);
            let _ = waiting.recv_timeout(Duration::from_secs(3));
        });
        assert_eq!(
            fetch(&client, url, Duration::from_millis(200)).unwrap_err(),
            "Update request timed out"
        );
        release.send(()).unwrap();
        server.join().unwrap();
        let closed = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = Url::parse(&format!("http://{}/", closed.local_addr().unwrap())).unwrap();
        drop(closed);
        assert_eq!(
            fetch(&client, url, Duration::from_secs(2)).unwrap_err(),
            "Could not connect to the update server"
        );
    }

    #[test]
    fn requires_pinned_signature_new_version_and_exact_asset_location() {
        let (pair, raw) = fixture();
        let config = Config::parse(&serde_json::to_vec(&raw).unwrap()).unwrap();
        assert!(config.certificate.is_none());
        let (mut bytes, sig) = signed(&pair, "0.3.1", &asset_url());
        let asset = manifest(&config, &bytes, &sig, [0, 3, 0]).unwrap().unwrap();
        // The backup key signs too; a third key does not.
        let (_, by_backup) = signed(&backup(), "0.3.1", &asset_url());
        assert!(manifest(&config, &bytes, &by_backup, [0, 3, 0]).is_ok());
        let stranger = Ed25519KeyPair::from_seed_unchecked(&[3; 32]).unwrap();
        let (_, by_stranger) = signed(&stranger, "0.3.1", &asset_url());
        assert!(manifest(&config, &bytes, &by_stranger, [0, 3, 0]).is_err());
        assert_eq!(asset.name, format!("Genmubot-0.3.1-{}", PLATFORM.1));
        assert!(
            manifest(&config, &bytes, &sig, [0, 3, 1])
                .unwrap()
                .is_none()
        );
        assert!(
            manifest(&config, &bytes, &sig, [0, 3, 2])
                .unwrap()
                .is_none()
        );
        bytes.push(b' ');
        assert!(manifest(&config, &bytes, &sig, [0, 3, 0]).is_err());
        let (foreign, sig) = signed(&pair, "0.3.1", "https://elsewhere.example.com/install.exe");
        assert!(manifest(&config, &foreign, &sig, [0, 3, 0]).is_err());
        // Every desktop gets the same version: a manifest without this platform is an error,
        // never "no update".
        let other = serde_json::to_vec(&json!({"channel":"stable","version":"0.3.1"})).unwrap();
        let sig = STANDARD.encode(pair.sign(&other)).into_bytes();
        assert_eq!(
            manifest(&config, &other, &sig, [0, 3, 0]).err().as_deref(),
            Some("No update package for this computer")
        );
        let test = serde_json::to_vec(&json!({"channel":"test","version":"0.3.1"})).unwrap();
        let sig = STANDARD.encode(pair.sign(&test)).into_bytes();
        assert!(manifest(&config, &test, &sig, [0, 3, 0]).is_err());
        for invalid in ["0.03.1", "0.3.65536", "0.3.1.0", "+0.3.1"] {
            assert!(version_parts(invalid).is_none());
        }
    }

    #[test]
    fn verifies_size_hash_and_windows_product_identity_even_in_internal_mode() {
        let (pair, raw) = fixture();
        let mut missing_pin = raw.clone();
        missing_pin
            .as_object_mut()
            .unwrap()
            .remove("certificateSubject");
        assert!(Config::parse(&serde_json::to_vec(&missing_pin).unwrap()).is_none());
        let with = |subject: Value| {
            let mut raw = raw.clone();
            raw["certificateSubject"] = subject;
            Config::parse(&serde_json::to_vec(&raw).unwrap()).map(|config| config.certificate)
        };
        assert_eq!(
            with(json!("Example 株式会社")),
            Some(Some("Example 株式会社".into()))
        );
        for invalid in [json!(""), json!(" Example"), json!("Exa\nmple"), json!(42)] {
            assert!(with(invalid).is_none());
        }
        let config = Config::parse(&serde_json::to_vec(&raw).unwrap()).unwrap();
        let (bytes, sig) = signed(&pair, "0.3.1", &asset_url());
        let asset = manifest(&config, &bytes, &sig, [0, 3, 0]).unwrap().unwrap();
        let mut copied = Vec::new();
        checked_copy("hello".as_bytes(), &mut copied, &asset).unwrap();
        assert_eq!(copied, b"hello");
        for corrupted in ["help", "world", "hello!"] {
            assert!(checked_copy(corrupted.as_bytes(), std::io::sink(), &asset).is_err());
        }
        assert!(validate_installer_identity("0.3.1\r\n", None, "0.3.1").is_ok());
        assert!(validate_installer_identity("0.3.0\r\n", None, "0.3.1").is_err());
        // PowerShell prints the signer's CN as uppercase UTF-8 hex; here, that of a Japanese
        // company name.
        const SIGNER: &str = "4578616D706C6520E6A0AAE5BC8FE4BC9AE7A4BE";
        assert!(
            validate_installer_identity("0.3.1\r\n", Some("Example 株式会社"), "0.3.1").is_err()
        );
        let signed = format!("{SIGNER}\r\n0.3.1\r\n");
        assert!(validate_installer_identity(&signed, Some("Example 株式会社"), "0.3.1").is_ok());
        assert!(validate_installer_identity(&signed, Some("Example 株式"), "0.3.1").is_err());
        assert!(validate_installer_identity(&signed, Some("example 株式会社"), "0.3.1").is_err());
        assert!(validate_installer_identity(&signed, Some("Example 株式会社"), "0.3.2").is_err());
        assert!(
            validate_installer_identity("\r\n0.3.1\r\n", Some("Example 株式会社"), "0.3.1")
                .is_err()
        );
    }

    #[test]
    fn a_mac_signature_names_its_team_and_ad_hoc_has_none() {
        let developer = "Executable=/A.app/Contents/MacOS/A\nTeamIdentifier=7CVF2ZD8Q9\nSealed Resources version=2";
        assert_eq!(team_line(developer).as_deref(), Some("7CVF2ZD8Q9"));
        assert_eq!(team_line("Signature=adhoc\nTeamIdentifier=not set"), None);
        assert_eq!(team_line("Signature=adhoc"), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_mac_swap_replaces_the_bundle_after_exit_and_keeps_the_old_one_on_failure() {
        use std::{os::unix::fs::PermissionsExt, process::Command};
        let root = tempfile::tempdir().unwrap();
        let app = |name: &str, marker: &str| {
            let binary = root.path().join(name).join("Contents/MacOS");
            fs::create_dir_all(&binary).unwrap();
            let file = binary.join("GenmubotRune");
            let opened = root.path().join("opened");
            fs::write(
                &file,
                format!("#!/bin/sh\necho {marker} > '{}'\n", opened.display()),
            )
            .unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
            root.path().join(name)
        };
        let marker = root.path().join("profile/updates/failed");
        let swap = |new: &Path, target: &Path| {
            // A pid that has already exited, as the old app's will have.
            let mut gone = Command::new("/usr/bin/true").spawn().unwrap();
            gone.wait().unwrap();
            let status = Command::new("/bin/sh")
                .args(["-c", MAC_SWAP, "genmubot-update"])
                .arg(gone.id().to_string())
                .arg(new)
                .arg(target)
                .arg("0.3.1")
                .arg(&marker)
                .status()
                .unwrap();
            assert!(status.success());
            fs::read_to_string(root.path().join("opened")).unwrap()
        };
        let target = app("Genmubot.app", "old");
        let new = app("staged/Genmubot.app", "new");
        assert_eq!(swap(&new, &target), "new\n");
        assert!(target.join("Contents/MacOS/GenmubotRune").is_file());
        assert!(!root.path().join("Genmubot.app.old").exists());
        assert!(!root.path().join("Genmubot.app.new").exists());
        // A staged bundle that cannot be copied leaves the installed app to open again.
        fs::remove_file(root.path().join("opened")).unwrap();
        assert!(!marker.exists());
        assert_eq!(swap(&root.path().join("missing.app"), &target), "new\n");
        assert!(target.join("Contents/MacOS/GenmubotRune").is_file());
        assert_eq!(fs::read_to_string(&marker).unwrap(), "0.3.1\ninstall\n");
        // A new version that fails at once is replaced by the one that ran before.
        fs::remove_file(&marker).unwrap();
        let broken = app("staged/Broken.app", "broken");
        let binary = broken.join("Contents/MacOS/GenmubotRune");
        let script = fs::read_to_string(&binary).unwrap();
        fs::write(&binary, format!("{script}exit 1\n")).unwrap();
        assert_eq!(swap(&broken, &target), "new\n");
        assert_eq!(fs::read_to_string(&marker).unwrap(), "0.3.1\nstart\n");
        assert!(!root.path().join("Genmubot.app.old").exists());
        assert!(!root.path().join("Genmubot.app.bad").exists());
    }

    #[test]
    fn a_recorded_failure_lets_the_app_open_until_retry_and_clears_when_current() {
        let (updater, profile, _calls) = observing_updater();
        let marker = profile.path().join("updates").join(FAILED_MARKER);
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        fs::write(&marker, "0.3.1\nstart\n").unwrap();
        let reopened = Updater::open(profile.path(), 4438, "0.3.0", || {});
        assert_eq!(
            reopened.state.lock().unwrap().failed,
            Some(("0.3.1".into(), START_FAILED.into()))
        );
        updater.state.lock().unwrap().failed = Some(("0.3.1".into(), START_FAILED.into()));
        // The failed version is reported without blocking, as nothing newer could be used.
        updater.complete_check(Err(START_FAILED.into()));
        assert_eq!(
            super::super::update_notice(updater.phase(), false),
            Some(crate::model::UpdateNotice::Failed(START_FAILED.into()))
        );
        // The failure remains actionable if the next check cannot reach the manifest.
        updater.complete_check(Err("offline".into()));
        assert_eq!(updater.phase(), Phase::KeptPrevious(START_FAILED.into()));
        updater.forget_failure();
        assert!(updater.state.lock().unwrap().failed.is_none());
        assert!(!marker.exists());
        updater.complete_check(Err("offline".into()));
        assert_eq!(updater.phase(), Phase::Unreachable("offline".into()));
    }

    #[test]
    fn a_windows_installer_failure_keeps_its_reason_until_a_new_version_runs() {
        let profile = tempfile::tempdir().unwrap();
        let marker = profile.path().join("updates").join(FAILED_MARKER);
        fs::create_dir(marker.parent().unwrap()).unwrap();
        fs::write(&marker, "0.7.2\ninstall:5\n").unwrap();
        let old = Updater::open(profile.path(), 4438, "0.7.1", || {});
        old.complete_check(Err("offline".into()));
        assert_eq!(
            old.phase(),
            Phase::KeptPrevious("请先在托盘里退出 Genmubot，再重试。".into())
        );
        let new = Updater::open(profile.path(), 4438, "0.7.2", || {});
        new.complete_check(Err("offline".into()));
        assert_eq!(new.phase(), Phase::Unreachable("offline".into()));
    }

    #[test]
    fn a_broken_download_continues_where_it_stopped() {
        use std::net::TcpListener;
        let body = b"hello world, this is the whole package".to_vec();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let served = body.clone();
        let server = thread::spawn(move || {
            let mut ranges = vec![];
            for attempt in 0..2 {
                let (mut socket, _) = listener.accept().unwrap();
                let mut request = [0; 4096];
                let n = socket.read(&mut request).unwrap();
                let text = String::from_utf8_lossy(&request[..n]).to_lowercase();
                let from = text
                    .lines()
                    .find_map(|line| line.strip_prefix("range: bytes="))
                    .map(|range| range.trim_end_matches('-').parse::<usize>().unwrap());
                ranges.push(from);
                if attempt == 0 {
                    // Promise the whole body, send half, and drop the connection.
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                        served.len()
                    )
                    .unwrap();
                    socket.write_all(&served[..10]).unwrap();
                } else {
                    let from = from.unwrap();
                    write!(
                        socket,
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {from}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        served.len() - 1,
                        served.len(),
                        served.len() - from
                    )
                    .unwrap();
                    socket.write_all(&served[from..]).unwrap();
                }
            }
            ranges
        });
        let (updater, profile, _calls) = observing_updater();
        let mut hash = String::new();
        for byte in ring::digest::digest(&SHA256, &body).as_ref() {
            write!(hash, "{byte:02x}").unwrap();
        }
        let asset = Asset {
            version: "0.3.1".into(),
            name: "package".into(),
            url: Url::parse(&format!("http://{address}/package")).unwrap(),
            hash,
            size: body.len() as u64,
        };
        let client = Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .build()
            .unwrap();
        let part = profile.path().join("package.part");
        updater.download(&client, &asset, &part).unwrap();
        assert_eq!(fs::read(&part).unwrap(), body);
        assert_eq!(server.join().unwrap(), vec![None, Some(10)]);
    }

    #[test]
    fn a_server_that_ignores_range_and_drops_at_the_same_byte_fails_instead_of_looping() {
        use std::net::TcpListener;
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut served = 0;
            listener.set_nonblocking(false).unwrap();
            // Every reply starts over and drops after the same 10 bytes.
            while let Ok((mut socket, _)) = listener.accept() {
                let mut request = [0; 4096];
                if socket.read(&mut request).unwrap_or(0) == 0 {
                    break;
                }
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: 38\r\n\r\n").unwrap();
                socket.write_all(b"0123456789").unwrap();
                served += 1;
                if served == 5 {
                    break;
                }
            }
            served
        });
        let (updater, profile, _calls) = observing_updater();
        let asset = Asset {
            version: "0.3.1".into(),
            name: "package".into(),
            url: Url::parse(&format!("http://{address}/package")).unwrap(),
            hash: "0".repeat(64),
            size: 38,
        };
        let client = Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .build()
            .unwrap();
        let part = profile.path().join("package.part");
        assert!(updater.download(&client, &asset, &part).is_err());
        // Wake the server if it still waits, then count: the first try and one without progress.
        let _ = std::net::TcpStream::connect(address);
        assert_eq!(server.join().unwrap(), 2);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_package_must_be_one_signed_bundle_of_the_named_version_and_team() {
        use std::process::Command;
        let root = tempfile::tempdir().unwrap();
        let bundle_as = |name: &str, version: &str, id: &str| {
            let app = root.path().join(name).join("Genmubot.app");
            fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
            fs::copy("/usr/bin/true", app.join("Contents/MacOS/GenmubotRune")).unwrap();
            fs::write(
                app.join("Contents/Info.plist"),
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{id}</string>
<key>CFBundleExecutable</key><string>GenmubotRune</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
</dict></plist>"#
                ),
            )
            .unwrap();
            assert!(
                Command::new("/usr/bin/codesign")
                    .args(["--force", "--sign", "-"])
                    .arg(&app)
                    .status()
                    .unwrap()
                    .success()
            );
            app
        };
        let bundle = |name: &str, version: &str| bundle_as(name, version, "com.genmuon.genmubot");
        let zip = |app: &Path, name: &str| {
            let file = root.path().join(name);
            assert!(
                Command::new("/usr/bin/ditto")
                    .args(["-c", "-k", "--keepParent"])
                    .arg(app)
                    .arg(&file)
                    .status()
                    .unwrap()
                    .success()
            );
            file
        };
        let running = bundle("installed", "0.3.0");
        let next = zip(&bundle("next", "0.3.1"), "Genmubot-0.3.1-arm64.zip");
        let app = mac::unpack(&next, "0.3.1", &running).unwrap();
        assert!(app.ends_with("Genmubot-0.3.1-arm64.unpacked/Genmubot.app"));
        assert_eq!(
            mac::unpack(&next, "0.3.2", &running).unwrap_err(),
            "Update bundle does not match its manifest"
        );
        // Only the product's own id, not the one the first builds had.
        let other = zip(
            &bundle_as("other", "0.3.1", "com.genmubot.app"),
            "other.zip",
        );
        assert_eq!(
            mac::unpack(&other, "0.3.1", &running).unwrap_err(),
            "Update bundle does not match its manifest"
        );
        // A bundle changed after signing no longer verifies.
        let tampered = bundle("tampered", "0.3.1");
        fs::write(tampered.join("Contents/MacOS/GenmubotRune"), b"#!/bin/sh\n").unwrap();
        let tampered = zip(&tampered, "tampered.zip");
        assert_eq!(
            mac::unpack(&tampered, "0.3.1", &running).unwrap_err(),
            "The update's code signature is invalid"
        );
        let garbage = root.path().join("garbage.zip");
        fs::write(&garbage, b"not a zip").unwrap();
        assert_eq!(
            mac::unpack(&garbage, "0.3.1", &running).unwrap_err(),
            "The update package could not be opened"
        );
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(96))]

        /// `signer_name` rejects blank, whitespace-padded, or control-char names;
        /// `validate_installer_identity` accepts iff the signer hex matches (when configured) and
        /// the single trailing product version line equals `version`; `version_parts` parses
        /// canonical `a.b.c` triples round-trip.
        #[test]
        fn updater_signer_name_and_installer_identity_validation_are_strict(
            major in 0u16..100,
            minor in 0u16..100,
            patch in 0u16..100,
            signer in "[A-Za-z0-9 .,_-]{1,32}",
            extra_line in proptest::prelude::any::<bool>(),
            tamper_cert in proptest::prelude::any::<bool>(),
            pad_signer in proptest::prelude::any::<bool>(),
        ) {
            let ver = format!("{major}.{minor}.{patch}");
            proptest::prop_assert_eq!(version_parts(&ver), Some([major, minor, patch]));

            let trimmed = signer.trim();
            proptest::prop_assume!(!trimmed.is_empty());
            proptest::prop_assert!(crate::desktop::signed::signer_name(trimmed));
            if pad_signer {
                let lead = format!(" {trimmed}");
                let trail = format!("{trimmed}\n");
                proptest::prop_assert!(!crate::desktop::signed::signer_name(&lead));
                proptest::prop_assert!(!crate::desktop::signed::signer_name(&trail));
            }
            let with_nul = format!("{trimmed}\x00");
            proptest::prop_assert!(!crate::desktop::signed::signer_name(&with_nul));

            let mut hex: String = trimmed.bytes().map(|b| format!("{b:02x}")).collect();
            if tamper_cert {
                hex.push_str("ff");
            }
            let output = if extra_line {
                format!("{hex}\n{ver}\nextra")
            } else {
                format!("{hex}\n{ver}")
            };
            let res = validate_installer_identity(&output, Some(trimmed), &ver);
            proptest::prop_assert_eq!(res.is_ok(), !tamper_cert && !extra_line);
        }
    }
}
