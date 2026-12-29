//! Where this user's Genmubot data lives, and the lock that keeps one server on it.
use std::{
    fs,
    path::{Path, PathBuf},
};
#[cfg(any(target_os = "macos", target_os = "linux", all(test, unix)))]
use std::{process::Stdio, time::Duration};
pub fn home() -> PathBuf {
    // HOME on Unix, USERPROFILE on Windows: change it to run apart from the real data.
    std::env::home_dir().unwrap_or_default()
}
/// Where one person's own things are, as this service sees them: their home and the CLIs'
/// folders in it. The only place the environment says so is `from_env`, read once at startup;
/// everything after asks the person's `App`.
#[derive(Clone, Debug)]
pub struct Profile {
    pub home: PathBuf,
    pub codex: PathBuf,
    pub claude: PathBuf,
    /// The account's own home when the backend runs under the desktop app's profile: this
    /// computer's CLIs and their conversations are there (`cli_home`, `local_chats`, `usage`).
    pub history: Option<PathBuf>,
}
impl Profile {
    pub fn from_env() -> Self {
        let home = home();
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
        let history = var("GENMUBOT_LOCAL_CHATS_HOME");
        let cli = Self::cli_home_of(&home, history.as_deref());
        let codex = var("CODEX_HOME").unwrap_or_else(|| {
            let standard = cli.join(".codex");
            // Preserve a pre-existing app-only Windows setup until the account has its own.
            if cfg!(windows) && home != cli && !standard.is_dir() && home.join(".codex").is_dir() {
                home.join(".codex")
            } else {
                standard
            }
        });
        Profile {
            codex,
            claude: var("CLAUDE_CONFIG_DIR").unwrap_or_else(|| cli.join(".claude")),
            history,
            home,
        }
    }
    /// Where this computer's CLIs are signed in and keep their settings: the account's own home,
    /// as in its terminal. A CLI belongs to the computer, not to Genmubot, so the desktop app's
    /// accounts all run the one that is there; only Genmubot's data has a home per account.
    pub fn cli_home(&self) -> &Path {
        Self::cli_home_of(&self.home, self.history.as_deref())
    }
    fn cli_home_of<'a>(home: &'a Path, history: Option<&'a Path>) -> &'a Path {
        history.filter(|path| path.is_absolute()).unwrap_or(home)
    }
    /// This computer's CLIs as their own home holds them.
    pub fn computer_cli(&self) -> Profile {
        Profile {
            home: self.cli_home().to_owned(),
            codex: self.codex.clone(),
            claude: self.claude.clone(),
            history: None,
        }
    }
}
fn data_dir_in(home: &Path) -> std::io::Result<PathBuf> {
    if !home.is_absolute() || !home.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "A valid user home directory is required for Genmubot data",
        ));
    }
    Ok(home.join(".genmubot/data"))
}
pub fn data_dir() -> std::io::Result<PathBuf> {
    data_dir_in(&home())
}
pub fn make_data_dir() -> std::io::Result<PathBuf> {
    let data = data_dir()?;
    private_dir(fs::DirBuilder::new().recursive(true)).create(&data)?;
    Ok(data)
}
/// A second listener on a different port must not open the same databases.
pub fn lock_data(data: &Path) -> std::io::Result<fs::File> {
    let lock = private_file(
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false),
    )
    .open(data.join("server.lock"))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(fs::TryLockError::WouldBlock) => Err(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "Another Genmubot service is using this data directory",
        )),
        Err(fs::TryLockError::Error(error)) => Err(error),
    }
}
/// Sets the creation mode on Unix. Windows inherits the parent directory's ACL.
pub fn private_dir(builder: &mut fs::DirBuilder) -> &mut fs::DirBuilder {
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(builder, 0o700);
    builder
}
/// Sets the creation mode on Unix. Windows inherits the parent directory's ACL.
pub fn private_file(options: &mut fs::OpenOptions) -> &mut fs::OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}
static PATH_OVERLAY: std::sync::RwLock<PathOverlay> = std::sync::RwLock::new(PathOverlay {
    prefix: Vec::new(),
    suffix: Vec::new(),
    cached: None,
});

