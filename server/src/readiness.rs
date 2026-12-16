//! Executable presence and read-only development checks.
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};
fn executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}
pub fn present(binary: &str, path: Option<&OsStr>) -> bool {
    executable_on_path(binary, path).is_some()
}
pub fn executable_on_path(binary: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    // Do not treat .cmd or .bat as native executables.
    let binary = if cfg!(windows) {
        format!("{binary}.exe")
    } else {
        binary.to_owned()
    };
    std::env::split_paths(path?)
        .filter(|dir| !dir.as_os_str().is_empty() && (!cfg!(windows) || dir.is_absolute()))
        .map(|dir| dir.join(&binary))
        .find(|file| executable(file))
}

/// A check for the next direct chat from the signed-in team member.
pub async fn development(
    axum::extract::State(a): axum::extract::State<crate::App>,
    axum::extract::Path(bot): axum::extract::Path<String>,
    headers: axum::http::HeaderMap,
) -> crate::ApiResult {
    use crate::{bot_config, bot_workbench};
    use axum::http::StatusCode;

    let not_found = || crate::ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into());
    let (author, _) = a
        .hooks
        .policy()
        .author(&a, &headers)
        .ok_or_else(not_found)?;
    a.hooks.policy().admit_unqueued(&a)?;
    let actor_access = || -> Result<_, crate::ApiError> {
        #[cfg(unix)]
        return a
            .hooks
            .execution()
            .author_access(&a, &bot, &author)
            .ok_or_else(not_found)?;
        #[cfg(not(unix))]
        Ok((crate::runner::Access::ReadOnly, false))
    };
    let (_, admin) = actor_access()?;
    let placement =
        |selected: &Option<String>, admin: bool| -> Result<Option<String>, crate::ApiError> {
            let Some(node) = selected else {
                return Ok(None);
            };
            let team_node = a
                .hooks
                .execution()
                .team_node(&a, node, &bot, Some(&author))
                .map_err(|reason| crate::ApiError(StatusCode::CONFLICT, reason))?;
            let desktop = team_node.is_some()
                || a.hooks
                    .execution()
                    .desktop_owner_if(&a, node, |owner, _| admin && owner == author)
                    .is_some();
            Ok(desktop.then(|| node.clone()))
        };
    let selected = {
        let c = a.db();
        bot_workbench::bot(&a, &c, &bot)?;
        if a.hooks.execution().move_status(&a, &c, &bot)?.is_some() {
            return Ok(axum::Json(json!({"status":"moving"})));
        }
        a.hooks.execution().chosen(&a, &c, &bot)
    };
    let desktop = placement(&selected, admin)?;
    let (status, tools) = if desktop.is_some() {
        ("desktop_not_checked", Value::Null)
    } else {
        server_toolchain(&a, &author).await
    };
    let settings = || -> Result<_, crate::ApiError> {
        let (actor_access, admin) = actor_access()?;
        let current = {
            let c = a.db();
            if a.hooks.execution().move_status(&a, &c, &bot)?.is_some() {
                return Err(crate::ApiError(
                    StatusCode::CONFLICT,
                    "正在复制工作区。完成后再检查。".into(),
                ));
            }
            a.hooks.execution().chosen(&a, &c, &bot)
        };
        if current != selected || placement(&current, admin)? != desktop {
            return Err(crate::ApiError(
                StatusCode::CONFLICT,
                "执行节点发生变化，请重新检查。".into(),
            ));
        }
        let c = a.db();
        let (access, allowed) = bot_config::run_settings(&c, &bot)?;
        let repos = bot_config::github_repos(&c, &bot);
        let github = if crate::bot_tools::permitted(&a, allowed.as_deref(), "github").is_err()
            || repos.as_ref().is_some_and(Vec::is_empty)
        {
            "disabled"
        } else {
            match a
                .connectors
                .status(&a, "github")
                .ok()
                .as_ref()
                .and_then(|v| v["status"].as_str())
            {
                Some("connected") => "connected",
                Some("configured_unverified") => "unverified",
                _ => "disconnected",
            }
        };
        Ok((
            github,
            repos,
            a.hooks.policy().capped(&a, access).min(actor_access),
        ))
    };
    let (github, _, _) = settings()?;
    let catalog = if github == "connected" {
        tokio::time::timeout(
            std::time::Duration::from_secs(6),
            a.connectors.github_project_repositories(&a),
        )
        .await
        .ok()
        .and_then(Result::ok)
    } else {
        None
    };
    let (github, repos, access) = settings()?;
    let repositories = match (github, catalog) {
        ("disabled", _) => "disabled",
        ("connected", Some((names, incomplete))) => {
            repo_access(repos.as_deref(), &names, incomplete)
        }
        _ => "unverified",
    };
    let mut report = json!({
        "assigned_computer":selected,
        "status":status,
        "access":access,
        "github":github,
        "repositories":repositories,
    });
    if let Some(computer) = desktop {
        let desktop = a.computers.desktop(&computer);
        report["node"] = json!({
            "kind":"desktop",
            "name":desktop.as_ref().map(|(name, _)| name),
            "online":desktop.as_ref().is_some_and(|(_, online)| *online),
        });
    } else {
        report["node"] = json!({"kind":"server"});
        report["tools"] = tools;
    }
    Ok(axum::Json(report))
}

