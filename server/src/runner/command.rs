//! CLI arguments, sandbox rules, MCP configuration, and vendor credentials.
use super::*;

/// Runs are not the owner's terminal: their Codex plugins, hooks and notifier stay out of them.
pub(super) const CODEX_QUIET: [&str; 4] = [
    "features.hooks=false",
    "features.apps=false",
    "features.plugins=false",
    "notify=[]",
];

pub fn effective_access(access: Access, plan_mode: bool) -> Access {
    if plan_mode {
        Access::ReadOnly
    } else {
        access
    }
}

#[cfg(test)]
pub(super) fn adapter(
    provider: &str,
    prompt: &str,
    resume_id: Option<&str>,
    access: Access,
) -> Result<(&'static str, Vec<String>), String> {
    adapter_with_plan(provider, prompt, resume_id, access, false)
}

pub(super) fn adapter_with_plan(
    provider: &str,
    prompt: &str,
    resume_id: Option<&str>,
    access: Access,
    plan_mode: bool,
) -> Result<(&'static str, Vec<String>), String> {
    let clamped = effective_access(access, plan_mode);
    let (binary, flags): (&str, Vec<&str>) = match (provider, clamped) {
        ("codex", Access::ReadOnly | Access::Workspace) => (
            "codex",
            vec![
                "-c",
                "approval_policy=\"never\"",
                "exec",
                "--json",
                "--skip-git-repo-check",
            ],
        ),
        ("codex", Access::Full) => (
            "codex",
            vec![
                "--dangerously-bypass-approvals-and-sandbox",
                "exec",
                "--json",
                "--skip-git-repo-check",
            ],
        ),
        ("claude", tier) => {
            let mut flags = vec![
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                // The project's own CLAUDE.md counts; the owner's settings only in their own
                // Bots' runs (`terminal_claude_args`).
                "--setting-sources",
                "project",
                "--strict-mcp-config",
                // Nobody answers its own question box in a run; `ask_user` is the Bot's.
                "--disallowedTools",
                "AskUserQuestion",
            ];
            flags.extend(if plan_mode {
                vec![
                    "--tools",
                    "Read,Glob,Grep",
                    "--permission-mode",
                    "plan",
                    "--allowedTools",
                    "mcp__genmubot",
                ]
            } else {
                match tier {
                    Access::ReadOnly => vec![
                        "--tools",
                        "Read,Glob,Grep",
                        "--permission-mode",
                        "dontAsk",
                        "--allowedTools",
                        "mcp__genmubot",
                    ],
                    Access::Workspace => vec![
                        "--permission-mode",
                        "acceptEdits",
                        "--allowedTools",
                        "WebSearch,mcp__genmubot",
                    ],
                    Access::Full => vec!["--dangerously-skip-permissions"],
                }
            });
            ("claude", flags)
        }
        ("cursor", tier) => {
            let mut flags = vec![
                "-p",
                "--output-format",
                "stream-json",
                "--stream-partial-output",
                "--trust",
                "--approve-mcps",
            ];
            flags.extend(match tier {
                Access::ReadOnly => vec!["--mode", "ask", "--sandbox", "enabled"],
                Access::Workspace => vec!["--force", "--sandbox", "enabled"],
                Access::Full => vec!["--force", "--sandbox", "disabled"],
            });
            ("agent", flags)
        }
        // Its own sandbox lets a file tool write outside the folder (agy 1.5.25), so every tier
        // runs unprompted inside a wall from outside: Seatbelt here (`local_vault`), the team
        // sandbox there.
        ("antigravity", _) => (
            "agy",
            vec![
                "--output-format",
                "stream-json",
                "--dangerously-skip-permissions",
            ],
        ),
        // Its permissions come in with the config, so every tier is the same here.
        ("opencode", _) => ("opencode", vec!["--format", "json", "--auto"]),
        // Built-in native Gemini bridge enforces access directly (and OS sandbox on Unix).
        ("gemini", tier) => ("gemini-bridge", vec!["--access", tier.as_str()]),
        _ => return Err("Unknown runner provider".into()),
    };
    let mut args = flags.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    if let Some(id) = resume_id {
        if !valid_session_id(id) {
            return Err("Invalid native session ID".into());
        }
        args.push(
            match provider {
                "codex" => "resume",
                "opencode" => "--session",
                "antigravity" => "--conversation",
                _ => "--resume",
            }
            .into(),
        );
        args.push(id.into());
    }
    // Its prompt is the value of a flag; glued to it, a prompt beginning with '-' stays a prompt.
    if provider == "antigravity" {
        args.push(format!("--prompt={prompt}"));
        return Ok((binary, args));
    }
    // Built-in gemini-bridge always reads the prompt from stdin (avoids Unix & Windows argv limits).
    if provider == "gemini" {
        return Ok((binary, args));
    }
    // The native bridge pipes the prompt only after joining this task's Job Object.
    if cfg!(windows) && matches!(provider, "opencode" | "claude") {
        return Ok((binary, args));
    }
    // A separator prevents prompts beginning with '-' being interpreted as flags.
    args.push("--".into());
    args.push(prompt.into());
    Ok((binary, args))
}

/// Makes Claude Code's `--resume resume_id` a new session `id` holding that one up to and
/// including the message `at`. The flags go right after the pair, ahead of the prompt the CLI
/// reads from its arguments or its input.
pub(super) fn fork_at(
    args: &mut Vec<String>,
    resume_id: &str,
    at: &str,
    id: &str,
) -> Result<(), String> {
    let canonical =
        |s: &str| uuid::Uuid::parse_str(s).is_ok_and(|u| u.hyphenated().to_string() == s);
    if !canonical(at) || !canonical(id) {
        return Err("Invalid session cut".into());
    }
    let pair = args
        .windows(2)
        .position(|pair| pair[0] == "--resume" && pair[1] == resume_id)
        .ok_or("Missing session to cut")?;
    args.splice(
        pair + 2..pair + 2,
        [
            "--resume-session-at",
            at,
            "--fork-session",
            "--session-id",
            id,
        ]
        .map(str::to_owned),
    );
    Ok(())
}

/// A prompt longer than this leaves the command line for the CLI's standard input. Linux refuses
/// any one argument of 128 KiB (`MAX_ARG_STRLEN`, 32 pages) with E2BIG, and `team attach` and
/// bwrap carry the prompt as one argument too. Nothing is added to it after this check; the 32 KiB
/// kept free mean a group-chat turn with a handoff (about 116 KiB) already goes by stdin instead
/// of sitting just under the cap, while an ordinary turn (notes and one message, about 48 KiB)
/// stays where it was.
pub(super) const PROMPT_ARG_LIMIT: usize = 96 * 1024;

/// Takes a prompt over [`PROMPT_ARG_LIMIT`] out of `args`, leaving them the way the CLI is told
/// to read standard input; `bridged` is Codex behind `codex-bridge`. Checked with claude 2.1.337
/// and codex-cli 0.174.0; OpenCode is fed the way Windows always feeds it
/// (`windows::native_bridge`). Antigravity takes a prompt only as an argument (agy 1.5.25:
/// `--print` needs its value) and Cursor's has not been checked, so theirs stays and
/// `launch_error` explains a refusal.
pub(super) fn pipe_prompt(provider: &str, bridged: bool, args: &mut Vec<String>) -> Option<String> {
    if args.last()?.len() <= PROMPT_ARG_LIMIT {
        return None;
    }
    match provider {
        // `claude -p` and `opencode run` with no message read it from stdin.
        "claude" | "opencode" => {
            let prompt = args.pop();
            // The separator.
            args.pop();
            prompt
        }
        // With nothing after the separator the bridge reads its own stdin. An older packaged
        // bridge refuses that, rather than send an empty turn.
        "codex" if bridged => args.pop(),
        // `codex exec [resume ID] -- -` reads the prompt from stdin.
        "codex" => args
            .last_mut()
            .map(|prompt| std::mem::replace(prompt, "-".into())),
        _ => None,
    }
}

/// What a bot below Full must not reach: server data, other bots, and the owner's API.
/// Bots share the owner's account and can forge local headers, so only the CLI's sandbox can stop them.
#[derive(Default)]
pub(super) struct Walls {
    pub(super) paths: Vec<PathBuf>,
    /// The owner's Bots' shared projects folder (`space::root::PROJECTS`), writable below Full.
    pub(super) shared: Option<PathBuf>,
    pub(super) hosts: Vec<String>,
    pub(super) deployment_hosts: Vec<String>,
    pub(super) managed_network: bool,
    pub(super) offline: bool,
    /// The files sent in this team Bot's conversation (`attachments::attachment_home`). The rule
    /// names the real path: with vault secrets the sandbox moves the CLI's HOME elsewhere.
    pub(super) attachments: Option<PathBuf>,
    /// That conversation's own folder to work in (`attachments::WORK`), writable as `shared` is:
    /// a member's turn has the Bot's folder read-only, and `send_file` takes files from here.
    pub(super) work: Option<PathBuf>,
    /// Fixed boundary for all local run keys, plus this run's own read-only exception.
    pub(super) vault_root: Option<PathBuf>,
    pub(super) vault: Option<PathBuf>,
    /// Whether a command may run outside the sandbox once its card is answered yes.
    pub(super) exits: bool,
}

