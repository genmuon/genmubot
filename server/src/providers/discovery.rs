//! Discover models and sign-in state from each installed CLI.
use super::*;
use crate::service::Profile;

pub(super) const FRESH: Duration = Duration::from_secs(300);
pub(super) const CLAUDE_INIT: &[u8] =
    b"{\"type\":\"control_request\",\"request_id\":\"init\",\"request\":{\"subtype\":\"initialize\"}}\n";

/// Where the server's own CLI commands start (discovery, usage, sign-in and setup): an empty
/// folder in its data, which no bot can write. A CLI reads project settings from the folder it
/// starts in (Claude Code's hooks, OpenCode's plugins, Codex's project config), and the temp
/// folder every Workspace bot can write would let a bot run code as the owner at the next start.
/// Without a private data folder nothing starts.
fn own_folder(a: &App) -> Option<PathBuf> {
    // Tests never touch the real data folder.
    if a.hooks.test() {
        return Some(std::env::temp_dir());
    }
    let data = if cfg!(windows) {
        Ok(a.data_dir())
    } else {
        crate::service::data_dir()
    };
    folder_in(data)
}
pub(super) fn folder_in(data: std::io::Result<PathBuf>) -> Option<PathBuf> {
    let data = data.ok()?;
    let meta = std::fs::symlink_metadata(&data).ok()?;
    if !owned_directory(&meta, 0o022) {
        return None;
    }
    let folder = data.join("cli");
    match crate::service::private_dir(&mut std::fs::DirBuilder::new()).create(&folder) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return None,
    }
    let meta = std::fs::symlink_metadata(&folder).ok()?;
    if !owned_directory(&meta, 0o077) || std::fs::read_dir(&folder).ok()?.next().is_some() {
        return None;
    }
    Some(folder)
}
pub(super) fn working_directory(folder: Option<PathBuf>) -> PathBuf {
    // An invalid OS path makes Command fail before starting a child on every platform.
    folder.unwrap_or_else(|| PathBuf::from("\0"))
}
fn owned_directory(meta: &std::fs::Metadata, forbidden_mode: u32) -> bool {
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions.
        meta.uid() == unsafe { libc::geteuid() } && meta.mode() & forbidden_mode == 0
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        let _ = forbidden_mode;
        // Windows inherits the app profile ACL. Do not follow junctions or reparse points.
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }
}
pub fn cli(a: &crate::App, binary: impl AsRef<std::ffi::OsStr>) -> Command {
    let private_profile = !a.in_team();
    #[cfg(windows)]
    let binary = windows_executable(binary.as_ref());
    #[cfg(windows)]
    let program = binary.as_os_str();
    #[cfg(not(windows))]
    let program = binary.as_ref();
    let mut command = a
        .hooks
        .execution()
        .workload_command(a, program, None)
        .map(Command::from)
        .unwrap_or_else(|error| {
            eprintln!("Cannot prepare this CLI: {error}");
            Command::new("\0")
        });
    if private_profile {
        command.current_dir(working_directory(own_folder(a)));
    }
    configure_cli(&mut command);
    #[cfg(not(windows))]
    if private_profile {
        // Sign-in and discovery use the same profile as turns. A team's sandbox owns its HOME.
        let name = std::path::Path::new(program)
            .file_name()
            .and_then(|name| name.to_str());
        computer_cli_environment(&mut command, &a.profile, name.unwrap_or_default());
    }
    #[cfg(windows)]
    configure_windows_cli(&mut command, &a.profile, &binary);
    command
}

/// Sets non-default `CLAUDE_CONFIG_DIR` / `CODEX_HOME` environment variables driven by `CLI_SPECS`.
/// Explicit config-dir variables can select different macOS Keychain entries even when they spell
/// the default directory, so only a non-default one is named.
#[cfg(not(windows))]
fn apply_non_default_cli_config_dirs(
    command: &mut Command,
    profile: &Profile,
    home: &std::path::Path,
    only_cli: Option<&str>,
) {
    for spec in &crate::runner::CLI_SPECS {
        if only_cli.is_some_and(|cli| cli != spec.binary && cli != spec.id) {
            continue;
        }
        let Some(env_var) = spec.config_dir_env else {
            continue;
        };
        let folder = match spec.id {
            "claude" => &profile.claude,
            "codex" => &profile.codex,
            _ => continue,
        };
        if *folder != home.join(format!(".{}", spec.id)) {
            command.env(env_var, folder);
        }
    }
}

/// A CLI runs as it does in this computer's terminal: in the account's own home, on the sign-in
/// that is there. Its folder is named only when it is not the default one in that home: Claude
/// Code keeps the sign-in of a named `CLAUDE_CONFIG_DIR` in a keychain item of its own, even when
/// the name spells the default folder.
#[cfg(not(windows))]
pub fn computer_cli_environment(command: &mut Command, profile: &Profile, cli: &str) {
    let home = profile.cli_home();
    cli_home(command, home);
    apply_non_default_cli_config_dirs(command, profile, home, Some(cli));
}

fn cli_home(command: &mut Command, home: &std::path::Path) {
    command.env("HOME", home);
    // Claude Code locates the macOS login by USER, even if HOME and LOGNAME are set.
    #[cfg(target_os = "macos")]
    if std::env::var_os("USER").is_none_or(|user| user.is_empty()) {
        if let Some(user) = crate::service::login_name(home) {
            command.env("USER", user);
        }
    }
}

pub fn machine_cli_path(profile: &Profile) -> std::ffi::OsString {
    std::env::join_paths(
        std::env::split_paths(&crate::service::resolved_path().unwrap_or_default())
            .filter(|dir| dir.is_absolute())
            .chain([".local/bin", ".opencode/bin"].map(|dir| profile.home.join(dir))),
    )
    .unwrap_or_default()
}

/// A team's run on this computer: the computer's CLI and sign-in, in an environment of nothing
/// else of the backend's.
pub fn machine_cli_environment(command: &mut Command, profile: &Profile) {
    command.env_clear().env("PATH", machine_cli_path(profile));
    for name in ["USER", "LOGNAME", "LANG", "LC_CTYPE"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    cli_home(command, &profile.home);
    #[cfg(not(windows))]
    apply_non_default_cli_config_dirs(command, profile, &profile.home, None);
}

pub struct MachineSubscription {
    pub installed: bool,
    pub ready: bool,
    pub reason: Option<&'static str>,
    pub codex_auth_store: Option<&'static str>,
}

const CODEX_CONFIG: &[u8] = b"{\"id\":1,\"method\":\"initialize\",\"params\":{\"clientInfo\":{\"name\":\"genmubot\",\"version\":\"0\"}}}\n{\"method\":\"initialized\"}\n{\"id\":2,\"method\":\"config/read\",\"params\":{}}\n";

fn codex_auth_store(reply: &Value) -> Option<&'static str> {
    let config = reply["result"]["config"].as_object()?;
    match config.get("cli_auth_credentials_store") {
        None | Some(Value::Null) => Some("file"),
        Some(mode) => match mode.as_str()? {
            "file" => Some("file"),
            "keyring" => Some("keyring"),
            "auto" => Some("auto"),
            _ => None,
        },
    }
}