fn repo_access(selected: Option<&[String]>, names: &[String], incomplete: bool) -> &'static str {
    let matched = selected.map_or(names.len(), |selected| {
        selected
            .iter()
            .filter(|repo| names.iter().any(|name| name.eq_ignore_ascii_case(repo)))
            .count()
    });
    match matched {
        0 if incomplete => "unverified",
        0 => "none",
        _ if selected.map_or(!incomplete, |selected| selected.len() == matched) => "verified",
        _ => "partial",
    }
}

#[cfg(all(target_os = "linux", not(test)))]
const DEVELOPMENT_TOOLS: [&str; 9] = [
    "git", "node", "npm", "python3", "go", "cargo", "cc", "docker", "chromium",
];

#[cfg(all(target_os = "linux", not(test)))]
async fn server_toolchain(a: &crate::App, author: &str) -> (&'static str, Value) {
    if !a.hooks.policy().in_team(a) {
        return ("unavailable", Value::Null);
    }
    let Some(_slot) = a.hooks.execution().try_take_server_slot(a, author) else {
        return ("busy", Value::Null);
    };
    let Ok(command) = a
        .hooks
        .execution()
        .home_job(a, &a.profile.home, "/usr/bin/timeout")
    else {
        return ("unavailable", Value::Null);
    };
    // Only inspect immutable image directories. No project, login scripts or user binaries run.
    let mut command = tokio::process::Command::from(command);
    command
        .args(["--signal=KILL", "3s", "/bin/sh", "-c"])
        .arg(
            r#"PATH=/usr/local/bin:/usr/bin:/bin
cd /
for tool in "$@"; do
    if command -v "$tool" >/dev/null; then
        printf '%s\n' "$tool"
    fi
done"#,
        )
        .arg("development-readiness")
        .args(DEVELOPMENT_TOOLS)
        .kill_on_drop(true);
    let Ok(Ok(output)) =
        tokio::time::timeout(std::time::Duration::from_secs(8), command.output()).await
    else {
        return ("unavailable", Value::Null);
    };
    if !output.status.success() {
        return ("unavailable", Value::Null);
    }
    let installed = String::from_utf8_lossy(&output.stdout);
    let tools = DEVELOPMENT_TOOLS
        .iter()
        .map(|tool| json!({"name":tool,"installed":installed.lines().any(|name| name == *tool)}))
        .collect();
    ("checked", Value::Array(tools))
}

// The sandbox launcher invokes the current executable, which is the test harness in unit tests.
#[cfg(any(not(target_os = "linux"), test))]
async fn server_toolchain(_a: &crate::App, _author: &str) -> (&'static str, Value) {
    ("unavailable", Value::Null)
}

const INSTALLED_CACHE_TTL: Duration = Duration::from_secs(5);

#[derive(Hash, PartialEq, Eq)]
struct InstalledCacheKey {
    binary: String,
    path: Option<OsString>,
    #[cfg(windows)]
    local_app_data: Option<OsString>,
    #[cfg(windows)]
    user_profile: Option<OsString>,
}

fn installed_cache() -> &'static Mutex<HashMap<InstalledCacheKey, (Instant, bool)>> {
    static CACHE: OnceLock<Mutex<HashMap<InstalledCacheKey, (Instant, bool)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[allow(dead_code)]