impl Walls {
    /// Outside its folder, what a Bot below Full may write.
    pub(super) fn writable(&self) -> impl Iterator<Item = &PathBuf> {
        self.shared.iter().chain(&self.work)
    }
}
pub fn protected_paths(
    data: &Path,
    workspaces: &Path,
    project: &Path,
) -> Result<Vec<PathBuf>, String> {
    let data = (if data.as_os_str().is_empty() {
        Path::new(".")
    } else {
        data
    })
    .canonicalize()
    .map_err(|_| "Cannot locate the server's data directory")?;
    // In the space since `space::root`; a member's are still in the data folder.
    let workspaces = if crate::attachments::workspace_files::shared_fs() {
        workspaces.to_owned()
    } else {
        workspaces
            .canonicalize()
            .unwrap_or_else(|_| data.join("bot-workspaces"))
    };
    let entries = |dir: &Path| {
        let Ok(pinned) = crate::attachments::workspace_files::PinnedPath::directory(dir) else {
            return Vec::new();
        };
        std::fs::read_dir(pinned.as_path())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| dir.join(e.file_name()))
            .collect::<Vec<_>>()
    };
    // Not there until the first connector signs in, the space first keeps a version or a deleted
    // file, or the first vault item is saved, so their names are listed up front. The backups
    // beside the data (`backup::dir`) hold copies of the sign-ins and of every Bot's folder.
    let mut paths = vec![
        data.join("credentials.json"),
        data.join("vault-items.bin"),
        data.join("vault-items.key"),
        data.join("leases"),
        data.join("api-sessions"),
        data.join("gemini-sessions"),
        data.join("genmubot.sqlite3"),
        data.join("genmubot.sqlite3-wal"),
        data.join("genmubot.sqlite3-shm"),
        data.join("usage.sqlite3"),
        data.join("space-keep"),
        data.with_file_name("backups"),
    ];
    paths.extend(entries(&data));
    paths.extend(entries(&workspaces));
    paths.retain(|p| !project.starts_with(p));
    paths.retain(|p| *p != workspaces);
    paths.push(data.join(super::LOCAL_VAULT_RUNS));
    paths.sort();
    paths.dedup();
    Ok(paths)
}
/// An isolated run has no business in its owner's home or space, only in its own folder
/// inside them: everything beside each folder on the way down to it is closed.
pub(super) fn owner_home(project: &Path, workspaces: &Path, home: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, project: &Path, out: &mut Vec<PathBuf>) {
        let Ok(pinned) = crate::attachments::workspace_files::PinnedPath::directory(dir) else {
            return;
        };
        for path in std::fs::read_dir(pinned.as_path())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| dir.join(e.file_name()))
        {
            if !project.starts_with(&path) {
                out.push(path);
            } else if path != project {
                walk(&path, project, out);
            }
        }
    }
    let mut out = Vec::new();
    let space = workspaces.parent().map(Path::to_path_buf);
    let home = (!home.as_os_str().is_empty()).then(|| home.to_path_buf());
    for dir in home.into_iter().chain(space) {
        if crate::attachments::workspace_files::shared_fs() {
            walk(&dir, project, &mut out);
        } else {
            walk(&dir.canonicalize().unwrap_or(dir), project, &mut out);
        }
    }
    out.sort();
    out.dedup();
    out
}
const OWNER_HOST_HIT_TTL: Duration = Duration::from_secs(300);
const OWNER_HOST_MISS_TTL: Duration = Duration::from_secs(30);
const OWNER_HOST_CACHE_CAP: usize = 256;

type OwnerHostCache =
    std::sync::Mutex<std::collections::HashMap<String, (std::time::Instant, Vec<String>)>>;

static OWNER_HOST_CACHE: std::sync::OnceLock<OwnerHostCache> = std::sync::OnceLock::new();

pub(super) async fn resolve_owner_host_with<C, F, Fut>(
    cache: &OwnerHostCache,
    clock: C,
    host: &str,
    lookup: F,
) -> Vec<String>
where
    C: Fn() -> std::time::Instant,
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Vec<String>>,
{
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return vec![ip.to_string()];
    }
    let key = host.to_ascii_lowercase();
    let now = clock();
    {
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((expires_at, ips)) = guard.get(&key) {
            if now < *expires_at {
                return ips.clone();
            }
        }
    }
    let mut resolved = lookup(host.to_owned()).await;
    resolved.sort();
    resolved.dedup();
    let ttl = if resolved.is_empty() {
        OWNER_HOST_MISS_TTL
    } else {
        OWNER_HOST_HIT_TTL
    };
    let finished = clock();
    let expires_at = finished + ttl;
    {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= OWNER_HOST_CACHE_CAP {
            guard.retain(|_, (exp, _)| finished < *exp);
            if guard.len() >= OWNER_HOST_CACHE_CAP {
                guard.clear();
            }
        }
        guard.insert(key, (expires_at, resolved.clone()));
    }
    resolved
}