/// Probe through the same clean environment as the owner's scoped turn. In particular
/// an inherited API-key override or a named default profile must not decide this check.
pub(crate) fn machine_command(a: &App, binary: &str) -> Command {
    let mut command = cli(a, binary);
    machine_cli_environment(&mut command, &a.profile.computer_cli());
    command
}

async fn computer_cli_output(a: &App, binary: &str, args: &[&str]) -> Option<std::process::Output> {
    let mut command = machine_command(a, binary);
    command.args(args).stderr(Stdio::piped());
    timeout(Duration::from_secs(8), command.output())
        .await
        .ok()?
        .ok()
}

fn codex_subscription(output: &std::process::Output) -> bool {
    // The official CLI writes the status to stderr. API-key and token status also exit zero.
    output.status.success()
        && [&output.stderr, &output.stdout].iter().any(|bytes| {
            String::from_utf8_lossy(bytes)
                .lines()
                .any(|line| line.trim() == "Logged in using ChatGPT")
        })
}

fn claude_subscription(output: &std::process::Output) -> bool {
    if !output.status.success() {
        return false;
    }
    let status: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
    status["loggedIn"] == true && status["authMethod"] == "claude.ai"
}

/// Reuse one clean status invocation on a Mac with both roles. A successful key login
/// may serve a personal turn without ever satisfying the subscription requirement.
pub(super) async fn desktop_login(a: &App, id: &str) -> Found {
    let Some(spec) = crate::runner::cli_spec(id) else {
        return Found::default();
    };
    let Some(args) = spec.desktop_login_args else {
        return Found::default();
    };
    let Some(status) = computer_cli_output(a, spec.binary, args).await else {
        return Found::default();
    };
    let (signed_in, account, subscription) = if id == "codex" {
        (
            Some(status.status.success()),
            None,
            codex_subscription(&status),
        )
    } else {
        let (signed_in, account) = claude_status(status.status.code(), &status.stdout);
        (signed_in, account, claude_subscription(&status))
    };
    Found {
        signed_in,
        account,
        subscription: Some(subscription),
        ..Default::default()
    }
}

pub(super) async fn machine_codex_store(a: &App) -> Option<&'static str> {
    let _one = a.probes.codex.lock().await;
    codex_auth_store(&codex_control_command(machine_command(a, "codex"), CODEX_CONFIG).await?)
}

impl Found {
    /// Both the machine catalogue and a fresh preflight pass through this decision.
    pub(super) fn machine_subscription(&self, provider: &str) -> MachineSubscription {
        let signed_in = self.status(provider, true) == Some(true);
        let codex_auth_store = self.machine_store.flatten();
        let reason = (provider == "codex" && signed_in && codex_auth_store.is_none())
            .then_some("无法确认这台 Mac 的 Codex 订阅登录。");
        MachineSubscription {
            installed: true,
            ready: signed_in && reason.is_none(),
            reason,
            codex_auth_store,
        }
    }
}

/// Always recheck at launch, even right after opening the catalogue.
pub async fn machine_subscription(a: &App, provider: &str) -> MachineSubscription {
    if !runner::machine_provider(provider) || !runner::cli_installed(a, provider) {
        return MachineSubscription {
            installed: false,
            ready: false,
            reason: None,
            codex_auth_store: None,
        };
    }
    let login = match provider {
        "codex" => {
            let (mut login, store) =
                tokio::join!(desktop_login(a, provider), machine_codex_store(a));
            login.machine_store = Some(store);
            login
        }
        "antigravity" => {
            let models = if a.desktop_primary.is_some() {
                cached_antigravity_models(a).await
            } else {
                let _one = a.probes.antigravity.lock().await;
                let mut command = machine_command(a, "agy");
                command.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
                list_cli_models(command, 15, parse_antigravity).await
            };
            Found {
                signed_in: Some(!models.is_empty()),
                ..Default::default()
            }
        }
        _ => desktop_login(a, provider).await,
    };
    login.machine_subscription(provider)
}

#[cfg(all(test, unix))]
#[test]
fn native_status_requires_subscriptions() {
    use std::os::unix::process::ExitStatusExt;
    let output = |status, stdout: &[u8], stderr: &[u8]| std::process::Output {
        status: std::process::ExitStatus::from_raw(status),
        stdout: stdout.to_vec(),
        stderr: stderr.to_vec(),
    };
    assert!(codex_subscription(&output(
        0,
        b"",
        b"Logged in using ChatGPT\n"
    )));
    assert!(!codex_subscription(&output(
        0,
        b"",
        b"Logged in using an API key\n"
    )));
    assert!(!codex_subscription(&output(
        256,
        b"",
        b"Logged in using ChatGPT\n"
    )));
    assert!(claude_subscription(&output(
        0,
        br#"{"loggedIn":true,"authMethod":"claude.ai","email":"fixture@example.com"}"#,
        b"",
    )));
    assert!(!claude_subscription(&output(
        0,
        br#"{"loggedIn":true,"authMethod":"api_key"}"#,
        b"",
    )));
    assert!(!claude_subscription(&output(
        0,
        br#"{"loggedIn":false,"authMethod":"claude.ai"}"#,
        b"",
    )));
}

#[cfg(test)]
#[test]
fn native_codex_config_only_selects_a_supported_auth_store() {
    let reply = |mode| json!({"result":{"config":{"cli_auth_credentials_store":mode}}});
    assert_eq!(codex_auth_store(&reply(Value::Null)), Some("file"));
    assert_eq!(codex_auth_store(&reply(json!("keyring"))), Some("keyring"));
    assert_eq!(codex_auth_store(&reply(json!("auto"))), Some("auto"));
    assert_eq!(codex_auth_store(&reply(json!("ephemeral"))), None);
    assert_eq!(codex_auth_store(&json!({"error":"unavailable"})), None);
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn macos_login_and_launch_keep_the_cli_user_when_the_launcher_has_none() {
    // Run in a child so environment changes cannot affect another test.
    if std::env::var_os("USER").is_some() {
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .arg("macos_login_and_launch_keep_the_cli_user_when_the_launcher_has_none")
            .env_remove("USER")
            .env_remove("LOGNAME")
            .status()
            .unwrap()
            .success());
        return;
    }
    let (home, _) = crate::service::account().unwrap();
    let private = tempfile::tempdir().unwrap();
    let mut isolated = Command::new("claude");
    cli_home(&mut isolated, private.path());
    assert!(!isolated.as_std().get_envs().any(|(k, _)| k == "USER"));
    let profile = Profile {
        home: private.path().into(),
        history: Some(home.clone()),
        codex: home.join(".codex"),
        claude: home.join(".claude"),
    };
    for machine in [false, true] {
        let mut cmd = Command::new("claude");
        if machine {
            machine_cli_environment(&mut cmd, &profile.computer_cli());
        } else {
            computer_cli_environment(&mut cmd, &profile, "claude");
        }
        let env = cmd
            .as_std()
            .get_envs()
            .collect::<std::collections::HashMap<_, _>>();
        assert!(env
            .get(std::ffi::OsStr::new("USER"))
            .is_some_and(|v| v.is_some_and(|u| !u.is_empty())));
        assert!(!env.contains_key(std::ffi::OsStr::new("CLAUDE_CONFIG_DIR")));
    }
}