pub fn clear_installed_cache() {
    installed_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

pub fn installed(a: &crate::App, binary: &str) -> bool {
    let cli_path = a.hooks.execution().cli_path(a);
    let key = InstalledCacheKey {
        binary: binary.to_owned(),
        path: cli_path.clone(),
        #[cfg(windows)]
        local_app_data: std::env::var_os("LOCALAPPDATA"),
        #[cfg(windows)]
        user_profile: std::env::var_os("USERPROFILE"),
    };
    let now = Instant::now();
    {
        let cache = installed_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, value)) = cache.get(&key) {
            if now.saturating_duration_since(*at) < INSTALLED_CACHE_TTL {
                return *value;
            }
        }
    }
    let found = installed_uncached(binary, cli_path.as_deref());
    let mut cache = installed_cache().lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 64 {
        cache.retain(|_, (at, _)| now.saturating_duration_since(*at) < INSTALLED_CACHE_TTL);
        if cache.len() >= 64 {
            cache.clear();
        }
    }
    cache.insert(key, (now, found));
    found
}

fn installed_uncached(binary: &str, cli_path: Option<&OsStr>) -> bool {
    #[cfg(windows)]
    if binary == "codex" {
        return windows_codex().is_some();
    }
    #[cfg(windows)]
    if binary == "opencode" {
        return windows_opencode().is_some();
    }
    #[cfg(windows)]
    if binary == "claude" {
        return windows_claude().is_some();
    }
    #[cfg(windows)]
    if binary == "agent" {
        return windows_cursor().is_some();
    }
    #[cfg(windows)]
    if binary == "agy" {
        return windows_antigravity().is_some();
    }
    present(binary, cli_path)
}

/// Use native programs from the account's PATH, including the account install
/// locations added by service::add_cli_path. Never execute a shell shim.
#[cfg(any(windows, test))]
fn native_windows_cli(binary: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    let exe = format!("{binary}.exe");
    let shim = format!("{binary}.cmd");
    for dir in std::env::split_paths(path?).filter(|dir| dir.is_absolute()) {
        let file = dir.join(&exe);
        if executable(&file) {
            return Some(file);
        }
        // An npm shim can point at a native package. Resolve the fixed package layout,
        // without running cmd.exe or parsing an arbitrary script.
        if !matches!(binary, "claude" | "codex") || !dir.join(&shim).is_file() {
            continue;
        }
        let modules = dir.join("node_modules");
        let candidates = match binary {
            "claude" => [
                modules.join("@anthropic-ai/claude-code/bin/claude.exe"),
                modules.join("@anthropic-ai/claude-code/node_modules/@anthropic-ai/claude-code-win32-x64/claude.exe"),
            ],
            _ => {
                let relative = "@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/bin/codex.exe";
                [modules.join("@openai/codex/node_modules").join(relative), modules.join(relative)]
            }
        };
        if let Some(file) = candidates.into_iter().find(|path| executable(path)) {
            return Some(file);
        }
    }
    None
}

#[cfg(windows)]
pub fn windows_external(binary: &str) -> Option<PathBuf> {
    native_windows_cli(binary, crate::service::resolved_path().as_deref())
}

#[cfg(windows)]
pub fn windows_program(provider: &str) -> Option<PathBuf> {
    match provider {
        "claude" => windows_claude(),
        "codex" => windows_codex(),
        "opencode" => windows_opencode(),
        "cursor" => windows_cursor(),
        "antigravity" => windows_antigravity(),
        _ => None,
    }
}

/// Managed binaries may themselves have been added to PATH. Their location,
/// not just membership in PATH, selects the installer.
#[cfg(windows)]
pub fn windows_managed_target(provider: &str, selected: &Path) -> Option<PathBuf> {
    let target = match provider {
        "claude" => windows_claude_path(),
        "codex" => windows_managed_codex_root(),
        "opencode" => windows_opencode_path(),
        "cursor" => windows_managed_cursor_root(),
        "antigravity" => windows_antigravity_path(),
        _ => None,
    }?;
    let expected = target.canonicalize().ok()?;
    let active = selected.canonicalize().ok()?;
    let matches = if matches!(provider, "codex" | "cursor") {
        active.starts_with(expected.join("versions"))
    } else {
        active == expected
    };
    matches.then_some(target)
}

#[cfg(windows)]
pub fn external_provider(provider: &str) -> bool {
    windows_program(provider)
        .is_some_and(|selected| windows_managed_target(provider, &selected).is_none())
}

#[cfg(windows)]
pub fn windows_claude_path() -> Option<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    local
        .is_absolute()
        .then(|| local.join(r"Programs\Genmubot\Claude\claude.exe"))
}

