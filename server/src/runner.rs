//! Opt-in, non-shell CLI execution. Each bot's access tier maps to the CLI's own sandbox here.
use crate::bot_config::ModelChoice;
use serde_json::{json, Value};
use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::{mpsc, watch},
};

pub mod command;
pub mod local_vault;
pub mod stream;
pub mod warm_pool;
#[cfg(unix)]
pub use stream::redact_journal_line;
#[cfg(test)]
pub use stream::terminal_usage;
pub use stream::thinking_counter;
#[cfg(windows)]
pub mod windows;

pub use command::effective_access;
pub use command::protected_paths;
pub use command::Vendor;
use command::*;
use stream::*;
const LOCAL_VAULT_RUNS: &str = "vault-runs";
pub(crate) const TEAM_RUN_PROGRAM: &str = "/opt/genmubot/genmubot";
pub(crate) const TEAM_WORKLOAD_ATTACH_ENV: [&str; 3] = [
    "GENMUBOT_ATTACH",
    crate::hooks::TEAM_TENANTS_ENV,
    crate::hooks::TEAM_RUN_ENV,
];
pub use stream::{answered, final_reply, LINES, LINES_RESET, REMOTE_BATCH};

#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    ReadOnly,
    Workspace,
    Full,
}
impl Access {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "read_only" => Some(Self::ReadOnly),
            "workspace" => Some(Self::Workspace),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Workspace => "workspace",
            Self::Full => "full",
        }
    }
}

/// Unified descriptor table for every external CLI engine a bot can run on.
#[derive(Clone, Copy)]
pub(crate) struct CliSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub binary: &'static str,
    pub runs_on_windows: bool,
    pub machine_provider: bool,
    pub takes_code: bool,
    pub installer: &'static str,
    pub sign_in_args: Option<&'static [&'static str]>,
    pub desktop_login_args: Option<&'static [&'static str]>,
    #[cfg_attr(not(unix), allow(dead_code))]
    pub config_dir_env: Option<&'static str>,
    pub npm_package: Option<&'static str>,
    pub npm_v2_package: Option<&'static str>,
    #[allow(dead_code)]
    pub winget_id: Option<&'static str>,
    #[allow(dead_code)]
    pub brew_packages: &'static [(&'static str, &'static str, bool)],
    pub native_vault_min: Option<([u64; 3], &'static str)>,
}

pub(crate) const CLI_SPECS: [CliSpec; 5] = [
    CliSpec {
        id: "codex",
        name: "Codex",
        binary: "codex",
        runs_on_windows: true,
        machine_provider: true,
        takes_code: false,
        installer: "curl -fsSL https://chatgpt.com/codex/install.sh | sh",
        sign_in_args: Some(&["login", "--device-auth"]),
        desktop_login_args: Some(&["login", "status"]),
        config_dir_env: Some("CODEX_HOME"),
        npm_package: Some("@openai/codex"),
        npm_v2_package: None,
        winget_id: Some("OpenAI.Codex"),
        brew_packages: &[("Caskroom/codex", "codex", true)],
        native_vault_min: Some((
            [0, 173, 0],
            "本机受限任务需要 Codex CLI 0.173.0 或更新版本来保护保险箱。",
        )),
    },
    CliSpec {
        id: "claude",
        name: "Claude Code",
        binary: "claude",
        runs_on_windows: true,
        machine_provider: true,
        takes_code: true,
        installer: "curl -fsSL https://claude.ai/install.sh | bash",
        sign_in_args: Some(&["auth", "login"]),
        desktop_login_args: Some(&["auth", "status", "--json"]),
        config_dir_env: Some("CLAUDE_CONFIG_DIR"),
        npm_package: Some("@anthropic-ai/claude-code"),
        npm_v2_package: None,
        winget_id: Some("Anthropic.ClaudeCode"),
        brew_packages: &[
            ("Caskroom/claude-code@latest", "claude-code@latest", true),
            ("Caskroom/claude-code", "claude-code", true),
        ],
        native_vault_min: Some((
            [2, 1, 285],
            "本机工作区模式需要 Claude Code 2.1.285 或更新版本来保护保险箱。",
        )),
    },
    CliSpec {
        id: "cursor",
        name: "Grok Build",
        binary: "agent",
        runs_on_windows: true,
        machine_provider: false,
        takes_code: false,
        installer: "curl -fsS https://cursor.com/install | bash",
        sign_in_args: Some(&["login"]),
        desktop_login_args: None,
        config_dir_env: None,
        npm_package: None,
        npm_v2_package: None,
        winget_id: None,
        brew_packages: &[],
        native_vault_min: None,
    },
    CliSpec {
        id: "antigravity",
        name: "Antigravity",
        binary: "agy",
        runs_on_windows: true,
        machine_provider: true,
        takes_code: true,
        installer: "curl -fsSL https://antigravity.google/cli/install.sh | bash",
        sign_in_args: Some(&["acp", "--login"]),
        desktop_login_args: None,
        config_dir_env: None,
        npm_package: None,
        npm_v2_package: None,
        winget_id: None,
        brew_packages: &[],
        native_vault_min: None,
    },
    CliSpec {
        id: "opencode",
        name: "OpenCode",
        binary: "opencode",
        runs_on_windows: true,
        machine_provider: false,
        takes_code: false,
        installer: "curl -fsSL https://opencode.ai/install | bash",
        sign_in_args: None,
        desktop_login_args: None,
        config_dir_env: None,
        npm_package: Some("opencode-ai"),
        npm_v2_package: Some("@opencode/cli"),
        winget_id: None,
        brew_packages: &[("Cellar/opencode", "opencode", false)],
        native_vault_min: None,
    },
];

pub(crate) fn cli_spec(provider: &str) -> Option<&'static CliSpec> {
    CLI_SPECS.iter().find(|s| s.id == provider)
}

pub(crate) fn cli_spec_by_binary(binary: &str) -> Option<&'static CliSpec> {
    CLI_SPECS.iter().find(|s| s.binary == binary)
}

/// Every CLI a bot can run on: id, name, binary.
pub const ENGINES: [(&str, &str, &str); 5] = [
    (CLI_SPECS[0].id, CLI_SPECS[0].name, CLI_SPECS[0].binary),
    (CLI_SPECS[1].id, CLI_SPECS[1].name, CLI_SPECS[1].binary),
    (CLI_SPECS[2].id, CLI_SPECS[2].name, CLI_SPECS[2].binary),
    (CLI_SPECS[3].id, CLI_SPECS[3].name, CLI_SPECS[3].binary),
    (CLI_SPECS[4].id, CLI_SPECS[4].name, CLI_SPECS[4].binary),
];
pub const ENABLED: bool = cfg!(unix);
pub const UNAVAILABLE: &str = "这个 Windows 试用版不能在本设备上运行 CLI";

pub fn enabled(provider: &str) -> bool {
    provider == "gemini" || ENABLED || (cfg!(windows) && runs_on_windows(provider))
}

/// Each CLI with a native Windows build that `cli_setup::windows` installs and signs in.
pub(crate) fn runs_on_windows(provider: &str) -> bool {
    cli_spec(provider).is_some_and(|s| s.runs_on_windows)
}

use crate::api_bridge::Protocol;

/// A launch has one transport. Only an API base supporting both transports
/// needs a binary probe; a subscription never silently becomes a paid API call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Cli,
    Api(Protocol),
    Gemini,
}

impl Route {
    /// The launch host owns checkpoint files. The server owns only the visible chat.
    pub fn can_resume(self, launch: &Launch<'_>, api_session: bool) -> bool {
        let Some(id) = launch.resume_id else {
            return true;
        };
        if !valid_session_id(id) {
            return false;
        }
        let sessions = match self {
            Self::Cli => {
                if api_session {
                    return false;
                }
                if launch.provider == "antigravity" {
                    if let Some(ScopedDesktopProfile::Machine { profile, .. }) =
                        launch.scoped_desktop_profile
                    {
                        return profile
                            .home
                            .join(".gemini/antigravity-cli/brain")
                            .join(id)
                            .is_dir();
                    }
                }
                return true;
            }
            Self::Api(_) if !api_session => return false,
            // The sandbox mounts its own persistent directories on launch.
            Self::Api(_) | Self::Gemini if launch.run.is_some() => return true,
            Self::Api(_) => api_sessions_dir,
            Self::Gemini => gemini_sessions_dir,
        };
        sessions(launch.data, launch.bot_id, Path::new(launch.project))
            .join(format!("{id}.json"))
            .is_file()
    }
}

fn route(provider: &str, vendor: Option<(&str, &str)>, installed: impl FnOnce() -> bool) -> Route {
    if provider == "gemini" {
        return Route::Gemini;
    }
    let Some((id, base)) = vendor else {
        return Route::Cli;
    };
    if crate::providers::is_local_vendor(id) {
        return Route::Api(Protocol::OpenAi);
    }
    let base = base.trim_end_matches('/');
    let (protocol, explicit) = match provider {
        "claude" => (
            Protocol::Anthropic,
            base.ends_with("/v1/messages") || base.ends_with("/v1"),
        ),
        "codex" if base.ends_with("/responses") => (Protocol::Responses, true),
        "codex" => (Protocol::OpenAi, base.ends_with("/chat/completions")),
        "opencode" if id == crate::providers::OPENCODE_CONSOLE => (Protocol::OpenAi, false),
        _ => return Route::Cli,
    };
    if explicit || !installed() {
        Route::Api(protocol)
    } else {
        Route::Cli
    }
}

fn local_route(
    app: &crate::App,
    provider: &str,
    vendor: Option<&Vendor>,
    team_opencode: bool,
) -> Result<Route, String> {
    let route = if team_opencode {
        if !app.hooks.execution().team_opencode(app) {
            return Err("请先由管理员在主服务器安装 OpenCode。".into());
        }
        Route::Cli
    } else if let Some(protocol) = vendor.and_then(|v| v.protocols.first()) {
        Route::Api(*protocol)
    } else {
        route(
            provider,
            vendor.map(|v| (v.id.as_str(), v.base_url.as_str())),
            || cli_installed(app, provider),
        )
    };
    if route == Route::Cli && app.cli.upgrading(provider) {
        return Err("CLI 正在升级，请稍后重新发送消息。".into());
    }
    Ok(route)
}

pub fn project_tools_unavailable(provider: &str, managed: bool) -> bool {
    !managed && provider == "antigravity" && enabled(provider)
}

pub fn check_launch(
    provider: &str,
    access: Access,
    vendor: bool,
    review: bool,
) -> Result<(), &'static str> {
    check_launch_mode(provider, access, vendor, review, false)
}

pub fn check_launch_mode(
    provider: &str,
    access: Access,
    vendor: bool,
    review: bool,
    plan_mode: bool,
) -> Result<(), &'static str> {
    if !enabled(provider) {
        return Err(UNAVAILABLE);
    }
    if cfg!(windows)
        && (access != Access::Full
            || (plan_mode && provider == "antigravity")
            || (vendor && !matches!(provider, "codex" | "claude" | "gemini"))
            || review)
    {
        return Err(
            "Windows 上只有自己的完全权限 Bot 能运行 CLI，供应商只能配 Codex 或 Claude Code",
        );
    }
    Ok(())
}

pub(crate) fn known_cli(provider: &str) -> bool {
    cli_spec(provider).is_some()
}
pub fn known(provider: &str) -> bool {
    provider == "gemini" || known_cli(provider)
}
/// CLIs supported by an owner-authored turn on a Mac that doubles as a personal primary.
/// Shared team workspaces have their own narrower policy.
pub fn machine_provider(provider: &str) -> bool {
    cli_spec(provider).is_some_and(|s| s.machine_provider)
}
pub fn cli_installed(a: &crate::App, provider: &str) -> bool {
    if provider == "gemini" {
        return true;
    }
    #[cfg(test)]
    if let Some(catalog) = &a.catalog_override {
        return catalog
            .as_array()
            .into_iter()
            .flatten()
            .any(|row| row["id"] == provider && row["installed"] == true);
    }
    cli_spec(provider).is_some_and(|s| crate::readiness::installed(a, s.binary))
}

pub fn catalog(a: &crate::App) -> Value {
    #[cfg(test)]
    if let Some(catalog) = &a.catalog_override {
        return catalog.clone();
    }
    json!(ENGINES.map(|(id, name, binary)| json!({
        "id": id,
        "name": name,
        "binary": binary,
        // A CLI is the machine's: installed, signed in and updated whatever Bots may run it.
        "enabled": enabled(id),
        "installed": crate::readiness::installed(a, binary),
        "installable": enabled(id),
        // The providers page shows every CLI as it is; only a Bot's model menu greys this out.
        "bots_unavailable": (!enabled(id)).then_some(UNAVAILABLE),
    })))
}

pub fn remove_private_env(command: &mut Command) {
    for (key, _) in std::env::vars_os() {
        let key_name = key.to_string_lossy();
        let private = if cfg!(windows) {
            key_name
                .as_bytes()
                .get(..b"GENMUBOT_".len())
                .is_some_and(|part| part.eq_ignore_ascii_case(b"GENMUBOT_"))
        } else {
            key_name.starts_with("GENMUBOT_")
        };
        // What `team attach` is told is set for it, not inherited (`team::workload::attach`).
        if private && !TEAM_WORKLOAD_ATTACH_ENV.contains(&&*key_name) {
            command.env_remove(key);
        }
    }
}

/// IDs come only from the same task's provider events, never paths or CLI options.
pub fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && !id.starts_with('-')
}

fn allowed_project(project: &str) -> Result<PathBuf, String> {
    let path = Path::new(project)
        .canonicalize()
        .map_err(|_| PROJECT_MISSING)?;
    if !path.is_dir() {
        return Err(PROJECT_MISSING.into());
    }
    Ok(path)
}

/// 0 and 1 would signal the server's own group and every process of this user.
#[cfg(unix)]
fn may_signal(group: i32) -> bool {
    // SAFETY: getpgrp takes no arguments, cannot fail and touches no memory.
    group > 1 && group != unsafe { libc::getpgrp() }
}
#[cfg(unix)]
fn signal_group(group: i32, signal: i32) -> bool {
    if !may_signal(group) {
        return false;
    }
    // SAFETY: kill takes no pointers, and the group was checked above.
    (unsafe { libc::kill(-group, signal) } == 0)
        || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}
