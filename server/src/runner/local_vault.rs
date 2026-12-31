//! The inherited filesystem boundary for restricted native turns.
use super::{Access, Duration, Path, PathBuf, Stdio};
use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    sync::{Mutex, OnceLock},
    time::{Instant, SystemTime},
};

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
const BWRAP: &str = "/usr/bin/bwrap";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Boundary {
    Native,
    Seatbelt,
    Bubblewrap,
    /// Hardened OS-sandbox fallback for an older native CLI (`codex < 0.173.0` or
    /// `claude < 2.1.285`) on a personal owner bot. Enforces full `Writes` + `hidden`
    /// (`protected_paths`) + `vault-runs` isolation from outside the CLI.
    SeatbeltFallback,
    BubblewrapFallback,
}

impl Boundary {
    pub(super) fn is_native(self) -> bool {
        self == Self::Native
    }

    pub(super) fn is_fallback(self) -> bool {
        matches!(self, Self::SeatbeltFallback | Self::BubblewrapFallback)
    }

    pub(super) fn is_bubblewrap(self) -> bool {
        matches!(self, Self::Bubblewrap | Self::BubblewrapFallback)
    }
}

/// The CLI's own sandbox is the boundary wherever it can enforce the staged-file policy.
pub(super) fn boundary(
    local: bool,
    provider: &str,
    access: Access,
    keyed: bool,
) -> Result<Option<Boundary>, &'static str> {
    if !local {
        return Ok(None);
    }
    if crate::isolate_workspaces() {
        // Keep provider-specific restrictions below. A full-access run still
        // receives only its own workspace, state and delegated credentials.
        if !Path::new(BWRAP).is_file() {
            return Err("Workspace isolation requires Bubblewrap");
        }
        if access == Access::Full {
            return match provider {
                "codex" | "claude" | "opencode" | "gemini" | "antigravity" | "cursor" => {
                    Ok(Some(Boundary::Bubblewrap))
                }
                _ => Err("Unsupported isolated runtime"),
            };
        }
    } else if access == Access::Full {
        return Ok(None);
    }
    match provider {
        // Bubblewrap leaves the network as it is, and OpenCode has no rule for its shell's.
        "opencode" if cfg!(target_os = "linux") && access == Access::Workspace => {
            Err("Linux 上的 OpenCode 暂不支持工作区模式，请改成只读或完全。")
        }
        // Codex's Linux sandbox masks the whole denied subtree, including a read-only
        // exception under it. Open a private read-only view outside that subtree.
        "codex" if !crate::isolate_workspaces() && !(cfg!(target_os = "linux") && keyed) => {
            Ok(Some(Boundary::Native))
        }
        "claude" if access == Access::Workspace && !crate::isolate_workspaces() => {
            Ok(Some(Boundary::Native))
        }
        "opencode" | "claude" if cfg!(target_os = "macos") && Path::new(SANDBOX_EXEC).is_file() => {
            Ok(Some(Boundary::Seatbelt))
        }
        "opencode" | "claude" | "codex"
            if cfg!(target_os = "linux") && Path::new(BWRAP).is_file() =>
        {
            Ok(Some(Boundary::Bubblewrap))
        }
        "opencode" | "claude" | "codex" if cfg!(target_os = "linux") => {
            Err("此受限模式需要 Linux 的 Bubblewrap（/usr/bin/bwrap）保护本机保险箱。")
        }
        // Its own sandbox lets the file tool out, so Seatbelt also walls in what it writes.
        "antigravity" if cfg!(target_os = "macos") && Path::new(SANDBOX_EXEC).is_file() => {
            Ok(Some(Boundary::Seatbelt))
        }
        "antigravity" => {
            Err("Antigravity 的只读和工作区模式要用 macOS 的沙盒，在这台电脑上请选完全权限。")
        }
        "cursor" => Err(super::GROK_NEEDS_FULL),
        // Built-in native Gemini runtime: enforce Seatbelt/Bubblewrap on restricted local turns
        // without requiring an external CLI version check, and fail closed when unavailable.
        "gemini" if cfg!(target_os = "macos") && Path::new(SANDBOX_EXEC).is_file() => {
            Ok(Some(Boundary::Seatbelt))
        }
        "gemini" if cfg!(target_os = "linux") && Path::new(BWRAP).is_file() => {
            Ok(Some(Boundary::Bubblewrap))
        }
        "gemini" if cfg!(target_os = "linux") => {
            Err("此受限模式需要 Linux 的 Bubblewrap（/usr/bin/bwrap）保护本机保险箱。")
        }
        "gemini" => Err("此受限模式无法保护本机保险箱，已停止启动。"),
        _ => Err("此受限模式无法保护本机保险箱，已停止启动。"),
    }
}

type NativeCheckKey = (PathBuf, SystemTime, u64, [u64; 3]);
const NATIVE_CHECK_TTL: Duration = Duration::from_secs(5 * 60);
const NATIVE_CHECK_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum NativeCheckError {
    NotFound,
    TooOld,
    TimedOut,
    Other,
}

pub(super) fn os_fallback_boundary() -> Option<Boundary> {
    if cfg!(target_os = "macos") && Path::new(SANDBOX_EXEC).is_file() {
        Some(Boundary::SeatbeltFallback)
    } else if cfg!(target_os = "linux") && Path::new(BWRAP).is_file() {
        Some(Boundary::BubblewrapFallback)
    } else {
        None
    }
}

/// Each binary's last answer, a pass or too old, and when it was given.
type NativeChecked = (Instant, Result<(), NativeCheckError>);
fn native_check_cache() -> &'static Mutex<HashMap<NativeCheckKey, NativeChecked>> {
    static CACHE: OnceLock<Mutex<HashMap<NativeCheckKey, NativeChecked>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn clear_native_check_cache() {
    native_check_cache().lock().unwrap().clear();
}

fn resolve_native_executable(binary: &str, cli_path: Option<&OsStr>) -> Option<PathBuf> {
    let path = || {
        cli_path
            .map(OsString::from)
            .or_else(crate::service::resolved_path)
    };
    #[cfg(windows)]
    {
        match binary {
            "claude" => crate::readiness::windows_claude(),
            "codex" => crate::readiness::windows_codex(),
            _ => None,
        }
        .or_else(|| crate::readiness::executable_on_path(binary, path().as_deref()))
    }
    #[cfg(not(windows))]
    {
        crate::readiness::executable_on_path(binary, path().as_deref())
    }
}

fn native_binary_key(resolved: &Path, minimum: [u64; 3]) -> Option<NativeCheckKey> {
    let canonical = std::fs::canonicalize(resolved).ok()?;
    let meta = std::fs::metadata(&canonical).ok()?;
    Some((canonical, meta.modified().ok()?, meta.len(), minimum))
}

/// Whether the CLI at `executable` is `minimum` or newer. A pass and a version too old are kept
/// for a few minutes, until the binary changes or the cache is cleared; a failed check is not.
pub(super) async fn check_native_executable(
    executable: &Path,
    minimum: [u64; 3],
    cli_path: Option<&OsStr>,
) -> Result<(), NativeCheckError> {
    let resolved = if executable.components().count() > 1 {
        executable.to_path_buf()
    } else {
        let name = executable.to_str().ok_or(NativeCheckError::NotFound)?;
        resolve_native_executable(name, cli_path).ok_or(NativeCheckError::NotFound)?
    };
    let cache_key = native_binary_key(&resolved, minimum);
    if let Some(key) = &cache_key {
        let mut cache = native_check_cache().lock().unwrap();
        if let Some((checked_at, outcome)) = cache.get(key) {
            if checked_at.elapsed() < NATIVE_CHECK_TTL {
                return outcome.clone();
            }
            cache.remove(key);
        }
    }
    let mut command = crate::service::tokio_command(&resolved);
    command.arg("--version");
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let output = match tokio::time::timeout(NATIVE_CHECK_TIMEOUT, command.output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(NativeCheckError::NotFound);
        }
        Ok(Err(_)) => return Err(NativeCheckError::Other),
        Err(_) => return Err(NativeCheckError::TimedOut),
    };
    if !output.status.success() {
        return Err(NativeCheckError::Other);
    }
    let version = String::from_utf8_lossy(&output.stdout);
    let outcome = if crate::cli_setup::cli_version(&version).is_none_or(|v| v.as_slice() < &minimum)
    {
        Err(NativeCheckError::TooOld)
    } else {
        Ok(())
    };
    if let Some(key) = cache_key {
        let mut cache = native_check_cache().lock().unwrap();
        let now = Instant::now();
        cache.retain(|_, (checked_at, _)| {
            now.saturating_duration_since(*checked_at) < NATIVE_CHECK_TTL
        });
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(key, (now, outcome.clone()));
    }
    outcome
}