#[cfg(windows)]
pub fn windows_claude() -> Option<PathBuf> {
    windows_external("claude").or_else(|| windows_claude_path().filter(|path| executable(path)))
}

#[cfg(windows)]
pub fn configure_windows_claude(
    command: &mut tokio::process::Command,
    app_profile: &crate::service::Profile,
) {
    let executable = windows_claude_path();
    windows_claude_environment(command, app_profile, executable.as_deref());
}

#[cfg(any(windows, test))]
fn windows_claude_environment(
    command: &mut tokio::process::Command,
    profile: &crate::service::Profile,
    managed: Option<&Path>,
) {
    let home = profile.cli_home();
    let legacy = windows_cli_profile(
        &profile.home,
        profile.history.as_deref(),
        managed,
        ".claude",
    );
    let standard = home.join(".claude");
    if profile.claude != standard {
        configure_windows_claude_profile(command, &profile.claude);
    } else if legacy != standard && legacy.is_dir() && !standard.is_dir() {
        // Keep a working app-only setup on computers predating native discovery.
        configure_windows_claude_profile(command, &legacy);
    } else {
        configure_windows_claude_profile(command, &standard);
        command
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("ANTHROPIC_CONFIG_DIR")
            .env("HOME", home)
            .env("USERPROFILE", home);
    }
}

#[cfg(any(windows, test))]
fn windows_cli_profile(
    home: &Path,
    account_home: Option<&Path>,
    executable: Option<&Path>,
    directory: &str,
) -> PathBuf {
    // Only the original desktop account keeps the sign-in from before multi-open.
    match (account_home, executable) {
        (Some(account), Some(executable)) if home == account.join(".genmubot-rune") => {
            executable.with_file_name("profile")
        }
        _ => home.join(directory),
    }
}

#[cfg(any(windows, test))]
fn configure_windows_claude_profile(command: &mut tokio::process::Command, profile: &Path) {
    // Login, discovery and runs share a profile without inheriting API keys
    // or alternate cloud-provider settings from the desktop backend.
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        if name.starts_with("ANTHROPIC_")
            || (name.starts_with("CLAUDE_") && name != "CLAUDE_CODE_GIT_BASH_PATH")
            || name.starts_with("AWS_")
            || name.starts_with("GOOGLE_")
            || name.starts_with("AZURE_")
        {
            command.env_remove(key);
        }
    }
    command
        .env("CLAUDE_CONFIG_DIR", profile)
        .env("ANTHROPIC_CONFIG_DIR", profile.join("anthropic"));
    // Upgrades run explicitly through Genmubot's setup jobs while no turn is active.
    command
        .env("DISABLE_AUTOUPDATER", "1")
        // Return authentication/network failures to the chat instead of the CLI's
        // default unattended retry wait. The owner can explicitly retry the turn.
        .env("CLAUDE_CODE_MAX_RETRIES", "0");
}

#[cfg(windows)]
pub fn windows_opencode() -> Option<PathBuf> {
    windows_external("opencode").or_else(|| windows_opencode_path().filter(|path| executable(path)))
}

#[cfg(windows)]
pub fn windows_opencode_path() -> Option<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    local
        .is_absolute()
        .then(|| local.join(r"Programs\Genmubot\OpenCode\opencode.exe"))
}

#[cfg(windows)]
pub fn windows_opencode_profile(
    home: &Path,
    account_home: Option<&Path>,
    executable: &Path,
) -> PathBuf {
    windows_cli_profile(home, account_home, Some(executable), ".opencode")
}

#[cfg(windows)]
pub fn configure_windows_opencode(
    command: &mut tokio::process::Command,
    app_profile: &crate::service::Profile,
    executable: &Path,
) {
    let profile = windows_opencode_profile(
        &app_profile.home,
        app_profile.history.as_deref(),
        executable,
    );
    let home = app_profile.cli_home();
    if windows_opencode_path().as_deref() == Some(executable)
        && profile.is_dir()
        && !home.join(".local/share/opencode").is_dir()
        && !home.join(".config/opencode").is_dir()
        && !home.join(".opencode").is_dir()
    {
        // Keep only an existing legacy profile. Never create another per-app login.
        configure_windows_opencode_profile(command, &profile);
    } else {
        command
            .env("HOME", app_profile.cli_home())
            .env("USERPROFILE", app_profile.cli_home())
            .env("OPENCODE_DISABLE_PROJECT_CONFIG", "1")
            .env("OPENCODE_DISABLE_AUTOUPDATE", "1");
    }
}