/// Every process this user may look at, as pid -> (parent, group).
#[cfg(target_os = "macos")]
fn process_table() -> std::collections::HashMap<i32, (i32, i32)> {
    // SAFETY: a null buffer of size 0 only asks for the number of processes.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) }.max(0) as usize;
    let mut pids = vec![0i32; count + 64];
    let size = std::mem::size_of_val(pids.as_slice()) as i32;
    // SAFETY: the pointer and size describe `pids`, which outlives the call.
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) }.max(0) as usize;
    pids.truncate(count);
    pids.into_iter()
        .filter_map(|pid| {
            // SAFETY: proc_bsdinfo is a plain C struct for which all-zero bytes are valid.
            let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
            let size = std::mem::size_of_val(&info) as i32;
            // SAFETY: the pointer and size describe `info`, the struct PROC_PIDTBSDINFO fills.
            let got = unsafe {
                libc::proc_pidinfo(
                    pid,
                    libc::PROC_PIDTBSDINFO,
                    0,
                    std::ptr::from_mut(&mut info).cast(),
                    size,
                )
            };
            (got == size).then_some((pid, (info.pbi_ppid as i32, info.pbi_pgid as i32)))
        })
        .collect()
}
#[cfg(all(unix, not(target_os = "macos")))]
fn process_table() -> std::collections::HashMap<i32, (i32, i32)> {
    let Ok(proc) = std::fs::read_dir("/proc") else {
        return Default::default();
    };
    proc.flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read(entry.path().join("stat")).ok()?;
            let stat = String::from_utf8_lossy(&stat);
            // The name in brackets may hold brackets and spaces; state, parent and group follow.
            let mut after = stat.rsplit_once(')')?.1.split_whitespace().skip(1);
            Some((
                pid,
                (after.next()?.parse().ok()?, after.next()?.parse().ok()?),
            ))
        })
        .collect()
}
/// Kills the group and every group its descendants moved to: the built-in runners and some CLIs
/// give each command a group of its own. If the leader is gone, what is left of its group still
/// leads to theirs.
// Known limit: a process whose parent already exited belongs to nobody here and lives on, as does
// everything outside the group when a sandbox hides the process list.
#[cfg(unix)]
fn kill_tree(leader: i32, processes: impl Fn() -> std::collections::HashMap<i32, (i32, i32)>) {
    let mut groups = vec![leader];
    let mut stopped = 0;
    // Stopped first, they cannot start another command between the look and the kill.
    while stopped < groups.len() {
        for group in &groups[stopped..] {
            // A normal wait often reaped the last member. A reaped leader alone
            // is not sufficient: its group may still have live descendants.
            if !signal_group(*group, libc::SIGSTOP) && stopped == 0 {
                return;
            }
        }
        stopped = groups.len();
        let table = processes();
        while let Some((_, group)) = table.values().find(|(parent, group)| {
            !groups.contains(group)
                && may_signal(*group)
                && table.get(parent).is_some_and(|(_, of)| groups.contains(of))
        }) {
            groups.push(*group);
        }
    }
    for group in groups {
        signal_group(group, libc::SIGKILL);
    }
}
// If the worker unwinds or its future is cancelled, do not leave ordinary
// descendants alive. Disarm after normal kill/wait to avoid stale PID reuse.
#[cfg(unix)]
pub struct ProcessGroupGuard(pub Option<u32>);
#[cfg(unix)]
impl ProcessGroupGuard {
    fn leader(&mut self) -> i32 {
        self.0
            .take()
            .and_then(|pid| pid.try_into().ok())
            .unwrap_or(0)
    }
    pub fn terminate(&mut self) {
        signal_group(self.leader(), libc::SIGKILL);
    }
    /// Also what its descendants run in groups of their own.
    pub(crate) fn terminate_tree(&mut self) {
        kill_tree(self.leader(), process_table);
    }
    pub fn disarm(&mut self) {
        self.0 = None;
    }
}
#[cfg(unix)]
impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        self.terminate();
    }
}
/// Takes the whole tree down however its owner ends.
#[cfg(unix)]
pub(crate) struct ProcessTreeGuard(pub ProcessGroupGuard);
#[cfg(unix)]
impl Drop for ProcessTreeGuard {
    fn drop(&mut self) {
        self.0.terminate_tree();
    }
}

/// A run that ended because the engine's usage or rate ran out.
pub const LIMITED: &str = "The engine's usage limit was reached";
/// A run that ended because of a transient upstream/network/overload failure.
pub const UPSTREAM_ERROR: &str = "上游服务暂时不可用，请稍后重试。";
/// A run on a vendor's key that the vendor turned away. The chat already words it this way.
pub use crate::turn_failure::{KEY_REFUSED, NOT_SIGNED_IN};
pub(crate) const GROK_NEEDS_FULL: &str =
    "Grok Build 只能用「完全」文件权限运行，所以这次没有启动。";
pub(crate) const PROJECT_MISSING: &str = "找不到这个 Bot 的工作目录，可能被移走或删除了。";
pub const STOPPED: &str = "Stopped by user";
/// A fork of a Claude Code session that cannot run here; the turn goes on as a handoff.
pub(crate) const FORK_REFUSED: &str = "Claude Code cannot fork this session here";
/// The first Claude Code tested to fork a session before a reply (`--resume-session-at` with
/// `--fork-session` and `--session-id`, `official_claude_code_forks_before_the_deleted_reply`).
const CLAUDE_CUT_MIN: [u64; 3] = [2, 1, 351];
pub const RUN_LIMIT: Duration = Duration::from_secs(12 * 3600);
/// How long a CLI may stay after the model finished its turn. Claude Code does not exit while a
/// shell it started with `run_in_background` is still going, so a run that left one would hold
/// its conversation until that shell ends or [`RUN_LIMIT`]. Past this, the run ends and its
/// process group, that shell included, is killed.
const LINGER: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });
pub const EXECUTION: &str = "execution";

/// Whether a step this tier would refuse asks on a card instead (`approvals::permission`): only
/// Workspace, whose limits a person may lift one step at a time. Read-only stays read-only; a
/// review keeps its walls without asking.
pub fn asks_permission(access: Access, review: bool) -> bool {
    access == Access::Workspace && !review
}

/// Only enable a permission prompt hook when the tier asks on a card AND the turn's tool lease
/// actually advertises `permission_prompt`. Passing `--permission-prompt-tool` to Claude Code
/// without the tool registered in the `genmubot` MCP server breaks every tool call (including
/// auto-allowed ones like `WebSearch` and `Read`).
pub fn asks_permission_with_lease(
    access: Access,
    review: bool,
    has_lease: bool,
    lease_has_permission_prompt: bool,
) -> bool {
    asks_permission(access, review) && has_lease && lease_has_permission_prompt
}

/// The CLI's command network policy. Model requests and Genmubot tools are separate.
fn command_network(provider: &str, access: Access, offline: bool) -> &'static str {
    match (provider, access) {
        (_, Access::Full) => "direct",
        ("codex" | "claude" | "gemini", Access::ReadOnly) => "blocked",
        ("codex" | "claude" | "gemini", _) if offline => "blocked",
        ("codex", Access::Workspace) => "proxy",
        ("claude", Access::Workspace) => "restricted",
        _ => "unknown",
    }
}

/// How a team task on a personal Mac obtains its model credentials.
#[derive(Clone, Copy)]
pub enum ScopedDesktopProfile<'a> {
    /// API jobs retain the existing private Codex state directory.
    Api(&'a Path),
    /// Subscription jobs use the Mac's existing CLI sign-in.
    Machine {
        profile: &'a crate::service::Profile,
        codex_auth_store: Option<&'static str>,
    },
}

#[derive(Clone)]
pub struct Launch<'a> {
    pub app: &'a crate::App,
    pub bot_id: Option<&'a str>,
    pub provider: &'a str,
    pub project: &'a str,
    pub prompt: &'a str,
    /// Prepared by the tool owner for this turn. Only shown when the engine has its MCP tools.
    pub connector_directory: Option<&'a str>,
    pub resume_id: Option<&'a str>,
    pub access: Access,
    pub choice: &'a ModelChoice,
    pub vendor: Option<&'a Vendor>,
    pub lease: Option<&'a crate::tool_proxy::ToolLease>,
    pub redact: Vec<String>,
    pub vault_keys: std::collections::BTreeMap<String, String>,
    pub managed_project: Option<&'a Path>,
    /// A PR review has an empty workspace and no built-in or external tools.
    pub review: bool,
    pub keep_awake: bool,
    pub workspaces: &'a Path,
    /// The data folder, which no Bot sees (`protected_paths`).
    pub data: &'a Path,
    pub origins: &'a [String],
    /// Whose home an isolated run is walled out of.
    pub profile: &'a crate::service::Profile,
    /// In a team: the sandboxed run it goes in, whose `in/` holds its lease.
    pub run: Option<&'a str>,
    /// The selected model credentials for a team run on a personal primary.
    pub scoped_desktop_profile: Option<ScopedDesktopProfile<'a>>,
    /// This local runner is executing an authenticated team order on a work computer.
    pub team_desktop: bool,
    /// Plan mode: read-only planning pass without workspace mutations or shell side effects.
    pub plan_mode: bool,
    /// In-place context compaction: read-only summary pass without tools, connectors, or `<plan_mode>` prompts.
    pub compact_mode: bool,
}

const PLAN_MODE_PROMPT: &str = "<plan_mode>\n当前处于规划模式（只读）。请只读取和分析信息、形成清晰的实施方案与步骤，不要修改任何文件、不要执行写操作或有副作用的命令。\n</plan_mode>";