#[cfg(all(test, not(windows)))]
#[test]
fn cli_login_and_probes_use_the_selected_workbenchs_profile() {
    use std::{ffi::OsStr, sync::Arc};

    let mut app = crate::solo_app();
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    app.profile = Arc::new(Profile {
        home: root.into(),
        codex: root.join("this-nodes-codex"),
        claude: root.join("this-nodes-claude"),
        history: None,
    });
    for (binary, variable, expected) in [
        ("codex", "CODEX_HOME", &app.profile.codex),
        ("claude", "CLAUDE_CONFIG_DIR", &app.profile.claude),
    ] {
        let command = cli(&app, binary);
        let found = command
            .as_std()
            .get_envs()
            .find_map(|(key, value)| (key == OsStr::new(variable)).then_some(value).flatten());
        assert_eq!(found, Some(expected.as_os_str()));
    }
}

fn configure_cli(command: &mut Command) {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    runner::remove_private_env(command);
}

#[cfg(windows)]
fn windows_executable(binary: &std::ffi::OsStr) -> PathBuf {
    match binary.to_str() {
        Some("claude") => readiness::windows_claude().unwrap_or_else(|| "claude.exe".into()),
        Some("codex") => readiness::windows_codex().unwrap_or_else(|| "codex.exe".into()),
        Some("opencode") => readiness::windows_opencode().unwrap_or_else(|| "opencode.exe".into()),
        Some("agent") => readiness::windows_cursor().unwrap_or_else(|| "agent.exe".into()),
        Some("agy") => readiness::windows_antigravity().unwrap_or_else(|| "agy.exe".into()),
        _ => PathBuf::from(binary),
    }
}

#[cfg(windows)]
fn configure_windows_cli(command: &mut Command, profile: &Profile, binary: &std::path::Path) {
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    match binary.file_name().and_then(std::ffi::OsStr::to_str) {
        Some("claude.exe") => readiness::configure_windows_claude(command, profile),
        Some("codex.exe") => {
            command
                .env("CODEX_HOME", &profile.codex)
                .env("HOME", profile.cli_home())
                .env("USERPROFILE", profile.cli_home());
        }
        Some("opencode.exe") => readiness::configure_windows_opencode(command, profile, binary),
        Some("agy.exe" | "agent.exe") => {
            command
                .env("HOME", profile.cli_home())
                .env("USERPROFILE", profile.cli_home());
        }
        _ if readiness::windows_managed_cursor_root()
            .is_some_and(|root| binary.starts_with(root)) =>
        {
            windows_cursor_script(command, binary);
            command
                .env("HOME", profile.cli_home())
                .env("USERPROFILE", profile.cli_home());
        }
        _ => {}
    }
}

/// What Cursor's own `agent.cmd` runs, without cmd.exe or PowerShell re-parsing the arguments.
#[cfg(windows)]
pub fn windows_cursor_script(command: &mut Command, node: &std::path::Path) {
    command
        .arg(node.with_file_name("index.js"))
        .env("CURSOR_INVOKED_AS", "agent.cmd");
}

/// The contained setup worker already has its launching App's private working directory.
#[cfg(windows)]
pub fn windows_setup_cli(profile: &Profile, binary: impl AsRef<std::ffi::OsStr>) -> Command {
    let binary = windows_executable(binary.as_ref());
    let mut command = crate::service::tokio_command(&binary);
    configure_cli(&mut command);
    configure_windows_cli(&mut command, profile, &binary);
    command
}
/// The list starts with the CLI's own default, shown with what that default currently is.
pub(super) fn parse_claude(init: &Value) -> Vec<Value> {
    let response = init.pointer("/response/response").unwrap_or(&Value::Null);
    response["models"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            let speeds = if m["supportsFastMode"] == true {
                json!([{"id":"fast","name":"Fast"}])
            } else {
                json!([])
            };
            let efforts = if m["supportedEffortLevels"].is_array() {
                m["supportedEffortLevels"].clone()
            } else {
                json!([])
            };
            let (id, name) = if m["value"] == "default" {
                (Value::Null, "默认".into())
            } else {
                (m["value"].clone(), claude_model_name(m))
            };
            let mut row = with_default_effort(
                model(id, name, m["description"].clone(), efforts, speeds),
                m["defaultEffortLevel"]
                    .as_str()
                    .or_else(|| m["defaultEffort"].as_str()),
            );
            if m["value"] == "default" {
                if let Some(resolved) = m["resolvedModel"].as_str() {
                    // An alias may have the same label as another version.
                    // Only link the default to a unique listed model ID.
                    let mut matches =
                        response["models"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|candidate| {
                                candidate["value"] != "default"
                                    && (candidate["value"] == resolved
                                        || candidate["resolvedModel"] == resolved)
                            });
                    if let (Some(candidate), None) = (matches.next(), matches.next()) {
                        row["resolved_model"] = candidate["value"].clone();
                    }
                }
            }
            row
        })
        .collect()
}

/// Claude Code can report bare family names (`Opus`, `Fable`, `Sonnet`, `Haiku`) as `displayName`
/// while placing the version in `description` (`"Opus 5.5 · ..."`) or `resolvedModel`
/// (`"claude-opus-5-5"`). Keep already-versioned names as reported; otherwise recover the version.
pub(super) fn claude_model_name(m: &Value) -> Value {
    let Some(display) = m["displayName"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return m["displayName"].clone();
    };
    let (base, suffix) = match display.find('(') {
        Some(at) => (display[..at].trim(), Some(display[at..].trim())),
        None => (display, None),
    };
    if base.is_empty() || base.bytes().any(|b| b.is_ascii_digit()) {
        return json!(display);
    }
    let family = strip_ascii_prefix(base, "claude ")
        .map(str::trim_start)
        .filter(|s| !s.is_empty())
        .unwrap_or(base);
    let version = m["description"]
        .as_str()
        .and_then(|desc| claude_version_from_description(desc, family))
        .or_else(|| {
            m["resolvedModel"]
                .as_str()
                .and_then(|id| claude_version_from_id(id, family))
        })
        .or_else(|| {
            m["value"]
                .as_str()
                .and_then(|id| claude_version_from_id(id, family))
        });
    match (version, suffix) {
        (Some(version), Some(suffix)) => json!(format!("{base} {version} {suffix}")),
        (Some(version), None) => json!(format!("{base} {version}")),
        (None, _) => json!(display),
    }
}