#[cfg(any(windows, test))]
fn configure_windows_opencode_profile(command: &mut tokio::process::Command, profile: &Path) {
    // OpenCode accepts provider and model overrides from the environment and config.
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if name
            .get(..9)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("OPENCODE_"))
            && !name.eq_ignore_ascii_case("OPENCODE_CONFIG_CONTENT")
        {
            command.env_remove(key);
        }
    }
    command
        .env("XDG_CONFIG_HOME", profile.join("config"))
        .env("XDG_DATA_HOME", profile.join("data"))
        .env("XDG_CACHE_HOME", profile.join("cache"))
        .env("XDG_STATE_HOME", profile.join("state"))
        // V1 also loads ~/.opencode and ProgramData/opencode independently of XDG.
        .env("OPENCODE_TEST_HOME", profile)
        .env("OPENCODE_TEST_MANAGED_CONFIG_DIR", profile.join("managed"))
        .env("OPENCODE_DISABLE_PROJECT_CONFIG", "1")
        .env("OPENCODE_DISABLE_AUTOUPDATE", "1");
}

#[cfg(windows)]
pub fn windows_codex() -> Option<PathBuf> {
    resolve_windows_codex(
        crate::service::resolved_path().as_deref(),
        std::env::var_os("LOCALAPPDATA").as_deref(),
        std::env::var_os("USERPROFILE").as_deref(),
    )
}

#[cfg(windows)]
pub fn windows_antigravity_path() -> Option<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    local
        .is_absolute()
        .then(|| local.join(r"Programs\Genmubot\Antigravity\agy.exe"))
}

#[cfg(windows)]
pub fn windows_antigravity() -> Option<PathBuf> {
    windows_external("agy").or_else(|| windows_antigravity_path().filter(|path| executable(path)))
}

/// Cursor's Windows package is a Node runtime with its script, not one executable. Like Codex it
/// lives in `versions\<version>` under a root whose `active-version` names the one in use.
#[cfg(windows)]
pub fn windows_managed_cursor_root() -> Option<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    local
        .is_absolute()
        .then(|| local.join(r"Programs\Genmubot\Cursor"))
}

/// The active package's `node.exe`; `index.js` beside it is the CLI.
#[cfg(windows)]
pub fn windows_cursor() -> Option<PathBuf> {
    if let Some(exe) = windows_external("agent") {
        return Some(exe);
    }
    let root = windows_managed_cursor_root()?;
    let version = std::fs::read_to_string(root.join("active-version")).ok()?;
    let version = version.trim();
    if !cursor_bundle_version(version) {
        return None;
    }
    let node = root.join("versions").join(version).join("node.exe");
    (executable(&node) && node.with_file_name("index.js").is_file()).then_some(node)
}

/// Cursor's release names, `2026.12.10-bbb5732` or `2026.12.10-20-15-03-bbb5732`: a date, then
/// dash-separated alphanumeric parts. Never a path, a drive or a dot segment.
#[cfg(any(windows, test))]
pub fn cursor_bundle_version(value: &str) -> bool {
    let Some((date, rest)) = value.split_once('-') else {
        return false;
    };
    let date: Vec<_> = date.split('.').collect();
    value.len() <= 64
        && date.len() == 3
        && date
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        && rest
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric()))
}

#[cfg(windows)]
pub fn windows_managed_codex_root() -> Option<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    local
        .is_absolute()
        .then(|| local.join(r"Programs\Genmubot\Codex"))
}

#[cfg(windows)]
pub fn codex_bundle_version(value: &str) -> bool {
    let parts: Vec<_> = value.split('.').collect();
    value.len() <= 64
        && parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(windows)]
fn managed_codex(root: &Path) -> Option<PathBuf> {
    let version = std::fs::read_to_string(root.join("active-version")).ok()?;
    let version = version.trim();
    if !codex_bundle_version(version) {
        return None;
    }
    let file = root.join("versions").join(version).join(r"bin\codex.exe");
    executable(&file).then_some(file)
}