/// This program, as the CLI sees it: in a team's sandbox it is mounted at `/opt/genmubot`.
fn own_program(launch: &Launch<'_>) -> Result<PathBuf, &'static str> {
    match launch.run {
        Some(_) => Ok(TEAM_RUN_PROGRAM.into()),
        None => std::env::current_exe().map_err(|_| "Cannot locate this program"),
    }
}
/// The owner's own Bot run by this computer's CLI as it is (`computer_cli`): not a review,
/// a team's, or one on an API vendor's key, which has a settings folder of its own.
fn owners_own(launch: &Launch<'_>) -> bool {
    launch.vendor.is_none() && allows_os_fallback(launch)
}
/// A Bot that is not its owner's own stays out of the owner's homes: Genmubot's, and the
/// account's, where this computer's CLIs keep their sign-ins.
fn owner_homes(project: &Path, launch: &Launch<'_>) -> Vec<PathBuf> {
    let profile = launch.profile;
    let mut paths = owner_home(project, launch.workspaces, &profile.home);
    if profile.cli_home() != profile.home {
        paths.extend(owner_home(project, launch.workspaces, profile.cli_home()));
        paths.sort();
        paths.dedup();
    }
    paths
}
/// The owner's own run is this computer's CLI as its terminal has it (`providers::cli`). A
/// sandbox's run has its own home, a team's run on this desktop a profile scoped to it, and a
/// vendor's run a folder of its own for the CLI's settings (`claude_vendor_environment`).
#[cfg(not(windows))]
fn computer_cli(command: &mut Command, launch: &Launch<'_>) {
    if launch.run.is_none() && launch.scoped_desktop_profile.is_none() {
        let cli = if launch.vendor.is_some() {
            ""
        } else {
            launch.provider
        };
        crate::providers::computer_cli_environment(command, launch.profile, cli);
    }
}

/// Only the owner's own personal non-team, non-review, non-machine bots may fall
/// back to the hardened outer OS sandbox when an older local CLI cannot enforce native vault walls.
fn allows_os_fallback(launch: &Launch<'_>) -> bool {
    launch.scoped_desktop_profile.is_none()
        && launch.run.is_none()
        && !launch.review
        && !launch.team_desktop
        && !launch.app.in_team()
}

fn claude_local_vendor_dir(vendor: &Vendor, vendor_key: &VendorKey) -> PathBuf {
    let home = vendor_key
        .0
        .parent()
        .and_then(Path::parent)
        .unwrap_or(Path::new("."));
    let profile = home.join("vendor-claude");
    if valid_session_id(&vendor.id) {
        profile.join(&vendor.id)
    } else {
        profile
    }
}

fn bot_session_scope(bot_id: Option<&str>, project: &Path) -> String {
    use sha2::{Digest, Sha256};
    let folder = project.to_string_lossy();
    let (kind, name) = match bot_id {
        Some(id) if valid_session_id(id) => return id.to_owned(),
        Some(id) => ("bot", id),
        None => ("proj", &*folder),
    };
    let digest = Sha256::digest(name.as_bytes());
    format!("{kind}-{}", crate::checkpoints::hex(&digest[..16]))
}

pub(crate) fn gemini_sessions_dir(data: &Path, bot_id: Option<&str>, project: &Path) -> PathBuf {
    data.join("gemini-sessions")
        .join(bot_session_scope(bot_id, project))
}

pub(crate) fn api_sessions_dir(data: &Path, bot_id: Option<&str>, project: &Path) -> PathBuf {
    data.join("api-sessions")
        .join(bot_session_scope(bot_id, project))
}

fn prepare_local_bridge_sessions(
    route: Route,
    launch: &Launch<'_>,
    project: &Path,
) -> Result<Option<PathBuf>, String> {
    if launch.run.is_some() {
        return Ok(None);
    }
    let (dir, create_err, require_utf8) = match route {
        Route::Api(_) => (
            api_sessions_dir(launch.data, launch.bot_id, project),
            "Cannot create API sessions directory",
            false,
        ),
        Route::Gemini => (
            gemini_sessions_dir(launch.data, launch.bot_id, project),
            "Cannot create Gemini sessions directory",
            true,
        ),
        Route::Cli => return Ok(None),
    };
    crate::service::private_dir(std::fs::DirBuilder::new().recursive(true))
        .create(&dir)
        .map_err(|_| create_err.to_owned())?;
    if require_utf8 && dir.to_str().is_none() {
        return Err("Gemini sessions directory path must be UTF-8".into());
    }
    Ok(Some(dir))
}

fn prepare_bridge_launch(
    launch: &Launch<'_>,
    model: &str,
    prompt: &str,
    credential: Option<String>,
    prefix: &str,
    runtime: &str,
) -> Result<String, String> {
    let scrub_err = |err: String, cred: Option<&str>, tok: Option<&str>| {
        let mut secrets = Vec::new();
        if let Some(c) = cred.filter(|s| !s.is_empty()) {
            secrets.push(c);
        }
        if let Some(t) = tok.filter(|s| !s.is_empty()) {
            secrets.push(t);
        }
        crate::bridge_extras::scrub_secrets(&err, &secrets)
    };
    let (lease_endpoint, lease_token) = match launch.lease {
        Some(lease) => {
            let config = lease.config();
            config
                .validate()
                .map_err(|e| scrub_err(e, credential.as_deref(), Some(&config.token)))?;
            (Some(config.endpoint.clone()), Some(config.token.clone()))
        }
        None => (None, None),
    };
    let envelope = crate::bridge_extras::LaunchEnvelope {
        prompt: prompt.to_owned(),
        credential,
        lease_endpoint,
        lease_token,
        // The owner's own server often runs a listed model with a smaller window.
        context_window: (!launch.vendor.is_some_and(|v| {
            crate::providers::is_local_vendor(&v.id)
                || crate::api_bridge::is_loopback_base_url(&v.base_url)
        }))
        .then(|| launch.app.usage.context_window_for(model))
        .flatten(),
    };
    envelope.encode(prefix, runtime).map_err(|e| {
        scrub_err(
            e,
            envelope.credential.as_deref(),
            envelope.lease_token.as_deref(),
        )
    })
}

fn append_sandbox_bridge_sessions(
    route: Route,
    launch: &Launch<'_>,
    project: &Path,
    command: &Command,
    fallback_home: Option<&Path>,
    args: &mut Vec<String>,
) {
    if launch.run.is_none() || matches!(route, Route::Cli) {
        return;
    }
    let cmd_home = command
        .as_std()
        .get_envs()
        .find_map(|(name, value)| (name == "HOME").then_some(value).flatten())
        .map(PathBuf::from);
    let dir = match route {
        Route::Gemini => cmd_home.map(|h| h.join(".genmubot-gemini-sessions")),
        Route::Api(_) => cmd_home
            .or_else(|| fallback_home.map(Path::to_path_buf))
            .map(|h| {
                h.join(".genmubot-api-sessions")
                    .join(bot_session_scope(launch.bot_id, project))
            }),
        Route::Cli => None,
    };
    if let Some(dir) = dir {
        args.extend(["--sessions-dir".into(), dir.to_string_lossy().into_owned()]);
    }
}

/// Hidden paths for `ScopedDesktopProfile::Api` when running via `api-bridge`:
/// unlike external Codex (`scoped_codex_profile`), `api-bridge` enforces read walls via Seatbelt's
/// `hidden` list, so it must hide both `protected_paths` and the owner's home/space.
fn scoped_api_bridge_hidden_paths(
    data: &Path,
    workspaces: &Path,
    project: &Path,
    profile: &crate::service::Profile,
) -> Result<Vec<PathBuf>, String> {
    let mut paths = protected_paths(data, workspaces, project)?;
    paths.extend(owner_home(project, workspaces, &profile.home));
    if profile.cli_home() != profile.home {
        paths.extend(owner_home(project, workspaces, profile.cli_home()));
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}
#[allow(clippy::too_many_arguments)]
fn os_sandbox_writes<'a>(
    launch: &'a Launch<'_>,
    provider: &str,
    vault_boundary: Option<local_vault::Boundary>,
    project: &'a Path,
    walls: &'a Walls,
    lease: Option<&'a Path>,
    vendor_key: Option<&'a VendorKey>,
    api_sessions_dir: Option<&'a Path>,
    gemini_sessions: Option<&Path>,
) -> Option<local_vault::Writes<'a>> {
    let (mut state_dirs, state_prefixes) = if let Some(sessions_dir) = api_sessions_dir {
        vault_boundary?;
        (vec![sessions_dir.to_path_buf()], Vec::new())
    } else {
        let boundary = vault_boundary?;
        if boundary.is_native() {
            return None;
        }
        match provider {
            "antigravity" => (
                vec![
                    // Not the rest of `.gemini`: its config holds the owner's own permission rules.
                    launch.profile.cli_home().join(".gemini/antigravity-cli"),
                    launch.profile.cli_home().join("Library/Caches"),
                ],
                Vec::new(),
            ),
            "gemini" => (
                gemini_sessions.map(Path::to_path_buf).into_iter().collect(),
                Vec::new(),
            ),
            "codex" => {
                let mut dirs = vec![launch.profile.codex.clone()];
                if cfg!(target_os = "macos") {
                    dirs.push(launch.profile.cli_home().join("Library/Caches"));
                } else {
                    dirs.push(launch.profile.cli_home().join(".cache"));
                }
                (dirs, Vec::new())
            }
            "claude" => {
                let mut dirs = Vec::new();
                let mut prefixes = Vec::new();
                if let (Some(vendor), Some(key)) = (launch.vendor, vendor_key) {
                    let dir = claude_local_vendor_dir(vendor, key);
                    let _ = crate::service::private_dir(std::fs::DirBuilder::new().recursive(true))
                        .create(&dir);
                    dirs.push(dir);
                } else {
                    dirs.push(launch.profile.claude.clone());
                    prefixes.push(launch.profile.cli_home().join(".claude.json"));
                }
                if cfg!(target_os = "macos") {
                    dirs.push(launch.profile.cli_home().join("Library/Caches"));
                } else {
                    dirs.push(launch.profile.cli_home().join(".cache"));
                }
                (dirs, prefixes)
            }
            "cursor" if crate::isolate_workspaces() => {
                let home = launch.profile.cli_home();
                (
                    vec![home.join(".cursor"), home.join(".config/cursor")],
                    Vec::new(),
                )
            }
            "opencode" => {
                let cli_home = launch.profile.cli_home();
                let mut dirs = vec![
                    cli_home.join(".local/share/opencode"),
                    cli_home.join(".local/state/opencode"),
                    cli_home.join(".cache/opencode"),
                ];
                if cfg!(target_os = "macos") {
                    dirs.push(cli_home.join("Library/Caches"));
                } else {
                    dirs.push(cli_home.join(".cache"));
                }
                (dirs, Vec::new())
            }
            _ => return None,
        }
    };
    let isolated_home = crate::isolate_workspaces().then(|| launch.profile.cli_home());
    if let Some(home) = isolated_home {
        // Other providers' caches are not part of this turn's authorization.
        state_dirs.retain(|dir| dir != &home.join(".cache") && dir != &home.join("Library/Caches"));
    }
    let write_project = launch.access != Access::ReadOnly;
    let shared = walls.sandbox_shares(write_project, isolated_home.is_some());
    let mut readable_files: Vec<&Path> = if provider == "gemini" || api_sessions_dir.is_some() {
        Vec::new()
    } else {
        lease.into_iter().collect()
    };
    if api_sessions_dir.is_none() {
        if let Some(key) = vendor_key {
            readable_files.push(key.0.as_path());
        }
    }
    if let Some(plugin) = &walls.plugin {
        readable_files.push(plugin);
    }
    Some(local_vault::Writes {
        isolated_home,
        state_dirs,
        state_prefixes,
        project,
        write_project,
        shared,
        hidden: &walls.paths,
        readable_files,
        api_ports: loopback_ports(launch.origins),
    })
}

fn configure_claude_setting_sources(
    args: &mut Vec<String>,
    vault_boundary: Option<local_vault::Boundary>,
    owners_own_run: bool,
) -> Result<(), String> {
    if vault_boundary.is_some() {
        // Project settings may run code outside the shell sandbox. The Bot can still read the
        // project's instructions with its ordinary file tools.
        claude_settings_sources(args)?.clear();
    } else if owners_own_run {
        // The owner's own Bot on the owner's own computer runs Claude Code as the terminal has
        // it: their settings, plugins and MCP servers too.
        terminal_claude_args(args);
    }
    Ok(())
}

fn claude_vendor_environment(
    command: &mut Command,
    launch: &Launch<'_>,
    vendor_key: Option<&VendorKey>,
) {
    if let (Some(vendor), "claude") = (launch.vendor, launch.provider) {
        // Signed in, Claude sends the owner's own token to whatever address it is given, even with a
        // key helper. A config directory of its own means there is no such token to send.
        if let Some(key) = vendor_key {
            // A member's run sees its CLI home, not the data directory. Its /tmp is new for every
            // run, and a session kept there could never be resumed.
            let profile = if launch.run.is_some() {
                command
                    .as_std()
                    .get_envs()
                    .find_map(|(name, value)| (name == "HOME").then_some(value).flatten())
                    .map(|home| {
                        let base = Path::new(home).join(".vendor-claude");
                        if valid_session_id(&vendor.id) {
                            base.join(&vendor.id)
                        } else {
                            base
                        }
                    })
            } else {
                None
            }
            .unwrap_or_else(|| claude_local_vendor_dir(vendor, key));
            claude_vendor_profile(command, vendor, &profile);
        }
        // With a key Claude Code caches for 5 minutes, so a reply after a short break rewrites the
        // whole conversation. A signed-in CLI already gets 1 hour; give Anthropic's API the same.
        // Other vendors may not accept the 1-hour cache.
        let official_anthropic = reqwest::Url::parse(&vendor.base_url).is_ok_and(|url| {
            url.scheme() == "https" && url.host_str() == Some("api.anthropic.com")
        });
        if official_anthropic {
            command.env("CLAUDE_CODE_PROMPT_CACHE_TTL", "1h");
        }
        // Subagents and side jobs ask for Anthropic's own names, which other vendors don't all take.
        if let Some(model) = launch.choice.model.as_ref().filter(|_| !official_anthropic) {
            let wire_model = if launch.choice.speed.as_deref() == Some("nitro")
                && crate::api_bridge::is_openrouter(&vendor.base_url)
                && !model.contains(':')
            {
                Cow::Owned(format!("{model}:nitro"))
            } else {
                Cow::Borrowed(model.as_str())
            };
            for slot in VENDOR_MODEL_SLOTS {
                command.env(slot, wire_model.as_ref());
            }
        }
    }
}

/// A PR review's empty folder. In a team it runs in a sandbox like a Bot's turn: in `bots/`,
/// named by a fresh ID, shared with the person's sandbox through the service's group.
fn review_folder(a: &crate::App, workspaces: &Path) -> std::io::Result<tempfile::TempDir> {
    let mut folder = tempfile::Builder::new();
    let id = uuid::Uuid::new_v4().to_string();
    if a.in_team() {
        folder.prefix(&id).rand_bytes(0);
        #[cfg(unix)]
        folder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o770));
        folder.tempdir_in(workspaces)
    } else if cfg!(unix) {
        folder.prefix("genmubot-review-").tempdir_in("/tmp")
    } else {
        folder.prefix("genmubot-review-").tempdir()
    }
}

fn managed_mcp(a: &crate::App, team_desktop: bool) -> bool {
    a.in_team() || team_desktop
}

fn prepare_team_work<'a>(
    home: Option<&Path>,
    access: Access,
    bot_read_only: bool,
    prompt: &'a str,
) -> (Option<PathBuf>, Cow<'a, str>) {
    let work = home
        .filter(|_| access == Access::Workspace)
        .map(|home| home.join(crate::attachments::WORK))
        .filter(|work| crate::attachments::workspace_files::create_dir_no_follow(work).is_ok());
    let prompt = match work.as_deref().filter(|_| bot_read_only) {
        Some(work) => Cow::Owned(format!(
            "Bot 文件夹是团队共用的，这次只读（里面的说明和资料照常读）。这个对话自己的可写文件夹是 {}：写文件、克隆仓库、装依赖、构建、做预览都在这里做，命令先 cd 进去。做好的文件用 send_file 发出。\n\n{prompt}",
            work.display()
        )),
        None => Cow::Borrowed(prompt),
    };
    (work, prompt)
}

/// The ports this server's API listens on at this computer's loopback (`access::permits`),
/// its own among them whether or not an origin names it.
pub fn loopback_ports(origins: &[String]) -> Vec<u16> {
    let mut ports: Vec<_> = origins
        .iter()
        .filter_map(|origin| reqwest::Url::parse(origin).ok())
        .filter(|url| matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")))
        .filter_map(|url| url.port_or_known_default())
        .collect();
    let own = crate::port();
    if !ports.contains(&own) {
        ports.push(own);
    }
    ports
}

fn local_vault_root(data: &Path) -> std::io::Result<PathBuf> {
    Ok(data.canonicalize()?.join(LOCAL_VAULT_RUNS))
}

fn prepare_local_vault_root(root: &Path) -> std::io::Result<()> {
    match crate::service::private_dir(&mut std::fs::DirBuilder::new()).create(root) {
        Ok(()) => (),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error),
    }
    crate::attachments::workspace_files::open_workspace_root(root)
        .map(|_| ())
        .map_err(|_| std::io::ErrorKind::PermissionDenied.into())
}

/// On Linux the empty host directory is only a mountpoint. Keys live under vault-runs
/// and the run's mount namespace exposes just its own read-only bind at this path. It is outside
/// the data folder: Codex's own sandbox closes that whole, whatever is let through under it.
/// Bubblewrap does not mount through a link.
fn vault_view(
    provider: &str,
    boundary: Option<local_vault::Boundary>,
) -> std::io::Result<Option<tempfile::TempDir>> {
    (provider == "codex" && boundary.is_some_and(local_vault::Boundary::is_bubblewrap))
        .then(|| {
            tempfile::Builder::new()
                .prefix("vault-view-")
                .tempdir_in(std::env::temp_dir().canonicalize()?)
        })
        .transpose()
}

/// A previous local service may have stopped before the run guard could remove its keys.
/// Called only after taking the data directory's exclusive service lock.
pub fn clear_local_vault_runs(data: &Path) -> std::io::Result<()> {
    let root = local_vault_root(data)?;
    match std::fs::symlink_metadata(&root) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(root),
        Ok(_) => Err(std::io::ErrorKind::PermissionDenied.into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Parameters for opting a local Codex turn into the in-process warm `codex app-server` pool.
#[allow(dead_code)]
pub struct WarmTurn<'a> {
    pub bot_id: &'a str,
    pub task: &'a str,
    pub tools: &'a Value,
    pub execute: &'a crate::tool_proxy::Executor,
}

/// Hard-bypass gate: only local Unix non-sandboxed, non-direct, keyless, non-review Codex turns
/// may use the warm `codex app-server` pool. Everything else falls back to cold [`run`].
pub fn warm_codex_eligible(launch: &Launch<'_>) -> bool {
    !cfg!(windows)
        && launch.provider == "codex"
        && launch.run.is_none()
        && !launch.app.in_team()
        && !matches!(
            launch.scoped_desktop_profile,
            Some(ScopedDesktopProfile::Machine { .. })
        )
        && launch.vault_keys.is_empty()
        && !launch.review
}

#[cfg(unix)]
struct KeepAwake(Option<tokio::process::Child>);

#[cfg(unix)]
impl Drop for KeepAwake {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.start_kill();
        }
    }
}