fn strip_ascii_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

fn claude_version_from_description(description: &str, family: &str) -> Option<String> {
    let lead = description
        .split(['·', '\n'])
        .next()
        .unwrap_or(description)
        .trim();
    let lead = strip_ascii_prefix(lead, "claude ")
        .map(str::trim_start)
        .unwrap_or(lead);
    let rest = strip_ascii_prefix(lead, family)?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let token = rest.split_whitespace().next()?;
    let version = token.trim_end_matches(['.', ',', ';', ':', ')']);
    (!version.is_empty()
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())))
    .then(|| version.to_owned())
}

fn claude_version_from_id(id: &str, family: &str) -> Option<String> {
    let id = id.split(['[', '@', ':']).next().unwrap_or(id);
    let id = id.rsplit(['/', '.']).next().unwrap_or(id);
    let tokens: Vec<&str> = id.split('-').filter(|t| !t.is_empty()).collect();
    let pos = tokens.iter().position(|t| t.eq_ignore_ascii_case(family))?;
    let is_ver = |t: &&str| (1..=2).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit());
    let after: Vec<&str> = tokens[pos + 1..]
        .iter()
        .take_while(|t| is_ver(t))
        .copied()
        .collect();
    if !after.is_empty() {
        return Some(after.join("."));
    }
    let mut before: Vec<&str> = tokens[..pos]
        .iter()
        .rev()
        .take_while(|t| is_ver(t))
        .copied()
        .collect();
    before.reverse();
    (!before.is_empty()).then(|| before.join("."))
}
/// Asking takes a second or more, and what a CLI offers rarely changes.
pub(super) async fn remembered(
    p: &Probes,
    provider: &'static str,
    load: impl std::future::Future<Output = Vec<Value>>,
) -> Vec<Value> {
    remembered_in(&p.heard, provider, load).await
}
fn fresh_models(heard: &Heard, provider: &str) -> Option<Vec<Value>> {
    // With IDE-only sign-in there is no CLI file to signal logout.
    let ttl = if provider == "antigravity" && heard.antigravity_login.iter().all(Option::is_none) {
        RECHECK
    } else {
        FRESH
    };
    let (at, models) = heard.models.get(provider)?;
    (at.elapsed() < ttl).then(|| models.clone())
}
pub(super) async fn remembered_in(
    cache: &Mutex<Heard>,
    provider: &'static str,
    load: impl std::future::Future<Output = Vec<Value>>,
) -> Vec<Value> {
    let era = {
        let heard = cache.lock().unwrap();
        if let Some(models) = fresh_models(&heard, provider) {
            return models;
        }
        heard.era
    };
    let models = load.await;
    let mut heard = cache.lock().unwrap();
    if heard.era != era {
        return Vec::new();
    }
    if !models.is_empty() {
        heard
            .models
            .insert(provider, (Instant::now(), models.clone()));
    } else if provider == "antigravity" {
        heard.models.remove(provider);
    }
    models
}
/// One control request to a fresh Claude Code. Its stdin stays open until the answer: closing it
/// would end the process before a request that needs the network comes back.
pub async fn claude_control(a: &crate::App, request: &[u8]) -> Option<Value> {
    let ask = async {
        let mut child = cli(a, "claude")
            .args([
                "-p",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
                "--setting-sources",
                "project",
                "--strict-mcp-config",
            ])
            .stdin(Stdio::piped())
            .spawn()
            .ok()?;
        let mut stdin = child.stdin.take()?;
        stdin.write_all(request).await.ok()?;
        let mut lines = BufReader::new(child.stdout.take()?).lines();
        while let Some(line) = lines.next_line().await.ok()? {
            let value: Value = serde_json::from_str(&line).unwrap_or_default();
            if value["type"] == "control_response" {
                return Some(value);
            }
        }
        None
    };
    timeout(Duration::from_secs(15), ask).await.ok().flatten()
}
pub(super) async fn claude_models(a: &crate::App) -> Vec<Value> {
    claude_control(a, CLAUDE_INIT)
        .await
        .map(|value| parse_claude(&value))
        .unwrap_or_default()
}
pub(super) async fn claude_account(a: &crate::App) -> (Option<bool>, Option<String>) {
    // JSON is the documented default; --text is the opt-in human format.
    let status = cli(a, "claude").args(["auth", "status"]).output();
    let Ok(Ok(output)) = timeout(Duration::from_secs(10), status).await else {
        return (None, None);
    };
    claude_status(output.status.code(), &output.stdout)
}

fn claude_status(code: Option<i32>, stdout: &[u8]) -> (Option<bool>, Option<String>) {
    let value: Value = serde_json::from_slice(stdout).unwrap_or_default();
    // Anthropic documents exit 0 for signed in and 1 for signed out. Require the JSON to
    // agree, so a failing or malformed command cannot confirm the account.
    match (code, value["loggedIn"].as_bool()) {
        (Some(0), Some(true)) => (Some(true), account_email(&value, &["email"])),
        (Some(1), Some(false)) => (Some(false), None),
        _ => (None, None),
    }
}
fn account_email(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        value[*key]
            .as_str()
            .map(str::trim)
            .filter(|email| !email.is_empty())
            .map(str::to_owned)
    })
}
fn simple_model(id: Value, name: &str) -> Value {
    model(id, name.into(), "".into(), json!([]), json!([]))
}
/// A CLI that lists models also runs with none chosen.
fn with_default(mut models: Vec<Value>) -> Vec<Value> {
    if !models.is_empty() {
        models.insert(0, simple_model(Value::Null, "默认"));
    }
    models
}
/// `agent models` prints one `id - Name` line each, and no JSON form is documented.
pub(super) fn parse_cursor(text: &str) -> Vec<Value> {
    let listed = text.lines().filter_map(|line| {
        let (id, name) = line.trim().split_once(" - ")?;
        let name = name.split(" (").next()?.trim();
        bot_config::valid_choice(id).then(|| simple_model(id.into(), name))
    });
    with_default(listed.collect())
}
pub(super) async fn cursor_models(a: &crate::App) -> Vec<Value> {
    list_cli_models(cli(a, "agent"), 15, parse_cursor).await
}
/// `agy models` lists the available models (`id<TAB>name`), each once per effort
/// (`gemini-4-neon-high<TAB>Gemini 4 Neon (High)`). Those become one model with its efforts, which
/// `--model gemini-4-neon --effort high` runs. A successful nonempty listing demonstrates CLI
/// readiness in this profile, not the kind of account authentication.
pub(super) fn parse_antigravity(text: &str) -> Vec<Value> {
    let mut models: Vec<Value> = Vec::new();
    for line in text.lines() {
        let Some((id, name)) = line.trim().split_once('\t') else {
            continue;
        };
        let name = name.trim();
        if !bot_config::valid_choice(id) || name.is_empty() {
            continue;
        }
        let split = name
            .strip_suffix(')')
            .and_then(|name| name.rsplit_once(" ("))
            .and_then(|(base, effort)| {
                let effort = effort.to_ascii_lowercase();
                let base_id = id.strip_suffix(&format!("-{effort}"))?;
                LEVELS
                    .contains(&effort.as_str())
                    .then_some((base_id, base, effort))
            });
        let Some((base_id, base, effort)) = split else {
            models.push(simple_model(id.into(), name));
            continue;
        };
        match models.iter_mut().find(|m| m["id"] == base_id) {
            Some(listed) => {
                let efforts = listed["efforts"].as_array_mut().expect("efforts");
                efforts.push(json!(effort));
                efforts.sort_by_key(|e| LEVELS.iter().position(|known| e == known));
            }
            None => models.push(model(
                base_id.into(),
                base.into(),
                "".into(),
                json!([effort]),
                json!([]),
            )),
        }
    }
    with_default(models)
}
pub(crate) fn antigravity_command(a: &crate::App) -> Command {
    if a.in_team() {
        // Pass the auto-update opt-out inside the sandbox, not to its supervisor.
        let mut command = cli(a, "env");
        command.args(["AGY_CLI_DISABLE_AUTO_UPDATE=true", "agy"]);
        command
    } else {
        let mut command = if a.desktop_primary.is_some() {
            machine_command(a, "agy")
        } else {
            cli(a, "agy")
        };
        command.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
        command
    }
}