fn native_requirement(binary: &str) -> ([u64; 3], &'static str) {
    super::cli_spec_by_binary(binary)
        .and_then(|s| s.native_vault_min)
        .unwrap_or_else(|| unreachable!("native vault sandbox provider"))
}

/// Boundary for Genmubot's built-in `api-bridge` runtime: uses the OS sandbox directly
/// without probing external `claude` or `codex` CLI versions.
pub(super) fn api_bridge_boundary(local: bool, access: Access) -> Result<Option<Boundary>, String> {
    boundary(local, "gemini", access, false).map_err(str::to_owned)
}

/// Resolves the effective local vault boundary. Restricted local turns NEVER skip the boundary
/// (even when the vault is currently empty, since secrets may be saved or staged concurrently);
/// personal owner bots on older `claude`/`codex` CLIs may fall back to a hardened outer OS sandbox.
#[allow(clippy::too_many_arguments)]
pub(super) async fn resolve_boundary(
    local: bool,
    provider: &str,
    binary: &str,
    cli_path: Option<&OsStr>,
    access: Access,
    keyed: bool,
    allow_os_fallback: bool,
) -> Result<Option<Boundary>, String> {
    let os_fallback = os_fallback_boundary();
    resolve_boundary_with(
        local,
        provider,
        binary,
        access,
        keyed,
        allow_os_fallback,
        os_fallback,
        || async {
            let (minimum, _) = native_requirement(binary);
            check_native_executable(Path::new(binary), minimum, cli_path).await
        },
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn resolve_boundary_with<F, Fut>(
    local: bool,
    provider: &str,
    binary: &str,
    access: Access,
    keyed: bool,
    allow_os_fallback: bool,
    os_fallback: Option<Boundary>,
    check_native: F,
) -> Result<Option<Boundary>, String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(), NativeCheckError>>,
{
    let initial = match boundary(local, provider, access, keyed) {
        Ok(None) => return Ok(None),
        Ok(Some(boundary)) => boundary,
        Err(message) => return Err(message.to_owned()),
    };
    if access == Access::Full || (initial != Boundary::Native && provider != "codex") {
        return Ok(Some(initial));
    }
    match check_native().await {
        Ok(()) => Ok(Some(initial)),
        Err(NativeCheckError::NotFound) => Err(super::launch_error(
            binary,
            &std::io::Error::from(std::io::ErrorKind::NotFound),
        )),
        Err(error) => {
            if allow_os_fallback {
                if let Some(fallback) = os_fallback {
                    return Ok(Some(fallback));
                }
            }
            if error == NativeCheckError::TooOld {
                let (_, message) = native_requirement(binary);
                return Err(message.to_owned());
            }
            let name = super::cli_spec_by_binary(binary).map_or(binary, |spec| spec.name);
            Err(format!("没能检查 {name} 的版本，所以没有启动。"))
        }
    }
}

/// Where a walled-in CLI may write besides the system's temporary folders: its own `state_dirs`
/// (and optional `state_prefixes` such as `~/.claude.json*`), and the Bot's `project` and `shared`
/// folders (`Walls::writable`) when `write_project` is true. It sees nothing under `hidden`
/// (`protected_paths`) except `readable_files` (such as this turn's `lease`, which its Genmubot
/// MCP proxy reads). Nor can it reach Genmubot's own API on these loopback `api_ports`, which
/// trusts local callers as the owner; its MCP proxy talks to the turn's own listener instead.
pub(super) struct Writes<'a> {
    pub(super) isolated_home: Option<&'a Path>,
    pub(super) state_dirs: Vec<PathBuf>,
    pub(super) state_prefixes: Vec<PathBuf>,
    pub(super) project: &'a Path,
    pub(super) write_project: bool,
    pub(super) shared: Vec<&'a Path>,
    pub(super) hidden: &'a [PathBuf],
    pub(super) readable_files: Vec<&'a Path>,
    pub(super) api_ports: Vec<u16>,
}

fn real_path(path: &Path) -> PathBuf {
    if let Ok(real) = path.canonicalize() {
        return real;
    }
    if let (Some(parent), Some(name)) = (path.parent().filter(|p| *p != path), path.file_name()) {
        return real_path(parent).join(name);
    }
    path.to_path_buf()
}

pub(super) fn command(
    boundary: Option<Boundary>,
    program: PathBuf,
    root: Option<&Path>,
    own: Option<(&Path, &Path)>,
    machine_data: Option<(&Path, &Path)>,
    writes: Option<Writes>,
) -> Result<(PathBuf, Vec<OsString>), String> {
    debug_assert!(
        boundary.is_none_or(|b| !b.is_fallback() || writes.is_some()),
        "OS-sandbox fallback must always pass full Writes restrictions"
    );
    if boundary.is_some() && root.is_none() {
        return Err("Missing sandbox root".into());
    }
    Ok(match boundary.zip(root) {
        Some((Boundary::Seatbelt | Boundary::SeatbeltFallback, root)) => {
            let (protected, lease) =
                machine_data.map_or((root, None), |(data, lease)| (data, Some(lease)));
            seatbelt(
                program,
                protected,
                own.map(|(source, _)| source),
                lease,
                writes,
            )
        }
        Some((Boundary::Bubblewrap | Boundary::BubblewrapFallback, root)) => {
            let writes = writes.ok_or("Missing workspace rules")?;
            bubblewrap(program, root, own, writes)?
        }
        _ => (program, Vec::new()),
    })
}

/// Mounts `path` at the same place inside the sandbox.
fn bind(args: &mut Vec<OsString>, flag: &str, path: &Path) {
    args.extend([flag.into(), path.into(), path.into()]);
}

fn bubblewrap(
    program: PathBuf,
    root: &Path,
    own: Option<(&Path, &Path)>,
    writes: Writes,
) -> Result<(PathBuf, Vec<OsString>), String> {
    let root_real = real_path(root);
    let data = writes
        .isolated_home
        .or_else(|| root_real.parent())
        .filter(|dir| dir.is_dir())
        .map(Path::to_path_buf);
    let project_real = real_path(writes.project);
    let shared_real: Vec<PathBuf> = writes.shared.iter().map(|p| real_path(p)).collect();
    let state_dirs: Vec<PathBuf> = writes.state_dirs.iter().map(|p| real_path(p)).collect();
    let state_prefixes: Vec<PathBuf> = writes.state_prefixes.iter().map(|p| real_path(p)).collect();
    let readable: Vec<PathBuf> = writes.readable_files.iter().map(|p| real_path(p)).collect();

    let mut args: Vec<OsString> = [
        "--die-with-parent",
        "--unshare-user",
        "--unshare-pid",
        "--unshare-ipc",
        "--ro-bind",
        "/",
        "/",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
    ]
    .map(Into::into)
    .into();

    if let Some(home) = writes.isolated_home {
        // A redirected state directory must never grant a bind of its new target.
        if data.is_none()
            || !root_real.starts_with(home)
            || root != root_real
            || writes.project != project_real
            || !project_real.is_dir()
            || shared_real
                .iter()
                .map(PathBuf::as_path)
                .ne(writes.shared.iter().copied())
            || state_dirs != writes.state_dirs
            || state_prefixes != writes.state_prefixes
            || readable
                .iter()
                .map(PathBuf::as_path)
                .ne(writes.readable_files.iter().copied())
            || own
                .is_some_and(|(source, _)| !source.starts_with(root) || real_path(source) != source)
        {
            return Err("Cannot isolate redirected workspace paths".into());
        }
        for state in &state_dirs {
            if state.starts_with(home) && !state.exists() {
                crate::service::private_dir(std::fs::DirBuilder::new().recursive(true))
                    .create(state)
                    .map_err(|_| "Cannot prepare provider state")?;
            }
        }
        // Neither a sibling's files created after launch nor its temporary
        // configuration can appear in this mount namespace.
        args.extend(["--tmpfs", "/tmp", "--tmpfs", "/var/tmp"].map(OsString::from));
    } else {
        bind(&mut args, "--bind", Path::new("/tmp"));
    }

    let under_data = |path: &Path| data.as_deref().is_some_and(|d| path.starts_with(d));

    for dir in &state_dirs {
        if !under_data(dir) && dir.is_dir() {
            bind(&mut args, "--bind", dir);
        }
    }
    for prefix in &state_prefixes {
        if !under_data(prefix) && prefix.is_file() {
            bind(&mut args, "--bind", prefix);
        }
    }
    if writes.write_project {
        if !under_data(&project_real) && project_real.is_dir() {
            bind(&mut args, "--bind", &project_real);
        }
        for dir in &shared_real {
            if !under_data(dir) && dir.is_dir() {
                bind(&mut args, "--bind", dir);
            }
        }
    }

    // Mask the entire server data directory (covering vault-runs, vault-items.{bin,key},
    // credentials.json, leases/, sqlite DBs, and any secrets created after launch) and re-expose
    // only this turn's read-only vault, lease/key files, own project (if nested), and CLI state.
    if let Some(data_dir) = &data {
        args.extend(["--tmpfs".into(), data_dir.as_path().into()]);
        if let Some(home) = writes.isolated_home {
            args.extend(["--tmpfs".into(), home.join(".cache").into_os_string()]);
            // The account's installed executables are shared. Never follow a
            // redirected install root into a workspace or the service database.
            for dir in [
                ".local/bin",
                ".local/lib",
                ".local/share/claude",
                ".local/share/agent",
                ".opencode/bin",
            ] {
                let path = home.join(dir);
                if path.is_dir() && real_path(&path) == path {
                    bind(&mut args, "--ro-bind", &path);
                }
            }
            for file in &state_prefixes {
                if file.starts_with(home) && file.is_file() {
                    bind(&mut args, "--bind", file);
                }
            }
        }
        if (project_real.starts_with(data_dir)
            || (writes.isolated_home.is_some() && project_real.starts_with("/tmp")))
            && project_real.is_dir()
        {
            let flag = if writes.write_project {
                "--bind"
            } else {
                "--ro-bind"
            };
            bind(&mut args, flag, &project_real);
        }
        for dir in &shared_real {
            if dir.starts_with(data_dir) && dir.is_dir() {
                let flag = if writes.write_project {
                    "--bind"
                } else {
                    "--ro-bind"
                };
                bind(&mut args, flag, dir);
            }
        }
        for dir in &state_dirs {
            if dir.starts_with(data_dir) && dir.is_dir() {
                bind(&mut args, "--bind", dir);
            }
        }
        if let Some((source, target)) = own {
            args.extend(["--ro-bind".into(), source.into(), target.into()]);
        }
        for file in &readable {
            if (file.starts_with(data_dir) && file.is_file())
                || (writes.isolated_home.is_some() && file.starts_with("/tmp") && file.exists())
            {
                bind(&mut args, "--ro-bind", file);
            }
        }
        args.extend(["--remount-ro".into(), data_dir.as_path().into()]);
    } else {
        args.extend(["--tmpfs".into(), root_real.as_path().into()]);
        if let Some((source, target)) = own {
            args.extend(["--ro-bind".into(), source.into(), target.into()]);
        }
        args.extend(["--remount-ro".into(), root_real.as_path().into()]);
    }

    // Mask protected paths outside data/ (such as sibling bot workspaces and backups/).
    for hidden in writes.hidden {
        let hidden_real = real_path(hidden);
        if under_data(&hidden_real)
            || root_real.starts_with(&hidden_real)
            || hidden_real.starts_with(&root_real)
        {
            continue;
        }
        if hidden_real.is_dir() {
            args.extend(["--tmpfs".into(), hidden_real.as_path().into()]);
            for dir in &state_dirs {
                if dir.starts_with(&hidden_real) && dir.is_dir() {
                    bind(&mut args, "--bind", dir);
                }
            }
            for file in &readable {
                if file.starts_with(&hidden_real) && file.is_file() {
                    bind(&mut args, "--ro-bind", file);
                }
            }
            args.extend(["--remount-ro".into(), hidden_real.as_path().into()]);
        } else if hidden_real.is_file() {
            args.extend([
                "--ro-bind".into(),
                "/dev/null".into(),
                hidden_real.as_path().into(),
            ]);
        }
    }

    args.extend(["--".into(), program.into()]);
    Ok((BWRAP.into(), args))
}

fn seatbelt(
    program: PathBuf,
    root: &Path,
    own: Option<&Path>,
    lease: Option<&Path>,
    writes: Option<Writes>,
) -> (PathBuf, Vec<OsString>) {
    let root_real = real_path(root);
    let mut profile = String::from(
        r#"(version 1)
(allow default)
(deny file-write* (subpath (param "PROTECTED_ROOT")))"#,
    );
    let mut args = Vec::new();
    path_parameter(&mut args, "PROTECTED_ROOT", &root_real);
    profile.push_str("\n(deny file-read* (require-all (subpath (param \"PROTECTED_ROOT\"))");
    if let Some(own) = own {
        profile.push_str(" (require-not (subpath (param \"VAULT_OWN\")))");
        path_parameter(&mut args, "VAULT_OWN", &real_path(own));
    }
    if let Some(lease) = lease {
        // The Genmubot MCP proxy opens only the lease for this turn.
        profile.push_str(" (require-not (literal (param \"TURN_LEASE\")))");
        path_parameter(&mut args, "TURN_LEASE", &real_path(lease));
    }
    profile.push_str("))");
    // Moving an ancestor would move the protected data away from this fixed path policy.
    for (index, ancestor) in root_real
        .ancestors()
        .skip(1)
        .filter(|path| path.parent().is_some())
        .enumerate()
    {
        let name = format!("VAULT_ANCESTOR_{index}");
        profile.push_str(&format!(
            "\n(deny file-write-unlink (literal (param \"{name}\")))"
        ));
        path_parameter(&mut args, &name, ancestor);
    }
    if let Some(writes) = writes {
        let state_dirs: Vec<PathBuf> = writes.state_dirs.iter().map(|p| real_path(p)).collect();
        let state_count = state_dirs.len();
        let mut allowed: Vec<PathBuf> = state_dirs;
        allowed.extend([
            PathBuf::from("/private/var/folders"),
            PathBuf::from("/private/tmp"),
            PathBuf::from("/dev"),
        ]);
        if writes.write_project {
            allowed.push(real_path(writes.project));
            allowed.extend(writes.shared.iter().map(|path| real_path(path)));
        }
        profile.push_str("\n(deny file-write* (require-not (require-any");
        for (index, path) in allowed.iter().enumerate() {
            let name = format!("WRITABLE_{index}");
            profile.push_str(&format!(" (subpath (param \"{name}\"))"));
            path_parameter(&mut args, &name, path);
        }
        for (index, prefix) in writes.state_prefixes.iter().enumerate() {
            let name = format!("WRITABLE_PREFIX_{index}");
            profile.push_str(&format!(" (prefix (param \"{name}\"))"));
            path_parameter(&mut args, &name, &real_path(prefix));
        }
        profile.push_str(")))");
        let readable: Vec<PathBuf> = writes.readable_files.iter().map(|p| real_path(p)).collect();
        for (index, file) in readable.iter().enumerate() {
            path_parameter(&mut args, &format!("HIDDEN_READ_{index}"), file);
        }
        // Paths inside `PROTECTED_ROOT` are already covered above; if `hidden` covers an
        // ancestor (such as `data` above `data/vault-runs`), preserve `VAULT_OWN` as well.
        let mut hidden_index = 0usize;
        for path in writes.hidden {
            let hidden_real = real_path(path);
            if hidden_real.starts_with(&root_real) {
                continue;
            }
            let covers_vault_root = root_real.starts_with(&hidden_real);
            let name = format!("HIDDEN_{hidden_index}");
            hidden_index += 1;
            let state_exceptions: Vec<usize> = allowed[..state_count]
                .iter()
                .enumerate()
                .filter(|(_, state)| state.starts_with(&hidden_real))
                .map(|(idx, _)| idx)
                .collect();
            let read_exceptions: Vec<usize> = readable
                .iter()
                .enumerate()
                .filter(|(_, file)| file.starts_with(&hidden_real))
                .map(|(idx, _)| idx)
                .collect();

            profile.push_str(&format!(
                "\n(deny file-write* (require-all (subpath (param \"{name}\"))"
            ));
            for idx in &state_exceptions {
                profile.push_str(&format!(
                    " (require-not (subpath (param \"WRITABLE_{idx}\")))"
                ));
            }
            profile.push_str("))");

            profile.push_str(&format!(
                "\n(deny file-read* (require-all (subpath (param \"{name}\"))"
            ));
            if covers_vault_root && own.is_some() {
                profile.push_str(" (require-not (subpath (param \"VAULT_OWN\")))");
            }
            for idx in &read_exceptions {
                profile.push_str(&format!(
                    " (require-not (literal (param \"HIDDEN_READ_{idx}\")))"
                ));
            }
            for idx in &state_exceptions {
                profile.push_str(&format!(
                    " (require-not (subpath (param \"WRITABLE_{idx}\")))"
                ));
            }
            profile.push_str("))");
            path_parameter(&mut args, &name, &hidden_real);
        }
        for port in writes.api_ports {
            profile.push_str(&format!(
                "\n(deny network-outbound (remote ip \"localhost:{port}\"))"
            ));
        }
    }
    args.extend(["-p".into(), profile.into(), "--".into(), program.into()]);
    (SANDBOX_EXEC.into(), args)
}

fn path_parameter(args: &mut Vec<OsString>, name: &str, path: &Path) {
    let mut parameter = OsString::from(name);
    parameter.push("=");
    parameter.push(path);
    args.extend(["-D".into(), parameter]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_sandboxes_remain_the_launcher_for_local_restricted_modes() {
        for access in [Access::ReadOnly, Access::Workspace] {
            assert_eq!(
                boundary(true, "codex", access, false),
                Ok(Some(Boundary::Native))
            );
            assert!(boundary(true, "cursor", access, false).is_err());
        }
        assert_eq!(
            boundary(true, "claude", Access::Workspace, true),
            Ok(Some(Boundary::Native))
        );
        assert_eq!(boundary(false, "codex", Access::Workspace, true), Ok(None));
        assert_eq!(boundary(true, "cursor", Access::Full, true), Ok(None));
        if cfg!(target_os = "macos") {
            assert_eq!(
                boundary(true, "claude", Access::ReadOnly, true),
                Ok(Some(Boundary::Seatbelt))
            );
            assert_eq!(
                boundary(true, "opencode", Access::Workspace, true),
                Ok(Some(Boundary::Seatbelt))
            );
            for access in [Access::ReadOnly, Access::Workspace] {
                assert_eq!(
                    boundary(true, "antigravity", access, false),
                    Ok(Some(Boundary::Seatbelt))
                );
            }
        }
        assert_eq!(
            boundary(false, "antigravity", Access::ReadOnly, false),
            Ok(None)
        );
        if cfg!(target_os = "linux") {
            assert!(boundary(true, "opencode", Access::Workspace, false).is_err());
            // A team sandbox and Full keep their own launch paths.
            assert_eq!(
                boundary(false, "opencode", Access::Workspace, false),
                Ok(None)
            );
            assert_eq!(boundary(true, "opencode", Access::Full, false), Ok(None));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn antigravity_writes_only_its_state_and_a_workspace_folder() {
        use std::{fs, process::Command};
        // Not under the system's temporary folders, which stay writable.
        let fixture = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let (home, project, root) = (base.join("home"), base.join("bot"), base.join("vault-runs"));
        let (shared, other) = (base.join("Projects"), base.join("other-bot"));
        let state = home.join(".gemini/antigravity-cli");
        for dir in [
            &state,
            &home.join(".gemini/config"),
            &project,
            &root,
            &shared,
            &other,
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(other.join("secret"), "x").unwrap();
        let leases = base.join("leases");
        fs::create_dir_all(&leases).unwrap();
        let lease = leases.join("turn.json");
        fs::write(&lease, "lease").unwrap();
        fs::write(leases.join("other.json"), "other").unwrap();
        let hidden = [other.clone(), root.clone(), leases.clone()];
        // Genmubot's API, which it may not call, and the turn's tool listener, which it may.
        let (api, tool) = (
            std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
            std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
        );
        let api_port = api.local_addr().unwrap().port();
        let tool_port = tool.local_addr().unwrap().port().to_string();
        let run = |workspace: bool| {
            let writes = Writes {
                isolated_home: None,
                state_dirs: vec![state.clone(), home.join("Library/Caches")],
                state_prefixes: Vec::new(),
                project: project.as_path(),
                write_project: workspace,
                shared: workspace.then_some(shared.as_path()).into_iter().collect(),
                hidden: &hidden,
                readable_files: vec![lease.as_path()],
                api_ports: vec![api_port],
            };
            let (program, args) = seatbelt("/bin/sh".into(), &root, None, None, Some(writes));
            Command::new(program)
                .args(args)
                .args([
                    "-c",
                    r#"/bin/echo x > "$1/made"; /bin/echo x > "$2/state"; /bin/echo x > "$3/escape"; /bin/echo x > "$4/rules"; /bin/echo x > "$5/made"; /bin/cat "$6/secret" "$7/other.json"; /bin/cat "$7/turn.json"; /usr/bin/nc -z -G 2 127.0.0.1 "$8" && /bin/echo api; /usr/bin/nc -z -G 2 127.0.0.1 "$9" && /bin/echo tool"#,
                    "fixture",
                ])
                .args([&project, &state, &base, &home.join(".gemini/config"), &shared, &other, &leases])
                .args([api_port.to_string(), tool_port.clone()])
                .output()
                .unwrap()
        };
        let output = run(true);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(project.join("made").exists(), "{stderr}");
        assert!(shared.join("made").exists());
        assert!(state.join("state").exists());
        assert!(!base.join("escape").exists());
        assert!(!home.join(".gemini/config/rules").exists());
        // Another Bot's folder and other turns' leases stay hidden; this turn's lease does not.
        assert_eq!(String::from_utf8_lossy(&output.stdout), "leasetool\n");
        fs::remove_file(project.join("made")).unwrap();
        fs::remove_file(shared.join("made")).unwrap();
        run(false);
        assert!(!project.join("made").exists());
        assert!(!shared.join("made").exists());
        assert!(!base.join("escape").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn task_vault_is_read_only_in_an_inherited_sandbox() {
        use std::{fs, process::Command};
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let data = base.join("data \"fixture\"");
        let root = data.join("vault-runs");
        let own = root.join("this-turn/vault");
        let peer = root.join("other-turn/vault");
        fs::create_dir_all(&own).unwrap();
        fs::create_dir_all(&peer).unwrap();
        let own_file = own.join("sample");
        let peer_file = peer.join("sample");
        fs::write(&own_file, "my fixture").unwrap();
        fs::write(&peer_file, "other fixture").unwrap();
        let work_file = base.join("work-file");

        let (program, args) = seatbelt("/bin/sh".into(), &root, Some(&own), None, None);
        let output = Command::new(program)
            .args(args)
            .args([
                "-ec",
                r#"
                    /bin/echo ordinary > "$1"
                    test "$(/bin/cat "$2")" = 'my fixture'
                    if /bin/cat "$3" >/dev/null; then echo 'peer read allowed'; exit 23; fi
                    if (/bin/echo changed > "$2"); then echo 'own write allowed'; exit 24; fi
                    if /bin/mv "$4" "$5"; then echo 'vault parent renamed'; exit 25; fi
                "#,
                "fixture",
            ])
            .args([
                &work_file,
                &own_file,
                &peer_file,
                &data,
                &base.join("moved"),
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(fs::read_to_string(work_file).unwrap().trim(), "ordinary");
        assert_eq!(fs::read_to_string(own_file).unwrap(), "my fixture");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn machine_data_exposes_only_this_turns_read_only_files() {
        use std::{fs, process::Command};
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let data = base.join("private-data");
        let root = data.join("vault-runs");
        let own = root.join("this-turn/vault");
        let peer = root.join("other-turn/vault");
        let leases = data.join("leases");
        for folder in [&own, &peer, &leases] {
            fs::create_dir_all(folder).unwrap();
        }
        let own_file = own.join("sample");
        let peer_file = peer.join("sample");
        let lease = leases.join("this-turn.json");
        let peer_lease = leases.join("other-turn.json");
        let private = data.join("account.json");
        let work_file = base.join("work-file");
        for path in [
            &own_file,
            &peer_file,
            &lease,
            &peer_lease,
            &private,
            &work_file,
        ] {
            fs::write(path, "fixture").unwrap();
        }

        let (program, args) = super::command(
            Some(Boundary::Seatbelt),
            "/bin/sh".into(),
            Some(&root),
            Some((&own, &own)),
            Some((&data, &lease)),
            None,
        )
        .unwrap();
        let output = Command::new(program)
            .args(args)
            .args([
                "-ec",
                r#"
                    test "$(/bin/cat "$1")" = fixture
                    test "$(/bin/cat "$2")" = fixture
                    test "$(/bin/cat "$3")" = fixture
                    for path in "$4" "$5" "$6"; do
                        if /bin/cat "$path" >/dev/null; then exit 23; fi
                    done
                    for path in "$1" "$2"; do
                        if (/bin/echo changed > "$path"); then exit 24; fi
                    done
                "#,
                "fixture",
            ])
            .args([
                &own_file,
                &lease,
                &work_file,
                &peer_file,
                &peer_lease,
                &private,
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn keyless_task_keeps_the_boundary_when_another_task_stages_later() {
        use std::{
            fs,
            io::{BufRead, BufReader, Write},
            process::{Command, Stdio},
        };
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let root = base.join("vault-runs");
        let late = root.join("later-turn");
        let file = late.join("sample");
        let (program, args) = seatbelt("/bin/sh".into(), &root, None, None, None);
        let mut child = Command::new(program)
            .args(args)
            .args([
                "-ec",
                r#"
                    echo ready
                    read -r staged
                    if /bin/cat "$1" >/dev/null; then echo 'late read allowed'; exit 26; fi
                    if (/bin/echo changed > "$1"); then echo 'late write allowed'; exit 27; fi
                "#,
                "fixture",
            ])
            .arg(&file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "ready");
        fs::create_dir_all(&late).unwrap();
        fs::write(&file, "late fixture").unwrap();
        writeln!(child.stdin.take().unwrap(), "staged").unwrap();
        let status = child.wait().unwrap();
        line.clear();
        stdout.read_line(&mut line).unwrap();
        assert!(status.success(), "{status}: {line}");
        assert_eq!(fs::read_to_string(file).unwrap(), "late fixture");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn check_native_caches_ok_and_invalidates_on_binary_change_or_clear() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("fake-codex");
        let count = dir.path().join("count");
        let write_script = |version: &str, padding: &str| {
            let script = format!(
                "#!/bin/sh\necho x >> \"{}\"\necho \"{}\"\n# {}\n",
                count.display(),
                version,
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

        // Passing version is cached: second call does not spawn.
        write_script("codex-cli 0.174.0", "good-v1");
        assert!(check_native_executable(&bin, [0, 173, 0], None)
            .await
            .is_ok());
        assert_eq!(runs(), 1);
        assert!(check_native_executable(&bin, [0, 173, 0], None)
            .await
            .is_ok());
        assert_eq!(runs(), 1);

        // Modifying binary len/mtime invalidates cache automatically.
        write_script("codex-cli 0.175.0", "good-v2-different-length");
        assert!(check_native_executable(&bin, [0, 173, 0], None)
            .await
            .is_ok());
        assert_eq!(runs(), 2);
        assert!(check_native_executable(&bin, [0, 173, 0], None)
            .await
            .is_ok());
        assert_eq!(runs(), 2);

        // Explicit cache clear forces re-probe.
        clear_native_check_cache();
        assert!(check_native_executable(&bin, [0, 173, 0], None)
            .await
            .is_ok());
        assert_eq!(runs(), 3);
    }

    /// Each forked run checks the CLI's version: one too old is asked once per binary, not once
    /// per turn. A check that failed is asked again.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_too_old_cli_is_checked_once_per_binary() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("fake-claude");
        let count = dir.path().join("count");
        let write_script = |said: &str, exit: u8| {
            let script = format!(
                "#!/bin/sh\necho x >> \"{}\"\necho \"{said}\"\nexit {exit}\n",
                count.display()
            );
            std::fs::write(&bin, script).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        };
        let runs = || {
            std::fs::read_to_string(&count)
                .map(|s| s.lines().count())
                .unwrap_or(0)
        };
        let check = || check_native_executable(&bin, [2, 1, 351], None);

        write_script("2.1.200 (Claude Code)", 0);
        for _ in 0..3 {
            assert_eq!(check().await, Err(NativeCheckError::TooOld));
        }
        assert_eq!(runs(), 1);
        // Another minimum is asked of its own.
        assert!(check_native_executable(&bin, [2, 1, 0], None).await.is_ok());
        assert_eq!(runs(), 2);

        // Updated, it is asked again.
        write_script("2.1.351 (Claude Code) updated", 0);
        assert!(check().await.is_ok());
        assert!(check().await.is_ok());
        assert_eq!(runs(), 3);

        // A check that failed is not kept.
        write_script("2.1.351 (Claude Code) but failing", 1);
        assert_eq!(check().await, Err(NativeCheckError::Other));
        assert_eq!(check().await, Err(NativeCheckError::Other));
        assert_eq!(runs(), 5);
    }

    #[tokio::test]
    async fn missing_binary_returns_not_found_and_not_version_error() {
        let missing = Path::new("/nonexistent-dir-for-genmubot-test/claude");
        assert_eq!(
            check_native_executable(missing, [2, 1, 285], None).await,
            Err(NativeCheckError::NotFound)
        );
        let empty_path = OsStr::new("");
        assert_eq!(
            check_native_executable(Path::new("claude"), [2, 1, 285], Some(empty_path)).await,
            Err(NativeCheckError::NotFound)
        );
        for keyed in [false, true] {
            let err = resolve_boundary_with(
                true,
                "claude",
                "claude",
                Access::Workspace,
                keyed,
                true,
                Some(Boundary::SeatbeltFallback),
                || async { Err(NativeCheckError::NotFound) },
            )
            .await
            .unwrap_err();
            assert!(
                err.starts_with("Cannot launch claude;"),
                "expected Cannot launch error, got: {err}"
            );
            assert!(
                !err.contains("2.1.285") && !err.contains("保险箱"),
                "must not blame vault or version when CLI is missing: {err}"
            );
        }
    }

    #[tokio::test]
    async fn restricted_modes_never_fail_open_for_cursor_unknown_or_missing_os_sandbox() {
        // Cursor and unknown providers ALWAYS fail closed in restricted modes, even with no vault keys.
        for (provider, binary) in [("cursor", "agent"), ("unknown", "unknown")] {
            for access in [Access::ReadOnly, Access::Workspace] {
                for os_fallback in [
                    None,
                    Some(Boundary::SeatbeltFallback),
                    Some(Boundary::BubblewrapFallback),
                ] {
                    assert!(
                        resolve_boundary_with(
                            true,
                            provider,
                            binary,
                            access,
                            false,
                            true,
                            os_fallback,
                            || async { Ok(()) },
                        )
                        .await
                        .is_err(),
                        "{provider} {access:?} {os_fallback:?} must fail closed"
                    );
                }
            }
        }

        // Older claude/codex NEVER return Ok(None) (no unprotected restricted turns).
        for (provider, binary, access, keyed) in [
            ("claude", "claude", Access::Workspace, false),
            ("claude", "claude", Access::Workspace, true),
            ("codex", "codex", Access::Workspace, false),
            ("codex", "codex", Access::ReadOnly, false),
        ] {
            // macOS Seatbelt fallback for personal owner bots
            assert_eq!(
                resolve_boundary_with(
                    true,
                    provider,
                    binary,
                    access,
                    keyed,
                    true,
                    Some(Boundary::SeatbeltFallback),
                    || async { Err(NativeCheckError::TooOld) },
                )
                .await,
                Ok(Some(Boundary::SeatbeltFallback)),
                "{provider} macOS fallback"
            );
            // Linux Bubblewrap fallback for personal owner bots
            assert_eq!(
                resolve_boundary_with(
                    true,
                    provider,
                    binary,
                    access,
                    keyed,
                    true,
                    Some(Boundary::BubblewrapFallback),
                    || async { Err(NativeCheckError::TimedOut) },
                )
                .await,
                Ok(Some(Boundary::BubblewrapFallback)),
                "{provider} Linux fallback"
            );
            // Without an OS sandbox, older CLI always fails closed with the version message.
            let err = resolve_boundary_with(
                true,
                provider,
                binary,
                access,
                keyed,
                true,
                None,
                || async { Err(NativeCheckError::TooOld) },
            )
            .await
            .unwrap_err();
            assert!(err.contains("保险箱"), "{provider}: {err}");
            // A check that gave no answer says nothing about the version.
            let err = resolve_boundary_with(
                true,
                provider,
                binary,
                access,
                keyed,
                true,
                None,
                || async { Err(NativeCheckError::TimedOut) },
            )
            .await
            .unwrap_err();
            assert!(err.starts_with("没能检查 "), "{provider}: {err}");

            // When OS fallback is disallowed (ScopedDesktopProfile::Machine/Api, team, review),
            // older claude AND codex stay strictly fail-closed even if Seatbelt/bwrap exists.
            assert!(
                resolve_boundary_with(
                    true,
                    provider,
                    binary,
                    access,
                    keyed,
                    false,
                    Some(Boundary::SeatbeltFallback),
                    || async { Err(NativeCheckError::TooOld) },
                )
                .await
                .is_err(),
                "{provider} must fail closed when allow_os_fallback is false"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn os_sandbox_fallback_denies_data_secrets_vault_runs_and_outside_writes() {
        use std::{fs, process::Command};
        let fixture = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let data = base.join("data");
        let workspaces = base.join("bots");
        let project = workspaces.join("my-bot");
        let other_bot = workspaces.join("other-bot");
        let home = base.join("home");
        let state_dir = home.join(".claude");
        let root = data.join("vault-runs");
        let own = root.join("this-turn/vault");
        let peer_vault = root.join("other-turn/vault");
        let leases = data.join("leases");
        for dir in [&project, &other_bot, &state_dir, &own, &peer_vault, &leases] {
            fs::create_dir_all(dir).unwrap();
        }
        // Compute protected_paths BEFORE vault-items.{bin,key} or credentials.json exist to prove
        // secrets created after turn launch are still denied by the outer OS sandbox.
        let mut hidden = super::super::protected_paths(&data, &workspaces, &project).unwrap();
        hidden.retain(|p| p != &root);

        let vault_bin = data.join("vault-items.bin");
        let vault_key = data.join("vault-items.key");
        let creds = data.join("credentials.json");
        let db = data.join("genmubot.sqlite3");
        let lease = leases.join("turn.json");
        let peer_lease = leases.join("other.json");
        let own_secret = own.join("MY_KEY");
        let peer_secret = peer_vault.join("PEER_KEY");
        let other_bot_file = other_bot.join("secret.txt");
        for (path, content) in [
            (&vault_bin, "vault-bin-secret"),
            (&vault_key, "vault-key-secret"),
            (&creds, "creds-secret"),
            (&db, "db-secret"),
            (&lease, "my-lease"),
            (&peer_lease, "peer-lease"),
            (&own_secret, "my-key"),
            (&peer_secret, "peer-key"),
            (&other_bot_file, "other-bot-secret"),
        ] {
            fs::write(path, content).unwrap();
        }

        let run = |write_project: bool| {
            let writes = Writes {
                isolated_home: None,
                state_dirs: vec![state_dir.clone()],
                state_prefixes: vec![home.join(".claude.json")],
                project: project.as_path(),
                write_project,
                shared: Vec::new(),
                hidden: &hidden,
                readable_files: vec![lease.as_path()],
                api_ports: Vec::new(),
            };
            let (program, args) = super::command(
                Some(Boundary::SeatbeltFallback),
                "/bin/sh".into(),
                Some(&root),
                Some((&own, &own)),
                None,
                Some(writes),
            )
            .unwrap();
            Command::new(program)
                .args(args)
                .args([
                    "-ec",
                    r#"
                        for secret in "$1" "$2" "$3" "$4" "$5" "$6" "$7"; do
                            if /bin/cat "$secret" >/dev/null 2>&1; then
                                echo "LEAKED:$secret"
                                exit 40
                            fi
                        done
                        test "$(/bin/cat "$8")" = "my-lease"
                        test "$(/bin/cat "$9")" = "my-key"
                        if (/bin/echo x > "${10}/escape") 2>/dev/null; then exit 41; fi
                        /bin/echo ok > "${11}/state"
                        /bin/echo ok > "${12}"
                        if (/bin/echo ok > "${13}/written") 2>/dev/null; then
                            echo "WROTE_PROJECT"
                        fi
                    "#,
                    "fixture",
                ])
                .args([
                    &vault_bin,
                    &vault_key,
                    &creds,
                    &db,
                    &peer_lease,
                    &peer_secret,
                    &other_bot_file,
                    &lease,
                    &own_secret,
                    &base,
                    &state_dir,
                    &home.join(".claude.json"),
                    &project,
                ])
                .output()
                .unwrap()
        };

        // Workspace mode: project & CLI state writable, all data/ secrets & outside writes denied.
        let ws = run(true);
        assert!(ws.status.success(), "{ws:?}");
        assert_eq!(String::from_utf8_lossy(&ws.stdout).trim(), "WROTE_PROJECT");
        assert!(project.join("written").exists());
        assert!(state_dir.join("state").exists());
        assert!(home.join(".claude.json").exists());
        assert!(!base.join("escape").exists());
        fs::remove_file(project.join("written")).unwrap();

        // ReadOnly mode: project writes denied too, all data/ secrets still denied.
        let ro = run(false);
        assert!(ro.status.success(), "{ro:?}");
        assert_eq!(String::from_utf8_lossy(&ro.stdout).trim(), "");
        assert!(!project.join("written").exists());
    }

    #[cfg(unix)]
    #[test]
    fn an_isolated_launch_rejects_a_redirected_provider_directory() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().canonicalize().unwrap();
        let project = home.join("project");
        let data = home.join("data");
        let state = home.join("state");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&data).unwrap();
        std::os::unix::fs::symlink(&data, &state).unwrap();
        let writes = Writes {
            isolated_home: Some(&home),
            state_dirs: vec![state],
            state_prefixes: Vec::new(),
            project: &project,
            write_project: true,
            shared: vec![],
            hidden: &[],
            readable_files: vec![],
            api_ports: Vec::new(),
        };
        assert!(super::command(
            Some(Boundary::Bubblewrap),
            "/bin/sh".into(),
            Some(&data),
            None,
            None,
            Some(writes)
        )
        .is_err());
    }

    #[test]
    fn bubblewrap_fallback_masks_data_and_restricts_writes() {
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let data = base.join("data");
        let workspaces = base.join("bots");
        let project = workspaces.join("my-bot");
        let other_bot = workspaces.join("other-bot");
        let root = data.join("vault-runs");
        let own = root.join("this-turn/vault");
        let leases = data.join("leases");
        for dir in [&project, &other_bot, &own, &leases] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let lease = leases.join("turn.json");
        std::fs::write(&lease, "lease").unwrap();
        let mut hidden = super::super::protected_paths(&data, &workspaces, &project).unwrap();
        hidden.retain(|p| p != &root);

        let build = |write_project: bool| {
            let writes = Writes {
                isolated_home: None,
                state_dirs: Vec::new(),
                state_prefixes: Vec::new(),
                project: project.as_path(),
                write_project,
                shared: Vec::new(),
                hidden: &hidden,
                readable_files: vec![lease.as_path()],
                api_ports: Vec::new(),
            };
            super::command(
                Some(Boundary::BubblewrapFallback),
                PathBuf::from("/usr/bin/codex"),
                Some(&root),
                Some((&own, &own)),
                None,
                Some(writes),
            )
            .unwrap()
        };

        let has_seq = |args: &[OsString], expected: &[&OsStr]| {
            args.windows(expected.len())
                .any(|w| w.iter().zip(expected).all(|(a, b)| a.as_os_str() == *b))
        };

        let (prog, ws_args) = build(true);
        assert_eq!(prog, PathBuf::from(BWRAP));
        assert!(has_seq(
            &ws_args,
            &[OsStr::new("--ro-bind"), OsStr::new("/"), OsStr::new("/")]
        ));
        assert!(has_seq(
            &ws_args,
            &[OsStr::new("--tmpfs"), data.as_os_str()]
        ));
        assert!(has_seq(
            &ws_args,
            &[OsStr::new("--remount-ro"), data.as_os_str()]
        ));
        assert!(has_seq(
            &ws_args,
            &[OsStr::new("--tmpfs"), other_bot.as_os_str()]
        ));
        assert!(has_seq(
            &ws_args,
            &[
                OsStr::new("--ro-bind"),
                lease.as_os_str(),
                lease.as_os_str()
            ]
        ));
        assert!(has_seq(
            &ws_args,
            &[OsStr::new("--ro-bind"), own.as_os_str(), own.as_os_str()]
        ));
        assert!(has_seq(
            &ws_args,
            &[
                OsStr::new("--bind"),
                project.as_os_str(),
                project.as_os_str()
            ]
        ));

        let (_, ro_args) = build(false);
        assert!(!has_seq(
            &ro_args,
            &[
                OsStr::new("--bind"),
                project.as_os_str(),
                project.as_os_str()
            ]
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn gemini_seatbelt_isolates_per_bot_sessions_and_hides_leases() {
        use std::{fs, process::Command};
        let fixture = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let data = base.join("data");
        let workspaces = base.join("bots");
        let project = workspaces.join("bot-a");
        let root = data.join("vault-runs");
        let sessions_a = data.join("gemini-sessions").join("bot-a");
        let sessions_b = data.join("gemini-sessions").join("bot-b");
        let leases = data.join("leases");
        for dir in [&project, &root, &sessions_a, &sessions_b, &leases] {
            fs::create_dir_all(dir).unwrap();
        }
        let other_session = sessions_b.join("sess-b.json");
        let lease_file = leases.join("turn.json");
        fs::write(&other_session, "bot-b-secret-history").unwrap();
        fs::write(&lease_file, "lease-token").unwrap();
        let hidden = super::super::protected_paths(&data, &workspaces, &project).unwrap();
        let writes = Writes {
            isolated_home: None,
            state_dirs: vec![sessions_a.clone()],
            state_prefixes: Vec::new(),
            project: project.as_path(),
            write_project: true,
            shared: Vec::new(),
            hidden: &hidden,
            readable_files: Vec::new(),
            api_ports: Vec::new(),
        };
        let (program, args) = super::command(
            Some(Boundary::Seatbelt),
            "/bin/sh".into(),
            Some(&root),
            None,
            None,
            Some(writes),
        )
        .unwrap();
        let output = Command::new(program)
            .args(args)
            .args([
                "-ec",
                r#"
                    /bin/echo ok > "$1/sess-a.json"
                    if /bin/cat "$2" >/dev/null 2>&1; then echo "LEAKED_PEER_SESSION"; exit 41; fi
                    if (/bin/echo poison > "$2") 2>/dev/null; then echo "POISONED_PEER_SESSION"; exit 42; fi
                    if /bin/cat "$3" >/dev/null 2>&1; then echo "LEAKED_LEASE"; exit 43; fi
                "#,
                "fixture",
            ])
            .args([&sessions_a, &other_session, &lease_file])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(sessions_a.join("sess-a.json").exists());
        assert_eq!(
            fs::read_to_string(&other_session).unwrap(),
            "bot-b-secret-history"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn api_bridge_seatbelt_isolates_per_bot_sessions_and_hides_leases_and_secrets() {
        use std::{fs, process::Command};
        let fixture = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let data = base.join("data");
        let workspaces = base.join("bots");
        let project = workspaces.join("bot-a");
        let root = data.join("vault-runs");
        let sessions_a = data.join("api-sessions").join("bot-a");
        let sessions_b = data.join("api-sessions").join("bot-b");
        let leases = data.join("leases");
        for dir in [&project, &root, &sessions_a, &sessions_b, &leases] {
            fs::create_dir_all(dir).unwrap();
        }
        let other_session = sessions_b.join("sess-b.json");
        let lease_file = leases.join("turn.json");
        let creds_file = data.join("credentials.json");
        fs::write(&other_session, "bot-b-api-history").unwrap();
        fs::write(&lease_file, "lease-token").unwrap();
        fs::write(&creds_file, r#"{"token":"secret"}"#).unwrap();
        let hidden = super::super::protected_paths(&data, &workspaces, &project).unwrap();
        let writes = Writes {
            isolated_home: None,
            state_dirs: vec![sessions_a.clone()],
            state_prefixes: Vec::new(),
            project: project.as_path(),
            write_project: true,
            shared: Vec::new(),
            hidden: &hidden,
            readable_files: Vec::new(),
            api_ports: Vec::new(),
        };
        let (program, args) = super::command(
            Some(Boundary::Seatbelt),
            "/bin/sh".into(),
            Some(&root),
            None,
            None,
            Some(writes),
        )
        .unwrap();
        let output = Command::new(program)
            .args(args)
            .args([
                "-ec",
                r#"
                    /bin/echo ok > "$1/sess-a.json"
                    if /bin/cat "$2" >/dev/null 2>&1; then echo "LEAKED_PEER_SESSION"; exit 41; fi
                    if (/bin/echo poison > "$2") 2>/dev/null; then echo "POISONED_PEER_SESSION"; exit 42; fi
                    if /bin/cat "$3" >/dev/null 2>&1; then echo "LEAKED_LEASE"; exit 43; fi
                    if /bin/cat "$4" >/dev/null 2>&1; then echo "LEAKED_CREDS"; exit 44; fi
                "#,
                "fixture",
            ])
            .args([&sessions_a, &other_session, &lease_file, &creds_file])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(sessions_a.join("sess-a.json").exists());
        assert_eq!(
            fs::read_to_string(&other_session).unwrap(),
            "bot-b-api-history"
        );
    }

    #[tokio::test]
    async fn local_vault_boundary_never_fails_open_or_forces_upgrade_when_os_fallback_applies() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let providers = [
            ("codex", "codex"),
            ("claude", "claude"),
            ("opencode", "opencode"),
            ("gemini", "genmubot"),
            ("antigravity", "agy"),
            ("cursor", "agent"),
            ("unknown", "unknown"),
        ];
        let accesses = [Access::ReadOnly, Access::Workspace, Access::Full];
        let fallbacks = [
            None,
            Some(Boundary::SeatbeltFallback),
            Some(Boundary::BubblewrapFallback),
        ];
        let outcomes: [Result<(), NativeCheckError>; 5] = [
            Ok(()),
            Err(NativeCheckError::NotFound),
            Err(NativeCheckError::TooOld),
            Err(NativeCheckError::TimedOut),
            Err(NativeCheckError::Other),
        ];

        for local in [false, true] {
            for (provider, binary) in providers {
                for access in accesses {
                    for keyed in [false, true] {
                        for allow_os_fallback in [false, true] {
                            for os_fallback in fallbacks {
                                for outcome in &outcomes {
                                    let checked = AtomicBool::new(false);
                                    let result = resolve_boundary_with(
                                        local,
                                        provider,
                                        binary,
                                        access,
                                        keyed,
                                        allow_os_fallback,
                                        os_fallback,
                                        || {
                                            checked.store(true, Ordering::SeqCst);
                                            let outcome = outcome.clone();
                                            async move { outcome }
                                        },
                                    )
                                    .await;

                                    if !local || access == Access::Full {
                                        assert_eq!(result, Ok(None));
                                        assert!(
                                            !checked.load(Ordering::SeqCst),
                                            "full/remote turns must not invoke native version check"
                                        );
                                        continue;
                                    }

                                    // Restricted local turns (including empty vault: keyed == false)
                                    // NEVER fail open (`Ok(None)`).
                                    assert_ne!(
                                        result,
                                        Ok(None),
                                        "restricted local turn failed open: provider={provider} access={access:?} keyed={keyed}"
                                    );

                                    if matches!(provider, "cursor" | "unknown") {
                                        assert!(
                                            result.is_err(),
                                            "{provider} must always fail closed in restricted mode"
                                        );
                                        continue;
                                    }

                                    let needs_native = boundary(local, provider, access, keyed)
                                        .is_ok_and(|b| {
                                            b == Some(Boundary::Native) || provider == "codex"
                                        });
                                    if !needs_native {
                                        continue;
                                    }

                                    match outcome {
                                        Ok(()) => {
                                            assert!(
                                                result.is_ok(),
                                                "healthy native CLI should pass"
                                            );
                                        }
                                        Err(NativeCheckError::NotFound) => {
                                            let err = result.unwrap_err();
                                            assert!(
                                                !err.contains("保险箱")
                                                    && !err.contains("0.173.0")
                                                    && !err.contains("2.1.285"),
                                                "missing binary must not force vault upgrade error: {err}"
                                            );
                                        }
                                        Err(
                                            NativeCheckError::TooOld
                                            | NativeCheckError::TimedOut
                                            | NativeCheckError::Other,
                                        ) => {
                                            if allow_os_fallback {
                                                if let Some(fb) = os_fallback {
                                                    assert_eq!(
                                                        result,
                                                        Ok(Some(fb)),
                                                        "personal bot with OS fallback must not force CLI upgrade"
                                                    );
                                                } else {
                                                    assert!(result.is_err());
                                                }
                                            } else {
                                                assert!(
                                                    result.is_err(),
                                                    "disallowed OS fallback must fail closed"
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires unprivileged user namespaces and Bubblewrap"]
    fn isolated_linux_concurrent_workspaces() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let root = tempfile::tempdir().unwrap();
        let home = root.path().canonicalize().unwrap();
        let data = home.join(".genmubot/data");
        let vault = data.join("vault-runs");
        let bots = home.join("Bot");
        let shared = home.join("Projects");
        let secret = data.join("credentials.json");
        let temporary = tempfile::NamedTempFile::new().unwrap();
        for folder in [&vault, &bots, &shared] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(&secret, "private").unwrap();
        let launch = |id: &str, peer: &str| {
            let project = bots.join(id);
            let own = vault.join(id);
            let state = data.join("api-sessions").join(id);
            for dir in [&project, &own, &state] {
                std::fs::create_dir_all(dir).unwrap();
            }
            std::fs::write(own.join("key"), id).unwrap();
            let writes = Writes {
                isolated_home: Some(&home),
                state_dirs: vec![state.clone()],
                state_prefixes: vec![],
                project: &project,
                write_project: true,
                shared: vec![&shared],
                hidden: &[],
                readable_files: vec![],
                api_ports: vec![],
            };
            let (program, args) =
                bubblewrap("/bin/sh".into(), &vault, Some((&own, &own)), writes).unwrap();
            Command::new(program)
                .args(args)
                .args([
                    "-ec",
                    r#"
                echo ready
                read -r gate
                test "$(cat "$own/key")" = "$id"
                test ! -e "$secret"
                test ! -e "$temporary"
                test ! -e "$vault/$peer/key"
                test ! -e "$bots/$peer"
                test ! -e "$bots/late"
                echo ok > "$project/ok"
                echo ok > "$shared/$id"
                echo ok > "$state/ok"
                if touch "$own/new" 2>/dev/null; then exit 1; fi
            "#,
                ])
                .env("id", id)
                .env("peer", peer)
                .env("secret", &secret)
                .env("temporary", temporary.path())
                .env("own", own)
                .env("vault", &vault)
                .env("bots", &bots)
                .env("project", project)
                .env("shared", &shared)
                .env("state", state)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap()
        };
        let mut children = [launch("a", "b"), launch("b", "a")];
        for child in &mut children {
            use std::io::BufRead;
            let mut ready = String::new();
            std::io::BufReader::new(child.stdout.take().unwrap())
                .read_line(&mut ready)
                .unwrap();
            assert_eq!(ready, "ready\n");
        }
        std::fs::create_dir(bots.join("late")).unwrap();
        for mut child in children {
            child.stdin.as_mut().unwrap().write_all(b"go\n").unwrap();
            assert!(child.wait().unwrap().success());
        }
        for id in ["a", "b"] {
            assert!(bots.join(id).join("ok").is_file());
            assert!(shared.join(id).is_file());
        }
    }
}