struct PathOverlay {
    prefix: Vec<PathBuf>,
    suffix: Vec<PathBuf>,
    cached: Option<(Option<std::ffi::OsString>, std::ffi::OsString)>,
}

impl PathOverlay {
    fn is_empty(&self) -> bool {
        self.prefix.is_empty() && self.suffix.is_empty()
    }

    fn extend_suffix(&mut self, dirs: impl IntoIterator<Item = PathBuf>) {
        let mut changed = false;
        for dir in dirs {
            if !dir.as_os_str().is_empty() && !self.suffix.contains(&dir) {
                self.suffix.push(dir);
                changed = true;
            }
        }
        if changed {
            self.cached = None;
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux", all(test, unix)))]
    fn set_prefix(&mut self, dirs: impl IntoIterator<Item = PathBuf>) {
        let mut prefix = Vec::new();
        for dir in dirs {
            if !dir.as_os_str().is_empty() && !prefix.contains(&dir) {
                prefix.push(dir);
            }
        }
        if self.prefix != prefix {
            self.prefix = prefix;
            self.cached = None;
        }
    }
}

/// Returns the effective `PATH` for CLI discovery and child processes, merging the process
/// environment `PATH` with any in-process login-shell or install-dir overlays without mutating
/// process-global `environ`.
pub fn resolved_path() -> Option<std::ffi::OsString> {
    let base = std::env::var_os("PATH");
    {
        let overlay = PATH_OVERLAY.read().unwrap_or_else(|e| e.into_inner());
        if overlay.is_empty() {
            return base;
        }
        if let Some((cached_base, merged)) = &overlay.cached {
            if *cached_base == base {
                return Some(merged.clone());
            }
        }
    }
    let mut overlay = PATH_OVERLAY.write().unwrap_or_else(|e| e.into_inner());
    if overlay.is_empty() {
        return base;
    }
    if let Some((cached_base, merged)) = &overlay.cached {
        if *cached_base == base {
            return Some(merged.clone());
        }
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in overlay
        .prefix
        .iter()
        .cloned()
        .chain(base.as_deref().into_iter().flat_map(std::env::split_paths))
        .chain(overlay.suffix.iter().cloned())
    {
        if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    let joined = std::env::join_paths(dirs).ok()?;
    overlay.cached = Some((base, joined.clone()));
    Some(joined)
}

/// The proxy settings a child process is given, in both spellings tools read.
pub const PROXY_VARS: [&str; 8] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
];
/// What the login shell exports from `PROXY_VARS`, so a CLI downloads the way it does in a terminal.
static SHELL_PROXY: std::sync::RwLock<Vec<(&'static str, String)>> =
    std::sync::RwLock::new(Vec::new());

fn apply_proxy(command: &mut std::process::Command, proxy: &[(&'static str, String)]) {
    command.envs(proxy.iter().map(|(name, value)| (name, value)));
}

/// Applies the in-process resolved `PATH` overlay to `command` when an overlay has been configured,
/// and the login shell's proxy settings.
pub fn apply_path(command: &mut std::process::Command) {
    let has_overlay = !PATH_OVERLAY
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty();
    if has_overlay {
        if let Some(path) = resolved_path() {
            command.env("PATH", path);
        }
    }
    apply_proxy(
        command,
        &SHELL_PROXY.read().unwrap_or_else(|e| e.into_inner()),
    );
}

/// curl ignores the macOS network settings. An installer that got no proxy from the server or the
/// login shell gets the HTTP and HTTPS proxies set there; other CLIs do not, since the settings
/// carry no bypass for this computer's own addresses.
/// Known limit: a PAC file or a SOCKS-only setting is not passed on.
pub async fn add_system_proxy(command: &mut tokio::process::Command) {
    #[cfg(target_os = "macos")]
    {
        let named = |name: &std::ffi::OsStr| PROXY_VARS.iter().any(|var| name == *var);
        if PROXY_VARS.iter().any(|var| std::env::var_os(var).is_some())
            || command
                .as_std()
                .get_envs()
                .any(|(name, value)| value.is_some() && named(name))
        {
            return;
        }
        let mut scutil = tokio::process::Command::new("/usr/sbin/scutil");
        scutil
            .arg("--proxy")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        if let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(2), scutil.output()).await
        {
            command.envs(scutil_proxy(&String::from_utf8_lossy(&output.stdout)));
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = command;
}
#[cfg(any(target_os = "macos", test))]
fn scutil_proxy(text: &str) -> Vec<(&'static str, String)> {
    let field = |key: &str| {
        text.lines()
            .find_map(|line| line.trim().strip_prefix(key)?.strip_prefix(" : "))
    };
    let mut proxy = Vec::new();
    for (scheme, name) in [("HTTP", "http_proxy"), ("HTTPS", "https_proxy")] {
        if field(&format!("{scheme}Enable")) != Some("1") {
            continue;
        }
        if let Some(host) = field(&format!("{scheme}Proxy")) {
            let port =
                field(&format!("{scheme}Port")).map_or(String::new(), |port| format!(":{port}"));
            proxy.push((name, format!("http://{host}{port}")));
        }
    }
    proxy
}

/// Builds a `std::process::Command` with the in-process resolved `PATH` overlay applied.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    apply_path(&mut cmd);
    cmd
}

/// Builds a `tokio::process::Command` with the in-process resolved `PATH` overlay applied.
pub fn tokio_command(program: impl AsRef<std::ffi::OsStr>) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(program);
    apply_path(cmd.as_std_mut());
    cmd
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
static TERMINAL_PATH_IN_FLIGHT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static TERMINAL_PATH_READY: std::sync::OnceLock<tokio::sync::watch::Sender<bool>> =
    std::sync::OnceLock::new();

fn terminal_path_ready() -> &'static tokio::sync::watch::Sender<bool> {
    TERMINAL_PATH_READY.get_or_init(|| tokio::sync::watch::channel(true).0)
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn begin_terminal_path() {
    TERMINAL_PATH_IN_FLIGHT.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    terminal_path_ready().send_replace(false);
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn finish_terminal_path() {
    if TERMINAL_PATH_IN_FLIGHT.fetch_sub(1, std::sync::atomic::Ordering::AcqRel) == 1 {
        terminal_path_ready().send_replace(true);
    }
}

pub(crate) fn terminal_path_known() -> bool {
    *terminal_path_ready().borrow()
}

/// Waits for a background `spawn_terminal_path` refresh to finish; returns immediately when no
/// refresh is in flight.
pub async fn wait_terminal_path() {
    let mut rx = terminal_path_ready().subscribe();
    let _ = rx.wait_for(|ready| *ready).await;
}

/// Engines installed without Homebrew land in ~/.local/bin, or OpenCode's own folder, which the
/// server's PATH may not include.
pub fn add_cli_path() {
    // Where installs land: the home this computer's CLIs live in (`Profile::cli_home`).
    let profile = Profile::from_env();
    let home = profile.cli_home();
    let mut overlay = PATH_OVERLAY.write().unwrap_or_else(|e| e.into_inner());
    overlay.extend_suffix([home.join(".local/bin"), home.join(".opencode/bin")]);
    #[cfg(windows)]
    {
        // Give setup workers and task bridges the same fallback paths as discovery.
        if let Some(local) = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            overlay.extend_suffix([local.join("Programs/OpenAI/Codex/bin")]);
        }
        if let Some(roaming) = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            overlay.extend_suffix([roaming.join("npm")]);
        }
    }
}
/// An app opened from Finder (or a Linux app menu) gets a bare PATH, so CLIs installed with nvm,
/// Homebrew and the like look missing. The desktop backend takes what a fresh terminal finds
/// first: the account's own shell and home, since the backend's HOME is the app's isolated profile.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub async fn add_terminal_path() {
    let Some((home, shell)) = account() else {
        return;
    };
    let mut found = terminal_env(&shell, Some(&home)).await;
    let path = found
        .iter()
        .position(|(name, _)| *name == "PATH")
        .map(|at| found.remove(at).1);
    *SHELL_PROXY.write().unwrap_or_else(|e| e.into_inner()) = found;
    let found = match path {
        Some(found) => found,
        // A slow or broken rc file: whatever launchd was told, if anything.
        #[cfg(target_os = "macos")]
        None => launchctl_path().await.unwrap_or_default(),
        #[cfg(target_os = "linux")]
        None => String::new(),
    };
    let install = install_dirs(&home);
    let mut overlay = PATH_OVERLAY.write().unwrap_or_else(|e| e.into_inner());
    overlay.set_prefix(std::env::split_paths(&found));
    overlay.extend_suffix(install);
}
/// Synchronously adds well-known local install directories so standard CLIs are visible right
/// away, then resolves the user's interactive login-shell `PATH` in the background without
/// blocking server startup or `GENMUBOT_DESKTOP_READY`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn spawn_terminal_path(on_done: Option<Box<dyn FnOnce(bool) + Send + 'static>>) {
    if let Some((home, _)) = account() {
        let install = install_dirs(&home);
        let mut overlay = PATH_OVERLAY.write().unwrap_or_else(|e| e.into_inner());
        overlay.extend_suffix(install);
    }
    add_cli_path();
    begin_terminal_path();
    tokio::spawn(async move {
        let before = resolved_path();
        add_terminal_path().await;
        add_cli_path();
        let changed = resolved_path() != before;
        finish_terminal_path();
        if let Some(callback) = on_done {
            callback(changed);
        }
    });
}
/// macOS looks for the keychain under HOME, and the desktop backend's HOME is the app's profile,
/// where there is none: Claude Code could neither read its sign-in nor save a new one ("Couldn't
/// save your login"). The profile gets a link to the account's keychains.
#[cfg(target_os = "macos")]
pub fn link_keychains() {
    if let Some((account, _)) = account() {
        link_keychains_in(&home(), &account);
    }
}
#[cfg(any(target_os = "macos", all(test, unix)))]
fn link_keychains_in(home: &Path, account: &Path) {
    let link = home.join("Library/Keychains");
    if home == account || link.symlink_metadata().is_ok() {
        return;
    }
    let _ = fs::create_dir_all(home.join("Library"));
    let _ = std::os::unix::fs::symlink(account.join("Library/Keychains"), link);
}
#[cfg(target_os = "macos")]
async fn launchctl_path() -> Option<String> {
    let mut command = tokio::process::Command::new("/bin/launchctl");
    command
        .args(["getenv", "PATH"])
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(2), command.output())
        .await
        .ok()?
        .ok()?;
    let path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    path.starts_with('/').then_some(path)
}
/// Where the usual installers put CLIs, last in line for when no shell answered or the rc file
/// loads them lazily; only folders that exist.
#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn install_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = ["/opt/homebrew/bin", "/usr/local/bin"]
        .map(PathBuf::from)
        .into();
    dirs.extend(
        [
            ".local/bin",
            ".volta/bin",
            ".bun/bin",
            "Library/pnpm",
            ".npm-global/bin",
        ]
        .map(|dir| home.join(dir)),
    );
    // Known limit: every nvm Node, newest first by name; v9 sorts above v20, parse versions if it matters.
    if let Ok(entries) = fs::read_dir(home.join(".nvm/versions/node")) {
        let mut nodes: Vec<PathBuf> = entries.flatten().map(|e| e.path().join("bin")).collect();
        nodes.sort_by(|a, b| b.cmp(a));
        dirs.extend(nodes);
    }
    dirs.retain(|dir| dir.is_dir());
    dirs
}
/// The login account's home folder and shell, from the user database rather than the environment.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn account() -> Option<(PathBuf, String)> {
    login_account().map(|(home, shell, _)| (home, shell))
}