pub async fn antigravity_models(a: &crate::App) -> Vec<Value> {
    list_cli_models(antigravity_command(a), 15, parse_antigravity).await
}

pub(crate) fn antigravity_says_sign_in(stdout: &[u8], stderr: &[u8]) -> bool {
    [stderr, stdout].into_iter().any(|bytes| {
        let text = String::from_utf8_lossy(bytes).to_ascii_lowercase();
        text.contains("please sign in") || text.contains("authentication required")
    })
}

/// Headless `agy --prompt=...` launches a system browser OAuth flow and blocks 60s when signed out.
/// Probe `agy models` first whenever readiness is not freshly confirmed, failing closed only when
/// the CLI explicitly reports that sign-in is required.
pub(crate) async fn antigravity_turn_signed_out(a: &crate::App) -> bool {
    antigravity_turn_signed_out_with(a, || antigravity_command(a)).await
}

async fn antigravity_turn_signed_out_with(
    a: &crate::App,
    make_cli: impl FnOnce() -> Command,
) -> bool {
    let p = &*a.probes;
    let modified = crate::cli_setup::antigravity_login_times(a);
    let already_ready = {
        let mut heard = p.heard.lock().unwrap();
        heard.check_antigravity(modified);
        !heard
            .logins
            .get("antigravity")
            .is_some_and(|l| l.unconfirmed)
            && fresh_models(&heard, "antigravity").is_some_and(|m| !m.is_empty())
    };
    if already_ready {
        return false;
    }
    let _one = p.antigravity.lock().await;
    let (era, already_ready) = {
        let heard = p.heard.lock().unwrap();
        let ready = !heard
            .logins
            .get("antigravity")
            .is_some_and(|l| l.unconfirmed)
            && fresh_models(&heard, "antigravity").is_some_and(|m| !m.is_empty());
        (heard.era, ready)
    };
    if already_ready {
        return false;
    }
    let mut command = make_cli();
    command.arg("models").stderr(Stdio::piped());
    let Ok(Ok(output)) = timeout(Duration::from_secs(10), command.output()).await else {
        return false;
    };
    if output.status.success() {
        let models = parse_antigravity(&String::from_utf8_lossy(&output.stdout));
        if !models.is_empty() {
            let mut heard = p.heard.lock().unwrap();
            if heard.era == era {
                heard.models.insert("antigravity", (Instant::now(), models));
            }
        }
        return false;
    }
    let signed_out = antigravity_says_sign_in(&output.stdout, &output.stderr);
    if signed_out {
        let mut heard = p.heard.lock().unwrap();
        if heard.era == era {
            heard.models.remove("antigravity");
        }
    }
    signed_out
}

pub(crate) async fn cached_antigravity_models(a: &crate::App) -> Vec<Value> {
    let p = &*a.probes;
    let modified = crate::cli_setup::antigravity_login_times(a);
    p.heard.lock().unwrap().check_antigravity(modified);
    let _one = p.antigravity.lock().await;
    remembered(p, "antigravity", antigravity_models(a)).await
}