/// Every name and address of the owner's API. It treats a request from this machine as the owner.
pub(super) async fn owner_hosts<'a>(origins: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    let mut names: Vec<String> = origins
        .into_iter()
        .filter_map(|origin| {
            let url = reqwest::Url::parse(origin).ok()?;
            Some(url.host_str()?.trim_matches(['[', ']']).to_string())
        })
        .collect();
    names.sort();
    names.dedup();
    let cache = OWNER_HOST_CACHE.get_or_init(|| std::sync::Mutex::new(Default::default()));
    // Looked up together with a process-wide TTL cache so turn 2+ pays zero DNS latency.
    let found = futures_util::future::join_all(names.iter().map(|host| async move {
        resolve_owner_host_with(cache, std::time::Instant::now, host, |target| async move {
            // Known limit: skipped when the lookup fails; the names themselves are still denied.
            match tokio::time::timeout(
                Duration::from_secs(2),
                tokio::net::lookup_host((target.as_str(), 443)),
            )
            .await
            {
                Ok(Ok(found)) => found.map(|a| a.ip().to_string()).collect(),
                _ => Vec::new(),
            }
        })
        .await
    }))
    .await;
    let mut hosts: Vec<String> = names
        .into_iter()
        .chain(found.into_iter().flatten())
        .collect();
    hosts.sort();
    hosts.dedup();
    hosts
}
pub(super) fn codex_profile(access: Access, walls: &Walls) -> Vec<String> {
    let mut rules = vec![r#"":root"="read""#.to_string()];
    if access == Access::Workspace {
        rules.extend([
            r#"":tmpdir"="write""#.to_string(),
            r#""/tmp"="write""#.to_string(),
            r#"":project_roots"={"."="write"}"#.to_string(),
        ]);
        rules.extend(
            walls
                .writable()
                .map(|p| format!("{}=\"write\"", json!(p.to_string_lossy()))),
        );
    }
    rules.extend(
        walls
            .paths
            .iter()
            .filter(|path| {
                Some(*path) != walls.vault_root.as_ref() && Some(*path) != walls.vault.as_ref()
            })
            .chain(&walls.vault_root)
            .map(|p| format!("{}=\"none\"", json!(p.to_string_lossy()))),
    );
    if let Some(vault) = &walls.vault {
        rules.push(format!(r#"{}="read""#, json!(vault.to_string_lossy())));
    }
    let mut values = vec![
        "default_permissions=\"genmubot\"".to_string(),
        format!("permissions.genmubot.filesystem={{{}}}", rules.join(",")),
    ];
    if walls.offline {
        values.push(r#"web_search="disabled""#.to_string());
    }
    if !walls.offline && access == Access::Workspace {
        // Only the managed proxy refuses loopback and private addresses; plain network access does not.
        let mut domains = vec![r#""*"="allow""#.to_string()];
        let proxy = if walls.managed_network {
            domains.extend(
                walls
                    .deployment_hosts
                    .iter()
                    .map(|host| format!("{}=\"deny\"", json!(host))),
            );
            ",enable_socks5=false,enable_socks5_udp=false"
        } else {
            ""
        };
        values.extend([
            format!(
                r#"permissions.genmubot.network={{enabled=true,mode="full",domains={{{}}}{proxy}}}"#,
                domains.join(","),
            ),
            "features.network_proxy=true".to_string(),
        ]);
    } else {
        values.push("permissions.genmubot.network={enabled=false}".to_string());
    }
    walls
        .vault_root
        .iter()
        .map(|_| "--strict-config".to_owned())
        .chain(
            values
                .into_iter()
                .flat_map(|value| ["-c".to_string(), value]),
        )
        .collect()
}
/// A team task can see the runtime, its workspace, and the separate API state if present.
pub(super) fn scoped_codex_profile(
    access: Access,
    project: &Path,
    api_profile: Option<&Path>,
    walls: &Walls,
) -> Vec<String> {
    let project_access = if access == Access::Workspace {
        r#"{ "." = "write", ".git" = "read", ".agents" = "read", ".codex" = "read", ".aws" = "read" }"#
    } else {
        r#""read""#
    };
    let extra_reads = api_profile
        .into_iter()
        .chain(walls.vault.as_deref())
        .map(|path| format!(r#",{}="read""#, json!(path.to_string_lossy())))
        .collect::<String>();
    let vault_deny = walls.vault_root.as_ref().map_or_else(String::new, |root| {
        format!(r#",{}="none""#, json!(root.to_string_lossy()))
    });
    // An older CLI that cannot apply these fields must refuse the run.
    std::iter::once("--strict-config".into())
        .chain(scoped_codex_rules(
            project,
            project_access,
            &format!("{extra_reads}{vault_deny}"),
        ))
        .collect()
}

fn scoped_codex_rules(project: &Path, project_access: &str, extra_access: &str) -> Vec<String> {
    let files = format!(
        r#"permissions.genmubot.filesystem={{":root"="deny",":minimal"="read",{}={project_access}{extra_access}}}"#,
        json!(project.to_string_lossy()),
    );
    [
        r#"default_permissions="genmubot""#.into(),
        files,
        r#"web_search="disabled""#.into(),
        "permissions.genmubot.network={enabled=false}".into(),
    ]
    .into_iter()
    .flat_map(|value| ["-c".into(), value])
    .collect()
}

fn codex_isolate_args(
    args: &mut Vec<String>,
    auth_store: Option<&str>,
    ephemeral: bool,
) -> Result<(), String> {
    let at = args
        .iter()
        .position(|arg| arg == "exec")
        .ok_or("Missing Codex exec command")?;
    let mut exec_flags = vec![
        "--ignore-user-config".to_owned(),
        "--ignore-rules".to_owned(),
    ];
    if ephemeral {
        exec_flags.push("--ephemeral".to_owned());
    }
    args.splice(at + 1..at + 1, exec_flags);
    args.splice(
        0..0,
        [
            "-c",
            "allow_login_shell=false",
            "-c",
            "features.skip_host_skill_discovery=true",
            "-c",
            "features.skill_mcp_dependency_install=false",
            "-c",
            "project_doc_max_bytes=0",
        ]
        .map(str::to_owned),
    );
    if let Some(auth_store) = auth_store {
        args.splice(
            0..0,
            [
                "-c".into(),
                format!("cli_auth_credentials_store={}", json!(auth_store)),
            ],
        );
    }
    Ok(())
}

pub(super) fn codex_machine_args(
    access: Access,
    project: &Path,
    args: &mut Vec<String>,
    auth_store: &str,
    walls: &Walls,
) -> Result<Vec<String>, String> {
    codex_isolate_args(args, Some(auth_store), true)?;
    Ok(if access == Access::Full {
        Vec::new()
    } else {
        scoped_codex_profile(access, project, None, walls)
    })
}

/// Leaves Claude Code to read the settings and MCP servers it would read in a terminal.
pub(super) fn terminal_claude_args(args: &mut Vec<String>) {
    if let Some(at) = args.iter().position(|arg| arg == "--setting-sources") {
        args.drain(at..at + 2);
    }
    args.retain(|arg| arg != "--strict-mcp-config");
}

pub(super) fn claude_settings_sources(args: &mut [String]) -> Result<&mut String, String> {
    let at = args
        .iter()
        .position(|arg| arg == "--setting-sources")
        .ok_or("Missing Claude settings sources")?;
    Ok(&mut args[at + 1])
}

/// Use the selected native tool tier and keep team connectors behind the task's Genmubot MCP.
pub(super) fn claude_machine_args(
    a: &crate::App,
    access: Access,
    data: &Path,
    profile: &crate::service::Profile,
    args: &mut Vec<String>,
    vault: &Walls,
    machine_data: Option<&Path>,
) -> Result<Vec<String>, String> {
    claude_settings_sources(args)?.clear();
    args.splice(
        0..0,
        ["--no-session-persistence", "--no-chrome"].map(str::to_owned),
    );
    if access == Access::Full {
        return Ok(vec![
            "--settings".into(),
            json!({"disableClaudeAiConnectors":true}).to_string(),
        ]);
    }
    let walls = Walls {
        paths: vec![
            profile.codex.clone(),
            profile.claude.clone(),
            profile.home.join("Library/Keychains"),
            // When Seatbelt protects the data with the turn's vault exception, Claude
            // still cannot read leases through its file tools. The proxy opens its own.
            machine_data.map_or_else(|| data.to_path_buf(), |data| data.join("leases")),
        ],
        offline: true,
        vault_root: vault.vault_root.clone(),
        vault: vault.vault.clone(),
        ..Default::default()
    };
    let mut settings = claude_settings(a, access, &walls);
    settings["disableClaudeAiConnectors"] = true.into();
    Ok(vec!["--settings".into(), settings.to_string()])
}

/// Keep project memory, but do not execute its hooks or credential helper below Full.
/// A configured vendor adds Genmubot's own helper after these settings.
pub(super) fn claude_settings(a: &crate::App, access: Access, walls: &Walls) -> Value {
    // Local read-only file tools inherit the vault boundary. A blanket rule here would also
    // block their own files. Workspace tools need both the built-in file and shell rules.
    let mut deny: Vec<String> = walls
        .paths
        .iter()
        .filter(|path| Some(*path) != walls.vault_root.as_ref())
        .chain(
            walls
                .vault_root
                .iter()
                .filter(|_| access == Access::Workspace),
        )
        .map(|p| {
            let tail = if p.is_dir() || walls.vault_root.as_ref() == Some(p) {
                "/**"
            } else {
                ""
            };
            format!("Read(/{}{tail})", p.display())
        })
        .collect();
    if access == Access::ReadOnly {
        return readable(
            walls,
            json!({
                "disableAllHooks":true,
                "apiKeyHelper":"",
                "permissions":{"deny":deny}
            }),
        );
    }
    // Below Full an edit/write outside the folder asks on a card; one behind a wall never does.
    let mut write_denies = Vec::with_capacity(deny.len() * 3);
    for rule in &deny {
        for tool in ["Edit(", "Write(", "NotebookEdit("] {
            write_denies.push(rule.replacen("Read(", tool, 1));
        }
    }
    deny.extend(write_denies);
    // WebFetch runs outside the Bash sandbox, so it needs its own rules.
    deny.extend(
        walls
            .hosts
            .iter()
            .filter(|h| !h.contains(':'))
            .map(|h| format!("WebFetch(domain:{h})")),
    );
    let mut settings = if walls.offline {
        deny.extend(["WebFetch".to_string(), "WebSearch".to_string()]);
        json!({
            "disableAllHooks":true,
            "apiKeyHelper":"",
            "sandbox":{
                "enabled":true,
                "autoAllowBashIfSandboxed":true,
                "allowUnsandboxedCommands":false
            },
            "permissions":{"deny":deny}
        })
    } else {
        // Sandboxed Bash may reach any other host; the `WebFetch(domain:*)` allow is what opens the proxy.
        json!({
        "disableAllHooks":true,
        "apiKeyHelper":"",
        "sandbox":{
            "enabled":true,
            "autoAllowBashIfSandboxed":true,
            "allowUnsandboxedCommands":walls.exits,
            "network":{"deniedDomains":walls.hosts}
        },
        "permissions":{"allow":["WebFetch(domain:*)"],"deny":deny}
        })
    };
    let writable: Vec<_> = walls.writable().collect();
    if !writable.is_empty() {
        settings["permissions"]["additionalDirectories"] = json!(writable);
        settings["sandbox"]["filesystem"]["allowWrite"] = json!(writable);
    }
    if let Some(root) = &walls.vault_root {
        let files = &mut settings["sandbox"]["filesystem"];
        files["denyRead"] = json!([root]);
        files["denyWrite"] = json!([root]);
        if let Some(vault) = &walls.vault {
            files["allowRead"] = json!([vault]);
        }
        settings["sandbox"]["failIfUnavailable"] = true.into();
        settings["sandbox"]["allowUnsandboxedCommands"] = false.into();
    }
    // Linux without a working sandbox (a member container, a NAS that cannot make user
    // namespaces) refuses instead of running unsandboxed.
    if a.hooks.policy().member(a).is_some() || cfg!(target_os = "linux") {
        settings["sandbox"]["failIfUnavailable"] = json!(true);
    }
    readable(walls, settings)
}

/// What a Bot is pointed to outside its folder, it may read (and only read): the files sent in a
/// team Bot's conversation, and the owner's shared projects, which Codex reads at any access.
fn readable(walls: &Walls, mut settings: Value) -> Value {
    let rules: Vec<Value> = walls
        .attachments
        .iter()
        .chain(walls.writable())
        .map(|dir| format!("Read(/{}/**)", dir.display()).into())
        .collect();
    if !rules.is_empty() {
        let allow = &mut settings["permissions"]["allow"];
        let mut kept = allow.as_array().cloned().unwrap_or_default();
        kept.extend(rules);
        *allow = kept.into();
    }
    settings
}
pub(super) fn wall_args(
    a: &crate::App,
    provider: &str,
    access: Access,
    walls: &Walls,
) -> Vec<String> {
    match (provider, access) {
        ("codex", Access::ReadOnly | Access::Workspace) => codex_profile(access, walls),
        ("claude", Access::ReadOnly | Access::Workspace) => {
            vec![
                "--settings".into(),
                claude_settings(a, access, walls).to_string(),
            ]
        }
        ("gemini", Access::ReadOnly | Access::Workspace) if walls.offline => {
            vec!["--offline-commands".into()]
        }
        _ => Vec::new(),
    }
}

pub(super) fn wall_args_for_mode(
    a: &crate::App,
    provider: &str,
    access: Access,
    plan_mode: bool,
    walls: &Walls,
) -> Vec<String> {
    wall_args(a, provider, effective_access(access, plan_mode), walls)
}

/// A step the tier would refuse asks on a card (`approvals::permission`) instead of failing.
/// Codex asks only where a command may leave its sandbox (`Walls::exits`): what its app server
/// asks about runs outside that sandbox once allowed.
pub(super) fn ask_args(provider: &str, exits: bool, args: &mut Vec<String>) {
    match provider {
        "claude" => args
            .splice(
                0..0,
                [
                    "--permission-prompt-tool".to_string(),
                    format!("mcp__genmubot__{}", crate::approvals::permission::TOOL),
                ],
            )
            .for_each(drop),
        "codex" if exits => {
            if let Some(policy) = args
                .iter_mut()
                .take_while(|a| *a != "--")
                .find(|a| *a == "approval_policy=\"never\"")
            {
                *policy = "approval_policy=\"on-request\"".into();
            }
        }
        _ => {}
    }
}

/// Matches `computer_run_command`'s 600s cap (`COMMAND_WAIT` = 615s, `tool_proxy` = 630s) plus
/// 15s headroom (645s total) so the CLI never aborts an in-flight command before the proxy replies.
pub(super) const MCP_TOOL_TIMEOUT: Duration =
    Duration::from_secs(crate::computer::COMMAND_WAIT.as_secs() + 30);

/// The capability lives in a private lease file, so nothing secret reaches argv or env.
pub(super) fn mcp_command(
    executable: &Path,
    lease: &Path,
) -> Result<(String, [String; 3]), String> {
    let text = |p: &Path| {
        p.to_str()
            .map(str::to_owned)
            .ok_or_else(|| "MCP paths must be UTF-8".to_string())
    };
    Ok((
        text(executable)?,
        ["mcp-proxy".into(), "--lease".into(), text(lease)?],
    ))
}
pub(super) fn mcp_args(
    provider: &str,
    executable: &Path,
    lease: &Path,
) -> Result<Vec<String>, String> {
    let (command, args) = mcp_command(executable, lease)?;
    Ok(match provider {
        "codex" => [
            format!("mcp_servers.genmubot.command={}", json!(command)),
            format!("mcp_servers.genmubot.args={}", json!(args)),
            "mcp_servers.genmubot.enabled=true".into(),
            "mcp_servers.genmubot.required=true".into(),
            format!(
                "mcp_servers.genmubot.tool_timeout_sec={}",
                MCP_TOOL_TIMEOUT.as_secs()
            ),
            "mcp_servers.genmubot.default_tools_approval_mode=\"approve\"".into(),
        ]
        .into_iter()
        .flat_map(|value| ["-c".to_string(), value])
        .collect(),
        // Claude gives up on a quiet tool after 30 minutes unless told: a permission card waits
        // for a person (`approvals::permission::WAIT`), and the proxy keeps every other tool short.
        // Mark `genmubot` as `alwaysLoad` so Claude Code 2.1.337+ connects it before the first
        // tool call even when non-blocking MCP connection mode is enabled.
        "claude" => vec![
            "--mcp-config".into(),
            json!({"mcpServers":{"genmubot":{
                "command":command,
                "args":args,
                "alwaysLoad":true,
                "timeout":(crate::approvals::permission::WAIT + std::time::Duration::from_secs(60)).as_millis() as u64,
            }}})
            .to_string(),
        ],
        // Built-in gemini-bridge receives its tool lease over its one-shot stdin launch envelope
        // rather than argv so `run_command` children cannot inspect `$PPID` argv or read the file.
        "gemini" => Vec::new(),
        _ => Vec::new(),
    })
}
/// OpenCode takes its whole config from one variable: what each tier may do, and Genmubot's tools.
/// A vendor's key is read from its file, under the vendor's id as OpenCode names that provider.
pub(super) fn opencode_config(
    access: Access,
    mcp: Option<(String, [String; 3])>,
    vendor: Option<(&str, &Path)>,
) -> Value {
    let (edit, outside) = match access {
        Access::ReadOnly => ("deny", "deny"),
        Access::Workspace => ("allow", "deny"),
        Access::Full => ("allow", "allow"),
    };
    let mut config = json!({
        "autoupdate": false,
        "share": "disabled",
        "permission": {"edit": edit, "bash": edit, "webfetch": "allow", "external_directory": outside},
    });
    if let Some((command, args)) = mcp {
        let mut line = vec![command];
        line.extend(args);
        config["mcp"] = json!({"genmubot":{"type":"local","command":line,"enabled":true}});
    }
    if let Some((id, key)) = vendor {
        let key = format!("{{file:{}}}", key.display());
        config["provider"] = json!({ id: {"options": {"apiKey": key}} });
    }
    config
}

pub(super) fn opencode_config_for_mode(
    access: Access,
    plan_mode: bool,
    mcp: Option<(String, [String; 3])>,
    vendor: Option<(&str, &Path)>,
) -> Value {
    opencode_config(effective_access(access, plan_mode), mcp, vendor)
}

pub(super) fn team_opencode_args(
    choice: &ModelChoice,
    args: &mut Vec<String>,
) -> Result<(), &'static str> {
    let model = choice
        .model
        .as_deref()
        .ok_or(crate::providers::COMPANY_MODEL_REQUIRED)?;
    let model = model.strip_prefix("opencode/").unwrap_or(model);
    if model.is_empty() || model.contains(['/', '#']) {
        return Err(crate::providers::COMPANY_MODEL_REQUIRED);
    }
    let model = match choice.effort.as_deref() {
        Some(effort) => format!("opencode/{model}#{effort}"),
        None => format!("opencode/{model}"),
    };
    args.splice(0..0, ["--standalone".into(), "--model".into(), model]);
    Ok(())
}

/// The team Docker sandbox provides the filesystem boundary. OpenCode's own shell would get
/// direct network access, so network tools go through the existing Genmubot lease instead.
pub(super) fn team_opencode_config(
    access: Access,
    walls: &Walls,
    (command, args): (String, [String; 3]),
    vendor_key: &Path,
) -> Value {
    let policy = |action: &str, resource: &str, effect: &str| json!({"action":action,"resource":resource,"effect":effect});
    let mut policies = vec![
        policy("mcp.use", "*", "deny"),
        policy("mcp.use", "genmubot", "allow"),
        policy("plugin.use", "*", "deny"),
        policy("skill.use", "*", "deny"),
        policy("websearch.use", "*", "deny"),
        policy("provider.use", "*", "deny"),
        policy("provider.use", "opencode", "allow"),
    ];
    policies.extend(
        [
            "shell:*",
            "webfetch:*",
            "websearch:*",
            "generate_image:*",
            "external_directory:*",
            "subagent:*",
        ]
        .into_iter()
        .map(|tool| policy("tool.use", tool, "deny")),
    );
    for path in walls
        .attachments
        .iter()
        .chain(&walls.work)
        .chain(&walls.shared)
    {
        let dir = path.display();
        policies.push(policy(
            "tool.use",
            &format!("external_directory:{dir}/*"),
            "allow",
        ));
        if Some(path) != walls.work.as_ref() {
            policies.push(policy("tool.use", &format!("edit:{dir}/*"), "deny"));
        }
    }
    policies.push(policy("tool.use", "external_directory:/files/*", "allow"));
    if access == Access::ReadOnly {
        policies.push(policy("tool.use", "edit:*", "deny"));
    }
    let mut line = vec![command];
    line.extend(args);
    json!({
        "update":"disable",
        "share":"disabled",
        "formatter":false,
        "lsp":false,
        "snapshots":false,
        "websearch":false,
        "plugins":[
            "-opencode.tool.shell",
            "-opencode.tool.webfetch",
            "-opencode.tool.websearch",
            "-opencode.tool.machine",
            "-opencode.tool.subagent"
        ],
        "policies":policies,
        // The Genmubot bridge speaks MCP 2025-06-18 over stdio.
        "mcp":{"servers":{"genmubot":{
            "type":"local","command":line,"codemode":false,"protocol":"legacy","timeout":MCP_TOOL_TIMEOUT.as_millis() as u64
        }}},
        "providers":{"opencode":{"settings":{"apiKey":format!("{{file:{}}}", vendor_key.display())}}}
    })
}
#[cfg(unix)]
type CursorPluginKey = (PathBuf, std::time::SystemTime, u64);

#[cfg(unix)]
const CURSOR_PLUGIN_CACHE_TTL: Duration = Duration::from_secs(5 * 60);

#[cfg(unix)]
fn cursor_plugin_cache(
) -> &'static std::sync::Mutex<std::collections::HashMap<CursorPluginKey, (bool, std::time::Instant)>>
{
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<CursorPluginKey, (bool, std::time::Instant)>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

pub fn clear_cursor_plugin_cache() {
    #[cfg(unix)]
    cursor_plugin_cache().lock().unwrap().clear();
}

#[cfg(unix)]
fn cursor_binary_key(executable: &Path) -> Option<CursorPluginKey> {
    let canonical = std::fs::canonicalize(executable).ok()?;
    let meta = std::fs::metadata(&canonical).ok()?;
    Some((canonical, meta.modified().ok()?, meta.len()))
}

#[cfg(unix)]
pub(super) async fn cursor_supports_plugins(a: &crate::App, executable: &Path) -> bool {
    let key = cursor_binary_key(executable);
    if let Some(key) = &key {
        let mut cache = cursor_plugin_cache().lock().unwrap();
        if let Some(&(supported, checked_at)) = cache.get(key) {
            if checked_at.elapsed() < CURSOR_PLUGIN_CACHE_TTL {
                return supported;
            }
            cache.remove(key);
        }
    }
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        crate::providers::cli(a, executable)
            .env("NO_COLOR", "1")
            .stderr(Stdio::piped())
            .arg("--help")
            .output(),
    )
    .await;
    let Ok(Ok(output)) = result else {
        return false;
    };
    let supported = output.status.success()
        && [&output.stdout, &output.stderr].into_iter().any(|text| {
            String::from_utf8_lossy(text)
                .lines()
                .any(|line| line.split_ascii_whitespace().next() == Some("--plugin-dir"))
        });
    if output.status.success() {
        if let Some(key) = key {
            let mut cache = cursor_plugin_cache().lock().unwrap();
            let now = std::time::Instant::now();
            cache.retain(|_, (_, checked_at)| {
                now.saturating_duration_since(*checked_at) < CURSOR_PLUGIN_CACHE_TTL
            });
            if cache.len() >= 64 {
                cache.clear();
            }
            cache.insert(key, (supported, now));
        }
    }
    supported
}

/// Cursor discovers the server from a private plugin passed to this process. In a sandbox, it is
/// next to the lease in the run's `in/`, which the sandbox reads through the service's group.
#[cfg(unix)]
pub(super) fn cursor_mcp_plugin(
    args: &mut Vec<String>,
    executable: &Path,
    lease: &Path,
    sandboxed: bool,
) -> Result<tempfile::TempDir, String> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let (command, proxy_args) = mcp_command(executable, lease)?;
    let (at, dir_mode, file_mode) = match lease.parent() {
        Some(input) if sandboxed => (input, 0o750, 0o640),
        _ => (Path::new("/tmp"), 0o700, 0o600),
    };
    let create = || -> std::io::Result<_> {
        let plugin = tempfile::Builder::new()
            .prefix("genmubot-cursor-")
            .permissions(std::fs::Permissions::from_mode(dir_mode))
            .tempdir_in(at)?;
        let manifest = plugin.path().join(".cursor-plugin");
        std::fs::create_dir(&manifest)?;
        std::fs::set_permissions(&manifest, std::fs::Permissions::from_mode(dir_mode))?;
        for (file, config) in [
            (
                manifest.join("plugin.json"),
                json!({"name":"genmubot-bridge"}),
            ),
            (
                plugin.path().join("mcp.json"),
                json!({"mcpServers":{"genmubot":{"command":command,"args":proxy_args}}}),
            ),
        ] {
            use std::io::Write;
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(file_mode)
                .open(file)?
                .write_all(config.to_string().as_bytes())?;
        }
        Ok(plugin)
    };
    let plugin = create().map_err(|_| "Cannot prepare Grok Build's private MCP plugin")?;
    let path = plugin
        .path()
        .to_str()
        .ok_or("Grok Build plugin path must be UTF-8")?;
    args.splice(0..0, ["--plugin-dir".to_owned(), path.to_owned()]);
    Ok(plugin)
}

/// The existing Antigravity plugin layout, only used in the Bot's registered workspace.
/// `sandboxed`: a team sandbox runs as the member's UID with the service's group, so each turn
/// writes an isolated group-readable plugin directory beside its lease and bind-mounts it over the
/// workspace skeleton inside the sandbox without clobbering concurrent turns on the host.
/// Local non-sandboxed runs serialize access to `<project>/.agents/plugins/genmubot/mcp_config.json`
/// via a process-wide per-canonical-project async mutex guard held inside [`AntigravityMcp`].
#[cfg(unix)]
pub(super) enum AntigravityMcpError {
    Stopped(String),
    Unavailable(String),
}

#[cfg(unix)]
pub(super) fn antigravity_project_mutex(project: &Path) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    static LOCKS: std::sync::OnceLock<
        std::sync::Mutex<
            std::collections::HashMap<PathBuf, std::sync::Weak<tokio::sync::Mutex<()>>>,
        >,
    > = std::sync::OnceLock::new();
    let canonical = std::fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
    let locks = LOCKS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut map = locks.lock().unwrap();
    if let Some(existing) = map.get(&canonical).and_then(std::sync::Weak::upgrade) {
        return existing;
    }
    map.retain(|_, weak| weak.strong_count() > 0);
    let mutex = std::sync::Arc::new(tokio::sync::Mutex::new(()));
    map.insert(canonical, std::sync::Arc::downgrade(&mutex));
    mutex
}

#[cfg(unix)]
pub(super) async fn acquire_local_antigravity_mcp(
    project: &Path,
    executable: &Path,
    lease: &Path,
    stop: &mut watch::Receiver<bool>,
) -> Result<AntigravityMcp, AntigravityMcpError> {
    if *stop.borrow() {
        return Err(AntigravityMcpError::Stopped("Stopped before launch".into()));
    }
    let mutex = antigravity_project_mutex(project);
    let guard = tokio::select! {
        guard = mutex.lock_owned() => {
            if *stop.borrow() {
                return Err(AntigravityMcpError::Stopped(STOPPED.into()));
            }
            guard
        }
        _ = stop.changed() => return Err(AntigravityMcpError::Stopped(STOPPED.into())),
    };
    antigravity_mcp_config_with_guard(project, executable, lease, false, Some(guard))
        .map_err(AntigravityMcpError::Unavailable)
}

#[cfg(unix)]
pub(super) fn antigravity_mcp_config(
    project: &Path,
    executable: &Path,
    lease: &Path,
    sandboxed: bool,
) -> Result<AntigravityMcp, String> {
    antigravity_mcp_config_with_guard(project, executable, lease, sandboxed, None)
}

#[cfg(unix)]
fn ensure_antigravity_plugin_skeleton(project: &Path, dir_mode: u32) -> std::io::Result<PathBuf> {
    use crate::attachments::workspace_files as workspace_fs;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let mut current = if workspace_fs::shared_fs() {
        workspace_fs::open_workspace_root(project)
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::NotFound, "Project unavailable"))?
    } else {
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(project)?
    };
    if !current.metadata()?.is_dir() {
        return Err(std::io::Error::other(
            "Antigravity plugin path is not a directory",
        ));
    }

    let mut path = project.to_owned();
    for name in [".agents", "plugins", "genmubot"] {
        path.push(name);
        let c_name = std::ffi::CString::new(name).expect("static ASCII segment");
        // SAFETY: `current` is an open directory fd and `c_name` is NUL-terminated.
        let created = unsafe {
            libc::mkdirat(
                current.as_raw_fd(),
                c_name.as_ptr(),
                dir_mode as libc::mode_t,
            )
        } == 0;
        if !created {
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(err);
            }
        }
        // SAFETY: `current` is an open directory fd and `c_name` is NUL-terminated.
        let fd = unsafe {
            libc::openat(
                current.as_raw_fd(),
                c_name.as_ptr(),
                libc::O_RDONLY | libc::O_CLOEXEC | libc::O_DIRECTORY | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            let err = std::io::Error::last_os_error();
            if matches!(err.raw_os_error(), Some(libc::ENOTDIR | libc::ELOOP)) {
                return Err(std::io::Error::other(
                    "Antigravity plugin path is not a directory",
                ));
            }
            return Err(err);
        }
        // SAFETY: `openat` returned a fresh descriptor owned exclusively here.
        let child = unsafe { std::fs::File::from_raw_fd(fd) };
        let meta = child.metadata()?;
        if !meta.is_dir() {
            return Err(std::io::Error::other(
                "Antigravity plugin path is not a directory",
            ));
        }
        if created {
            // SAFETY: `child` is a valid open directory fd owned here.
            if unsafe { libc::fchmod(child.as_raw_fd(), dir_mode as libc::mode_t) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
        } else if dir_mode & 0o050 == 0o050 {
            let cur_mode = meta.permissions().mode() & 0o777;
            if cur_mode & 0o050 != 0o050 {
                // SAFETY: `child` is a valid open directory fd owned here.
                let _ =
                    unsafe { libc::fchmod(child.as_raw_fd(), (cur_mode | 0o050) as libc::mode_t) };
            }
        }
        current = child;
    }
    Ok(path)
}

#[cfg(unix)]
fn is_managed_antigravity_config(
    bytes: &[u8],
    config: &Value,
    executable: &Path,
    lease: &Path,
    generated_manifest: Option<bool>,
    sandboxed: bool,
) -> std::io::Result<()> {
    let mut previous: Value = serde_json::from_slice(bytes)?;
    let foreign = || std::io::Error::other("Existing Antigravity MCP config belongs to the user");
    let entry = previous
        .pointer_mut("/mcpServers/genmubot")
        .ok_or_else(foreign)?;
    let old_lease = entry
        .pointer("/args/2")
        .and_then(Value::as_str)
        .map(Path::new)
        .ok_or_else(foreign)?;
    if sandboxed {
        if !old_lease.is_absolute() {
            return Err(foreign());
        }
    } else if old_lease.parent() != lease.parent() {
        return Err(foreign());
    }
    let old_command = entry["command"]
        .as_str()
        .map(Path::new)
        .ok_or_else(foreign)?;
    if old_command != executable {
        // A signed app can move, or be replaced by a hot-updated backend.
        // Only the generated plugin layout qualifies.
        let app_bin = old_command.ends_with("Contents/MacOS/bin/genmubot");
        let hot_bin = old_command
            .file_name()
            .is_some_and(|name| name == "genmubot")
            && old_command.parent().is_some_and(|dir| {
                dir.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("backend-"))
                    && dir
                        .parent()
                        .and_then(Path::file_name)
                        .is_some_and(|name| name == "updates")
            });
        if generated_manifest != Some(true) || !old_command.is_absolute() || !(app_bin || hot_bin) {
            return Err(foreign());
        }
    }
    entry["command"] = config["mcpServers"]["genmubot"]["command"].clone();
    entry["args"][2] = config["mcpServers"]["genmubot"]["args"][2].clone();
    if entry["timeoutSeconds"].as_u64().is_some() {
        entry["timeoutSeconds"] = config["mcpServers"]["genmubot"]["timeoutSeconds"].clone();
    }
    if previous != *config {
        return Err(foreign());
    }
    Ok(())
}

#[cfg(unix)]
fn antigravity_mcp_config_with_guard(
    project: &Path,
    executable: &Path,
    lease: &Path,
    sandboxed: bool,
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
) -> Result<AntigravityMcp, String> {
    use crate::attachments::workspace_files as workspace_fs;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::{fs, io::Write};

    let (dir_mode, file_mode) = if sandboxed {
        (0o750, 0o640)
    } else {
        (0o700, 0o600)
    };

    let (command, args) = mcp_command(executable, lease)?;
    let config = json!({"mcpServers":{"genmubot":{
        "command":command,
        "args":args,
        "timeoutSeconds":MCP_TOOL_TIMEOUT.as_secs(),
    }}});
    let prepare = || -> std::io::Result<AntigravityMcp> {
        let skeleton = ensure_antigravity_plugin_skeleton(project, dir_mode)?;
        let directory = workspace_fs::PinnedPath::directory(&skeleton)?;
        let dir = directory.as_path();
        let manifest = dir.join("plugin.json");
        let generated_manifest = match read_antigravity_file(&manifest) {
            Ok(bytes) => Some(
                serde_json::from_slice::<Value>(&bytes).ok() == Some(json!({"name":"genmubot"})),
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let path = dir.join("mcp_config.json");
        let replace = match read_antigravity_file(&path) {
            Ok(bytes) => {
                is_managed_antigravity_config(
                    &bytes,
                    &config,
                    executable,
                    lease,
                    generated_manifest,
                    sandboxed,
                )?;
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };

        if sandboxed {
            let parent = lease
                .parent()
                .filter(|input| input.is_dir())
                .unwrap_or_else(|| Path::new("/tmp"));
            let plugin_dir = tempfile::Builder::new()
                .prefix("genmubot-antigravity-")
                .permissions(fs::Permissions::from_mode(dir_mode))
                .tempdir_in(parent)?;
            fs::set_permissions(plugin_dir.path(), fs::Permissions::from_mode(dir_mode))?;
            for (name, body) in [
                ("plugin.json", br#"{"name":"genmubot"}"#.as_slice()),
                ("mcp_config.json", config.to_string().as_bytes()),
            ] {
                let mut file = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(file_mode)
                    .open(plugin_dir.path().join(name))?;
                file.set_permissions(fs::Permissions::from_mode(file_mode))?;
                file.write_all(body)?;
            }
            return Ok(AntigravityMcp(AntigravityMcpKind::Sandboxed {
                plugin_dir,
                mount_target: skeleton,
            }));
        }

        if generated_manifest.is_none() {
            let mut fresh = tempfile::NamedTempFile::new_in(dir)?;
            fresh
                .as_file()
                .set_permissions(fs::Permissions::from_mode(file_mode))?;
            fresh.write_all(br#"{"name":"genmubot"}"#)?;
            fresh.persist_noclobber(manifest)?;
        }
        let bytes = config.to_string().into_bytes();
        let mut fresh = tempfile::NamedTempFile::new_in(dir)?;
        fresh
            .as_file()
            .set_permissions(fs::Permissions::from_mode(file_mode))?;
        fresh.write_all(&bytes)?;
        if replace {
            fresh.persist(&path)?;
        } else {
            fresh.persist_noclobber(&path)?;
        }
        Ok(AntigravityMcp(AntigravityMcpKind::Local {
            directory,
            bytes,
            _guard: guard,
        }))
    };
    prepare().map_err(|e| format!("Cannot prepare the managed Antigravity MCP plugin: {e}"))
}

#[cfg(unix)]
fn read_antigravity_file(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::{ErrorKind, Read};
    use std::os::unix::fs::OpenOptionsExt;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(ErrorKind::InvalidData.into());
    }
    const LIMIT: usize = 1024 * 1024;
    let mut bytes = Vec::new();
    file.take((LIMIT + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

#[cfg(unix)]
enum AntigravityMcpKind {
    Local {
        directory: crate::attachments::workspace_files::PinnedPath,
        bytes: Vec<u8>,
        _guard: Option<tokio::sync::OwnedMutexGuard<()>>,
    },
    Sandboxed {
        plugin_dir: tempfile::TempDir,
        mount_target: PathBuf,
    },
}

#[cfg(unix)]
pub(super) struct AntigravityMcp(AntigravityMcpKind);

#[cfg(unix)]
impl AntigravityMcp {
    #[cfg(test)]
    pub(super) fn config_dir(&self) -> &Path {
        match &self.0 {
            AntigravityMcpKind::Local { directory, .. } => directory.as_path(),
            AntigravityMcpKind::Sandboxed { plugin_dir, .. } => plugin_dir.path(),
        }
    }

    /// Wraps a sandboxed Antigravity CLI launch in `bwrap` so the turn's private plugin directory
    /// is bind-mounted read-only over `<project>/.agents/plugins/genmubot` inside the sandbox.
    pub(super) fn wrap_sandbox_command(
        &self,
        program: PathBuf,
        args: &mut Vec<String>,
    ) -> Result<PathBuf, String> {
        let AntigravityMcpKind::Sandboxed {
            plugin_dir,
            mount_target,
        } = &self.0
        else {
            return Ok(program);
        };
        let to_utf8 = |p: &Path, label: &str| {
            p.to_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{label} must be UTF-8"))
        };
        let source = to_utf8(plugin_dir.path(), "Antigravity plugin path")?;
        let target = to_utf8(mount_target, "Antigravity workspace plugin path")?;
        let prog = to_utf8(&program, "Antigravity binary path")?;
        args.splice(
            0..0,
            [
                "--die-with-parent".to_owned(),
                "--unshare-user".to_owned(),
                "--unshare-pid".to_owned(),
                "--unshare-ipc".to_owned(),
                "--bind".to_owned(),
                "/".to_owned(),
                "/".to_owned(),
                "--proc".to_owned(),
                "/proc".to_owned(),
                "--dev".to_owned(),
                "/dev".to_owned(),
                "--ro-bind".to_owned(),
                source,
                target,
                "--".to_owned(),
                prog,
            ],
        );
        Ok(PathBuf::from("/usr/bin/bwrap"))
    }
}

#[cfg(unix)]
impl Drop for AntigravityMcp {
    fn drop(&mut self) {
        if let AntigravityMcpKind::Local {
            directory, bytes, ..
        } = &self.0
        {
            let path = directory.as_path().join("mcp_config.json");
            if read_antigravity_file(&path).is_ok_and(|current| &current == bytes) {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

/// Claude honours only the last --settings, so anything else has to join the walls' copy.
pub(super) fn join_settings(args: &mut Vec<String>, key: &str, value: Value) {
    // The prompt follows `--` and may say anything.
    match args
        .iter()
        .take_while(|a| *a != "--")
        .position(|a| a == "--settings")
    {
        Some(at) => {
            let mut settings: Value =
                serde_json::from_str(&args[at + 1]).unwrap_or_else(|_| json!({}));
            settings[key] = value;
            args[at + 1] = settings.to_string();
        }
        None => args
            .splice(
                0..0,
                ["--settings".to_string(), json!({ key: value }).to_string()],
            )
            .for_each(drop),
    }
}
/// Use Claude Code's explicit tool allowlist. Review data cannot invoke local reads, shell,
/// Chrome or an account connector; strict MCP configuration leaves only the task's lease.
pub(super) fn claude_review_args(args: &mut Vec<String>) -> Result<(), String> {
    for flag in ["--tools", "--setting-sources"] {
        let value = args
            .iter()
            .position(|arg| arg == flag)
            .and_then(|i| args.get_mut(i + 1))
            .ok_or("Missing Claude Code review restrictions")?;
        value.clear();
    }
    args.insert(0, "--no-chrome".into());
    join_settings(args, "disableClaudeAiConnectors", json!(true));
    Ok(())
}

pub(super) fn choice_args(provider: &str, choice: &ModelChoice, args: &mut Vec<String>) {
    let pair = |flag: &str, value: &Option<String>| {
        value
            .iter()
            .flat_map(|v| [flag.to_string(), v.clone()])
            .collect::<Vec<_>>()
    };
    let config = |key: &str, value: &Option<String>| {
        value
            .iter()
            .flat_map(|v| ["-c".to_string(), format!("{key}={}", json!(v))])
            .collect::<Vec<_>>()
    };
    let flags = match provider {
        "claude" => {
            if choice.speed.as_deref() == Some("fast") {
                join_settings(args, "fastMode", json!(true));
            }
            [
                pair("--model", &choice.model),
                pair("--effort", &choice.effort),
            ]
            .concat()
        }
        "codex" => [
            config("model", &choice.model),
            config("model_reasoning_effort", &choice.effort),
            config("service_tier", &choice.speed),
        ]
        .concat(),
        "cursor" => pair("--model", &choice.model),
        "antigravity" => [
            pair("--model", &choice.model),
            pair("--effort", &choice.effort),
        ]
        .concat(),
        "opencode" => {
            let model = pair("--model", &choice.model);
            #[cfg(windows)]
            let model = if model.is_empty() {
                vec![
                    "--model".into(),
                    crate::providers::WINDOWS_OPENCODE_MODEL.into(),
                ]
            } else {
                model
            };
            [model, pair("--variant", &choice.effort)].concat()
        }
        "gemini" => [
            pair("--model", &choice.model),
            pair("--effort", &choice.effort),
        ]
        .concat(),
        _ => Vec::new(),
    };
    args.splice(0..0, flags);
}

/// Every model Claude Code may pick by itself (2.1.332): with a base URL of a relay it still takes
/// itself for Anthropic's own and asks for the Fable family too.
pub(super) const VENDOR_MODEL_SLOTS: [&str; 7] = [
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "ANTHROPIC_DEFAULT_FABLE_MODEL",
    "ANTHROPIC_SMALL_FAST_MODEL",
    "CLAUDE_CODE_SUBAGENT_MODEL",
    "CLAUDE_CODE_WORKFLOW_SUBAGENT_MODEL",
];
/// A model vendor a bot runs on instead of the CLI's own account.
pub struct Vendor {
    /// Per-model API formats on this host. Empty keeps normal CLI/API selection.
    pub protocols: Vec<Protocol>,
    pub company: bool,
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub key: String,
    pub version: u64,
}
/// On Unix each CLI fetches the key from a private file beside the lease, which the walls keep from
/// the bot's own commands. That keeps it out of argv and of the environment those commands inherit.
pub struct VendorKey(pub(super) PathBuf);

const CODEX_VENDOR_ENV: &str = "GENMUBOT_CODEX_VENDOR_KEY";

/// Keep vendor runs independent of the machine's CLI subscription and cloud profile.
pub(super) fn claude_vendor_profile(command: &mut Command, vendor: &Vendor, profile: &Path) {
    for key in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "ANTHROPIC_PROFILE",
        "ANTHROPIC_FEDERATION_RULE_ID",
        "ANTHROPIC_ORGANIZATION_ID",
        "ANTHROPIC_IDENTITY_TOKEN_FILE",
        "ANTHROPIC_CUSTOM_HEADERS",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CODE_USE_FOUNDRY",
    ] {
        command.env_remove(key);
    }
    if crate::api_bridge::is_openrouter(&vendor.base_url) {
        command.env("ANTHROPIC_API_KEY", "");
    }
    command
        .env("CLAUDE_CONFIG_DIR", profile)
        .env("ANTHROPIC_CONFIG_DIR", profile.join("anthropic"))
        .env(
            "ANTHROPIC_BASE_URL",
            crate::api_bridge::anthropic_root(&vendor.base_url),
        );
}

#[cfg(any(windows, test))]
pub(super) fn windows_claude_vendor_environment(
    command: &mut Command,
    vendor: &Vendor,
    lease: &Path,
) -> Result<(), String> {
    if !valid_session_id(&vendor.id) {
        return Err("Invalid model vendor ID".into());
    }
    let data = lease
        .parent()
        .and_then(Path::parent)
        .ok_or("Lease path has no data directory")?;
    let profile = data.join("vendor-claude").join(&vendor.id);
    std::fs::create_dir_all(&profile).map_err(|_| "Cannot create the vendor's Claude profile")?;
    claude_vendor_profile(command, vendor, &profile);
    command.env(
        if crate::api_bridge::is_openrouter(&vendor.base_url) {
            "ANTHROPIC_AUTH_TOKEN"
        } else {
            "ANTHROPIC_API_KEY"
        },
        if vendor.key.is_empty() {
            "none"
        } else {
            &vendor.key
        },
    );
    Ok(())
}

/// Windows supports vendors only on the owner's Full-access Codex bots. The official
/// provider env_key is launch-scoped and carries no credential in argv or user config.
/// https://developers.openai.com/codex/config-reference#model_providersid.env_key
#[cfg(any(windows, test))]
pub(super) fn windows_vendor_environment(
    command: &mut Command,
    vendor: &Vendor,
    lease: &Path,
) -> Result<(), String> {
    if !valid_session_id(&vendor.id) {
        return Err("Invalid model vendor ID".into());
    }
    let data = lease
        .parent()
        .and_then(Path::parent)
        .ok_or("Lease path has no data directory")?;
    let home = data.join("vendor-codex").join(&vendor.id);
    std::fs::create_dir_all(&home).map_err(|_| "Cannot create the vendor's Codex profile")?;
    // Keep the owner's auth.json and configuration outside this provider's profile.
    command.env("CODEX_HOME", home);
    for key in [
        "OPENAI_API_KEY",
        "CODEX_API_KEY",
        "CODEX_ACCESS_TOKEN",
        "CODEX_SQLITE_HOME",
        "OPENAI_FEDERATION_RULE_ID",
        "OPENAI_IDENTITY_TOKEN_FILE",
        "OPENAI_WORKLOAD_IDENTITY_CONTEXT",
        "OPENAI_BASE_URL",
    ] {
        command.env_remove(key);
    }
    command.env(
        CODEX_VENDOR_ENV,
        if vendor.key.is_empty() {
            "none"
        } else {
            &vendor.key
        },
    );
    Ok(())
}

impl VendorKey {
    /// `group`: a sandboxed run's account reads it through the service's group.
    pub(super) fn write(path: PathBuf, key: &str, group: bool) -> Result<Self, String> {
        use std::io::Write;
        let dir = path.parent().ok_or("Lease path has no directory")?;
        let mut file =
            tempfile::NamedTempFile::new_in(dir).map_err(|_| "Cannot create vendor key file")?;
        // Without any key the CLI would fall back on the owner's own account and send that instead.
        let secret = if key.is_empty() { "none" } else { key };
        file.write_all(secret.as_bytes())
            .map_err(|_| "Cannot write vendor key file")?;
        #[cfg(unix)]
        if group {
            use std::os::unix::fs::PermissionsExt;
            file.as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o640))
                .map_err(|_| "Cannot write vendor key file")?;
        }
        #[cfg(not(unix))]
        let _ = group;
        file.persist(&path)
            .map_err(|_| "Cannot save vendor key file")?;
        Ok(Self(path))
    }
}
impl Drop for VendorKey {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
pub(super) fn vendor_args(provider: &str, vendor: &Vendor, key: &Path, args: &mut Vec<String>) {
    match provider {
        "claude" => {
            if !cfg!(windows) {
                let quoted = key.to_string_lossy().replace('\'', r"'\''");
                join_settings(args, "apiKeyHelper", json!(format!("/bin/cat '{quoted}'")));
            }
        }
        "codex" => {
            args.splice(
                0..0,
                codex_vendor_values(vendor, key, cfg!(windows))
                    .into_iter()
                    .flat_map(|value| ["-c".to_string(), value]),
            )
            .for_each(drop);
        }
        "gemini" => {
            // Credentials are delivered via gemini-bridge's one-shot stdin launch envelope so they
            // never appear in argv, process env, or sandbox-readable key files.
            let flags = vec![
                "--vendor".to_string(),
                vendor.id.clone(),
                "--base-url".to_string(),
                vendor.base_url.clone(),
            ];
            args.splice(0..0, flags);
        }
        _ => {}
    }
}
/// Codex's `-c` values for a vendor. On Windows the key is in Codex's own environment
/// (`env_key`), so the commands Codex starts are told not to inherit it.
pub(super) fn codex_vendor_values(vendor: &Vendor, key: &Path, windows: bool) -> Vec<String> {
    let id = format!("genmu_{}", vendor.id.replace('-', "_"));
    let auth = if windows {
        format!("env_key={}", json!(CODEX_VENDOR_ENV))
    } else {
        format!(
            "auth={{command=\"/bin/cat\",args={},timeout_ms=5000,refresh_interval_ms=0}}",
            json!([key.to_string_lossy()])
        )
    };
    let mut values = vec![
        format!("model_provider={}", json!(id)),
        format!(
            "model_providers.{id}={{name={},base_url={},wire_api=\"responses\",requires_openai_auth=false,supports_websockets=false,{auth}}}",
            json!(vendor.name),
            json!(crate::api_bridge::openai_base_url(&vendor.base_url)),
        ),
    ];
    if windows {
        values.push(format!(
            "shell_environment_policy.exclude={}",
            json!([CODEX_VENDOR_ENV])
        ));
    }
    values
}

#[cfg(test)]
mod plan_mode_tests {
    use super::*;

    #[test]
    fn plan_mode_clamps_claude_flags_across_all_access_tiers() {
        for tier in [Access::ReadOnly, Access::Workspace, Access::Full] {
            let (binary, args) =
                adapter_with_plan("claude", "plan the refactor", None, tier, true).unwrap();
            assert_eq!(binary, "claude");
            assert!(
                !args.iter().any(|a| a == "--dangerously-skip-permissions"),
                "tier={tier:?} args={args:?}"
            );
            assert!(args.windows(2).any(|w| w == ["--permission-mode", "plan"]));
            assert!(args.windows(2).any(|w| w == ["--tools", "Read,Glob,Grep"]));
            assert!(args
                .windows(2)
                .any(|w| w == ["--allowedTools", "mcp__genmubot"]));
        }
    }

    #[test]
    fn plan_mode_compiles_read_only_codex_sandbox_across_all_access_tiers() {
        let a = crate::solo_app();
        let walls = Walls::default();
        let expected_wall = wall_args(&a, "codex", Access::ReadOnly, &walls);
        for tier in [Access::ReadOnly, Access::Workspace, Access::Full] {
            let (binary, args) = adapter_with_plan("codex", "plan", None, tier, true).unwrap();
            assert_eq!(binary, "codex");
            assert!(
                !args
                    .iter()
                    .any(|a| a == "--dangerously-bypass-approvals-and-sandbox"),
                "tier={tier:?} args={args:?}"
            );
            assert!(args
                .windows(2)
                .any(|w| w == ["-c", "approval_policy=\"never\""]));
            let wall = wall_args_for_mode(&a, "codex", tier, true, &walls);
            assert_eq!(wall, expected_wall, "tier={tier:?}");
            assert!(!wall.join(" ").contains("\"write\""));
        }
    }

    #[test]
    fn plan_mode_clamps_cursor_to_ask_mode_with_sandbox_enabled() {
        for tier in [Access::ReadOnly, Access::Workspace, Access::Full] {
            let (binary, args) = adapter_with_plan("cursor", "plan", None, tier, true).unwrap();
            assert_eq!(binary, "agent");
            assert!(!args.iter().any(|a| a == "--force"), "tier={tier:?}");
            assert!(args.windows(2).any(|w| w == ["--mode", "ask"]));
            assert!(args.windows(2).any(|w| w == ["--sandbox", "enabled"]));
        }
    }

    #[test]
    fn plan_mode_denies_opencode_writes_shell_and_external_directory_and_preserves_vendor() {
        let key_path = Path::new("/tmp/google-vendor.key");
        for tier in [Access::ReadOnly, Access::Workspace, Access::Full] {
            let cfg = opencode_config_for_mode(tier, true, None, Some(("google", key_path)));
            assert_eq!(cfg["permission"]["edit"], "deny", "tier={tier:?}");
            assert_eq!(cfg["permission"]["bash"], "deny", "tier={tier:?}");
            assert_eq!(
                cfg["permission"]["external_directory"], "deny",
                "tier={tier:?}"
            );
            assert_eq!(
                cfg["provider"]["google"]["options"]["apiKey"],
                "{file:/tmp/google-vendor.key}"
            );
        }
    }

    #[test]
    fn plan_mode_keeps_antigravity_adapter_identical_so_seatbelt_and_team_guards_enforce_read_only()
    {
        for tier in [Access::ReadOnly, Access::Workspace, Access::Full] {
            let (binary, args) = adapter_with_plan(
                "antigravity",
                "<plan_mode>plan</plan_mode>",
                None,
                tier,
                true,
            )
            .unwrap();
            assert_eq!(binary, "agy");
            assert!(args
                .windows(2)
                .any(|w| w == ["--output-format", "stream-json"]));
            assert!(args
                .iter()
                .any(|a| a == "--prompt=<plan_mode>plan</plan_mode>"));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cursor_supports_plugins_caches_by_binary_identity_and_invalidates_on_change() {
        use std::os::unix::fs::PermissionsExt;

        let a = crate::solo_app();
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("fake-agent");
        let count = dir.path().join("count");
        let write_script = |body: &str, padding: &str| {
            let script = format!(
                "#!/bin/sh\necho x >> \"{}\"\n{}\n# {}\n",
                count.display(),
                body,
                padding
            );
            std::fs::write(&bin, script).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        };
        let runs = || {
            std::fs::read_to_string(&count)
                .map(|s| s.lines().count())
                .unwrap_or(0)
        };

        // Supporting binary: cached as true.
        write_script("echo '  --plugin-dir <path>  Load plugins'", "v1");
        assert!(cursor_supports_plugins(&a, &bin).await);
        assert_eq!(runs(), 1);
        assert!(cursor_supports_plugins(&a, &bin).await);
        assert_eq!(runs(), 1);

        // Changing binary len/mtime invalidates cache; non-supporting exit-0 binary cached as false.
        write_script("echo '  --help  Show help'", "v2-different-length");
        assert!(!cursor_supports_plugins(&a, &bin).await);
        assert_eq!(runs(), 2);
        assert!(!cursor_supports_plugins(&a, &bin).await);
        assert_eq!(runs(), 2);

        // Explicit cache clear forces re-probe.
        clear_cursor_plugin_cache();
        assert!(!cursor_supports_plugins(&a, &bin).await);
        assert_eq!(runs(), 3);
    }
}

#[cfg(test)]
mod command_properties {
    use super::*;
    use proptest::prelude::*;
    use std::ffi::OsStr;

    /// The cut goes right after `--resume S`, on Unix before the separator and the prompt, on
    /// Windows at the end (the prompt is piped in). It is refused without that pair or with an ID
    /// that is not a canonical UUID, and leaves the arguments as they were.
    #[test]
    fn fork_flags_follow_the_resume_pair() {
        let s = "5d0e3b52-4c55-4a37-9a4a-1f1b5a4b6c7d";
        let at = "0f5e6c1a-2b3d-4e8f-9a0b-1c2d3e4f5a6b".to_owned();
        let id = "7a8b9c0d-1e2f-4a3b-8c4d-5e6f7a8b9c0d".to_owned();
        let cut = [
            "--resume-session-at",
            at.as_str(),
            "--fork-session",
            "--session-id",
            id.as_str(),
        ];
        let fork = |args: &[&str], at: &str, id: &str| {
            let mut args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            let before = args.clone();
            let result = fork_at(&mut args, s, at, id).map(|()| args.clone());
            if result.is_err() {
                assert_eq!(args, before);
            }
            result
        };
        let with = |head: &[&str], tail: &[&str]| -> Vec<String> {
            head.iter()
                .chain(&cut)
                .chain(tail)
                .map(|a| a.to_string())
                .collect()
        };
        let (_, unix) = adapter("claude", "--resume", Some(s), Access::ReadOnly).unwrap();
        let unix: Vec<&str> = unix.iter().map(String::as_str).collect();
        let pair = unix.iter().position(|a| *a == "--resume").unwrap() + 2;
        // Unix: a prompt equal to `--resume` follows the separator and is not the pair.
        let mut layout = unix.clone();
        if !cfg!(windows) {
            assert_eq!(&layout[pair..], ["--", "--resume"]);
        } else {
            layout.extend(["--", "--resume"]);
        }
        assert_eq!(
            fork(&layout, &at, &id),
            Ok(with(&layout[..pair], &["--", "--resume"]))
        );
        // Windows: nothing follows the pair.
        assert_eq!(
            fork(&layout[..pair], &at, &id),
            Ok(with(&layout[..pair], &[]))
        );
        // Another session's pair is not the one to cut.
        assert_eq!(
            fork(&["-p", "--resume", "other", "--resume", s], &at, &id),
            Ok(with(&["-p", "--resume", "other", "--resume", s], &[]))
        );
        for missing in [
            &["-p", "--resume", "other", "--", s][..],
            &["-p", "--", "--resume"],
            &["-p", s, "--resume"],
            &[],
        ] {
            assert_eq!(
                fork(missing, &at, &id),
                Err("Missing session to cut".into()),
                "{missing:?}"
            );
        }
        let v4 = uuid::Uuid::parse_str(&at).unwrap();
        for bad in [
            at.to_uppercase(),
            v4.simple().to_string(),
            v4.braced().to_string(),
            v4.urn().to_string(),
            format!("{at} "),
            "--fork-session".into(),
            String::new(),
        ] {
            for (at, id) in [(bad.as_str(), id.as_str()), (at.as_str(), bad.as_str())] {
                assert_eq!(
                    fork(&layout, at, id),
                    Err("Invalid session cut".into()),
                    "{bad:?}"
                );
            }
        }
    }

    fn prompt_chunk_strategy() -> impl Strategy<Value = String> {
        prop_oneof![
            Just("a".to_owned()),
            Just("-flag".to_owned()),
            Just("中文测试".to_owned()),
            Just("🚀🔥".to_owned()),
            Just("\nline\r\n".to_owned()),
            "[a-zA-Z0-9 _\\-\n\u{4E00}-\u{9FFF}🚀]{1,32}",
        ]
    }

    fn straddling_prompt_strategy() -> impl Strategy<Value = String> {
        prop_oneof![
            // Short prompts (including empty, leading '-', multibyte)
            "[a-zA-Z0-9 _\\-\n\u{4E00}-\u{9FFF}🚀]{0,96}",
            // Prompts straddling PROMPT_ARG_LIMIT (96 KiB) across multibyte boundaries
            (
                prompt_chunk_strategy(),
                (PROMPT_ARG_LIMIT - 48)..=(PROMPT_ARG_LIMIT + 256),
            )
                .prop_map(|(chunk, target)| {
                    let mut out = String::with_capacity(target + chunk.len());
                    while out.len() < target {
                        out.push_str(&chunk);
                    }
                    out
                }),
        ]
    }

    fn hostile_vendor_id_strategy() -> impl Strategy<Value = String> {
        prop_oneof![
            Just(String::new()),
            Just("-leading-dash".to_owned()),
            Just("..".to_owned()),
            ("[a-z]{0,6}", "[a-z]{0,6}").prop_map(|(a, b)| format!("{a}/{b}")),
            ("[a-z]{0,6}", "[a-z]{0,6}").prop_map(|(a, b)| format!("{a}\\{b}")),
            ("[a-z]{0,6}", "[a-z]{0,6}").prop_map(|(a, b)| format!("{a}..{b}")),
            ("[a-z]{1,6}", "[a-z]{1,6}").prop_map(|(a, b)| format!("{a} {b}")),
            ("[a-z]{1,6}", "[a-z]{1,6}").prop_map(|(a, b)| format!("{a}\0{b}")),
            Just("a".repeat(201)),
            Just("供应商".to_owned()),
        ]
    }

    fn is_windows_reserved_device_name(name: &str) -> bool {
        let upper = name.to_ascii_uppercase();
        matches!(
            upper.as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
    }

    fn valid_vendor_id_strategy() -> impl Strategy<Value = String> {
        "[A-Za-z0-9_][A-Za-z0-9_-]{0,31}".prop_filter("Windows reserved device name", |id| {
            !is_windows_reserved_device_name(id)
        })
    }

    fn api_key_strategy() -> impl Strategy<Value = String> {
        prop_oneof![
            Just(String::new()),
            "[^\0]{1,96}",
            "[a-zA-Z0-9_\\-.\n\r'\" 中文]{1,64}",
        ]
    }

    proptest! {
        #[test]
        fn long_prompts_route_via_stdin_and_short_prompts_roundtrip_in_argv(
            prompt in straddling_prompt_strategy(),
            bridged in any::<bool>(),
            access_idx in 0usize..3,
            plan_mode in any::<bool>(),
        ) {
            let access = [Access::ReadOnly, Access::Workspace, Access::Full][access_idx];
            let over_limit = prompt.len() > PROMPT_ARG_LIMIT;

            for provider in ["claude", "opencode", "codex"] {
                let mut args = if cfg!(windows) && matches!(provider, "claude" | "opencode") {
                    vec!["--".to_owned(), prompt.clone()]
                } else {
                    adapter_with_plan(provider, &prompt, None, access, plan_mode)
                        .unwrap()
                        .1
                };
                let before = args.clone();
                let piped = pipe_prompt(provider, bridged, &mut args);

                if over_limit {
                    prop_assert_eq!(piped.as_deref(), Some(prompt.as_str()));
                    prop_assert!(
                        args.iter().all(|a| a.len() <= PROMPT_ARG_LIMIT && a != &prompt),
                        "long prompt leaked into argv for {provider} (bridged={bridged})"
                    );
                    match provider {
                        "claude" | "opencode" => {
                            prop_assert_eq!(args.len(), before.len() - 2);
                        }
                        "codex" if bridged => {
                            prop_assert_eq!(args.last().map(String::as_str), Some("--"));
                        }
                        "codex" => {
                            prop_assert_eq!(args.last().map(String::as_str), Some("-"));
                        }
                        _ => unreachable!(),
                    }
                } else {
                    prop_assert_eq!(piped, None);
                    prop_assert_eq!(args, before);
                }
            }

            // Antigravity and Cursor keep prompts in argv (pipe_prompt never strips them).
            for provider in ["antigravity", "cursor"] {
                let (_, mut args) =
                    adapter_with_plan(provider, &prompt, None, access, plan_mode).unwrap();
                let before = args.clone();
                prop_assert_eq!(pipe_prompt(provider, bridged, &mut args), None);
                prop_assert_eq!(args, before);
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn windows_vendor_env_isolates_credentials_and_rejects_unsafe_vendor_ids(
            hostile_id in hostile_vendor_id_strategy(),
            valid_id in valid_vendor_id_strategy(),
            api_key in api_key_strategy(),
        ) {
            let dir = tempfile::tempdir().unwrap();
            let lease = dir.path().join("leases").join("turn.lease");

            let bad_vendor = Vendor {
                protocols: Vec::new(),
                company: false,
                id: hostile_id.clone(),
                name: "Bad".into(),
                base_url: "https://api.example.com/v1".into(),
                key: api_key.clone(),
                version: 1,
            };
            let mut codex_bad = Command::new("codex");
            prop_assert!(
                windows_vendor_environment(&mut codex_bad, &bad_vendor, &lease).is_err(),
                "hostile Codex vendor id unexpectedly accepted: {hostile_id:?}"
            );
            let mut claude_bad = Command::new("claude");
            prop_assert!(
                windows_claude_vendor_environment(&mut claude_bad, &bad_vendor, &lease).is_err(),
                "hostile Claude vendor id unexpectedly accepted: {hostile_id:?}"
            );

            let vendor = Vendor {
                protocols: Vec::new(),
                company: false,
                id: valid_id.clone(),
                name: "TestVendor".into(),
                base_url: "https://api.example.com/v1".into(),
                key: api_key.clone(),
                version: 1,
            };
            let expected_key = if api_key.is_empty() {
                "none"
            } else {
                api_key.as_str()
            };

            let mut codex_cmd = Command::new("codex");
            windows_vendor_environment(&mut codex_cmd, &vendor, &lease).unwrap();
            let codex_envs: Vec<(&OsStr, Option<&OsStr>)> =
                codex_cmd.as_std().get_envs().collect();
            for stripped in [
                "OPENAI_API_KEY",
                "CODEX_API_KEY",
                "CODEX_ACCESS_TOKEN",
                "CODEX_SQLITE_HOME",
                "OPENAI_FEDERATION_RULE_ID",
                "OPENAI_IDENTITY_TOKEN_FILE",
                "OPENAI_WORKLOAD_IDENTITY_CONTEXT",
                "OPENAI_BASE_URL",
            ] {
                prop_assert!(
                    codex_envs.contains(&(OsStr::new(stripped), None)),
                    "Codex command did not strip {stripped}"
                );
            }
            prop_assert!(codex_envs.contains(&(
                OsStr::new(CODEX_VENDOR_ENV),
                Some(OsStr::new(expected_key)),
            )));
            let expected_codex_home = dir.path().join("vendor-codex").join(&valid_id);
            prop_assert!(codex_envs.contains(&(
                OsStr::new("CODEX_HOME"),
                Some(expected_codex_home.as_os_str()),
            )));

            let codex_cfg = codex_vendor_values(&vendor, &lease, true);
            prop_assert!(
                codex_cfg.iter().any(|v| {
                    v == &format!("shell_environment_policy.exclude=[\"{CODEX_VENDOR_ENV}\"]")
                }),
                "Windows Codex config missing shell_environment_policy.exclude: {codex_cfg:?}"
            );

            let mut claude_cmd = Command::new("claude");
            windows_claude_vendor_environment(&mut claude_cmd, &vendor, &lease).unwrap();
            let claude_envs: Vec<(&OsStr, Option<&OsStr>)> =
                claude_cmd.as_std().get_envs().collect();
            for stripped in [
                "ANTHROPIC_AUTH_TOKEN",
                "CLAUDE_CODE_OAUTH_TOKEN",
                "ANTHROPIC_PROFILE",
                "ANTHROPIC_FEDERATION_RULE_ID",
                "ANTHROPIC_ORGANIZATION_ID",
                "ANTHROPIC_IDENTITY_TOKEN_FILE",
                "ANTHROPIC_CUSTOM_HEADERS",
                "CLAUDE_CODE_USE_BEDROCK",
                "CLAUDE_CODE_USE_VERTEX",
                "CLAUDE_CODE_USE_FOUNDRY",
            ] {
                prop_assert!(
                    claude_envs.contains(&(OsStr::new(stripped), None)),
                    "Claude command did not strip {stripped}"
                );
            }
            prop_assert!(claude_envs.contains(&(
                OsStr::new("ANTHROPIC_API_KEY"),
                Some(OsStr::new(expected_key)),
            )));
            prop_assert!(claude_envs.contains(&(
                OsStr::new("ANTHROPIC_BASE_URL"),
                Some(OsStr::new("https://api.example.com")),
            )));
        }
    }
}