/// A launcher may omit USER. Only supply the OS login for the account's own CLI home.
#[cfg(target_os = "macos")]
pub(crate) fn login_name(home: &Path) -> Option<std::ffi::OsString> {
    let (account, _, name) = login_account()?;
    (account == home && !name.is_empty()).then_some(name)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn login_account() -> Option<(PathBuf, String, std::ffi::OsString)> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: sysconf takes only an integer name and touches no caller memory.
    let suggested = unsafe { libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX) };
    let mut buffer = vec![0u8; usize::try_from(suggested).unwrap_or(0).max(16_384)];
    let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut result = std::ptr::null_mut();
    // SAFETY: getpwuid_r writes into this call's entry and buffer. A successful result's
    // strings point into that buffer and are copied before it goes out of scope.
    unsafe {
        if libc::getpwuid_r(
            libc::getuid(),
            entry.as_mut_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        ) != 0
            || result.is_null()
        {
            return None;
        }
        let entry = entry.assume_init();
        if entry.pw_dir.is_null() || entry.pw_shell.is_null() || entry.pw_name.is_null() {
            return None;
        }
        let home = PathBuf::from(std::ffi::OsStr::from_bytes(
            CStr::from_ptr(entry.pw_dir).to_bytes(),
        ));
        let shell = CStr::from_ptr(entry.pw_shell).to_str().ok()?.to_owned();
        let name = std::ffi::OsStr::from_bytes(CStr::from_ptr(entry.pw_name).to_bytes());
        Some((home, shell, name.to_owned()))
    }
}
/// What a fresh terminal finds: this PATH picks the CLI every bot runs on, and the PATH the
/// server was started with can rank a stale copy first. Interactive, because nvm and the
/// like live in the rc file; a cleared environment, because a shell builds on what it inherits.
/// The same call reads the proxy settings the rc file exports. Whatever the login shell is, a
/// POSIX sh prints `NAME=value` lines.
#[cfg(any(target_os = "macos", target_os = "linux", all(test, unix)))]
async fn terminal_env(shell: &str, home: Option<&Path>) -> Vec<(&'static str, String)> {
    // Expand only these fixed names in sh. A CLI-only PATH need not contain printenv,
    // and starting a separate process for each name delays every provider.
    let fields = ["PATH"]
        .iter()
        .chain(&PROXY_VARS)
        .map(|name| format!(r#""{name}=${name}""#))
        .collect::<Vec<_>>()
        .join(" ");
    let script = format!(r#"exec /bin/sh -c 'printf "%s\n" {fields}'"#);
    let mut command = tokio::process::Command::new(shell);
    command
        .args(["-ilc", &script])
        .env_clear()
        .envs(["HOME", "USER", "LOGNAME"].map(|key| (key, std::env::var(key).unwrap_or_default())))
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    if let Some(home) = home {
        command.env("HOME", home);
    }
    let answer = tokio::time::timeout(Duration::from_secs(10), command.output()).await;
    let Ok(Ok(output)) = answer else {
        return Vec::new();
    };
    // An rc file may greet first; a later line wins.
    let mut found: Vec<(&'static str, String)> = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let Some(&name) = ["PATH"].iter().chain(&PROXY_VARS).find(|n| **n == name) else {
            continue;
        };
        if value.is_empty() || (name == "PATH" && !value.starts_with('/')) {
            continue;
        }
        found.retain(|(known, _)| *known != name);
        found.push((name, value.to_owned()));
    }
    // A CLI in a turn reaches this server on 127.0.0.1, which a proxy elsewhere cannot.
    let bypassed = |name: &str| matches!(name, "NO_PROXY" | "no_proxy");
    if found
        .iter()
        .any(|(name, _)| *name != "PATH" && !bypassed(name))
    {
        let mut hosts: Vec<String> = Vec::new();
        let named = found.iter().filter(|(name, _)| bypassed(name));
        for host in named
            .flat_map(|(_, hosts)| hosts.split(','))
            .chain(["localhost", "127.0.0.1", "::1"])
            .map(str::trim)
        {
            if !host.is_empty() && !hosts.iter().any(|known| known == host) {
                hosts.push(host.to_owned());
            }
        }
        found.retain(|(name, _)| !bypassed(name));
        let hosts = hosts.join(",");
        found.extend([("NO_PROXY", hosts.clone()), ("no_proxy", hosts)]);
    }
    found
}
#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn data_needs_an_existing_absolute_home() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, "").unwrap();
        for invalid in [
            Path::new(""),
            Path::new("."),
            &file,
            &dir.path().join("absent"),
        ] {
            assert_eq!(
                data_dir_in(invalid).unwrap_err().kind(),
                std::io::ErrorKind::NotFound
            );
        }
        assert_eq!(
            data_dir_in(dir.path()).unwrap(),
            dir.path().join(".genmubot/data")
        );
    }
    #[test]
    fn the_same_data_directory_has_one_server_until_shutdown() {
        let data = tempfile::tempdir().unwrap();
        let separate = tempfile::tempdir().unwrap();
        let first = lock_data(data.path()).unwrap();
        assert_eq!(
            lock_data(data.path()).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        let _separate = lock_data(separate.path()).unwrap();
        // Other tests may fork between opening the file and closing it on exec.
        first.unlock().unwrap();
        let _next = lock_data(data.path()).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn a_profile_home_reaches_the_accounts_keychains() {
        let account = tempfile::tempdir().unwrap();
        let profile = tempfile::tempdir().unwrap();
        fs::create_dir_all(account.path().join("Library/Keychains")).unwrap();
        link_keychains_in(profile.path(), account.path());
        let link = profile.path().join("Library/Keychains");
        assert_eq!(
            fs::read_link(&link).unwrap(),
            account.path().join("Library/Keychains")
        );
        // Run against the account's own home, or where something is already there, it does nothing.
        link_keychains_in(account.path(), account.path());
        assert!(
            fs::symlink_metadata(account.path().join("Library/Keychains"))
                .unwrap()
                .is_dir()
        );
        let own = tempfile::tempdir().unwrap();
        fs::create_dir_all(own.path().join("Library/Keychains")).unwrap();
        link_keychains_in(own.path(), account.path());
        assert!(fs::symlink_metadata(own.path().join("Library/Keychains"))
            .unwrap()
            .is_dir());
    }
    #[test]
    fn install_dirs_list_only_folders_that_exist_with_every_nvm_node() {
        let home = tempfile::tempdir().unwrap();
        for dir in [
            ".volta/bin",
            ".nvm/versions/node/v20.1.0/bin",
            ".nvm/versions/node/v22.0.0/bin",
        ] {
            fs::create_dir_all(home.path().join(dir)).unwrap();
        }
        let dirs = install_dirs(home.path());
        let mine: Vec<_> = dirs
            .iter()
            .filter_map(|dir| dir.strip_prefix(home.path()).ok())
            .map(|dir| dir.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            mine,
            [
                ".volta/bin",
                ".nvm/versions/node/v22.0.0/bin",
                ".nvm/versions/node/v20.1.0/bin"
            ]
        );
        assert!(dirs.iter().all(|dir| dir.is_dir()));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn the_path_comes_from_a_fresh_shell_not_from_whoever_deploys() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let shell = |name: &str, body: &str| {
            let file = dir.path().join(name);
            fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
            file.to_string_lossy().into_owned()
        };
        let path = |found: Vec<(&'static str, String)>| {
            found
                .into_iter()
                .find(|(name, _)| *name == "PATH")
                .map(|(_, path)| path)
        };
        // The stand-in prints what it inherited, so this also shows the deployer's PATH is gone.
        assert_eq!(
            path(terminal_env(&shell("greets", "echo hello\necho PATH=$PATH"), None).await)
                .as_deref(),
            Some("/usr/bin:/bin:/usr/sbin:/sbin")
        );
        // A working CLI directory can be the entire PATH. Detect it even without printenv.
        let minimal = shell(
            "minimal",
            r#"export PATH='/tmp/cli tools:/opt/$custom' HTTPS_PROXY='http://proxy.test/?a=1&b=2'
exec /bin/sh -c "$2""#,
        );
        let found = terminal_env(&minimal, None).await;
        assert!(found
            .iter()
            .any(|(name, value)| *name == "HTTPS_PROXY" && value == "http://proxy.test/?a=1&b=2"));
        assert_eq!(path(found).as_deref(), Some("/tmp/cli tools:/opt/$custom"));
        assert_eq!(terminal_env(&shell("broken", "exit 1"), None).await, []);
        assert_eq!(
            terminal_env(&shell("chatty", "echo PATH=no path"), None).await,
            []
        );
        assert_eq!(terminal_env("/no/such/shell", None).await, []);
        // The desktop backend's own HOME is the app profile; the user's rc files are elsewhere.
        assert_eq!(
            path(
                terminal_env(
                    &shell("home", "echo PATH=/bin:$HOME"),
                    Some(Path::new("/Users/owner"))
                )
                .await
            )
            .as_deref(),
            Some("/bin:/Users/owner")
        );
    }
    /// An app opened from Finder has no proxy in its environment; the one the rc file exports
    /// reaches an installer, as it does in a terminal, and leaves this computer's own addresses alone.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_proxy_the_login_shell_exports_reaches_an_installer() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let shell = dir.path().join("zsh");
        // A login shell whose rc file exports a proxy, then runs what it is given.
        fs::write(
            &shell,
            "#!/bin/sh\nexport HTTPS_PROXY=http://proxy.test:3128 no_proxy=localhost\nexec /bin/sh -c \"$2\"\n",
        )
        .unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o700)).unwrap();
        let found = terminal_env(shell.to_str().unwrap(), None).await;
        let mut installer = tokio::process::Command::new("/bin/sh");
        installer
            .args(["-c", "echo \"$HTTPS_PROXY $no_proxy\""])
            .env_remove("HTTPS_PROXY")
            .env_remove("no_proxy");
        apply_proxy(installer.as_std_mut(), &found);
        let output = installer.output().await.unwrap();
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "http://proxy.test:3128 localhost,127.0.0.1,::1\n"
        );
    }
    #[test]
    fn an_installer_gets_the_proxies_macos_network_settings_name() {
        let settings = "<dictionary> {
  ExceptionsList : <array> {
    0 : *.local
  }
  HTTPEnable : 1
  HTTPPort : 7890
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 8443
  HTTPSProxy : proxy.corp
  SOCKSEnable : 0
}";
        assert_eq!(
            scutil_proxy(settings),
            [
                ("http_proxy", "http://127.0.0.1:7890".to_owned()),
                ("https_proxy", "http://proxy.corp:8443".to_owned())
            ]
        );
        assert_eq!(
            scutil_proxy(&settings.replace("HTTPSEnable : 1", "HTTPSEnable : 0")).len(),
            1
        );
        assert_eq!(scutil_proxy("<dictionary> {\n}"), []);
    }

    #[tokio::test]
    async fn wait_terminal_path_never_loses_wakeup_on_concurrent_completion() {
        // Repeatedly race `wait_terminal_path()` against immediate completion across tasks
        // to prove the watch channel never drops a wakeup or deadlocks.
        for _ in 0..200 {
            begin_terminal_path();
            let waiter = tokio::spawn(wait_terminal_path());
            let completer = tokio::spawn(async {
                tokio::task::yield_now().await;
                finish_terminal_path();
            });
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                let (w, c) = tokio::join!(waiter, completer);
                w.unwrap();
                c.unwrap();
            })
            .await
            .expect("wait_terminal_path must not deadlock when completion races with waiting");
        }
        // When idle, wait_terminal_path returns immediately.
        tokio::time::timeout(std::time::Duration::from_secs(1), wait_terminal_path())
            .await
            .expect("idle wait_terminal_path must return immediately");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_first_provider_list_uses_the_login_shell_before_probing_any_copy() {
        use std::os::unix::fs::PermissionsExt;
        // Run this case alone. The PATH overlay models one desktop process.
        if std::env::var_os("COLD_CLI_FIXTURE").is_none() {
            let root = tempfile::tempdir().unwrap();
            for (dir, script) in [
                ("early", "echo early > \"$HOME/wrong-copy\"; exit 1"),
                (
                    "terminal",
                    "if [ \"$1\" = auth ]; then echo auth >> \"$HOME/status-checks\"; fi\necho '{\"loggedIn\":true}'",
                ),
            ] {
                let bin = root.path().join(dir);
                fs::create_dir(&bin).unwrap();
                let cli = bin.join("claude");
                fs::write(&cli, format!("#!/bin/sh\n{script}\n")).unwrap();
                fs::set_permissions(cli, fs::Permissions::from_mode(0o700)).unwrap();
            }
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env_clear()
                .env("COLD_CLI_FIXTURE", "1")
                .env("HOME", root.path())
                .env("PATH", root.path().join("early"))
                .env("TMPDIR", root.path())
                .current_dir(root.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(root.path().join("verified").exists());
            assert!(!root.path().join("wrong-copy").exists());
            return;
        }
        let (a, _folder) = crate::tests::with_bot();
        begin_terminal_path();
        crate::providers::warm(&a);
        let preview = tokio::time::timeout(
            Duration::from_millis(500),
            crate::providers::engines_here(
                axum::extract::State(a.clone()),
                Some(axum::Extension(crate::providers::SettingsPreview(0))),
                None,
            ),
        )
        .await
        .expect("API settings must not wait for the login shell")
        .unwrap()
        .0;
        let pending = preview["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "claude")
            .unwrap();
        assert_eq!(pending["checking"], true);
        assert!(pending["installed"].is_null());
        assert!(pending["signed_in"].is_null());
        assert!(!home().join("wrong-copy").exists());
        let listing = crate::providers::engines_here(axum::extract::State(a.clone()), None, None);
        tokio::pin!(listing);
        assert!(
            tokio::time::timeout(Duration::from_millis(40), &mut listing)
                .await
                .is_err()
        );
        PATH_OVERLAY
            .write()
            .unwrap()
            .set_prefix([home().join("terminal")]);
        finish_terminal_path();
        let response = listing.await.unwrap().0;
        let mut claude = response["providers"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["id"] == "claude");
        assert_eq!(claude.next().unwrap()["signed_in"], true);
        assert!(claude.next().is_none());
        let second = crate::providers::engines_here(axum::extract::State(a.clone()), None, None)
            .await
            .unwrap();
        assert_eq!(second.0["providers"], response["providers"]);
        assert_eq!(
            fs::read_to_string(home().join("status-checks")).unwrap(),
            "auth\n"
        );
        assert_eq!(crate::providers::signed_in(&a, "claude").await, Some(true));
        fs::write(home().join("verified"), b"ok").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn resolved_path_overlay_finds_cli_without_mutating_process_env() {
        use std::os::unix::fs::PermissionsExt;
        struct ResetOverlay;
        impl Drop for ResetOverlay {
            fn drop(&mut self) {
                let mut overlay = PATH_OVERLAY.write().unwrap_or_else(|e| e.into_inner());
                overlay.prefix.clear();
                overlay.suffix.clear();
                overlay.cached = None;
            }
        }
        let _reset = ResetOverlay;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("genmubot-fake-overlay-cli");
        fs::write(&bin, "#!/bin/sh\necho overlay-ok\n").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();

        let env_before = std::env::var_os("PATH");
        {
            let mut overlay = PATH_OVERLAY.write().unwrap_or_else(|e| e.into_inner());
            overlay.set_prefix([dir.path().to_path_buf()]);
        }
        // Process-global environ is untouched (no multithreaded setenv UB).
        assert_eq!(std::env::var_os("PATH"), env_before);
        let merged = resolved_path().expect("resolved PATH present");
        let first = std::env::split_paths(&merged).next();
        assert_eq!(first.as_deref(), Some(dir.path()));

        let output = command("genmubot-fake-overlay-cli")
            .output()
            .expect("command() must resolve executable using overlay PATH");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "overlay-ok");
    }
}