/// A CLI can print a partial list before it fails. Never advertise those models.
async fn list_cli_models(
    mut command: Command,
    seconds: u64,
    parse: fn(&str) -> Vec<Value>,
) -> Vec<Value> {
    let listing = command.arg("models").output();
    match timeout(Duration::from_secs(seconds), listing).await {
        Ok(Ok(output)) if output.status.success() => {
            parse(&String::from_utf8_lossy(&output.stdout))
        }
        _ => Vec::new(),
    }
}
/// One `provider/model` a line; the free ones need no sign-in.
#[cfg(not(windows))]
pub(super) fn parse_opencode(text: &str) -> Vec<Value> {
    let listed = text
        .lines()
        .map(str::trim)
        .filter(|id| id.contains('/') && bot_config::valid_choice(id))
        .map(|id| simple_model(id.into(), id));
    with_default(listed.collect())
}
/// Some of OpenCode's free models train on what they're sent; a fresh install starts on one whose
/// provider keeps nothing (opencode.ai/docs/zen). Without one OpenCode keeps its own default.
pub async fn prefer_private_free_model(a: &App) {
    let models = opencode_models(a).await;
    opencode_defaults(&a.db.lock().unwrap(), None, &models);
}
/// Until the owner chooses, OpenCode runs and offers only that model: the rest of its long list
/// often can't build a widget. The owner turns the others on by hand. Returns what it saved.
/// `computer` is the desktop whose OpenCode these are; `None` is this one.
pub(super) fn opencode_defaults(
    c: &Connection,
    computer: Option<&str>,
    models: &[Value],
) -> Option<Value> {
    let ids = || models.iter().filter_map(|m| m["id"].as_str());
    let keep = private_free_model(ids())?;
    let hidden: Vec<&str> = ids().filter(|id| *id != keep).collect();
    let hidden_text = json!(hidden).to_string();
    let saved = match computer {
        None => c.execute(
            "INSERT INTO provider_choices(id,preferred,hidden) VALUES('opencode',?1,?2) ON CONFLICT(id) DO NOTHING",
            params![keep, hidden_text],
        ),
        Some(computer) => c.execute(
            "INSERT INTO computer_provider_choices(computer,id,preferred,hidden) VALUES(?1,'opencode',?2,?3) ON CONFLICT(computer,id) DO NOTHING",
            params![computer, keep, hidden_text],
        ),
    };
    (saved.ok()? == 1).then(|| json!({"preferred": keep, "hidden": hidden, "added": []}))
}
// Known limit: names from the zen page; once these offers end the check finds none and changes nothing.
pub(super) fn private_free_model<'a>(
    ids: impl Iterator<Item = &'a str> + Clone,
) -> Option<&'a str> {
    ["deepseek", "glm"].iter().find_map(|name| {
        ids.clone()
            .find(|id| id.starts_with(&format!("opencode/{name}")) && id.ends_with("-free"))
    })
}
#[cfg(not(windows))]
pub(super) async fn opencode_models(a: &crate::App) -> Vec<Value> {
    list_cli_models(cli(a, "opencode"), 20, parse_opencode).await
}
#[cfg(windows)]
pub async fn windows_opencode_ready(a: &App, executable: &std::path::Path) -> bool {
    let listing = cli(a, executable)
        .arg("models")
        .env_remove("OPENCODE_CONFIG_CONTENT")
        .output();
    matches!(timeout(Duration::from_secs(20), listing).await, Ok(Ok(output))
        if output.status.success() && String::from_utf8_lossy(&output.stdout)
            .lines().any(|line| line.trim() == WINDOWS_OPENCODE_MODEL))
}
#[cfg(windows)]
pub(super) async fn opencode_models(a: &App) -> Vec<Value> {
    if let Some(path) = readiness::windows_opencode() {
        if windows_opencode_ready(a, &path).await {
            return vec![simple_model(
                WINDOWS_OPENCODE_MODEL.into(),
                "DeepSeek V4.1 Flash Free",
            )];
        }
    }
    Vec::new()
}
/// Free access and environment variables do not establish a saved Console account.
pub(super) async fn opencode_account(a: &crate::App) -> Option<String> {
    opencode_account_with(|| cli(a, "opencode")).await
}
async fn opencode_account_with(cli: impl Fn() -> Command) -> Option<String> {
    let listing = cli()
        .args(["--standalone", "auth", "list", "--format", "json"])
        .output();
    let output = timeout(Duration::from_secs(10), listing).await.ok()?.ok()?;
    let connected =
        match parse_opencode_accounts(&output.stdout).filter(|_| output.status.success()) {
            Some(connected) => connected,
            None => {
                // V1 only has a human-readable credential list. Env vars are listed separately.
                let listing = cli()
                    .args(["auth", "list"])
                    .env_remove("OPENCODE_AUTH_CONTENT")
                    .env_remove("OPENCODE_MODELS_PATH")
                    .env_remove("OPENCODE_MODELS_URL")
                    .output();
                let output = timeout(Duration::from_secs(10), listing).await.ok()?.ok()?;
                output.status.success() && has_legacy_opencode_account(&output.stdout)
            }
        };
    connected.then(|| "OpenCode Console".into())
}

pub(super) fn parse_opencode_accounts(stdout: &[u8]) -> Option<bool> {
    let integrations: Vec<Value> = serde_json::from_slice(stdout).ok()?;
    Some(integrations.iter().any(|integration| {
        integration["id"] == "opencode"
            && integration["connections"]
                .as_array()
                .is_some_and(|connections| {
                    connections
                        .iter()
                        .any(|connection| connection["type"] == "credential")
                })
    }))
}

pub(super) fn has_legacy_opencode_account(stdout: &[u8]) -> bool {
    let text = crate::cli_setup::plain(stdout);
    text.lines()
        .skip_while(|line| !line.starts_with("┌  Credentials "))
        .skip(1)
        .take_while(|line| !line.starts_with('└'))
        .any(|line| {
            let Some(row) = line.strip_prefix('●') else {
                return false;
            };
            matches!(
                row.trim(),
                "OpenCode api" | "OpenCode Zen api" | "opencode api"
            )
        })
}
// Cursor's status JSON fields are not a stable public contract. Preserve the known email
// shapes as positive evidence, and don't assume every other shape means signed out.
pub(super) async fn cursor_account(a: &crate::App) -> (Option<bool>, Option<String>) {
    let status = cli(a, "agent")
        .args(["status", "--format", "json"])
        .output();
    let Ok(Ok(output)) = timeout(Duration::from_secs(10), status).await else {
        return (None, None);
    };
    cursor_status(output.status.success(), &output.stdout)
}
fn cursor_status(success: bool, stdout: &[u8]) -> (Option<bool>, Option<String>) {
    let email = success
        .then(|| serde_json::from_slice::<Value>(stdout).ok())
        .flatten()
        .and_then(|value| account_email(&value, &["email", "userEmail"]));
    (email.as_ref().map(|_| true), email)
}
const CODEX_CONFIG_LIMIT: u64 = 1024 * 1024;
const CODEX_MODELS_LIMIT: u64 = 8 * 1024 * 1024;

#[cfg(unix)]
fn read_worker_codex_file(path: &std::path::Path, limit: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;

    let rejected =
        || std::io::Error::new(std::io::ErrorKind::InvalidData, "Invalid worker Codex file");
    let file = crate::attachments::open_bounded_regular_file(path, limit).ok_or_else(rejected)?;
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(rejected());
    }
    Ok(bytes)
}

fn codex_read(
    a: &crate::App,
    profile: &Profile,
    file: &str,
    limit: u64,
) -> std::io::Result<Vec<u8>> {
    let path = profile.codex.join(file);
    #[cfg(unix)]
    if a.in_team() {
        return read_worker_codex_file(&path, limit);
    }
    #[cfg(not(unix))]
    let _ = (a, limit);
    std::fs::read(path)
}