#[cfg(windows)]
fn resolve_windows_codex(
    path: Option<&OsStr>,
    local: Option<&OsStr>,
    profile: Option<&OsStr>,
) -> Option<PathBuf> {
    native_windows_cli("codex", path)
        .or_else(|| {
            let home = Path::new(profile?);
            let file = home.join(r".local\bin\codex.exe");
            (home.is_absolute() && executable(&file)).then_some(file)
        })
        .or_else(|| {
            // The standalone installer updates the user's PATH after this server may have started.
            let local = Path::new(local?);
            let file = local.join(r"Programs\OpenAI\Codex\bin\codex.exe");
            (local.is_absolute() && executable(&file)).then_some(file)
        })
        .or_else(|| {
            local
                .map(Path::new)
                .filter(|root| root.is_absolute())
                .and_then(|root| managed_codex(&root.join(r"Programs\Genmubot\Codex")))
        })
}

pub fn inspect(a: &crate::App) -> Value {
    use crate::runner::{enabled, ENGINES, UNAVAILABLE};
    let providers = ENGINES.map(|(id, _, binary)| {
        let installed = installed(a, binary);
        let mut blockers = Vec::new();
        if !enabled(id) {
            blockers.push(UNAVAILABLE);
        } else if !installed {
            blockers.push(if cfg!(windows) && id == "opencode" {
                "The managed OpenCode CLI is missing. Install it from Genmubot."
            } else {
                "Official CLI executable not found on server PATH; install it separately"
            });
        }
        json!({"id":id,"binary":binary,"installed":installed,"enabled":enabled(id),"blockers":blockers})
    });
    json!({"os":std::env::consts::OS,"runners_enabled":providers.iter().any(|provider| provider["enabled"] == true),"providers":providers})
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_distinguishes_missing_repositories_from_incomplete_listings() {
        let available = ["org/repo".into()];
        let allowed = ["ORG/REPO".into()];
        let blocked = ["org/missing".into()];
        assert_eq!(repo_access(None, &available, false), "verified");
        assert_eq!(repo_access(None, &available, true), "partial");
        assert_eq!(repo_access(Some(&allowed), &available, true), "verified");
        assert_eq!(repo_access(Some(&blocked), &available, false), "none");
        assert_eq!(repo_access(Some(&blocked), &available, true), "unverified");
        assert_eq!(repo_access(None, &[], false), "none");
    }

    #[test]
    fn missing_paths_are_not_installed() {
        assert!(!present("codex", None));
        assert!(!present("codex", Some(OsStr::new(""))));
    }
    #[cfg(windows)]
    #[test]
    fn batch_wrappers_are_not_native_executables() {
        let dir = tempfile::tempdir().unwrap();
        for wrapper in ["codex.cmd", "codex.bat"] {
            std::fs::write(dir.path().join(wrapper), "echo %*").unwrap();
        }
        assert!(!present("codex", Some(dir.path().as_os_str())));
    }

    #[test]
    fn windows_native_programs_take_priority_without_executing_shell_shims() {
        let root = tempfile::tempdir().unwrap();
        let make_exe = |exe: &Path| {
            std::fs::write(exe, b"fixture").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(exe, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
        };
        let first = root.path().join("first bin");
        let second = root.path().join("second bin");
        let path = std::env::join_paths([Path::new("."), &first, &second]).unwrap();
        for dir in [&first, &second] {
            std::fs::create_dir_all(dir).unwrap();
        }
        for (_, _, binary) in crate::runner::ENGINES {
            std::fs::write(first.join(format!("{binary}.cmd")), b"not a program").unwrap();
            assert_eq!(native_windows_cli(binary, Some(&path)), None);
            let exe = second.join(format!("{binary}.exe"));
            make_exe(&exe);
            assert_eq!(native_windows_cli(binary, Some(&path)), Some(exe));
        }
        for (binary, relative) in [
            ("claude","node_modules/@anthropic-ai/claude-code/bin/claude.exe"),
            ("codex","node_modules/@openai/codex/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/bin/codex.exe"),
        ] {
            let exe = first.join(relative);
            std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
            make_exe(&exe);
            assert_eq!(native_windows_cli(binary, Some(&path)), Some(exe));
        }
    }

    #[test]
    fn windows_first_launch_uses_the_computer_user_and_preserves_legacy_app_logins() {
        let root = tempfile::tempdir().unwrap();
        let account = root.path().join("user");
        let managed = root.path().join("managed/claude.exe");
        let old = managed.with_file_name("profile");
        let mut profile = crate::service::Profile {
            home: account.join(".genmubot-rune"),
            claude: account.join(".claude"),
            codex: account.join(".codex"),
            history: Some(account.clone()),
        };
        let environment = |profile: &crate::service::Profile| {
            let mut cmd = tokio::process::Command::new("fixture");
            windows_claude_environment(&mut cmd, profile, Some(&managed));
            cmd.as_std()
                .get_envs()
                .map(|(k, v)| (k.to_os_string(), v.map(PathBuf::from)))
                .collect::<HashMap<_, _>>()
        };
        let key = OsStr::new("CLAUDE_CONFIG_DIR");
        assert_eq!(environment(&profile)[key], None);
        std::fs::create_dir_all(&old).unwrap();
        assert_eq!(environment(&profile)[key], Some(old));
        std::fs::create_dir_all(&profile.claude).unwrap();
        for home in [".genmubot-rune", ".genmubot-rune-2"] {
            profile.home = account.join(home);
            let env = environment(&profile);
            assert_eq!(env[key], None);
            assert_eq!(env[OsStr::new("USERPROFILE")], Some(account.clone()));
            assert_eq!(env[OsStr::new("HOME")], Some(account.clone()));
        }
    }

    #[cfg(windows)]
    #[test]
    fn codex_lookup_sees_the_standalone_install_before_path_is_refreshed() {
        let local = tempfile::tempdir().unwrap();
        let file = local.path().join(r"Programs\OpenAI\Codex\bin\codex.exe");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "").unwrap();
        assert_eq!(
            resolve_windows_codex(None, Some(local.path().as_os_str()), None),
            Some(file),
        );
    }

    #[cfg(windows)]
    #[test]
    fn managed_codex_marker_prefers_complete_version_path_and_rejects_traversal() {
        let local = tempfile::tempdir().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let root = local.path().join(r"Programs\Genmubot\Codex");
        let native = root.join(r"versions\0.167.0\bin\codex.exe");
        std::fs::create_dir_all(native.parent().unwrap()).unwrap();
        std::fs::write(&native, b"fixture").unwrap();
        let global = profile.path().join(r".local\bin\codex.exe");
        std::fs::create_dir_all(global.parent().unwrap()).unwrap();
        std::fs::write(root.join("active-version"), "0.167.0\n").unwrap();
        assert_eq!(
            resolve_windows_codex(
                None,
                Some(local.path().as_os_str()),
                Some(profile.path().as_os_str())
            ),
            Some(native)
        );
        std::fs::write(&global, b"global fixture").unwrap();
        assert_eq!(
            resolve_windows_codex(
                None,
                Some(local.path().as_os_str()),
                Some(profile.path().as_os_str())
            ),
            Some(global.clone())
        );
        std::fs::remove_file(&global).unwrap();
        for marker in [
            "../owner",
            "1.2",
            "1..3",
            "1.2.3/evil",
            "C:\\personal",
            "1.2.3.4",
        ] {
            std::fs::write(root.join("active-version"), marker).unwrap();
            assert_eq!(
                resolve_windows_codex(
                    None,
                    Some(local.path().as_os_str()),
                    Some(profile.path().as_os_str())
                ),
                None
            );
        }
    }

    #[test]
    fn managed_claude_scopes_both_credential_directories_and_disables_unattended_retries() {
        let mut command = tokio::process::Command::new("unused-fixture-command");
        let directory = tempfile::tempdir().unwrap();
        let profile = directory.path().join("account/.claude");
        configure_windows_claude_profile(&mut command, &profile);
        let anthropic = profile.join("anthropic");
        let env: std::collections::HashMap<_, _> = command.as_std().get_envs().collect();
        assert_eq!(
            env[OsStr::new("CLAUDE_CONFIG_DIR")],
            Some(profile.as_os_str())
        );
        assert_eq!(
            env[OsStr::new("ANTHROPIC_CONFIG_DIR")],
            Some(anthropic.as_os_str())
        );
        assert_eq!(
            env[OsStr::new("CLAUDE_CODE_MAX_RETRIES")],
            Some(OsStr::new("0"))
        );
    }

    #[test]
    fn windows_claude_accounts_share_the_program_without_sharing_sign_ins() {
        let directory = tempfile::tempdir().unwrap();
        let account = directory.path().join("user");
        let executable = directory.path().join("programs/Claude/claude.exe");
        let legacy = executable.with_file_name("profile");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("synthetic-login"), b"default account").unwrap();

        let default = windows_cli_profile(
            &account.join(".genmubot-rune"),
            Some(&account),
            Some(&executable),
            ".claude",
        );
        assert_eq!(default, legacy);
        assert_eq!(
            std::fs::read(default.join("synthetic-login")).unwrap(),
            b"default account"
        );

        for home in [
            account.join(".genmubot-rune-2"),
            account.join(".genmubot-rune-4"),
            directory.path().join("custom-profile"),
            directory.path().join("custom/.genmubot-rune"),
        ] {
            let profile = windows_cli_profile(&home, Some(&account), Some(&executable), ".claude");
            assert_eq!(profile, home.join(".claude"));
            assert_ne!(profile, legacy);
            assert_eq!(
                windows_cli_profile(&home, None, Some(&executable), ".claude"),
                profile
            );
            let mut command = tokio::process::Command::new(&executable);
            configure_windows_claude_profile(&mut command, &profile);
            assert_eq!(command.as_std().get_program(), executable.as_os_str());
            assert!(command.as_std().get_envs().any(|(key, value)| {
                key == "CLAUDE_CONFIG_DIR" && value == Some(profile.as_os_str())
            }));
        }
        assert_eq!(
            windows_cli_profile(&account, None, Some(&executable), ".claude"),
            account.join(".claude")
        );
    }

    #[test]
    fn windows_opencode_accounts_keep_their_own_settings_sessions_and_usage() {
        let directory = tempfile::tempdir().unwrap();
        let account = directory.path().join("user");
        let executable = directory.path().join("programs/OpenCode/opencode.exe");
        let legacy = executable.with_file_name("profile");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("synthetic-session"), b"default account").unwrap();

        let default = windows_cli_profile(
            &account.join(".genmubot-rune"),
            Some(&account),
            Some(&executable),
            ".opencode",
        );
        assert_eq!(default, legacy);
        let homes = [
            account.join(".genmubot-rune-2"),
            account.join(".genmubot-rune-4"),
            directory.path().join("custom-profile"),
            directory.path().join("custom/.genmubot-rune"),
        ];
        let mut profiles = vec![default];
        for home in homes {
            let profile =
                windows_cli_profile(&home, Some(&account), Some(&executable), ".opencode");
            assert_eq!(profile, home.join(".opencode"));
            assert!(!profiles.contains(&profile));
            assert_eq!(
                windows_cli_profile(&home, None, Some(&executable), ".opencode"),
                profile
            );
            profiles.push(profile);
        }
        for profile in profiles {
            let mut command = tokio::process::Command::new(&executable);
            configure_windows_opencode_profile(&mut command, &profile);
            assert_eq!(command.as_std().get_program(), executable.as_os_str());
            let env: std::collections::HashMap<_, _> = command.as_std().get_envs().collect();
            for (key, suffix) in [
                ("XDG_CONFIG_HOME", "config"),
                ("XDG_DATA_HOME", "data"),
                ("XDG_CACHE_HOME", "cache"),
                ("XDG_STATE_HOME", "state"),
                ("OPENCODE_TEST_MANAGED_CONFIG_DIR", "managed"),
            ] {
                assert_eq!(env[OsStr::new(key)], Some(profile.join(suffix).as_os_str()));
            }
            assert_eq!(
                env[OsStr::new("OPENCODE_TEST_HOME")],
                Some(profile.as_os_str())
            );
            for key in [
                "OPENCODE_DISABLE_PROJECT_CONFIG",
                "OPENCODE_DISABLE_AUTOUPDATE",
            ] {
                assert_eq!(env[OsStr::new(key)], Some(OsStr::new("1")));
            }
            let data = profile.join("data/opencode");
            std::fs::create_dir_all(&data).unwrap();
            std::fs::write(
                data.join("synthetic-usage"),
                profile.as_os_str().to_string_lossy().as_bytes(),
            )
            .unwrap();
        }
        assert_eq!(
            std::fs::read(legacy.join("synthetic-session")).unwrap(),
            b"default account"
        );
    }

    #[test]
    fn binary_presence_does_not_execute() {
        let d = tempfile::tempdir().unwrap();
        let p = d
            .path()
            .join(if cfg!(windows) { "codex.exe" } else { "codex" });
        std::fs::write(&p, "this is not executable code").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(!present("codex", Some(d.path().as_os_str())));
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert!(present("codex", Some(d.path().as_os_str())));
    }
}