/// Attach the outcome to the profile that actually starts the CLI, including on a work computer.
enum TurnAuth<'a> {
    Vendor,
    Untracked,
    Cli {
        app: &'a crate::App,
        id: &'a str,
        generation: u64,
    },
}

impl<'a> TurnAuth<'a> {
    fn cli(app: &'a crate::App, id: &'a str) -> Self {
        Self::Cli {
            app,
            id,
            generation: app.probes.login_generation(id),
        }
    }

    fn for_launch(launch: &Launch<'a>) -> Self {
        if launch.vendor.is_some() {
            Self::Vendor
        } else if !matches!(
            launch.provider,
            "codex" | "claude" | "cursor" | "antigravity"
        ) || matches!(
            launch.scoped_desktop_profile,
            Some(ScopedDesktopProfile::Api(_))
        ) || launch.app.shared()
            || (launch.run.is_some() && !launch.vault_keys.is_empty())
        {
            Self::Untracked
        } else {
            Self::cli(launch.app, launch.provider)
        }
    }

    fn report(&self, unconfirmed: bool) {
        if let Self::Cli {
            app,
            id,
            generation,
        } = self
        {
            if app.probes.record_login(id, *generation, unconfirmed) {
                app.sync.bump_boot();
            }
        }
    }
}

impl Launch<'_> {
    fn team_opencode(&self) -> bool {
        cfg!(target_os = "linux")
            && self.provider == "opencode"
            && self.lease.is_some()
            && self.run.is_some()
            && !self.team_desktop
            && self.app.in_team()
    }

    pub fn route(&self) -> Result<Route, String> {
        local_route(self.app, self.provider, self.vendor, self.team_opencode())
    }
}

pub async fn run(
    launch: Launch<'_>,
    stop: watch::Receiver<bool>,
    tx: mpsc::Sender<(String, Value)>,
) -> Result<(), String> {
    let route = launch.route()?;
    run_local(launch, route, None, None, stop, tx).await
}

/// Run on the same launch host that selected this route. Remote orders resolve
/// the transport there before checking whether a checkpoint can be used. `fork` is where a
/// resumed Claude Code session is cut and the new session's ID (`bot_workbench::RunPlan`).
pub async fn run_local(
    launch: Launch<'_>,
    route: Route,
    warm: Option<WarmTurn<'_>>,
    fork: Option<(&str, &str)>,
    stop: watch::Receiver<bool>,
    tx: mpsc::Sender<(String, Value)>,
) -> Result<(), String> {
    #[cfg(unix)]
    if let Some(warm) = warm {
        if fork.is_none() && route == Route::Cli && warm_codex_eligible(&launch) {
            return run_warm_codex_unix(launch, warm, stop, tx).await;
        }
        let thread_id =
            crate::bot_workbench::thread_of(&launch.app.read_db(), warm.task).unwrap_or_default();
        launch
            .app
            .warm_pool
            .evict_slot(&(warm.bot_id.to_owned(), thread_id));
    }
    #[cfg(not(unix))]
    let _ = warm;
    run_cold(launch, route, fork, stop, tx).await
}

fn check_scope(launch: &Launch<'_>, read_only_mode: bool) -> Result<(), &'static str> {
    if let Some(scope) = launch.scoped_desktop_profile {
        let supported = match scope {
            ScopedDesktopProfile::Api(_) => {
                launch.provider == "codex"
                    && launch.vendor.is_some()
                    && effective_access(launch.access, read_only_mode) != Access::Full
            }
            ScopedDesktopProfile::Machine { .. } => {
                machine_provider(launch.provider) && launch.vendor.is_none()
            }
        };
        if !cfg!(target_os = "macos") || !launch.team_desktop || !supported {
            return Err("个人主服务器只运行隔离的团队任务。");
        }
    }
    Ok(())
}

fn model_allowed(
    launch: &Launch<'_>,
    team_opencode: bool,
    policy: Option<&crate::hooks::Caps>,
) -> bool {
    let company = policy.filter(|caps| caps.company_models());
    let Some(vendor) = launch.vendor else {
        return !team_opencode && company.is_none();
    };
    // The company flag describes the workbench policy. An administrator's
    // personal workbench also receives the published Console catalogue.
    if vendor.company != company.is_some() {
        return false;
    }
    if !team_opencode && company.is_none() {
        return true;
    }
    let Some(model) = launch.choice.model.as_deref().filter(|id| !id.is_empty()) else {
        return false;
    };
    if vendor.key.is_empty() {
        return false;
    }
    if team_opencode
        && (vendor.id != crate::providers::OPENCODE_CONSOLE
            || launch.choice.vendor.as_deref() != Some(vendor.id.as_str())
            // A catalogue refresh can advance the version without changing the key.
            || crate::providers::company_key(launch.app, &vendor.id).as_deref() != Some(vendor.key.as_str()))
    {
        return false;
    }
    match company {
        Some(caps) => caps.allows_model(&vendor.id, model),
        None => {
            policy.is_some()
                && crate::providers::published_console_model(&launch.app.read_db(), model)
        }
    }
}

fn checked_policy(
    launch: &Launch<'_>,
    team_opencode: bool,
) -> Result<Option<std::sync::Arc<crate::hooks::Caps>>, &'static str> {
    let team_policy = launch.app.hooks.policy().launch_policy(launch.app)?;
    if !model_allowed(launch, team_opencode, team_policy.as_deref()) {
        return Err(crate::providers::COMPANY_MODEL_REQUIRED);
    }
    if launch.app.hooks.test() {
        return Err("Engines never start in unit tests");
    }
    Ok(team_policy)
}

fn cap_access(
    launch: &mut Launch<'_>,
    team_opencode: bool,
    read_only_mode: bool,
) -> Result<Access, &'static str> {
    let mut capped_access = launch.app.hooks.policy().capped(launch.app, launch.access);
    if team_opencode {
        capped_access = capped_access.min(Access::Workspace);
    }
    launch.access = effective_access(capped_access, read_only_mode);
    check_launch_mode(
        launch.provider,
        capped_access,
        launch.vendor.is_some(),
        launch.review,
        read_only_mode,
    )?;
    Ok(capped_access)
}

fn checked_vault_root(data: &Path, project: &Path) -> Result<PathBuf, &'static str> {
    let vault_root = local_vault_root(data).map_err(|_| "保险箱暂不可用")?;
    if project.starts_with(&vault_root) {
        return Err("保险箱暂不可用");
    }
    Ok(vault_root)
}

// Made the first time a Bot of the owner's own runs; never in the team Bots' workbench,
// whose Bots belong to different scopes.
fn shared_project(launch: &Launch<'_>) -> Option<PathBuf> {
    if launch.review || launch.scoped_desktop_profile.is_some() || launch.app.shared() {
        return None;
    }
    let path = crate::space::root::projects(&launch.workspaces.canonicalize().ok()?)?;
    crate::service::private_dir(std::fs::DirBuilder::new().recursive(true))
        .create(&path)
        .ok()?;
    // A Bot that swapped the folder for a link would open wherever it points to all.
    if !std::fs::symlink_metadata(&path).ok()?.is_dir() {
        return None;
    }
    path.canonicalize().ok()
}

impl Walls {
    fn sandbox_shares(&self, write_project: bool, isolated: bool) -> Vec<&Path> {
        if write_project {
            self.writable().map(PathBuf::as_path).collect()
        } else if isolated {
            // The isolated home hides even the owner's shared projects. Re-expose them read-only.
            self.shared.as_deref().into_iter().collect()
        } else {
            Vec::new()
        }
    }

    async fn prepare(
        &mut self,
        launch: &Launch<'_>,
        project: &Path,
        vault_root: Option<&Path>,
        vault_boundary: Option<local_vault::Boundary>,
        asks: bool,
        use_api_bridge: bool,
    ) -> Result<(), String> {
        if crate::isolate_workspaces() && launch.run.is_none() {
            let home = launch.profile.cli_home();
            let data = launch.data.canonicalize().map_err(|_| PROJECT_MISSING)?;
            let bots = launch
                .workspaces
                .canonicalize()
                .map_err(|_| PROJECT_MISSING)?;
            if !vault_boundary.is_some_and(local_vault::Boundary::is_bubblewrap)
                || !home.is_absolute()
                || home.canonicalize().ok().as_deref() != Some(home)
                || !data.starts_with(home)
                || !bots.starts_with(home)
                || bots.starts_with(project)
                || data.starts_with(project)
                || project.starts_with(&data)
                || (project.starts_with(&bots) && launch.managed_project != Some(project))
            {
                return Err("Cannot isolate this workspace".into());
            }
        }
        // Antigravity uses the normal per-project OS boundary on both kinds of Mac.
        if launch.scoped_desktop_profile.is_none() || launch.provider == "antigravity" {
            self.paths = protected_paths(launch.data, launch.workspaces, project)?;
            (self.hosts, self.deployment_hosts) = tokio::join!(
                owner_hosts(
                    launch
                        .origins
                        .iter()
                        .filter(|origin| !origin.starts_with("ssh://"))
                ),
                owner_hosts(
                    launch
                        .origins
                        .iter()
                        .filter(|origin| origin.starts_with("ssh://"))
                )
            );
            self.hosts.extend(self.deployment_hosts.iter().cloned());
            self.hosts.sort_unstable();
            self.hosts.dedup();
        } else if use_api_bridge {
            self.paths = scoped_api_bridge_hidden_paths(
                launch.data,
                launch.workspaces,
                project,
                launch.profile,
            )?;
        }
        self.offline = launch.scoped_desktop_profile.is_some() && launch.access != Access::Full;
        // Only an inherited boundary can keep protecting the vault if the CLI leaves its own.
        self.exits = asks
            && !vault_boundary.is_some_and(|b| b.is_native() || b.is_fallback())
            && !launch.app.in_team()
            && !launch.team_desktop;
        if vault_boundary.is_some_and(local_vault::Boundary::is_fallback) {
            self.paths.retain(|p| Some(p.as_path()) != vault_root);
        } else {
            self.vault_root = vault_root.map(Path::to_owned);
        }
        self.paths.retain(|p| Some(p) != self.shared.as_ref());
        Ok(())
    }
}

fn codex_cli_args(args: &mut Vec<String>, managed_mcp: bool, direct_codex: bool) {
    args.splice(
        0..0,
        CODEX_QUIET
            .into_iter()
            .flat_map(|v| ["-c", v])
            .map(str::to_owned),
    );
    if managed_mcp {
        args.splice(
            0..0,
            ["-c", "features.skill_mcp_dependency_install=false"].map(str::to_owned),
        );
        if !direct_codex {
            args.insert(0, "--managed-mcp".into());
        }
    }
}

fn cli_model_args(
    launch: &Launch<'_>,
    args: &mut Vec<String>,
    lease: Option<&Path>,
    team_opencode: bool,
) -> Result<Option<VendorKey>, String> {
    let provider = launch.provider;
    if launch.review {
        claude_review_args(args)?;
    }
    if team_opencode {
        team_opencode_args(launch.choice, args)?;
    } else if provider == "claude"
        && launch.choice.speed.as_deref() == Some("nitro")
        && launch
            .vendor
            .is_some_and(|v| crate::api_bridge::is_openrouter(&v.base_url))
    {
        let mut adjusted = launch.choice.clone();
        if let Some(model) = adjusted.model.as_deref().filter(|m| !m.contains(':')) {
            adjusted.model = Some(format!("{model}:nitro"));
        }
        choice_args(provider, &adjusted, args);
    } else {
        choice_args(provider, launch.choice, args);
    }
    let Some(vendor) = launch.vendor else {
        if provider == "gemini" {
            return Err(crate::providers::GEMINI_SOURCE_REQUIRED.into());
        }
        return Ok(None);
    };
    let path = lease
        .ok_or("A vendor needs the bot's lease")?
        .with_extension("key");
    vendor_args(provider, vendor, &path, args);
    if cfg!(windows) || provider == "gemini" {
        Ok(None)
    } else {
        Ok(Some(VendorKey::write(
            path,
            &vendor.key,
            launch.run.is_some(),
        )?))
    }
}

fn configure_environment(
    command: &mut Command,
    scoped_desktop: Option<ScopedDesktopProfile<'_>>,
) -> Result<(), &'static str> {
    remove_private_env(command);
    match scoped_desktop {
        Some(ScopedDesktopProfile::Api(profile)) => {
            let path = crate::service::resolved_path().ok_or("Cannot locate the Codex command")?;
            command
                .env_clear()
                .env("PATH", path)
                .env("HOME", profile)
                .env("CODEX_HOME", profile);
        }
        Some(ScopedDesktopProfile::Machine { profile, .. }) => {
            crate::providers::machine_cli_environment(command, profile);
        }
        None => {}
    }
    command.env_remove(crate::hooks::TEAM_RUN_VAULT_ENV);
    Ok(())
}