pub fn codex_config(a: &crate::App, profile: &Profile) -> std::io::Result<String> {
    String::from_utf8(codex_read(a, profile, "config.toml", CODEX_CONFIG_LIMIT)?)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

#[cfg(all(test, unix))]
#[test]
fn worker_codex_files_accept_regular_data_and_reject_links_and_special_files() {
    use std::os::unix::{ffi::OsStrExt, fs::symlink};

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let profile = root.join(".codex");
    std::fs::create_dir(&profile).unwrap();
    let models = profile.join("models_cache.json");
    let data = br#"{"models":[]}"#;
    std::fs::write(&models, data).unwrap();
    assert_eq!(read_worker_codex_file(&models, 32).unwrap(), data);
    assert!(read_worker_codex_file(&models, 1).is_err());
    let outside = root.join("outside");
    std::fs::write(&outside, "unshared fixture").unwrap();
    let config = profile.join("config.toml");
    symlink(&outside, &config).unwrap();
    assert!(read_worker_codex_file(&config, 32).is_err());
    let redirect = root.join("redirect");
    symlink(&profile, &redirect).unwrap();
    assert!(read_worker_codex_file(&redirect.join("models_cache.json"), 32).is_err());
    let auth = profile.join("auth.json");
    let fifo = std::ffi::CString::new(auth.as_os_str().as_bytes()).unwrap();
    // SAFETY: The named FIFO is inside this test's private temporary directory.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    assert!(read_worker_codex_file(&auth, 32).is_err());
    assert!(crate::attachments::open_bounded_regular_file(&auth, 32).is_none());
}

pub(super) fn codex_speed_tier(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if !bot_config::valid_choice(trimmed) {
        return None;
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "default" | "standard" => None,
        "fast" | "priority" => Some(json!({"id": "priority", "name": "Fast"})),
        "ultrafast" => Some(json!({"id": "ultrafast", "name": "Ultrafast"})),
        _ => Some(json!({"id": trimmed, "name": trimmed})),
    }
}

pub(super) fn parse_codex(cache: &Value, config: &str) -> Vec<Value> {
    let mut listed: Vec<&Value> = cache["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["visibility"] == "list")
        .collect();
    listed.sort_by_key(|m| m["priority"].as_i64().unwrap_or(i64::MAX));
    let efforts = |m: &Value| -> Value {
        m["supported_reasoning_levels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|level| {
                level["effort"]
                    .as_str()
                    .or_else(|| level.as_str())
                    .map(Value::from)
            })
            .collect()
    };
    let speeds = |m: &Value| -> Value {
        let mut out: Vec<Value> = Vec::new();
        for tier in m["service_tiers"].as_array().into_iter().flatten() {
            let Some(id) = tier["id"]
                .as_str()
                .filter(|id| bot_config::valid_choice(id))
            else {
                continue;
            };
            if matches!(id.to_ascii_lowercase().as_str(), "default" | "standard")
                || out.iter().any(|existing| existing["id"] == id)
            {
                continue;
            }
            let name = tier["name"].as_str().unwrap_or(id);
            out.push(json!({"id": id, "name": name}));
        }
        for raw in m["additional_speed_tiers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if let Some(tier) = codex_speed_tier(raw) {
                if !out.iter().any(|existing| existing["id"] == tier["id"]) {
                    out.push(tier);
                }
            }
        }
        Value::Array(out)
    };
    // Only the top level: `model` inside a [profiles.x] table is not the default.
    let configured = |name| {
        config
            .lines()
            .take_while(|line| !line.trim_start().starts_with('['))
            .find_map(|line| {
                let (key, value) = line.split_once('=')?;
                (key.trim() == name).then(|| value.trim().trim_matches('"'))
            })
    };
    let configured_effort = configured("model_reasoning_effort");
    let option = |m: &Value, id, name, description| {
        with_default_effort(
            model(id, name, description, efforts(m), speeds(m)),
            configured_effort.or_else(|| m["default_reasoning_level"].as_str()),
        )
    };
    let resolved = match configured("model") {
        Some(slug) => listed.iter().find(|m| m["slug"] == slug),
        None => listed.iter().find(|m| m["is_default"] == true),
    };
    // The first visible row is a display fallback, not proof of what the CLI will run.
    resolved
        .or(listed.first())
        .map(|m| {
            let mut row = option(m, Value::Null, "默认".into(), m["display_name"].clone());
            if resolved.is_some() {
                row["resolved_model"] = m["slug"].clone();
            }
            row
        })
        .into_iter()
        .chain(listed.iter().map(|m| {
            option(
                m,
                m["slug"].clone(),
                m["display_name"].clone(),
                m["description"].clone(),
            )
        }))
        .collect()
}
pub(super) fn codex_models(a: &crate::App, profile: &Profile) -> Vec<Value> {
    let cache = codex_read(a, profile, "models_cache.json", CODEX_MODELS_LIMIT).unwrap_or_default();
    let config = codex_config(a, profile).unwrap_or_default();
    parse_codex(&serde_json::from_slice(&cache).unwrap_or_default(), &config)
}
const CODEX_LIST: &[u8] = b"{\"id\":1,\"method\":\"initialize\",\"params\":{\"clientInfo\":{\"name\":\"genmubot\",\"version\":\"0\"}}}\n{\"method\":\"initialized\"}\n{\"id\":2,\"method\":\"model/list\",\"params\":{}}\n";
/// A Codex that has just been installed and signed in has no models_cache.json until it has
/// fetched one in its own time, so ask its app server and read the answer as that cache.
pub(super) async fn codex_models_now(a: &App) -> Vec<Value> {
    let (p, profile) = (&*a.probes, &*a.profile);
    let models = codex_models(a, profile);
    if !models.is_empty() {
        return models;
    }
    // Avoid waiting behind a quota probe. remembered checks again after taking the lock.
    if let Some(models) = fresh_models(&p.heard.lock().unwrap(), "codex") {
        return models;
    }
    // Known limit: a failed ask (offline) is not remembered, so each listing tries again, up to 15s.
    let _one = p.codex.lock().await;
    remembered(p, "codex", async {
        let config = codex_config(a, profile).unwrap_or_default();
        codex_control(a, CODEX_LIST)
            .await
            .map(|reply| parse_codex(&codex_listed(&reply), &config))
            .unwrap_or_default()
    })
    .await
}
/// One request to a fresh Codex app server, answered as id 2. Hold `Probes::codex` while asking.
pub async fn codex_control(a: &crate::App, request: &[u8]) -> Option<Value> {
    codex_control_command(cli(a, "codex"), request).await
}

async fn codex_control_command(mut command: Command, request: &[u8]) -> Option<Value> {
    let ask = async {
        let mut child = command
            .arg("app-server")
            .stdin(Stdio::piped())
            .spawn()
            .ok()?;
        // Kept open until the answer, like claude_control: closing it ends the server.
        let mut stdin = child.stdin.take()?;
        stdin.write_all(request).await.ok()?;
        let mut lines = BufReader::new(child.stdout.take()?).lines();
        while let Some(line) = lines.next_line().await.ok()? {
            let reply: Value = serde_json::from_str(&line).unwrap_or_default();
            if reply["id"] == 2 {
                return Some(reply);
            }
        }
        None
    };
    timeout(Duration::from_secs(15), ask).await.ok().flatten()
}
/// The app server's model/list answer, in the shape of models_cache.json.
pub(super) fn codex_listed(reply: &Value) -> Value {
    let models: Vec<Value> = reply["result"]["data"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(rank, m)| {
            json!({
                "slug": m["id"],
                "display_name": m["displayName"],
                "description": m["description"],
                "visibility": if m["hidden"] == true { "hide" } else { "list" },
                "priority": rank,
                "is_default":m["isDefault"],
                "default_reasoning_level":m["defaultReasoningEffort"],
                "supported_reasoning_levels": m["supportedReasoningEfforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|level| json!({"effort": level["reasoningEffort"].as_str().or_else(||level.as_str())}))
                    .collect::<Vec<_>>(),
                "service_tiers": m["serviceTiers"],
                "additional_speed_tiers": m["additionalSpeedTiers"],
            })
        })
        .collect();
    json!({ "models": models })
}
pub async fn signed_in(a: &App, provider: &str) -> Option<bool> {
    #[cfg(windows)]
    let p = &*a.probes;
    match provider {
        "claude" => claude_account(a).await.0,
        "cursor" => cursor_account(a).await.0,
        "codex" => {
            // A sandbox saves its own 0600 file. The shared entry can reject a missing
            // or unsafe path, but only a status check in that sandbox can confirm login.
            #[cfg(unix)]
            if a.in_team()
                && !crate::attachments::workspace_files::has_nonempty_bounded_regular_file(
                    &a.profile.codex.join("auth.json"),
                    CODEX_CONFIG_LIMIT,
                )
            {
                return Some(false);
            }
            // Desktop Codex can use an OS credential store without writing auth.json.
            #[cfg(windows)]
            let executable = readiness::windows_codex()?;
            #[cfg(not(windows))]
            let executable = "codex";
            let status = cli(a, executable)
                .args(["login", "status"])
                .stdout(Stdio::null())
                .status();
            timeout(Duration::from_secs(10), status)
                .await
                .ok()?
                .ok()
                .map(|status| status.success())
        }
        // A fresh model list is a readiness signal only; API-key or ADC profiles need no OAuth.
        "antigravity" => (!cached_antigravity_models(a).await.is_empty()).then_some(true),
        #[cfg(windows)]
        "opencode" => Some(
            !remembered(p, "opencode", opencode_models(a))
                .await
                .is_empty(),
        ),
        // Free models come with it, so it works before any sign-in; `opencode_account` says
        // whether an account is signed in as well.
        #[cfg(not(windows))]
        "opencode" => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod login_confirmation_tests {
    use super::*;

    #[test]
    fn claude_uses_the_documented_exit_code_and_json_together() {
        assert_eq!(
            claude_status(Some(0), br#"{"loggedIn":true}"#).0,
            Some(true)
        );
        assert_eq!(
            claude_status(Some(1), br#"{"loggedIn":false}"#).0,
            Some(false)
        );
        assert_eq!(claude_status(Some(2), br#"{"loggedIn":true}"#).0, None);
        assert_eq!(claude_status(Some(0), br#"{"loggedIn":false}"#).0, None);
        assert_eq!(claude_status(Some(0), b"not JSON").0, None);
    }

    #[test]
    fn cursor_requires_a_successful_probe_with_known_nonempty_account_fields() {
        for json in [
            br#"{"email":"member@example.test"}"#.as_slice(),
            br#"{"email":" ","userEmail":"member@example.test"}"#.as_slice(),
        ] {
            assert_eq!(cursor_status(true, json).0, Some(true));
            assert_eq!(cursor_status(false, json), (None, None));
        }
        for response in [br#"{"email":" "}"#.as_slice(), b"{}", b"not JSON"] {
            assert_eq!(cursor_status(true, response), (None, None));
        }
    }

    #[test]
    fn empty_antigravity_model_lists_are_not_login_evidence() {
        assert_eq!(
            parse_antigravity("test-model\tTest Model\n")[1]["id"],
            "test-model"
        );
        assert!(parse_antigravity("").is_empty());
        assert!(parse_antigravity("test-model\t \n").is_empty());
        assert!(antigravity_says_sign_in(
            b"",
            b"Error: Please sign in to view available models. Launch the CLI without arguments to sign in.\n"
        ));
        assert!(!antigravity_says_sign_in(
            b"",
            b"Error: timed out waiting for available models\n"
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn antigravity_turn_preflight_blocks_only_explicit_sign_in_refusal_and_reuses_fresh_cache(
    ) {
        let mut a = crate::solo_app();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let cli_dir = home.join(".gemini/antigravity-cli");
        std::fs::create_dir_all(&cli_dir).unwrap();
        a.profile = std::sync::Arc::new(crate::service::Profile {
            home: home.clone(),
            codex: home.join(".codex"),
            claude: home.join(".claude"),
            history: None,
        });

        let calls = root.path().join("calls");
        let script = |body: &'static str| {
            let calls = calls.clone();
            move || {
                let mut cmd = Command::new("/bin/sh");
                cmd.args(["-c", body, "fixture"]).env("CALLS", &calls);
                cmd
            }
        };

        // Explicit sign-out error fails closed before `agy --prompt=...` can launch a browser.
        assert!(
            antigravity_turn_signed_out_with(
                &a,
                script("echo x >> \"$CALLS\"; echo 'Error: Please sign in to view available models.' >&2; exit 1")
            )
            .await
        );

        // Transient timeout/network failure does not report signed-out.
        assert!(
            !antigravity_turn_signed_out_with(
                &a,
                script("echo x >> \"$CALLS\"; echo 'Error: timed out waiting for available models' >&2; exit 1")
            )
            .await
        );

        // Successful models check warms the cache so back-to-back turns spawn zero extra probes.
        let unified = cli_dir.join("antigravity-oauth-token-unified");
        std::fs::write(&unified, "signed-in").unwrap();
        // A leftover legacy file with the same timestamp must not hide a later sign-out.
        let legacy = cli_dir.join("antigravity-oauth-token");
        std::fs::File::create(legacy)
            .unwrap()
            .set_modified(unified.metadata().unwrap().modified().unwrap())
            .unwrap();
        std::fs::write(&calls, "").unwrap();
        assert!(
            !antigravity_turn_signed_out_with(
                &a,
                script("echo x >> \"$CALLS\"; printf 'gemini-4-neon-high\\tGemini 4 Neon (High)\\n'; exit 0")
            )
            .await
        );
        assert_eq!(std::fs::read_to_string(&calls).unwrap().lines().count(), 1);
        assert!(
            !antigravity_turn_signed_out_with(&a, || panic!("fresh cache must skip subprocess"))
                .await
        );

        // Removing the unified token invalidates the cached readiness immediately.
        std::fs::remove_file(&unified).unwrap();
        assert!(
            antigravity_turn_signed_out_with(
                &a,
                script("echo 'Error: Please sign in to view available models.' >&2; exit 1")
            )
            .await
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cli_model_lists_require_a_successful_exit_even_with_valid_output() {
        for (parse, line) in [
            (parse_cursor as fn(&str) -> Vec<Value>, "sample - Sample"),
            (parse_opencode, "opencode/sample"),
            (parse_antigravity, "sample\tSample"),
        ] {
            for status in ["0", "1"] {
                let mut command = Command::new("/bin/sh");
                command.args(["-c", r#"echo "$1"; exit "$2""#, "fixture", line, status]);
                let models = list_cli_models(command, 5, parse).await;
                assert_eq!(models.is_empty(), status != "0", "{line}");
            }
        }
    }
}