#[cfg(unix)]
async fn run_warm_codex_unix(
    mut launch: Launch<'_>,
    warm: WarmTurn<'_>,
    mut stop: watch::Receiver<bool>,
    tx: mpsc::Sender<(String, Value)>,
) -> Result<(), String> {
    let auth = TurnAuth::for_launch(&launch);
    let plan_mode = launch.plan_mode;
    let read_only_mode = launch.plan_mode || launch.compact_mode;
    let scoped_desktop = launch.scoped_desktop_profile;
    check_scope(&launch, read_only_mode)?;
    let managed_mcp = managed_mcp(launch.app, launch.team_desktop);
    let team_policy = checked_policy(&launch, false)?;
    let capped_access = cap_access(&mut launch, false, read_only_mode)?;
    if let Some(id) = launch.resume_id {
        if !valid_session_id(id) {
            return Err("Invalid native session ID".into());
        }
    }
    let project = allowed_project(launch.project)?;
    let mut prompt = Cow::Borrowed(launch.prompt);
    if plan_mode && !prompt.contains("<plan_mode>") {
        prompt = Cow::Owned(format!("{PLAN_MODE_PROMPT}\n\n{prompt}"));
    }
    if let Some(directory) = launch.connector_directory {
        prompt = Cow::Owned(format!("{directory}\n\n{prompt}"));
    }
    let vault_root = checked_vault_root(launch.data, &project)?;
    let cli_path = launch.app.hooks.execution().cli_path(launch.app);
    let vault_boundary = local_vault::resolve_boundary(
        true,
        "codex",
        "codex",
        cli_path.as_deref(),
        launch.access,
        false,
        allows_os_fallback(&launch),
    )
    .await?;
    if vault_boundary.is_some() {
        prepare_local_vault_root(&vault_root).map_err(|_| "保险箱暂不可用")?;
    }
    let asks = asks_permission_with_lease(
        launch.access,
        false,
        true,
        crate::approvals::permission::in_tools(warm.tools),
    );
    let mut walls = Walls {
        shared: shared_project(&launch),
        managed_network: managed_mcp,
        ..Default::default()
    };
    walls
        .prepare(
            &launch,
            &project,
            Some(&vault_root),
            vault_boundary,
            asks,
            false,
        )
        .await?;
    let sandbox = match scoped_desktop {
        Some(ScopedDesktopProfile::Api(profile)) => {
            scoped_codex_profile(launch.access, &project, Some(profile), &walls)
        }
        None => wall_args_for_mode(launch.app, "codex", capped_access, read_only_mode, &walls),
        Some(ScopedDesktopProfile::Machine { .. }) => unreachable!("hard-bypassed above"),
    };
    let thread_id =
        crate::bot_workbench::thread_of(&launch.app.read_db(), warm.task).unwrap_or_default();
    let pool = &launch.app.warm_pool;
    let slot = (warm.bot_id.to_owned(), thread_id.clone());
    let Some(executable_path) = crate::readiness::executable_on_path("codex", cli_path.as_deref())
    else {
        pool.evict_slot(&slot);
        return run_cold(launch, Route::Cli, None, stop, tx).await;
    };
    let Some(executable_id) = warm_pool::executable_identity(&executable_path) else {
        pool.evict_slot(&slot);
        return run_cold(launch, Route::Cli, None, stop, tx).await;
    };
    let configure_env = |command: &mut Command| -> Result<(), &'static str> {
        configure_environment(command, scoped_desktop)?;
        computer_cli(command, &launch);
        Ok(())
    };
    let mut env_probe = crate::service::tokio_command(&executable_path);
    configure_env(&mut env_probe)?;
    let env_hash = warm_pool::hash_command_env(&env_probe, scoped_desktop.is_some());
    let approval_policy = if launch.access != Access::Full && asks && walls.exits {
        "on-request".to_owned()
    } else {
        "never".to_owned()
    };
    let warm_key = warm_pool::WarmKey {
        provider: "codex".into(),
        bot_id: warm.bot_id.to_owned(),
        thread_id,
        project: project.clone(),
        executable_id,
        effective_access: launch.access,
        plan_mode,
        compact_mode: launch.compact_mode,
        approval_policy,
        managed_mcp,
        team_desktop: launch.team_desktop,
        scoped_api_profile: match scoped_desktop {
            Some(ScopedDesktopProfile::Api(profile)) => Some(
                profile
                    .canonicalize()
                    .unwrap_or_else(|_| profile.to_path_buf()),
            ),
            _ => None,
        },
        choice: (
            launch.choice.model.clone(),
            launch.choice.effort.clone(),
            launch.choice.speed.clone(),
        ),
        vendor_hash: launch.vendor.map(warm_pool::hash_vendor),
        walls_hash: warm_pool::hash_walls(&walls, &sandbox, vault_boundary),
        tools_schema_hash: warm_pool::hash_tools_schema(warm.tools),
        env_hash,
        team_policy_epoch: warm_pool::team_policy_epoch(team_policy.as_ref()),
        workspace_digest: warm_pool::workspace_digest(&project),
    };
    if *stop.borrow() {
        return Err(STOPPED.into());
    }
    let mut codex = Some(match pool.checkout(&slot, &warm_key, launch.resume_id) {
        Some(existing) => existing,
        None => {
            let warm_lease =
                crate::tool_proxy::WarmToolLease::start(&launch.data.join("leases")).await?;
            let own = own_program(&launch)?;
            let (_, mut args) =
                adapter_with_plan("codex", "", launch.resume_id, capped_access, read_only_mode)?;
            codex_cli_args(&mut args, managed_mcp, false);
            args.splice(0..0, sandbox);
            if asks {
                ask_args("codex", walls.exits, &mut args);
            }
            let vendor_key =
                cli_model_args(&launch, &mut args, Some(warm_lease.lease_path()), false)?;
            args.splice(0..0, mcp_args("codex", &own, warm_lease.lease_path())?);
            let (program, boundary) = local_vault::command(
                vault_boundary,
                executable_path,
                Some(vault_root.as_path()),
                None,
                None,
                os_sandbox_writes(
                    &launch,
                    "codex",
                    vault_boundary,
                    &project,
                    &walls,
                    Some(warm_lease.lease_path()),
                    vendor_key.as_ref(),
                    None,
                    None,
                ),
            )?;
            let mut command = Command::from(
                unsandboxed(launch.app, &program)
                    .map_err(|error| format!("Cannot prepare this workload: {error}"))?,
            );
            command.args(boundary);
            configure_env(&mut command)?;
            launch
                .app
                .hooks
                .policy()
                .with_policy(launch.app, team_policy.as_ref(), || {
                    crate::codex_bridge::WarmCodex::spawn(
                        command, &args, &project, warm_lease, vendor_key,
                    )
                })
                .ok_or(crate::hooks::TEAM_POLICY_CHANGED)??
        }
    });
    let kind = if launch.team_desktop {
        "desktop"
    } else {
        "local"
    };
    let _ = tx
        .send((
            EXECUTION.into(),
            json!({
                "node": {"kind": kind},
                "access": launch.access.as_str(),
                "workspace_read_only": false,
                "network": command_network("codex", launch.access, walls.offline),
                "sudo": false,
            }),
        ))
        .await;
    // Turn-scoped caffeinate: never tied to the warm PID, always killed when this turn ends.
    let _awake = KeepAwake(if cfg!(target_os = "macos") && launch.keep_awake {
        Command::new("caffeinate")
            .arg("-i")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()
    } else {
        None
    });
    let redact: Vec<String> = launch
        .redact
        .into_iter()
        .chain(launch.vendor.map(|v| v.key.clone()))
        .chain([codex.as_ref().unwrap().lease_token().to_owned()])
        .filter(|s| !s.is_empty())
        .collect();
    let (out_writer, out_reader) = tokio::io::duplex(64 * 1024);
    let (err_writer, err_reader) = tokio::io::duplex(64 * 1024);
    let out_task = tokio::spawn(pump(
        out_reader,
        "output",
        tx.clone(),
        "codex".into(),
        redact.clone(),
        None,
    ));
    let err_task = tokio::spawn(pump(
        err_reader,
        "stderr",
        tx.clone(),
        "codex".into(),
        redact,
        None,
    ));
    let turn_result = codex
        .as_mut()
        .unwrap()
        .run_turn(
            &prompt,
            warm.tools.clone(),
            warm.execute.clone(),
            &mut stop,
            launch
                .app
                .hooks
                .policy()
                .policy_changed(launch.app, team_policy),
            out_writer,
            err_writer,
        )
        .await;
    drop(_awake);
    drop(tx);
    let turn_outcome = match turn_result {
        Ok(()) => Ok(()),
        Err(crate::codex_bridge::TurnError::Stopped) => Err(STOPPED.to_owned()),
        Err(crate::codex_bridge::TurnError::PolicyChanged) => {
            Err(crate::hooks::TEAM_POLICY_CHANGED.to_owned())
        }
        Err(crate::codex_bridge::TurnError::RunLimit) => {
            Err("Runner exceeded the 12 hour execution limit".to_owned())
        }
        Err(crate::codex_bridge::TurnError::TurnFailed) => Err(
            "CLI did not emit a successful terminal result; inspect persisted events".to_owned(),
        ),
        Err(crate::codex_bridge::TurnError::Closed(msg))
        | Err(crate::codex_bridge::TurnError::Io(msg)) => Err(msg),
    };
    if turn_outcome.is_err() {
        drop(codex.take());
    }
    let reusable = finish_streams(out_task, err_task, turn_outcome, auth).await?;
    if reusable && !*stop.borrow() {
        if let Some(mut codex) = codex.take() {
            if codex.is_alive() {
                pool.checkin(slot, warm_key, codex);
            }
        }
    }
    Ok(())
}

/// Cuts the session `args` resume when `fork` asks for it, on Claude Code `CLAUDE_CUT_MIN` or
/// newer only. Returns whether the run waits for the model to answer before it takes follow-ups.
async fn cut_args(
    args: &mut Vec<String>,
    resume: Option<&str>,
    fork: Option<(&str, &str)>,
    binary: &str,
    cli_path: Option<&std::ffi::OsStr>,
) -> Result<bool, String> {
    let Some((at, id)) = fork else {
        return Ok(false);
    };
    let resume = resume.ok_or(FORK_REFUSED)?;
    local_vault::check_native_executable(Path::new(binary), CLAUDE_CUT_MIN, cli_path)
        .await
        .map_err(|_| FORK_REFUSED)?;
    command::fork_at(args, resume, at, id)?;
    Ok(true)
}

/// Whether an in-place compaction turn should keep the Bot's own capped access tier
/// instead of downgrading to `Access::ReadOnly`, because this provider/environment
/// has no wall for read-only mode (while explicit `plan_mode` still fails closed). The CLI is
/// still told to only read (`cli_read_only`).
fn compact_keeps_bot_access(launch: &Launch<'_>) -> bool {
    if !launch.compact_mode || launch.plan_mode {
        return false;
    }
    if cfg!(windows) {
        return launch.provider != "codex";
    }
    match launch.provider {
        "antigravity" => launch.run.is_some() || !cfg!(target_os = "macos"),
        "cursor" => launch.run.is_none(),
        _ => false,
    }
}

fn launch_read_only_mode(launch: &Launch<'_>) -> bool {
    launch.plan_mode || (launch.compact_mode && !compact_keeps_bot_access(launch))
}

/// Whether the CLI's own flags keep the turn to reading, wall or not. Antigravity has none.
fn cli_read_only(launch: &Launch<'_>) -> bool {
    launch_read_only_mode(launch) || (launch.compact_mode && launch.provider != "antigravity")
}

/// The tier the built-in API runner's wall is asked for. Windows has none below Full, so there a
/// compaction passes with the Bot's `own` tier, as on a CLI without a wall, and the runner still
/// gets only its reading tools. Plan mode keeps failing closed.
fn api_wall_access(launch: &Launch<'_>, own: Access, os: &str) -> Access {
    if os == "windows" && launch.compact_mode && !launch.plan_mode {
        own
    } else {
        launch.access
    }
}

/// Whether a compaction could still write, on the Bot's engine or a backup it may go to: such a
/// turn gets a checkpoint, like any other that can.
pub(crate) fn compact_can_write(launch: &Launch<'_>, backup: &[String]) -> bool {
    launch.compact_mode
        && launch.access != Access::ReadOnly
        && std::iter::once(launch.provider)
            .chain(backup.iter().map(String::as_str))
            .any(|provider| {
                !cli_read_only(&Launch {
                    provider,
                    ..launch.clone()
                })
            })
}

/// A Bot's turn outside a sandbox. A team's never runs there.
fn unsandboxed(a: &crate::App, program: &Path) -> std::io::Result<std::process::Command> {
    if a.in_team() {
        return Err(std::io::Error::other("A team's turns run in sandboxes"));
    }
    Ok(crate::service::command(program))
}

async fn run_cold(
    mut launch: Launch<'_>,
    route: Route,
    fork: Option<(&str, &str)>,
    mut stop: watch::Receiver<bool>,
    tx: mpsc::Sender<(String, Value)>,
) -> Result<(), String> {
    let provider = launch.provider;
    let auth = TurnAuth::for_launch(&launch);
    let team_opencode = launch.team_opencode();
    // Resolve the path only after selecting the transport for this attempt.
    // The built-in bridges receive the capability through one-shot stdin.
    let lease_file = match (route, launch.lease) {
        (Route::Cli, Some(lease)) => Some(
            lease
                .cli_file(launch.app)
                .await
                .map_err(crate::tool_proxy::lease_error)?,
        ),
        (_, lease) => lease.and_then(|lease| lease.file()),
    };
    let plan_mode = launch.plan_mode;
    let read_only_mode = launch_read_only_mode(&launch);
    let cli_read_only = cli_read_only(&launch);
    let scoped_desktop = launch.scoped_desktop_profile;
    let machine_profile = match scoped_desktop {
        Some(ScopedDesktopProfile::Machine { profile, .. }) => Some(profile),
        _ => None,
    };
    // Without its cut the session would still hold the turns it leaves out, so a fork runs only
    // on this computer's own Claude Code, in a session of the owner's.
    if fork.is_some()
        && !(provider == "claude"
            && route == Route::Cli
            && launch.resume_id.is_some()
            && machine_profile.is_none()
            && launch.run.is_none()
            && !launch.review)
    {
        return Err(FORK_REFUSED.into());
    }
    check_scope(&launch, read_only_mode)?;
    let managed_mcp = managed_mcp(launch.app, launch.team_desktop);
    let team_policy = checked_policy(&launch, team_opencode)?;
    let capped_access = cap_access(&mut launch, team_opencode, read_only_mode)?;
    #[cfg(windows)]
    if provider == "opencode"
        && launch
            .choice
            .model
            .as_deref()
            .is_some_and(|model| model != crate::providers::WINDOWS_OPENCODE_MODEL)
    {
        return Err("Windows 上的 OpenCode 只用 DeepSeek V4.1 Flash Free".into());
    }
    // Less than its walls allow on a compaction they cannot hold.
    let cli_access = effective_access(launch.access, cli_read_only);
    let review_dir = if launch.review {
        if provider != "claude"
            || launch.access != Access::ReadOnly
            || launch.resume_id.is_some()
            || launch.lease.is_none()
        {
            return Err("A PR review needs a fresh, read-only Claude Code run".into());
        }
        Some(
            review_folder(launch.app, launch.workspaces)
                .map_err(|_| "Cannot create the isolated review workspace")?,
        )
    } else {
        None
    };
    let project = match &review_dir {
        Some(dir) => dir
            .path()
            .canonicalize()
            .map_err(|_| "Cannot locate the review workspace")?,
        None if launch.run.is_some() => PathBuf::from(launch.project),
        None => allowed_project(launch.project)?,
    };
    let (bot_read_only, home) = match launch.run {
        Some(run) => launch
            .app
            .hooks
            .execution()
            .turn_home(launch.app, run, &project, launch.access, launch.review)
            .map_err(|_| "Cannot locate the team Bot workspace")?,
        None => (false, None),
    };
    let (work, mut prompt) =
        prepare_team_work(home.as_deref(), launch.access, bot_read_only, launch.prompt);
    if team_opencode {
        prompt = Cow::Owned(format!(
            "本次 OpenCode 任务使用团队工具访问连接器和部署目标。直接执行终端命令和直接联网工具不可用。\n\n{prompt}"
        ));
    }
    if plan_mode && !prompt.contains("<plan_mode>") {
        prompt = Cow::Owned(format!("{PLAN_MODE_PROMPT}\n\n{prompt}"));
    }
    // A relay-supplied session ID must never open a personal session in the machine's CLI.
    let resume = launch.resume_id.filter(|_| machine_profile.is_none());
    let use_api_bridge = matches!(route, Route::Api(_));
    let (binary, mut args) = if use_api_bridge {
        (
            match provider {
                "codex" => "codex",
                "opencode" => "opencode",
                _ => "claude",
            },
            Vec::new(),
        )
    } else {
        adapter_with_plan(provider, &prompt, resume, capped_access, cli_read_only)?
    };
    // Here Seatbelt makes the folder read-only (`local_vault`). A team sandbox keeps the folder
    // writable, and a project's MCP plugins start commands even in agy's plan mode.
    if provider == "antigravity" && launch.access == Access::ReadOnly && launch.run.is_some() {
        return Err("团队服务器上的 Antigravity 没有只读模式，请改成工作区或完全权限。".into());
    }
    if provider == "antigravity"
        && !use_api_bridge
        && launch.scoped_desktop_profile.is_none()
        && cli_installed(launch.app, "antigravity")
        && crate::providers::antigravity_turn_signed_out(launch.app).await
    {
        TurnAuth::for_launch(&launch).report(true);
        return Err(NOT_SIGNED_IN.into());
    }
    let vault_root = if launch.run.is_none() {
        Some(checked_vault_root(launch.data, &project)?)
    } else {
        None
    };
    let keyed = !launch.vault_keys.is_empty();
    let cli_path = launch.app.hooks.execution().cli_path(launch.app);
    let wait_for_answer = cut_args(&mut args, resume, fork, binary, cli_path.as_deref()).await?;
    let vault_boundary = if use_api_bridge {
        let access = api_wall_access(&launch, capped_access, std::env::consts::OS);
        local_vault::api_bridge_boundary(vault_root.is_some(), access)?
    } else {
        local_vault::resolve_boundary(
            vault_root.is_some(),
            provider,
            binary,
            cli_path.as_deref(),
            launch.access,
            keyed,
            allows_os_fallback(&launch),
        )
        .await?
    };
    let local_bridge_sessions = prepare_local_bridge_sessions(route, &launch, &project)?;
    let local_api_sessions = use_api_bridge
        .then(|| local_bridge_sessions.clone())
        .flatten();
    let gemini_sessions = (route == Route::Gemini)
        .then_some(local_bridge_sessions)
        .flatten();
    if let Some(root) = vault_root
        .as_deref()
        .filter(|_| vault_boundary.is_some() || keyed)
    {
        // Pin the empty root before even a keyless turn starts. The rule covers keys staged later.
        prepare_local_vault_root(root).map_err(|_| "保险箱暂不可用")?;
    }
    // The run's tools hold the card it asks on (`main::turn_tools`). Never pass
    // `--permission-prompt-tool` unless the lease actually exposes `permission_prompt`.
    let asks = asks_permission_with_lease(
        launch.access,
        launch.review,
        launch.lease.is_some(),
        launch
            .lease
            .is_some_and(|lease| lease.has_permission_prompt()),
    );
    #[cfg(unix)]
    let cursor_executable = if provider == "cursor" {
        let path = launch.app.hooks.execution().cli_path(launch.app);
        Some(
            crate::readiness::executable_on_path(binary, path.as_deref())
                .and_then(|path| std::path::absolute(path).ok())
                .ok_or_else(|| {
                    launch_error(binary, &std::io::Error::from(std::io::ErrorKind::NotFound))
                })?,
        )
    } else {
        None
    };
    let direct_codex = machine_profile.is_some();
    if provider == "codex" && !use_api_bridge {
        codex_cli_args(&mut args, managed_mcp, direct_codex);
    }
    let shared = shared_project(&launch);
    let vault_run = vault_root
        .as_deref()
        .filter(|_| !launch.vault_keys.is_empty())
        .map(tempfile::tempdir_in)
        .transpose()
        .map_err(|_| "保险箱暂不可用")?;
    let vault = vault_run
        .as_ref()
        .map(|folder| folder.path().join(crate::hooks::TEAM_RUN_VAULT));
    let vault_view = match &vault {
        Some(_) => vault_view(provider, vault_boundary).map_err(|_| "保险箱暂不可用")?,
        None => None,
    };
    let visible_vault = vault_view
        .as_ref()
        .map(|view| view.path())
        .or(vault.as_deref());
    let machine_vault_data = if provider == "claude"
        && launch.access == Access::ReadOnly
        && vault_boundary == Some(local_vault::Boundary::Seatbelt)
    {
        machine_profile
            .zip(vault.as_deref())
            .zip(vault_root.as_deref().and_then(Path::parent))
            .filter(|((profile, _), data)| {
                // The normal machine login and workspace are outside server data.
                !project.starts_with(data) && !profile.home.starts_with(data)
            })
            .zip(lease_file)
            .map(|((_, data), lease)| {
                let lease = lease
                    .canonicalize()
                    .map_err(|_| "Cannot locate the tool lease")?;
                if lease.parent() != Some(data.join("leases").as_path()) || !lease.is_file() {
                    return Err("Invalid machine tool lease");
                }
                Ok((data.to_path_buf(), lease))
            })
            .transpose()?
    } else {
        None
    };
    let mut walls = Walls {
        shared,
        managed_network: managed_mcp,
        attachments: home
            .as_ref()
            .map(|home| home.join(crate::attachments::ATTACHMENTS)),
        work,
        vault: visible_vault.map(Path::to_owned),
        ..Default::default()
    };
    walls
        .prepare(
            &launch,
            &project,
            vault_root.as_deref(),
            vault_boundary,
            asks,
            use_api_bridge,
        )
        .await?;
    if launch.review {
        walls.paths.extend(owner_homes(&project, &launch));
        walls.offline = true;
    }
    let open_network = vault_boundary.is_some_and(local_vault::Boundary::is_bubblewrap);
    // The built-in runners have no network rule for their commands.
    walls.offline |= open_network && (use_api_bridge || provider == "gemini");
    let mut settings = None;
    let mut bridge_stdin: Option<String> = None;
    #[cfg(unix)]
    let mut cursor_plugin = None;
    #[cfg(unix)]
    let mut antigravity_config = None;
    let vendor_key;
    let piped;
    let live_claude =
        if provider == "claude" && !use_api_bridge && !launch.review && !launch.compact_mode {
            launch
                .lease
                .map(|lease| lease.config())
                .filter(|config| config.validate().is_ok())
                .cloned()
        } else {
            None
        };
    let program = if let Route::Api(protocol) = route {
        let vendor = launch.vendor.expect("api bridge requires vendor");
        let raw_model = launch
            .choice
            .model
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .ok_or("No model selected for API vendor")?;
        let model = if provider == "opencode" {
            raw_model.strip_prefix("opencode/").unwrap_or(raw_model)
        } else {
            raw_model
        };
        if let Some(directory) = launch
            .connector_directory
            .filter(|_| launch.lease.is_some())
        {
            prompt = Cow::Owned(format!("{directory}\n\n{prompt}"));
        }
        // Built-in api-bridge receives prompt, credential, and tool lease over one-shot stdin so
        // secrets never appear in argv, process env, or sandbox-readable key/lease files.
        vendor_key = None;
        let credential = (!vendor.key.is_empty()).then(|| vendor.key.clone());
        bridge_stdin = Some(prepare_bridge_launch(
            &launch,
            model,
            &prompt,
            credential,
            crate::api_bridge::LAUNCH_ENVELOPE_PREFIX,
            "API",
        )?);
        let blocked_ports = loopback_ports(launch.origins);
        crate::api_bridge::validate_loopback_target(&vendor.base_url, &blocked_ports)?;
        args = vec![
            "api-bridge".to_owned(),
            "--protocol".to_owned(),
            protocol.as_str().to_owned(),
            "--base-url".to_owned(),
            vendor.base_url.clone(),
            "--model".to_owned(),
            model.to_owned(),
            "--access".to_owned(),
            cli_access.as_str().to_owned(),
        ];
        for fallback in vendor.protocols.iter().skip(1) {
            args.extend([
                "--fallback-protocol".to_owned(),
                fallback.as_str().to_owned(),
            ]);
        }
        let ports = blocked_ports
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(",");
        args.extend(["--blocked-loopback-ports".to_owned(), ports]);
        if (walls.offline && launch.access != Access::Full) || team_opencode {
            args.push("--offline-commands".to_owned());
        }
        if launch.review {
            args.push("--no-builtin-tools".to_owned());
        }
        if let Some(effort) = launch.choice.effort.as_deref() {
            args.extend(["--effort".to_owned(), effort.to_owned()]);
        }
        if let Some(speed) = launch.choice.speed.as_deref() {
            args.extend(["--speed".to_owned(), speed.to_owned()]);
        }
        if let Some(id) = resume {
            if !valid_session_id(id) {
                return Err("Invalid native session ID".into());
            }
            args.extend(["--resume".to_owned(), id.to_owned()]);
        }
        if let Some(dir) = &local_api_sessions {
            args.extend([
                "--sessions-dir".to_owned(),
                dir.to_string_lossy().into_owned(),
            ]);
        }
        // Windows always pipes stdin via `windows::start` (post-Job-Object).
        piped = if cfg!(windows) {
            None
        } else {
            bridge_stdin.clone()
        };
        if *stop.borrow() {
            return Err(STOPPED.into());
        }
        own_program(&launch)?
    } else {
        if provider == "claude" {
            configure_claude_setting_sources(&mut args, vault_boundary, owners_own(&launch))?;
        }
        let sandbox = match scoped_desktop {
            Some(ScopedDesktopProfile::Api(profile)) => {
                scoped_codex_profile(launch.access, &project, Some(profile), &walls)
            }
            Some(ScopedDesktopProfile::Machine { profile, .. }) if provider == "claude" => {
                claude_machine_args(
                    launch.app,
                    launch.access,
                    launch.data,
                    profile,
                    &mut args,
                    &walls,
                    machine_vault_data.as_ref().map(|(data, _)| data.as_path()),
                )?
            }
            Some(ScopedDesktopProfile::Machine {
                codex_auth_store, ..
            }) if provider == "codex" => {
                let store = codex_auth_store.ok_or("无法确认这台 Mac 的 Codex 订阅登录。")?;
                codex_machine_args(launch.access, &project, &mut args, store, &walls)?
            }
            Some(ScopedDesktopProfile::Machine { .. }) | None => {
                wall_args_for_mode(launch.app, provider, capped_access, cli_read_only, &walls)
            }
        };
        args.splice(0..0, sandbox);
        if asks {
            ask_args(provider, walls.exits, &mut args);
        }
        vendor_key = cli_model_args(&launch, &mut args, lease_file, team_opencode)?;
        if let Some(dir) = &gemini_sessions {
            args.splice(
                0..0,
                ["--sessions-dir".into(), dir.to_string_lossy().into_owned()],
            );
        }
        let mut connector_directory = launch.connector_directory;
        if let Some(lease) = lease_file {
            let executable = own_program(&launch)?;
            args.splice(0..0, mcp_args(provider, &executable, lease)?);
            {
                let mut notice = None;
                // Known limit: Cursor's plugin and Antigravity's workspace config are written with
                // Unix permissions only, so on Windows these two run without Genmubot's tools.
                #[cfg(windows)]
                if provider == "cursor"
                    || (provider == "antigravity"
                        && launch.managed_project == Some(project.as_path()))
                {
                    notice = Some("windows_tools_unavailable");
                }
                #[cfg(unix)]
                if let Some(agent) = &cursor_executable {
                    if cursor_supports_plugins(launch.app, agent).await {
                        cursor_plugin = Some(cursor_mcp_plugin(
                            &mut args,
                            &executable,
                            lease,
                            launch.run.is_some(),
                        )?);
                        walls.plugin = cursor_plugin.as_ref().map(|dir| dir.path().to_owned());
                    } else {
                        notice = Some("cursor_plugin_unavailable");
                    }
                } else if provider == "antigravity"
                    && launch.managed_project == Some(project.as_path())
                {
                    match antigravity_mcp_config(&project, &executable, lease, launch.run.is_some())
                    {
                        Ok(config) => antigravity_config = Some(config),
                        Err(reason) => {
                            eprintln!("{reason}");
                            notice = Some("antigravity_config_unavailable");
                        }
                    }
                }
                if let Some(reason) = notice {
                    connector_directory = None;
                    // Both adapters place the prompt last. Keep their separators and the resume ID.
                    let note = "（本次运行无法使用 Genmubot 工具或弹出安全输入框。请勿让用户在聊天里或终端输入密钥，也不要修改项目或全局的凭据配置。）";
                    if let Some(argument) = args.last_mut() {
                        *argument = if provider == "antigravity" {
                            format!("--prompt={note}\n\n{prompt}")
                        } else {
                            format!("{note}\n\n{prompt}")
                        };
                    }
                    let _ = tx
                        .send(("runner_notice".into(), json!({"reason":reason})))
                        .await;
                }
            }
        }
        if let Some(directory) = connector_directory.filter(|_| launch.lease.is_some()) {
            prompt = Cow::Owned(format!("{directory}\n\n{prompt}"));
            if provider == "antigravity" {
                *args.last_mut().expect("Antigravity prompt") = format!("--prompt={prompt}");
            } else if provider != "gemini"
                && !(cfg!(windows) && matches!(provider, "opencode" | "claude"))
            {
                *args.last_mut().expect("CLI prompt") = prompt.to_string();
            }
        }
        // Built-in gemini-bridge receives prompt, credential, and tool lease over one-shot stdin so
        // secrets never appear in argv, process env, or sandbox-readable key/lease files.
        if provider == "gemini" {
            let vendor = launch
                .vendor
                .ok_or(crate::providers::GEMINI_SOURCE_REQUIRED)?;
            bridge_stdin = Some(prepare_bridge_launch(
                &launch,
                launch.choice.model.as_deref().unwrap_or_default(),
                &prompt,
                Some(vendor.key.clone()),
                crate::gemini_bridge::LAUNCH_ENVELOPE_PREFIX,
                "Gemini",
            )?);
        }
        // Windows always pipes stdin (`windows::start`). Built-in gemini-bridge always reads stdin.
        piped = if live_claude.is_some() {
            let initial = if cfg!(windows) {
                prompt.to_string()
            } else {
                let initial = args.pop().ok_or("Missing Claude input")?;
                if args.pop().as_deref() != Some("--") {
                    return Err("Missing Claude prompt separator".into());
                }
                initial
            };
            args.extend(
                ["--input-format", "stream-json", "--replay-user-messages"].map(str::to_owned),
            );
            Some(initial)
        } else if cfg!(windows) {
            None
        } else if let Some(payload) = bridge_stdin.as_ref() {
            Some(payload.clone())
        } else {
            pipe_prompt(provider, provider == "codex" && !direct_codex, &mut args)
        };
        if provider == "opencode" {
            let executable = own_program(&launch)?;
            let mcp = lease_file
                .map(|lease| mcp_command(&executable, lease))
                .transpose()?;
            let config = if team_opencode {
                team_opencode_config(
                    launch.access,
                    &walls,
                    mcp.ok_or("OpenCode requires this team's tool lease")?,
                    vendor_key
                        .as_ref()
                        .ok_or(crate::providers::COMPANY_MODEL_REQUIRED)?
                        .0
                        .as_path(),
                )
            } else {
                opencode_config_for_mode(
                    capped_access,
                    cli_read_only,
                    open_network,
                    mcp,
                    launch
                        .vendor
                        .map(|vendor| vendor.id.as_str())
                        .zip(vendor_key.as_ref().map(|key| key.0.as_path())),
                )
            }
            .to_string();
            settings = Some(("OPENCODE_CONFIG_CONTENT", config));
            // Every other flag belongs to `run`, so it goes in front of them all.
            args.insert(0, "run".into());
        }
        if *stop.borrow() {
            return Err(STOPPED.into());
        }
        // Native exec can skip personal configuration while using the existing Codex sign-in.
        // Other runs use the bridge to stream from the app server.
        let resolved = if team_opencode {
            PathBuf::from(crate::hooks::TEAM_OPENCODE_BINARY)
        } else if provider == "gemini" {
            args.insert(0, "gemini-bridge".into());
            own_program(&launch)?
        } else if provider == "codex" && !direct_codex {
            #[cfg(windows)]
            if let Some(prompt) = args.last_mut() {
                // The owned stdin pipe avoids CreateProcessW's command-line length limit.
                prompt.clear();
            }
            args.insert(0, "codex-bridge".into());
            own_program(&launch)?
        } else if cfg!(windows)
            && matches!(provider, "opencode" | "claude" | "cursor" | "antigravity")
        {
            args.insert(0, format!("{provider}-bridge"));
            std::env::current_exe().map_err(|_| "Cannot locate the native CLI bridge")?
        } else {
            PathBuf::from(binary)
        };
        #[cfg(unix)]
        let resolved = cursor_executable.unwrap_or(resolved);
        resolved
    };
    let (command, workspace_read_only, sudo) = match launch.run {
        #[cfg(unix)]
        Some(run) => launch.app.hooks.execution().turn_command(
            launch.app,
            run,
            program.as_ref(),
            &project,
            launch.access,
            launch.review,
        ),
        #[cfg(not(unix))]
        Some(_) => return Err("Team sandboxes are unavailable on this platform".into()),
        None => {
            let (program, boundary) = local_vault::command(
                vault_boundary,
                program,
                vault_root.as_deref(),
                vault.as_deref().zip(visible_vault),
                machine_vault_data
                    .as_ref()
                    .map(|(data, lease)| (data.as_path(), lease.as_path())),
                os_sandbox_writes(
                    &launch,
                    provider,
                    vault_boundary,
                    &project,
                    &walls,
                    lease_file,
                    vendor_key.as_ref(),
                    local_api_sessions.as_deref(),
                    gemini_sessions.as_deref(),
                ),
            )?;
            unsandboxed(launch.app, &program).map(|mut command| {
                command.args(boundary);
                (command, false, false)
            })
        }
    }
    .map_err(|error| format!("Cannot prepare this workload: {error}"))?;
    let mut command = Command::from(command);
    append_sandbox_bridge_sessions(
        route,
        &launch,
        &project,
        &command,
        home.as_deref(),
        &mut args,
    );
    command
        .args(args)
        .envs(settings)
        .current_dir(project)
        .stdin(if piped.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    configure_environment(&mut command, scoped_desktop)?;
    skip_opencode_project_config(&mut command, provider, open_network);
    if team_opencode {
        let input = lease_file
            .and_then(Path::parent)
            .ok_or("OpenCode requires this team's tool lease")?;
        let output = input
            .parent()
            .ok_or("OpenCode requires this team's sealed run folder")?
            .join("out");
        command
            .env("OPENCODE_DISABLE_PROJECT_CONFIG", "1")
            .env("OPENCODE_DISABLE_CLAUDE_CODE", "1")
            .env("XDG_CONFIG_HOME", output.join("opencode-config"))
            .env("XDG_CACHE_HOME", output.join("opencode-cache"))
            .env("XDG_STATE_HOME", output.join("opencode-state"));
        let home = command
            .as_std()
            .get_envs()
            .find_map(|(name, value)| (name == "HOME").then_some(value).flatten())
            .ok_or("OpenCode requires the sandbox's home directory")?;
        let company_data = Path::new(home).join(".company-opencode");
        command.env("XDG_DATA_HOME", company_data);
    }
    if let Some((source, visible)) = vault.as_deref().zip(visible_vault) {
        crate::vault::stage_keys(source, &launch.vault_keys, false)
            .map_err(|_| "保险箱暂不可用")?;
        command.env(crate::hooks::TEAM_RUN_VAULT_ENV, visible);
    }
    #[cfg(windows)]
    if !use_api_bridge {
        if provider == "claude" {
            crate::readiness::configure_windows_claude(&mut command, launch.profile);
        }
        if let ("opencode", Some(executable)) = (provider, crate::readiness::windows_opencode()) {
            crate::readiness::configure_windows_opencode(&mut command, launch.profile, &executable);
        }
        if matches!(provider, "cursor" | "antigravity")
            || (provider == "codex" && launch.vendor.is_none())
        {
            // The same home as their sign-in in the setup worker (`cli_setup::windows::command`).
            command
                .env("HOME", launch.profile.cli_home())
                .env("USERPROFILE", launch.profile.cli_home());
        }
        if provider == "codex" {
            command.env("CODEX_HOME", &launch.profile.codex);
            if let Some(vendor) = launch.vendor {
                windows_vendor_environment(
                    &mut command,
                    vendor,
                    lease_file.ok_or("A vendor needs the bot's lease")?,
                )?;
            }
        }
        if let (Some(vendor), "claude") = (launch.vendor, provider) {
            windows_claude_vendor_environment(
                &mut command,
                vendor,
                lease_file.ok_or("A vendor needs the bot's lease")?,
            )?;
        }
    }
    #[cfg(not(windows))]
    if !use_api_bridge {
        computer_cli(&mut command, &launch);
    }
    if !use_api_bridge {
        claude_vendor_environment(&mut command, &launch, vendor_key.as_ref());
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.as_std_mut().process_group(0);
    }
    #[cfg(windows)]
    command
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
        .stdin(Stdio::piped());
    let mut child = launch
        .app
        .hooks
        .policy()
        .with_policy(launch.app, team_policy.as_ref(), || command.spawn())
        .ok_or(crate::hooks::TEAM_POLICY_CHANGED)?
        .map_err(|error| launch_error(binary, &error))?;
    #[cfg(unix)]
    let process_tree = ProcessTreeGuard(ProcessGroupGuard(child.id()));
    #[cfg(windows)]
    let process_tree = if live_claude.is_some() {
        let (job, stdin) = windows::start_setup(&mut child)
            .await
            .map_err(|error| format!("Could not contain the Windows CLI process: {error}"))?;
        child.stdin = Some(stdin);
        job
    } else {
        let windows_input = bridge_stdin.as_deref().unwrap_or(prompt.as_ref());
        windows::start(&mut child, windows_input.as_bytes())
            .await
            .map_err(|error| format!("Could not contain the Windows CLI process: {error}"))?
    };
    let claude = if let Some(proxy) = live_claude {
        Some(ClaudeInput::new(
            proxy,
            child.stdin.take().ok_or("Missing Claude input pipe")?,
            piped.ok_or("Missing Claude input")?,
            wait_for_answer,
        ))
    } else {
        feed_prompt(&mut child, piped);
        None
    };
    let kind = if launch.run.is_some() {
        "sandbox"
    } else if launch.team_desktop {
        "desktop"
    } else {
        "local"
    };
    let _ = tx
        .send((
            EXECUTION.into(),
            json!({
                "node": {"kind": kind},
                "access": cli_access.as_str(),
                "workspace_read_only": workspace_read_only,
                "network": if team_opencode {
                    "blocked"
                } else if use_api_bridge {
                    command_network("gemini", cli_access, walls.offline)
                } else {
                    command_network(provider, cli_access, walls.offline)
                },
                "sudo": !team_opencode && sudo && launch.access == Access::Full,
            }),
        ))
        .await;
    if let (true, Some(pid)) = (!cfg!(windows) && launch.keep_awake, child.id()) {
        // macOS only, and it ends by itself: caffeinate waits on this process and then exits.
        let _ = Command::new("caffeinate")
            .args(["-i", "-w", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    let redact: Vec<String> = launch
        .redact
        .into_iter()
        .chain(launch.vendor.map(|v| v.key.clone()))
        .filter(|s| !s.is_empty())
        .collect();
    let kept = launch.run.map(|_| (0, 0));
    let outcome = watch_child(
        &mut child,
        claude,
        provider,
        auth,
        redact,
        kept,
        tx,
        &mut stop,
        launch
            .app
            .hooks
            .policy()
            .policy_changed(launch.app, team_policy),
        // Kill any descendants retaining pipes even if the direct CLI has already exited.
        move || drop(process_tree),
    )
    .await;
    #[cfg(unix)]
    drop((cursor_plugin, antigravity_config));
    #[cfg(unix)]
    if let Some(run) = launch.run {
        launch.app.hooks.execution().stop_run(run).await;
    }
    outcome
}

/// Hands the CLI the prompt `pipe_prompt` took off its command line. In its own task: a CLI slow
/// to read must not hold up the run or its stop. Dropping the pipe ends the prompt.
fn feed_prompt(child: &mut tokio::process::Child, prompt: Option<String>) {
    let Some((prompt, mut stdin)) = prompt.and_then(|prompt| Some((prompt, child.stdin.take()?)))
    else {
        return;
    };
    tokio::spawn(async move {
        let _ = stdin.write_all(prompt.as_bytes()).await;
    });
}

/// Why the CLI did not start. A prompt the system will not take as an argument (Linux: 128 KiB
/// each; macOS: about 1 MiB with the environment) is not a CLI that is missing.
pub fn launch_error(binary: &str, error: &std::io::Error) -> String {
    // Windows calls a command line over its 32,767 characters a file name that is too long.
    let too_long = error.kind() == std::io::ErrorKind::ArgumentListTooLong
        || (cfg!(windows) && error.raw_os_error() == Some(206));
    if too_long {
        "这一轮的内容太长，没有发出去。请缩短消息，或开一个新对话。".into()
    } else if error.kind() == std::io::ErrorKind::NotFound {
        format!("Cannot launch {binary}; install and authenticate the official CLI on this server")
    } else if error.kind() == std::io::ErrorKind::PermissionDenied {
        format!("没有权限启动 {binary}，请检查 CLI 文件的执行权限。")
    } else {
        format!("启动 {binary} 失败：{error}")
    }
}

/// A team turn's sandbox still running after the service restarted: its journal replayed, the
/// lines kept before skipped, and it followed to its end.
#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
pub async fn follow(
    a: &crate::App,
    command: std::process::Command,
    provider: &str,
    run: &str,
    kept: (u64, u64),
    redact: Vec<String>,
    policy: Option<std::sync::Arc<crate::hooks::Caps>>,
    mut stop: watch::Receiver<bool>,
    tx: mpsc::Sender<(String, Value)>,
) -> Result<(), String> {
    let mut command = Command::from(command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|_| "Cannot take back this run".to_owned())?;
    let outcome = watch_child(
        &mut child,
        None,
        provider,
        // A run taken back after a restart no longer says what it was on.
        TurnAuth::Untracked,
        redact,
        Some(kept),
        tx,
        &mut stop,
        a.hooks.policy().policy_changed(a, policy),
        || {},
    )
    .await;
    a.hooks.execution().stop_run(run).await;
    outcome
}

/// Pumps the CLI's output to its end, or until it is stopped; `done` runs once it is over.
#[allow(clippy::too_many_arguments)]
async fn watch_child(
    child: &mut tokio::process::Child,
    claude: Option<ClaudeInput>,
    provider: &str,
    auth: TurnAuth<'_>,
    redact: Vec<String>,
    kept: Option<(u64, u64)>,
    tx: mpsc::Sender<(String, Value)>,
    stop: &mut watch::Receiver<bool>,
    policy_changed: impl std::future::Future<Output = ()>,
    done: impl FnOnce(),
) -> Result<(), String> {
    if *stop.borrow() {
        drop(tx);
        done();
        let _ = child.kill().await;
        let _ = child.wait().await;
        return Err(STOPPED.into());
    }
    let stdout = child.stdout.take().ok_or("Runner stdout unavailable")?;
    let stderr = child.stderr.take().ok_or("Runner stderr unavailable")?;
    let ended = std::sync::Arc::new(tokio::sync::Notify::new());
    let activity = std::sync::Arc::new(tokio::sync::Notify::new());
    let out = tokio::spawn(stream::pump_noting_with_activity(
        stdout,
        "output",
        tx.clone(),
        provider.into(),
        redact.clone(),
        kept.map(|kept| kept.0),
        Some(ended.clone()),
        Some(activity.clone()),
        claude,
    ));
    let err = tokio::spawn(pump(
        stderr,
        "stderr",
        tx.clone(),
        provider.into(),
        redact,
        kept.map(|kept| kept.1),
    ));
    let mut lingered = false;
    let outcome = tokio::select! {
        status = child.wait() => match status {
            Ok(s) if s.success() => Ok(()),
            Ok(s) => Err(format!("CLI exited unsuccessfully ({s}); inspect persisted events")),
            Err(_) => Err("Could not wait for CLI process".into()),
        },
        _ = async {
            ended.notified().await;
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(LINGER) => break,
                    _ = activity.notified() => {}
                }
            }
        } => {
            lingered = true;
            Ok(())
        },
        _ = stop.changed() => Err(STOPPED.into()),
        _ = policy_changed => Err(crate::hooks::TEAM_POLICY_CHANGED.into()),
        // Only a backstop for a CLI that hangs: a coding job may take hours, as in Claude Code.
        _ = tokio::time::sleep(RUN_LIMIT) => Err("Runner exceeded the 12 hour execution limit".into()),
    };
    drop(tx);
    done();
    if outcome.is_err() || lingered {
        let _ = child.kill().await;
    }
    let _ = child.wait().await;
    finish_streams(out, err, outcome, auth).await.map(|_| ())
}

// A turn may succeed while the engine is no longer safe to return to the warm pool.
async fn finish_streams(
    mut out: tokio::task::JoinHandle<Result<StreamSummary, String>>,
    mut err: tokio::task::JoinHandle<Result<StreamSummary, String>>,
    outcome: Result<(), String>,
    auth: TurnAuth<'_>,
) -> Result<bool, String> {
    // Bound drain time if a descendant escaped its process group or the receiver stopped.
    let drain = async { ((&mut out).await, (&mut err).await) };
    let streams = match tokio::time::timeout(Duration::from_secs(3), drain).await {
        Ok(streams) => streams,
        Err(_) => {
            out.abort();
            err.abort();
            return outcome.and(Err("CLI output drain timed out".into()));
        }
    };
    let (mut limited, mut refused, mut upstream_error) = (false, false, false);
    let (mut login_issue, mut ended_signed_out) = (false, false);
    let mut restriction = None;
    for stream in [&streams.0, &streams.1] {
        if let Ok(Ok(summary)) = stream {
            limited |= summary.limited;
            refused |= summary.refused;
            login_issue |= summary.login_issue;
            ended_signed_out |= summary.signed_out;
            upstream_error |= summary.upstream_error;
            restriction = restriction.or(summary.restriction);
        }
    }
    let finished = (|| -> Result<bool, String> {
        outcome?;
        let summary = streams.0.map_err(|_| "CLI stdout reader failed")??;
        streams.1.map_err(|_| "CLI stderr reader failed")??;
        if summary.failed || !summary.terminal_success {
            return Err(
                "CLI did not emit a successful terminal result; inspect persisted events".into(),
            );
        }
        Ok(!limited && !refused && !upstream_error)
    })();
    match finished {
        Err(e) if e == STOPPED || e == crate::hooks::TEAM_POLICY_CHANGED => Err(e),
        Err(_) if limited => Err(LIMITED.into()),
        Err(e) => {
            // A model or local policy denial does not revoke a key or subscription.
            if let Some(reason) = restriction {
                return Err(reason.into());
            }
            if matches!(auth, TurnAuth::Vendor) && refused {
                return Err(KEY_REFUSED.into());
            }
            let signed_out = refused || login_issue;
            if signed_out {
                auth.report(true);
            }
            // An untracked run after a restart may have used an API key.
            if upstream_error {
                Err(UPSTREAM_ERROR.into())
            } else if signed_out
                && ended_signed_out
                && e.starts_with("CLI ")
                && matches!(auth, TurnAuth::Cli { .. })
            {
                Err(NOT_SIGNED_IN.into())
            } else {
                Err(e)
            }
        }
        Ok(reusable) => {
            auth.report(false);
            Ok(reusable)
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod plan_tests {
    use super::*;

    #[test]
    fn check_launch_mode_preserves_security_checks_and_rejects_windows_plan_mode_bypass() {
        if cfg!(windows) {
            // Windows requires pre-clamp Access::Full even in plan_mode.
            assert!(check_launch_mode("claude", Access::Full, false, false, true).is_ok());
            assert!(check_launch_mode("claude", Access::ReadOnly, false, false, false).is_err());
            assert!(check_launch_mode("claude", Access::ReadOnly, false, false, true).is_err());
            assert!(check_launch_mode("claude", Access::Workspace, false, false, true).is_err());
            assert!(check_launch_mode("claude", Access::Full, false, true, true).is_err());
            assert!(check_launch_mode("antigravity", Access::Full, false, false, true).is_err());
        } else {
            assert!(check_launch_mode("claude", Access::ReadOnly, false, false, true).is_ok());
            assert!(check_launch_mode("codex", Access::ReadOnly, false, false, true).is_ok());
            assert!(check_launch_mode("opencode", Access::ReadOnly, false, false, true).is_ok());
            if enabled("antigravity") {
                assert!(
                    check_launch_mode("antigravity", Access::ReadOnly, false, false, true).is_ok()
                );
            }
        }
    }

    #[test]
    fn plan_mode_does_not_bypass_local_vault_boundary_for_antigravity_or_cursor() {
        // Plan mode clamps launch.access to Access::ReadOnly.
        let plan_access = effective_access(Access::Full, true);
        assert_eq!(plan_access, Access::ReadOnly);

        // Grok Build ("cursor") always fails closed on restricted local turns.
        assert!(local_vault::boundary(true, "cursor", plan_access, false).is_err());

        // Antigravity fails closed without macOS Seatbelt (/usr/bin/sandbox-exec), and requires
        // Seatbelt on macOS instead of running unsandboxed.
        let agy = local_vault::boundary(true, "antigravity", plan_access, false);
        if cfg!(target_os = "macos") && Path::new("/usr/bin/sandbox-exec").is_file() {
            assert_eq!(agy, Ok(Some(local_vault::Boundary::Seatbelt)));
        } else {
            assert!(
                agy.is_err(),
                "antigravity plan_mode must fail closed without macOS Seatbelt: {agy:?}"
            );
        }
    }

    #[test]
    fn compact_keeps_bot_access_only_where_read_only_is_unsupported() {
        let a = crate::solo_app();
        let choice = ModelChoice::default();
        let origins = Vec::new();
        let base = Launch {
            app: &a,
            bot_id: None,
            provider: "antigravity",
            project: "/tmp",
            prompt: "compact",
            connector_directory: None,
            resume_id: None,
            access: Access::Workspace,
            choice: &choice,
            vendor: None,
            lease: None,
            redact: Vec::new(),
            vault_keys: Default::default(),
            managed_project: None,
            review: false,
            keep_awake: false,
            workspaces: Path::new("/tmp"),
            data: Path::new("/tmp"),
            origins: &origins,
            profile: &a.profile,
            run: Some("team-run-1"),
            scoped_desktop_profile: None,
            team_desktop: false,
            plan_mode: false,
            compact_mode: true,
        };

        // Team server Antigravity compaction keeps the Bot's Workspace/Full access tier
        // instead of downgrading to ReadOnly (which team Antigravity rejects).
        assert!(!launch_read_only_mode(&base));
        let mut team_ws = base.clone();
        let ro = launch_read_only_mode(&team_ws);
        if enabled("antigravity") && !cfg!(windows) {
            let capped = cap_access(&mut team_ws, false, ro).unwrap();
            assert_eq!(capped, Access::Workspace);
            assert_eq!(team_ws.access, Access::Workspace);
        }

        // A ReadOnly Bot never escalates even during compaction.
        let mut team_ro = Launch {
            access: Access::ReadOnly,
            ..base.clone()
        };
        if enabled("antigravity") && !cfg!(windows) {
            let ro = launch_read_only_mode(&team_ro);
            let _ = cap_access(&mut team_ro, false, ro).unwrap();
            assert_eq!(team_ro.access, Access::ReadOnly);
        }

        // Explicit plan_mode still enforces read_only_mode on team Antigravity.
        let team_plan = Launch {
            plan_mode: true,
            compact_mode: false,
            ..base.clone()
        };
        assert!(launch_read_only_mode(&team_plan));

        // Local Antigravity on macOS still enforces read_only_mode via Seatbelt,
        // while non-macOS local Antigravity and local Cursor keep Bot access for compaction.
        let local_agy = Launch {
            run: None,
            access: Access::Full,
            ..base.clone()
        };
        assert_eq!(launch_read_only_mode(&local_agy), cfg!(target_os = "macos"));

        let local_cursor = Launch {
            provider: "cursor",
            run: None,
            access: Access::Full,
            ..base.clone()
        };
        assert!(!launch_read_only_mode(&local_cursor));

        // Without the wall the CLI's own flags still keep the turn to reading.
        for provider in ["cursor", "claude", "opencode", "gemini", "codex"] {
            let full = Launch {
                provider,
                run: None,
                access: Access::Full,
                ..base.clone()
            };
            assert!(cli_read_only(&full), "{provider}");
            assert!(!compact_can_write(&full, &[]), "{provider}");
        }
        let (_, args) = adapter_with_plan(
            "cursor",
            "compact",
            None,
            Access::Full,
            cli_read_only(&local_cursor),
        )
        .unwrap();
        assert!(args.windows(2).any(|w| w == ["--mode", "ask"]));
        assert!(!args.contains(&"--force".to_owned()));

        // Antigravity has no such flags, so what it writes must be undoable.
        assert!(compact_can_write(&base, &[]));
        assert_eq!(
            compact_can_write(&local_agy, &[]),
            !cfg!(target_os = "macos")
        );
        assert!(!compact_can_write(&team_ro, &[]));
        assert!(!compact_can_write(&team_plan, &[]));
        let team_codex = Launch {
            provider: "codex",
            ..base.clone()
        };
        assert!(!compact_can_write(&team_codex, &["claude".into()]));
        assert!(compact_can_write(&team_codex, &["antigravity".into()]));

        // On the API runner a compaction starts on Windows too, and plan mode stays closed there.
        // The runner has already lowered the turn to reading.
        let api = Launch {
            provider: "codex",
            run: None,
            access: Access::ReadOnly,
            ..base.clone()
        };
        let full = Access::Full;
        assert_eq!(api_wall_access(&api, full, "windows"), full);
        for os in ["macos", "linux"] {
            assert_eq!(api_wall_access(&api, full, os), Access::ReadOnly);
        }
        for (plan_mode, compact_mode) in [(true, false), (true, true), (false, false)] {
            let other = Launch {
                plan_mode,
                compact_mode,
                ..api.clone()
            };
            assert_eq!(api_wall_access(&other, full, "windows"), Access::ReadOnly);
        }

        // Team Claude/Codex compaction still uses read_only_mode on Unix.
        let team_claude = Launch {
            provider: "claude",
            ..base
        };
        assert_eq!(launch_read_only_mode(&team_claude), !cfg!(windows));
    }

    #[test]
    fn warm_codex_eligible_enforces_every_hard_bypass() {
        let a = crate::solo_app();
        let choice = ModelChoice::default();
        let origins = Vec::new();
        let base = Launch {
            app: &a,
            bot_id: None,
            provider: "codex",
            project: "/tmp",
            prompt: "hi",
            connector_directory: None,
            resume_id: None,
            access: Access::Workspace,
            choice: &choice,
            vendor: None,
            lease: None,
            redact: Vec::new(),
            vault_keys: Default::default(),
            managed_project: None,
            review: false,
            keep_awake: false,
            workspaces: Path::new("/tmp"),
            data: Path::new("/tmp"),
            origins: &origins,
            profile: &a.profile,
            run: None,
            scoped_desktop_profile: None,
            team_desktop: false,
            plan_mode: false,
            compact_mode: false,
        };
        assert_eq!(warm_codex_eligible(&base), !cfg!(windows));
        assert!(!warm_codex_eligible(&Launch {
            provider: "claude",
            ..base.clone()
        }));
        assert!(!warm_codex_eligible(&Launch {
            run: Some("sandbox-1"),
            ..base.clone()
        }));
        assert!(!warm_codex_eligible(&Launch {
            scoped_desktop_profile: Some(ScopedDesktopProfile::Machine {
                profile: &a.profile,
                codex_auth_store: Some("file"),
            }),
            ..base.clone()
        }));
        let mut keyed = base.clone();
        keyed.vault_keys.insert("API_KEY".into(), "secret".into());
        assert!(!warm_codex_eligible(&keyed));
        assert!(!warm_codex_eligible(&Launch {
            review: true,
            ..base.clone()
        }));
    }

    #[test]
    fn os_fallback_is_limited_to_personal_owner_non_machine_bots() {
        let a = crate::solo_app();
        let choice = ModelChoice::default();
        let origins = Vec::new();
        let base = Launch {
            app: &a,
            bot_id: None,
            provider: "claude",
            project: "/tmp",
            prompt: "hi",
            connector_directory: None,
            resume_id: None,
            access: Access::Workspace,
            choice: &choice,
            vendor: None,
            lease: None,
            redact: Vec::new(),
            vault_keys: Default::default(),
            managed_project: None,
            review: false,
            keep_awake: false,
            workspaces: Path::new("/tmp"),
            data: Path::new("/tmp"),
            origins: &origins,
            profile: &a.profile,
            run: None,
            scoped_desktop_profile: None,
            team_desktop: false,
            plan_mode: false,
            compact_mode: false,
        };
        assert!(allows_os_fallback(&base));
        assert!(!allows_os_fallback(&Launch {
            scoped_desktop_profile: Some(ScopedDesktopProfile::Machine {
                profile: &a.profile,
                codex_auth_store: Some("file"),
            }),
            ..base.clone()
        }));
        assert!(!allows_os_fallback(&Launch {
            scoped_desktop_profile: Some(ScopedDesktopProfile::Api(Path::new("/tmp"))),
            ..base.clone()
        }));
        assert!(!allows_os_fallback(&Launch {
            run: Some("sandbox-1"),
            ..base.clone()
        }));
        assert!(!allows_os_fallback(&Launch {
            review: true,
            ..base.clone()
        }));
        assert!(!allows_os_fallback(&Launch {
            team_desktop: true,
            ..base.clone()
        }));
    }
}
