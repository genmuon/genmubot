//! One-click install and sign-in for the CLIs. Commands and arguments are fixed here.
//! Login links and codes stay in memory.
mod packages;
mod updates;
#[cfg(windows)]
mod windows;

pub use updates::version as cli_version;
pub use updates::{hold_cli_users, upgrade_now, upgrade_shared};
pub use updates::{updates, upgrade};
#[cfg(windows)]
pub use windows::setup as windows_setup;

use super::*;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, Command},
    task::AbortHandle,
    time::timeout,
};

const TAIL: usize = 8 * 1024;
const INSTALL_LIMIT: Duration = Duration::from_secs(600);
// Codex's device code lasts 15 minutes.
const LOGIN_LIMIT: Duration = Duration::from_secs(900);

/// Each vendor's own installer, none of them needing sudo.
fn installer(provider: &str) -> Option<&'static str> {
    match provider {
        "claude" => Some("curl -fsSL https://claude.ai/install.sh | bash"),
        "codex" => Some("curl -fsSL https://chatgpt.com/codex/install.sh | sh"),
        "cursor" => Some("curl -fsS https://cursor.com/install | bash"),
        "antigravity" => Some("curl -fsSL https://antigravity.google/cli/install.sh | bash"),
        "opencode" => Some("curl -fsSL https://opencode.ai/install | bash"),
        _ => None,
    }
}
fn sign_in_command(provider: &str) -> Option<(&'static str, &'static [&'static str])> {
    match provider {
        "claude" => Some(("claude", &["auth", "login"])),
        "codex" => Some(("codex", &["login", "--device-auth"])),
        "cursor" => Some(("agent", &["login"])),
        "antigravity" => Some(("agy", &["acp", "--login"])),
        _ => None,
    }
}
#[derive(Default)]
struct Job {
    id: String,
    stage: &'static str,
    raw: Vec<u8>,
    url: Option<String>,
    code: Option<String>,
    error: Option<String>,
    stdin: Option<ChildStdin>,
    exchange: Option<tokio::sync::oneshot::Sender<bool>>,
    abort: Option<AbortHandle>,
    /// A browser callback only works when the browser and Codex are on this computer.
    codex_browser: bool,
    /// This sign-in received its own authorization code.
    sent: bool,
    confirming: bool,
    sign_in_failed: bool,
}
impl Job {
    fn active(&self) -> bool {
        !matches!(self.stage, "done" | "failed")
    }
    /// A link and its device code may arrive in different reads.
    fn absorb(&mut self, provider: &str, bytes: &[u8]) -> bool {
        if (self.confirming || self.sent) && takes_code(provider) {
            return false;
        }
        self.raw.extend_from_slice(bytes);
        let excess = self.raw.len().saturating_sub(TAIL);
        self.raw.drain(..excess);
        if self.stage != "signing_in" {
            return false;
        }
        let text = plain(&self.raw);
        // A read can stop halfway through a line, and half a link is worse than none yet.
        let Some((lines, _)) = text.rsplit_once('\n') else {
            return false;
        };
        let new_code = !self.codex_browser && self.code.is_none() && {
            self.code = one_time_code(lines);
            self.code.is_some()
        };
        if self.url.is_some() {
            return new_code;
        }
        self.url = if self.codex_browser {
            codex_browser_link(lines)
        } else {
            link(lines)
        };
        new_code || self.url.is_some()
    }
}
/// The CLI's own output as text: no colours or other terminal controls, and a line it redraws
/// in place (a spinner, a progress count) shows only as it was last drawn.
pub fn plain(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut chars = text.chars().peekable();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                // CSI ends on its final byte, `~` and `@` included, not only on a letter.
                Some('[') => {
                    chars.find(|c| ('@'..='~').contains(c));
                }
                // OSC, DCS, APC, PM and SOS run to BEL or the string terminator.
                Some(']' | 'P' | '_' | '^' | 'X') => {
                    chars.find(|c| matches!(c, '\u{7}' | '\\'));
                }
                // `ESC ( B` and the like: intermediates, then one final byte.
                Some(' '..='/') => {
                    chars.find(|c| ('0'..='~').contains(c));
                }
                _ => {}
            },
            '\r' if chars.peek() != Some(&'\n') => {
                out.truncate(out.rfind('\n').map_or(0, |at| at + 1));
            }
            '\n' | '\t' => out.push(c),
            c if !c.is_control() => out.push(c),
            _ => {}
        }
    }
    out
}
fn link(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|word| word.starts_with("https://"))
        .map(|word| word.trim_end_matches(['.', ',', ')', '>']).to_owned())
}
/// Native Codex opens this itself. The link in the app is a fallback for that same callback.
fn codex_browser_link(text: &str) -> Option<String> {
    text.split_whitespace().find_map(|word| {
        let raw = word.trim_end_matches(['.', ',', ')', '>']);
        let url = reqwest::Url::parse(raw).ok()?;
        if url.scheme() != "https"
            || url.host_str() != Some("auth.openai.com")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.path() != "/oauth/authorize"
        {
            return None;
        }
        let redirect = url.query_pairs().find(|(key, _)| key == "redirect_uri")?;
        let callback = reqwest::Url::parse(&redirect.1).ok()?;
        (callback.scheme() == "http"
            && matches!(
                callback.host_str(),
                Some("localhost" | "127.0.0.1" | "[::1]")
            )
            && callback.username().is_empty()
            && callback.password().is_none()
            && callback.path() == "/auth/callback")
            .then(|| raw.to_owned())
    })
}
/// Codex shows its device code alone on a line.
fn one_time_code(text: &str) -> Option<String> {
    text.lines().map(str::trim).find_map(|line| {
        ((6..=16).contains(&line.len())
            && line
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-'))
        .then(|| line.to_owned())
    })
}

/// Claude's sign-in page and Antigravity's both end on a code that goes back to the waiting CLI.
fn takes_code(provider: &str) -> bool {
    matches!(provider, "claude" | "antigravity")
}
#[derive(Default)]
struct JobsState {
    jobs: HashMap<String, Job>,
    cleaning: std::collections::HashSet<String>,
}
#[derive(Default)]
/// The jobs by provider, whether no more are taken (both read and written under the lock), and
/// the CLI updates last found.
pub struct Jobs(Mutex<JobsState>, AtomicBool, updates::Found);
impl Jobs {
    /// Takes no more jobs, unless an install, upgrade, sign-in or cleanup is under way: the
    /// backend is about to be replaced.
    pub fn close(&self) -> bool {
        let state = self.0.lock().unwrap();
        let idle = !state.jobs.values().any(Job::active) && state.cleaning.is_empty();
        self.1.fetch_or(idle, Ordering::SeqCst);
        idle
    }
    pub fn upgrading(&self, provider: &str) -> bool {
        let state = self.0.lock().unwrap();
        state
            .jobs
            .get(provider)
            .is_some_and(|job| job.stage == "upgrading")
            || state.cleaning.contains(provider)
    }
    pub fn snapshot(&self) -> Vec<Value> {
        let state = self.0.lock().unwrap();
        state
            .jobs
            .iter()
            .map(|(provider, job)| {
                json!({
                    "id": job.id,
                    "provider": provider,
                    "stage": job.stage,
                    "url": job.url.as_deref().filter(|_| !job.confirming),
                    "code": job.code.as_deref().filter(|_| !job.confirming),
                    "takes_code": takes_code(provider) && job.stage == "signing_in" && !job.confirming,
                    "confirming": job.confirming,
                    "sign_in_failed": job.sign_in_failed,
                    "output": match &job.code {
                        Some(code) => plain(&job.raw).replace(code, "[redacted]"),
                        None => plain(&job.raw),
                    },
                    "error": job.error,
                })
            })
            .collect()
    }
    pub fn begin(&self, provider: &str, stage: &'static str) -> Result<String, ApiError> {
        let mut state = self.0.lock().unwrap();
        if self.1.load(Ordering::SeqCst) {
            return Err(ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "服务器正在关闭".into(),
            ));
        }
        if state.jobs.get(provider).is_some_and(Job::active) || state.cleaning.contains(provider) {
            return Err(conflict("这个 CLI 正在设置中"));
        }
        let id = Uuid::new_v4().to_string();
        let job = Job {
            id: id.clone(),
            stage,
            ..Default::default()
        };
        state.jobs.insert(provider.to_owned(), job);
        Ok(id)
    }
    fn with<T>(&self, provider: &str, id: &str, change: impl FnOnce(&mut Job) -> T) -> Option<T> {
        let mut state = self.0.lock().unwrap();
        state
            .jobs
            .get_mut(provider)
            .filter(|j| j.id == id)
            .map(change)
    }
}

async fn read<R: AsyncRead + Unpin>(a: App, provider: String, job: String, stream: Option<R>) {
    let Some(mut stream) = stream else { return };
    let mut chunk = [0u8; 4096];
    while let Ok(n @ 1..) = stream.read(&mut chunk).await {
        // The sign-in shows in settings only, never in a bot's chat.
        if a.cli
            .with(&provider, &job, |j| j.absorb(&provider, &chunk[..n]))
            == Some(true)
        {
            a.sync.bump_boot();
        }
    }
}
async fn run(
    a: &App,
    provider: &str,
    job: &str,
    mut command: Command,
    limit: Duration,
    require_code: bool,
) -> Result<(), String> {
    command.stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.as_std_mut().process_group(0);
    }
    #[cfg(windows)]
    command.stdin(Stdio::piped());
    let mut child = command.spawn().map_err(|_| "命令启动不了".to_string())?;
    // Dropped on cancel too, which takes curl and the installer down with it.
    #[cfg(unix)]
    let _group = runner::ProcessGroupGuard(child.id());
    #[cfg(windows)]
    let (process_job, setup_stdin) = runner::windows::start_setup(&mut child)
        .await
        .map_err(|error| format!("无法启动受管的 CLI 安装或登录进程：{error}"))?;
    #[cfg(windows)]
    a.cli.with(provider, job, |j| j.stdin = Some(setup_stdin));
    if let Some(stdin) = child.stdin.take() {
        a.cli.with(provider, job, |j| j.stdin = Some(stdin));
    }
    let out = child.stdout.take();
    let err = child.stderr.take();
    let (app, p, j) = (a.clone(), provider.to_owned(), job.to_owned());
    let out = tokio::spawn(read(app, p, j, out));
    let (app, p, j) = (a.clone(), provider.to_owned(), job.to_owned());
    let err = tokio::spawn(read(app, p, j, err));
    let status = timeout(limit, child.wait()).await;
    #[cfg(windows)]
    drop(process_job);
    // A leftover descendant may hold the pipes open, so the last output gets a moment, not forever.
    let _ = timeout(Duration::from_secs(2), async {
        let _ = tokio::join!(out, err);
    })
    .await;
    match status {
        Err(_) => Err("等太久了".into()),
        Ok(Ok(status)) if status.success() => {
            if require_code && a.cli.with(provider, job, |job| job.sent) != Some(true) {
                return Err("请填写授权码。".into());
            }
            Ok(())
        }
        Ok(_) => Err("命令没有成功".into()),
    }
}
/// A browser handoff or a clean installer/CLI exit is not proof of sign-in. Freshly read
/// the same CLI profile, with enough time for a slow probe or a just-written credential.
async fn confirm_sign_in<F: std::future::Future<Output = Option<bool>>>(
    mut probe: impl FnMut() -> F,
    limit: Duration,
    interval: Duration,
) -> Result<(), String> {
    timeout(limit, async {
        let mut interval = interval;
        loop {
            if probe().await == Some(true) {
                return;
            }
            tokio::time::sleep(interval).await;
            interval = (interval * 2).min(Duration::from_secs(2));
        }
    })
    .await
    .map_err(|_| "登录没有完成：CLI 没有报告有效登录。".into())
}
/// Leave time for the person to sign in, but bound the CLI's work after submission.
async fn exchange(
    login: impl std::future::Future<Output = Result<(), String>>,
    received: tokio::sync::oneshot::Receiver<bool>,
    limit: Duration,
) -> Result<(), String> {
    tokio::pin!(login);
    tokio::select! {
        biased;
        result = &mut login => result,
        sent = received => {
            if !matches!(sent, Ok(true)) {
                return Err("这次登录已经结束".into());
            }
            timeout(limit, login).await.map_err(|_| "等太久了".to_owned())?
        }
    }
}

/// Some CLIs stay open after the browser finished. A fresh probe saying signed in ends the wait
/// (`true`); dropping `login` ends the CLI's process group.
async fn signed_in_early<F: std::future::Future<Output = Option<bool>>>(
    login: impl std::future::Future<Output = Result<(), String>>,
    probe: impl FnMut() -> F,
    interval: Duration,
) -> Result<bool, String> {
    tokio::select! {
        outcome = login => outcome.map(|()| false),
        Ok(()) = confirm_sign_in(probe, LOGIN_LIMIT, interval) => Ok(true),
    }
}

fn installed(a: &crate::App, provider: &str) -> bool {
    runner::catalog(a).as_array().is_some_and(|list| {
        list.iter()
            .any(|p| p["id"] == provider && p["installed"] == true)
    })
}
#[cfg(not(windows))]
fn shell_installer(mut command: Command, provider: &str) -> Result<Command, String> {
    command
        .args(["-o", "pipefail", "-c"])
        .arg(installer(provider).ok_or("未知的引擎")?)
        // Codex's installer would otherwise offer to start Codex when it finishes.
        .env("CODEX_NON_INTERACTIVE", "1")
        .env("NO_COLOR", "1");
    Ok(command)
}

const UNREACHABLE: &str =
    "安装没有完成：连不上下载网站。请检查网络或代理设置后重试，也可以改用 API 密钥。";
/// curl's codes for a proxy or host that does not resolve, a refused or timed-out connection,
/// and a failed TLS handshake or transfer; on Windows, the install worker's failed request.
fn unreachable(output: &str) -> bool {
    output.contains("reqwest::Error { kind: Request")
        || output.split("curl: (").skip(1).any(|rest| {
            matches!(
                rest.split(')').next(),
                Some("5" | "6" | "7" | "28" | "35" | "52" | "56")
            )
        })
}
/// What the owner can act on when the download site was out of reach; the output stays as it is.
fn install_error(a: &App, provider: &str, job: &str, error: String) -> String {
    let output = a.cli.with(provider, job, |j| plain(&j.raw));
    if output.is_some_and(|output| unreachable(&output)) {
        UNREACHABLE.into()
    } else {
        error
    }
}

/// A remote personal client can still use an ordinary CLI account. Only an owner
/// connecting through the team node uses the computer's subscription profile.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LoginTarget {
    Local,
    Remote,
    Machine,
}

async fn steps(
    a: &App,
    provider: &str,
    job: &str,
    install: bool,
    machine: bool,
) -> Result<(), String> {
    crate::service::wait_terminal_path().await;
    let team_opencode = provider == "opencode" && a.hooks.policy().shared(a);
    if install {
        // A button can outlive its inventory snapshot (e.g. a first login or a node switch).
        // Finish the job and refresh the provider without running an installer or another OAuth flow.
        readiness::clear_installed_cache();
        let available = if team_opencode {
            a.hooks.execution().team_opencode(a).is_some()
        } else {
            runner::cli_installed(a, provider)
        };
        if available {
            return Ok(());
        }
    }
    if install && team_opencode {
        let mut command = providers::cli(a, "bash");
        command.args([
            "-e",
            "-o",
            "pipefail",
            "-c",
            r#"
dir="$HOME/.opencode-team"
mkdir -m 750 -p "$dir"
stage="$(mktemp -d "$dir/install.XXXXXX")"
trap 'rm -rf -- "$stage"' EXIT
curl -fsSL https://opencode.ai/v2/install |
    HOME="$stage" SHELL=/bin/bash bash -s -- --no-modify-path
binary="$stage/.opencode/bin/opencode"
version="$("$binary" --version)"
version="${version#opencode }"
version="${version#v}"
if [[ ! "$version" =~ ^2\.([0-9]+)\.([0-9]+)$ ]] ||
    (( BASH_REMATCH[1] < 4 || (BASH_REMATCH[1] == 4 && BASH_REMATCH[2] < 4) )); then
    echo 'OpenCode 2.4.4 or later in the 2.x series is required.' >&2
    exit 1
fi
mv -f -- "$binary" "$dir/opencode"
"#,
        ]);
        crate::service::add_system_proxy(&mut command).await;
        run(a, provider, job, command, INSTALL_LIMIT, false)
            .await
            .map_err(|error| install_error(a, provider, job, error))?;
        return a
            .hooks
            .execution()
            .team_opencode(a)
            .is_some()
            .then_some(())
            .ok_or_else(|| "安装跑完了，但服务的 PATH 里找不到它".into());
    }
    #[cfg(windows)]
    if provider == "opencode" {
        if install {
            let (command, _stage) = windows::managed_install(a, "opencode")?;
            run(a, provider, job, command, INSTALL_LIMIT, false)
                .await
                .map_err(|error| {
                    install_error(a, provider, job, format!("OpenCode 安装没有完成：{error}"))
                })?;
        }
        let executable = readiness::windows_opencode().ok_or("找不到已安装的 OpenCode CLI")?;
        return if providers::windows_opencode_ready(a, &executable).await {
            Ok(())
        } else {
            Err(format!(
                "OpenCode 暂时无法使用免费模型 {}。请检查网络后重试。",
                providers::WINDOWS_OPENCODE_MODEL
            ))
        };
    }
    if install {
        #[cfg(windows)]
        let (mut command, _stage) = windows::managed_install(a, provider)?;
        #[cfg(not(windows))]
        let mut command = if let Some(root) = a.hooks.execution().cli_install_root(a) {
            if let Some(name) = updates::package(provider) {
                let mut command = providers::cli(a, "npm");
                command
                    .args(["install", "--global", "--prefix"])
                    .arg(root)
                    .arg(name);
                command
            } else {
                let mut command = shell_installer(providers::cli(a, "bash"), provider)?;
                command.env("HOME", root);
                command
            }
        } else {
            shell_installer(providers::cli(a, "bash"), provider)?
        };
        crate::service::add_system_proxy(&mut command).await;
        run(a, provider, job, command, INSTALL_LIMIT, false)
            .await
            .map_err(|error| install_error(a, provider, job, format!("安装没有完成：{error}")))?;
        readiness::clear_installed_cache();
        if !installed(a, provider) {
            return Err("安装跑完了，但服务的 PATH 里找不到它".into());
        }
        // Installing for the server must never start sign-in as its administrator.
        if a.hooks.execution().cli_install_root(a).is_some() {
            return Ok(());
        }
    }
    if install && provider == "opencode" {
        if !a.hooks.policy().in_team(a) {
            providers::prefer_private_free_model(a).await;
        }
        // Its free models answer already; an account is the owner's choice, later.
        return Ok(());
    }
    // Installing can finish with an already usable CLI. An explicit Antigravity login
    // must authenticate even if a different credential already makes its models available.
    let signed_in = || providers::setup_signed_in(a, provider, machine);
    // A local account check can stay positive after the service rejected a turn.
    // In that case the new authorization command itself must finish.
    let previous = if install || provider != "antigravity" {
        signed_in().await
    } else {
        None
    };
    let reconfirm = previous != Some(false) && a.probes.login_unconfirmed(provider);
    if !reconfirm && previous == Some(true) {
        return Ok(());
    }
    a.cli.with(provider, job, |j| {
        j.stage = "signing_in";
        j.raw.clear();
    });
    if install {
        a.sync.bump_boot();
    }
    #[cfg(windows)]
    let command = {
        let browser = a
            .cli
            .with(provider, job, |j| j.codex_browser)
            .unwrap_or_default();
        windows::command(a, windows_login_operation(provider, browser))?
    };
    #[cfg(not(windows))]
    let command = {
        let (binary, args) = sign_in_command(provider).ok_or("Unknown provider")?;
        let mut command = if machine {
            providers::machine_command(a, binary)
        } else {
            providers::cli(a, binary)
        };
        command
            .args(args)
            .stdin(Stdio::piped())
            // The link goes to whoever pressed the button, not to a browser on this machine.
            .env("BROWSER", "/usr/bin/true")
            .env("NO_OPEN_BROWSER", "1")
            .env("NO_BROWSER", "true")
            .env("NO_COLOR", "1");
        command
    };
    let login = run(
        a,
        provider,
        job,
        command,
        LOGIN_LIMIT,
        provider == "antigravity",
    );
    let login = async {
        if !takes_code(provider) {
            return login.await;
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        a.cli
            .with(provider, job, |j| j.exchange = Some(tx))
            .ok_or_else(|| "这次登录已经结束".to_owned())?;
        exchange(login, rx, Duration::from_secs(35)).await
    };
    let early = if !reconfirm && matches!(provider, "claude" | "codex" | "cursor") {
        signed_in_early(login, signed_in, Duration::from_secs(2)).await
    } else {
        login.await.map(|()| false)
    }
    .map_err(|error| format!("登录没有完成：{error}"))?;
    if early {
        return Ok(());
    }
    if provider == "antigravity" {
        // `agy acp --login` exits after Google's authorization exchange. Model discovery
        // can use other credentials and does not confirm the exchange.
        return Ok(());
    }
    if matches!(provider, "claude" | "cursor" | "codex") {
        a.cli.with(provider, job, |job| {
            job.confirming = true;
            job.stdin = None;
        });
        a.sync.bump_boot();
        confirm_sign_in(
            signed_in,
            Duration::from_secs(35),
            Duration::from_millis(400),
        )
        .await?;
    }
    Ok(())
}
async fn set_up(a: App, provider: String, job: String, install: bool, target: LoginTarget) {
    let machine = target == LoginTarget::Machine && runner::machine_provider(&provider);
    let outcome = steps(&a, &provider, &job, install, machine).await;
    settle(&a, &provider, &job, outcome);
}
fn clear_provider_state(a: &App, provider: &str) {
    a.probes.forget_cli(provider);
    notify_provider_change(a, provider);
}
fn notify_provider_change(a: &App, provider: &str) {
    a.limits.forget();
    runner::local_vault::clear_native_check_cache();
    runner::command::clear_cursor_plugin_cache();
    readiness::clear_installed_cache();
    a.warm_pool.evict_provider(provider);
    a.sync.bump_boot();
}
fn settle(a: &App, provider: &str, job: &str, outcome: Result<(), String>) {
    if a.cli
        .with(provider, job, |j| {
            // Invalidate before a remote reader can see the terminal job.
            a.probes
                .finish_setup(provider, outcome.is_ok() && j.stage == "signing_in");
            j.stdin = None;
            j.exchange = None;
            j.confirming = false;
            let url = j.url.take();
            let code = j.code.take();
            match outcome {
                Ok(()) => {
                    j.stage = "done";
                    j.raw.clear();
                }
                Err(error) => {
                    j.sign_in_failed = j.stage == "signing_in";
                    if j.sign_in_failed {
                        j.raw = plain(&j.raw)
                            .lines()
                            .filter(|line| {
                                !line.contains("https://auth.openai.com/")
                                    && !url.as_ref().is_some_and(|url| line.contains(url))
                                    && !code.as_ref().is_some_and(|code| line.contains(code))
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                            .into_bytes();
                    }
                    j.stage = "failed";
                    j.error = Some(match &code {
                        Some(code) => error.replace(code, "[redacted]"),
                        None => error,
                    });
                }
            }
        })
        .is_some()
    {
        notify_provider_change(a, provider);
    }
}

#[cfg(any(windows, test))]
fn windows_login_operation(provider: &str, codex_browser: bool) -> &'static str {
    match provider {
        "claude" => "login-claude",
        "cursor" => "login-cursor",
        "antigravity" => "login-antigravity",
        "codex" if !codex_browser => "login-codex-device",
        _ => "login",
    }
}

/// The contained worker's operation that installs each CLI Genmubot manages on Windows.
#[cfg(any(windows, test))]
fn windows_install_operation(provider: &str) -> Option<&'static str> {
    Some(match provider {
        "claude" => "install-claude",
        "codex" => "install-codex",
        "opencode" => "install-opencode",
        "cursor" => "install-cursor",
        "antigravity" => "install-antigravity",
        _ => return None,
    })
}

#[cfg(any(windows, test))]
const CURSOR_DOWNLOADS: &str = "https://downloads.cursor.com/lab/";

/// The release the installer script names, only if its download folder is Cursor's own for it.
#[cfg(any(windows, test))]
fn cursor_windows_release(script: &str) -> Option<String> {
    let quoted = |name: &str| {
        script.lines().find_map(|line| {
            let value = line.trim().strip_prefix(name)?.trim_start();
            Some(value.strip_prefix("= '")?.strip_suffix('\'')?.to_owned())
        })
    };
    let version = quoted("$version")?;
    (readiness::cursor_bundle_version(&version)
        && quoted("$downloadUrl")? == format!("{CURSOR_DOWNLOADS}{version}/"))
    .then_some(version)
}

/// Like Claude's and Codex's, only the x64 package: Windows on Arm runs it emulated.
#[cfg(any(windows, test))]
fn cursor_windows_package(version: &str) -> String {
    format!("{CURSOR_DOWNLOADS}{version}/windows/x64/agent-cli-package.zip")
}

/// `<sha256>  agent-cli-package.zip`, as Cursor publishes it beside the package.
#[cfg(any(windows, test))]
fn cursor_checksum(text: &str) -> Option<String> {
    let (hash, name) = text.trim().split_once("  ")?;
    (name == "agent-cli-package.zip"
        && hash.len() == 64
        && hash.bytes().all(|b| b.is_ascii_hexdigit()))
    .then(|| hash.to_ascii_lowercase())
}

/// Version, download and SHA512 of the release, only from Google's own bucket for this CLI.
#[cfg(any(windows, test))]
fn antigravity_windows_release(manifest: &Value) -> Option<(Vec<u64>, String, String)> {
    let version = manifest["version"].as_str().and_then(updates::version)?;
    let url = manifest["url"]
        .as_str()
        .and_then(|url| reqwest::Url::parse(url).ok())
        .filter(|url| {
            url.scheme() == "https"
                && url.host_str() == Some("storage.googleapis.com")
                && url.port().is_none()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url
                    .path()
                    .starts_with("/antigravity-public/antigravity-cli/")
                && url.path().ends_with(".exe")
        })?;
    let sha512 = manifest["sha512"]
        .as_str()
        .filter(|hash| hash.len() == 128 && hash.bytes().all(|b| b.is_ascii_hexdigit()))?;
    Some((version, url.to_string(), sha512.to_ascii_lowercase()))
}

pub fn start(a: &App, provider: &str, install: bool, target: LoginTarget) -> ApiResult {
    if !runner::enabled(provider) {
        return Err(bad(runner::UNAVAILABLE));
    }
    let stage = if install || (cfg!(windows) && provider == "opencode") {
        "installing"
    } else {
        "signing_in"
    };
    let job = a.cli.begin(provider, stage)?;
    a.cli
        .with(provider, &job, |j| {
            j.codex_browser = cfg!(windows) && provider == "codex" && target == LoginTarget::Local;
            j.abort = Some(
                tokio::spawn(set_up(
                    a.clone(),
                    provider.to_owned(),
                    job.clone(),
                    install,
                    target,
                ))
                .abort_handle(),
            );
        })
        .ok_or_else(|| conflict("这个请求已经结束"))?;
    a.sync.bump_boot();
    Ok(Json(json!({ "job": job })))
}

pub fn install_now(a: &App, id: &str, target: LoginTarget) -> ApiResult {
    if !runner::enabled(id) {
        return Err(bad(runner::UNAVAILABLE));
    }
    if installer(id).is_none() {
        return Err(bad("未知的引擎"));
    }
    start(a, id, true, target)
}

pub fn sign_in_now(a: &App, id: &str, target: LoginTarget) -> ApiResult {
    if !runner::enabled(id) {
        return Err(bad(runner::UNAVAILABLE));
    }
    if sign_in_command(id).is_none() && !(cfg!(windows) && id == "opencode") {
        return Err(bad("未知的引擎"));
    }
    if !installed(a, id) {
        return Err(conflict("请先安装这个 CLI"));
    }
    start(a, id, false, target)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenCodeKey {
    key: String,
}

fn is_console_key(key: &str) -> bool {
    // Console issues oc_sk_ keys. Earlier Zen keys were sk- plus 64 alphanumeric characters.
    let current = key.strip_prefix("oc_sk_").is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    });
    let legacy = key.strip_prefix("sk-").is_some_and(|suffix| {
        suffix.len() == 64 && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
    });
    key.len() <= 4096 && (current || legacy)
}

/// The CLI opens a password-protected loopback server for its native credential API.
/// The user's key only goes in the JSON body, and the server is dropped after the request.
pub async fn save_opencode_key(a: &App, form: Json<OpenCodeKey>) -> ApiResult {
    save_opencode_key_for(a, form, || Ok(())).await
}

pub async fn save_opencode_key_for(
    a: &App,
    Json(form): Json<OpenCodeKey>,
    still_allowed: impl Fn() -> Result<(), ApiError>,
) -> ApiResult {
    still_allowed()?;
    if !runner::enabled("opencode") {
        return Err(bad(runner::UNAVAILABLE));
    }
    if !installed(a, "opencode") {
        return Err(conflict("请先安装这个 CLI"));
    }
    let key = form.key.trim();
    if !is_console_key(key) {
        return Err(bad("请输入有效的 OpenCode Console API 密钥"));
    }
    still_allowed()?;
    let saved = timeout(
        Duration::from_secs(45),
        store_opencode_key(a, key, &still_allowed),
    )
    .await;
    match saved {
        Ok(Ok(Some(()))) => {}
        Ok(Err(error)) => return Err(error),
        Ok(Ok(None)) | Err(_) => return Err(conflict("OpenCode 未能保存密钥，请重试")),
    }
    a.probes.forget_cli("opencode");
    a.limits.forget();
    still_allowed()?;
    Ok(Json(json!({"saved":true})))
}

/// Given to the OpenCode server it starts for the purpose, which listens on the loopback where it
/// runs: in a team that is the person's sandbox, so the whole of it runs there.
async fn store_opencode_key(
    a: &crate::App,
    key: &str,
    still_allowed: &impl Fn() -> Result<(), ApiError>,
) -> Result<Option<()>, ApiError> {
    if !a.hooks.policy().in_team(a)
        || cfg!(test)
        || a.hooks
            .test()
            .is_some_and(|t| t.skip_team_opencode_sandbox())
    {
        return opencode_auth_to(|| providers::cli(a, "opencode"), Some(key), still_allowed).await;
    }
    still_allowed()?;
    let mut job = providers::cli(a, crate::hooks::TEAM_RUN_PROGRAM);
    let Ok(mut child) = job.arg(OPENCODE_KEY).stdin(Stdio::piped()).spawn() else {
        return Ok(None);
    };
    let Some(mut stdin) = child.stdin.take() else {
        return Ok(None);
    };
    if stdin.write_all(key.as_bytes()).await.is_err() {
        return Ok(None);
    }
    drop(stdin);
    Ok(child
        .wait()
        .await
        .ok()
        .filter(|status| status.success())
        .map(|_| ()))
}

/// `genmubot team-opencode-key`, in a person's sandbox: the key on standard input.
pub const OPENCODE_KEY: &str = "team-opencode-key";

pub async fn opencode_key_command() -> Result<(), Box<dyn std::error::Error>> {
    let mut key = String::new();
    tokio::io::stdin().read_to_string(&mut key).await?;
    let here = std::env::current_dir()?;
    opencode_auth_to(|| sandbox_opencode(&here), Some(key.trim()), &|| Ok(()))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "OpenCode did not take the key".into())
}

fn sandbox_opencode(here: &std::path::Path) -> Command {
    let mut command = Command::new("opencode");
    command
        .current_dir(here)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    command
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignInCode {
    code: String,
    job: Option<String>,
}
/// Send the browser's authorization code to the waiting sign-in process.
pub async fn submit_code(
    State(a): State<App>,
    Path(id): Path<String>,
    form: Json<SignInCode>,
) -> ApiResult {
    submit_code_for(&a, &id, form, |action| action(), || Ok(())).await
}

pub async fn submit_code_for(
    a: &App,
    id: &str,
    Json(form): Json<SignInCode>,
    guard: impl FnOnce(
        Box<dyn FnOnce() -> Result<Option<(String, ChildStdin)>, ApiError> + '_>,
    ) -> Result<Option<(String, ChildStdin)>, ApiError>,
    still_allowed: impl Fn() -> Result<(), ApiError>,
) -> ApiResult {
    let code = form.code.trim();
    if code.is_empty() || code.len() > 2048 || code.chars().any(char::is_control) {
        return Err(bad("登录码无效"));
    }
    if !takes_code(id) {
        return Err(conflict("没有等待登录码的登录"));
    }
    let job_filter = form.job.as_deref();
    let waiting = guard(Box::new(move || {
        let mut state = a.cli.0.lock().unwrap();
        let job = state.jobs.get_mut(id).filter(|j| {
            j.stage == "signing_in" && !j.confirming && job_filter.is_none_or(|job| job == j.id)
        });
        Ok(job.and_then(|j| {
            let input = j.stdin.take()?;
            // Reserve this single submission before the CLI can echo anything.
            j.confirming = true;
            Some((j.id.clone(), input))
        }))
    }))?;
    let (job, mut stdin) = waiting.ok_or_else(|| conflict("没有等待登录码的登录"))?;
    if let Err(error) = still_allowed() {
        a.cli.with(id, &job, |j| {
            j.confirming = false;
            j.stdin = Some(stdin);
        });
        return Err(error);
    }
    let sent = stdin.write_all(format!("{code}\n").as_bytes()).await;
    a.cli.with(id, &job, |j| {
        j.sent = sent.is_ok();
        if let Some(notify) = j.exchange.take() {
            let _ = notify.send(j.sent);
        }
    });
    // A pipe reader can wait for EOF after the line. Never keep a second prompt open.
    drop(stdin);
    a.sync.bump_boot();
    sent.map_err(|_| conflict("这次登录已经结束"))?;
    still_allowed()?;
    Ok(Json(json!({"sent":true, "job":job})))
}

pub fn cancel_now(a: &App, id: &str) -> ApiResult {
    let abort = {
        let mut state = a.cli.0.lock().unwrap();
        let job = state.jobs.get(id);
        if job.is_some_and(|job| job.stage == "upgrading") || state.cleaning.contains(id) {
            return Err(conflict("CLI 正在替换程序文件，请等待升级完成。"));
        }
        if job.is_some() {
            state.jobs.remove(id).and_then(|job| job.abort)
        } else {
            None
        }
    };
    if let Some(abort) = abort {
        abort.abort();
    }
    a.sync.bump_boot();
    Ok(Json(json!({"cancelled":true})))
}

pub async fn cancel(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    cancel_now(&a, &id)
}

/// `genmubot team-opencode-logout`, in a person's sandbox.
pub const OPENCODE_LOGOUT: &str = "team-opencode-logout";

pub async fn opencode_logout_command() -> Result<(), Box<dyn std::error::Error>> {
    let here = std::env::current_dir()?;
    opencode_auth_to(|| sandbox_opencode(&here), None, &|| Ok(()))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "OpenCode did not clear the credential".into())
}

async fn clear_opencode_account(
    a: &App,
    still_allowed: &impl Fn() -> Result<(), ApiError>,
) -> Result<Option<()>, ApiError> {
    if !a.hooks.policy().in_team(a)
        || cfg!(test)
        || a.hooks
            .test()
            .is_some_and(|t| t.skip_team_opencode_sandbox())
    {
        return opencode_auth_to(|| providers::cli(a, "opencode"), None, still_allowed).await;
    }
    still_allowed()?;
    let mut job = providers::cli(a, crate::hooks::TEAM_RUN_PROGRAM);
    let Ok(mut child) = job.arg(OPENCODE_LOGOUT).stdin(Stdio::null()).spawn() else {
        return Ok(None);
    };
    Ok(child
        .wait()
        .await
        .ok()
        .filter(|status| status.success())
        .map(|_| ()))
}

/// Keep the server, its input and its output alive through the native API call.
/// Some(key) saves a Console key, None signs out.
async fn opencode_auth_to(
    cli: impl Fn() -> Command,
    key: Option<&str>,
    still_allowed: &impl Fn() -> Result<(), ApiError>,
) -> Result<Option<()>, ApiError> {
    let Ok(version) = cli().arg("--version").output().await else {
        return Ok(None);
    };
    if !version.status.success() {
        return Ok(None);
    }
    let Some(version) = std::str::from_utf8(&version.stdout)
        .ok()
        .and_then(|text| updates::version(text.trim()))
    else {
        return Ok(None);
    };
    still_allowed()?;
    let password = Uuid::new_v4().to_string();
    let mut command = cli();
    command
        .args(["serve", "--hostname", "127.0.0.1", "--port", "0"])
        .stdin(Stdio::piped())
        .env("OPENCODE_SERVER_USERNAME", "opencode")
        .env("OPENCODE_SERVER_PASSWORD", &password);
    match version[0] {
        1 => {
            command.arg("--no-mdns").env_remove("OPENCODE_AUTH_CONTENT");
        }
        2 => {
            command.arg("--stdio").env("OPENCODE_PASSWORD", &password);
        }
        _ => return Ok(None),
    }
    let Some(directory) = command
        .as_std()
        .get_current_dir()
        .and_then(|dir| dir.to_str())
        .map(str::to_owned)
    else {
        return Ok(None);
    };
    let Ok(mut child) = command.spawn() else {
        return Ok(None);
    };
    let Some(stdout) = child.stdout.take() else {
        return Ok(None);
    };
    let mut lines = BufReader::new(stdout).lines();
    let endpoint = loop {
        let Ok(Some(line)) = lines.next_line().await else {
            return Ok(None);
        };
        let url = if version[0] == 1 {
            line.strip_prefix("opencode server listening on ")
                .and_then(|url| reqwest::Url::parse(url).ok())
        } else {
            serde_json::from_str::<Value>(&line)
                .ok()
                .and_then(|value| reqwest::Url::parse(value["url"].as_str()?).ok())
        };
        if let Some(url) = url {
            break url;
        }
    };
    let Some(port) = endpoint.port() else {
        return Ok(None);
    };
    if endpoint.scheme() != "http" || endpoint.host_str() != Some("127.0.0.1") {
        return Ok(None);
    }
    let client = crate::http_client::no_proxy_no_redirect();
    let base = format!("http://127.0.0.1:{port}");
    let request = |method, path: &str| {
        let request = client
            .request(method, format!("{base}{path}"))
            .basic_auth("opencode", Some(&password));
        if version[0] == 2 {
            request.query(&[("directory", &directory)])
        } else {
            request
        }
    };
    let disconnected = |answer: reqwest::Response| {
        answer.status().is_success() || answer.status() == reqwest::StatusCode::NOT_FOUND
    };
    if key.is_none() {
        still_allowed()?;
        if version[0] == 1 {
            return Ok(request(reqwest::Method::DELETE, "/auth/opencode")
                .send()
                .await
                .is_ok_and(disconnected)
                .then_some(()));
        }
    }

    let mut integration = Value::Null;
    if version[0] == 2 {
        // V2 can announce its port before the Console integration is loaded.
        // Saving only needs a 200. Logout needs the connections within the same deadline.
        let ready = timeout(Duration::from_secs(5), async {
            loop {
                let answer = request(reqwest::Method::GET, "/api/integration/opencode")
                    .send()
                    .await
                    .ok()?;
                match answer.status() {
                    reqwest::StatusCode::OK => {
                        if key.is_none() {
                            integration = answer.json().await.ok()?;
                        }
                        return Some(());
                    }
                    reqwest::StatusCode::NOT_FOUND => {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    _ => return None,
                }
            }
        })
        .await;
        if !matches!(ready, Ok(Some(()))) {
            return Ok(None);
        }
    }
    if let Some(key) = key {
        let save = if version[0] == 1 {
            request(reqwest::Method::PUT, "/auth/opencode").json(&json!({"type":"api","key":key}))
        } else {
            request(
                reqwest::Method::POST,
                "/api/integration/opencode/connect/key",
            )
            .json(&json!({"key":key}))
        };
        still_allowed()?;
        return Ok(save
            .send()
            .await
            .is_ok_and(|answer| answer.status().is_success())
            .then_some(()));
    }

    let mut cleared = false;
    for connection in integration["connections"].as_array().into_iter().flatten() {
        if connection["type"] != "credential" {
            continue;
        }
        let Some(cred_id) = connection["id"]
            .as_str()
            .or_else(|| connection["credentialID"].as_str())
            .filter(|id| !id.is_empty() && !id.contains('/'))
        else {
            continue;
        };
        still_allowed()?;
        if request(
            reqwest::Method::DELETE,
            &format!("/api/credential/{cred_id}"),
        )
        .send()
        .await
        .is_ok_and(disconnected)
        {
            cleared = true;
        }
    }
    if !cleared {
        for (method, path) in [
            (
                reqwest::Method::POST,
                "/api/integration/opencode/disconnect",
            ),
            (reqwest::Method::DELETE, "/api/integration/opencode/connect"),
        ] {
            still_allowed()?;
            if request(method, path).send().await.is_ok_and(disconnected) {
                cleared = true;
                break;
            }
        }
    }
    drop(child);
    if cleared {
        return Ok(Some(()));
    }
    still_allowed()?;
    let status = timeout(
        Duration::from_secs(15),
        cli()
            .args(["--standalone", "auth", "logout", "opencode"])
            .status(),
    )
    .await;
    Ok(matches!(status, Ok(Ok(s)) if s.success()).then_some(()))
}

fn cli_home_of_app(a: &App) -> std::path::PathBuf {
    a.hooks
        .execution()
        .cli_home(a)
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| {
            #[cfg(not(windows))]
            {
                a.profile.cli_home().to_path_buf()
            }
            #[cfg(windows)]
            {
                a.profile.home.clone()
            }
        })
}

async fn remove_paths(a: &App, targets: &[std::path::PathBuf]) -> bool {
    if targets.is_empty() {
        return true;
    }
    #[cfg(unix)]
    {
        let Ok(command) = a.hooks.execution().workload_command(a, "/bin/rm", None) else {
            return false;
        };
        let mut command = Command::from(command);
        command
            .arg("-rf")
            .arg("--")
            .args(targets)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        runner::remove_private_env(&mut command);
        matches!(
            timeout(Duration::from_secs(30), command.status()).await,
            Ok(Ok(status)) if status.success()
        )
    }
    #[cfg(not(unix))]
    {
        let _ = a;
        let mut ok = true;
        for path in targets {
            let Ok(meta) = std::fs::symlink_metadata(path) else {
                continue;
            };
            let removed = if meta.is_dir() && !meta.file_type().is_symlink() {
                std::fs::remove_dir_all(path)
            } else {
                std::fs::remove_file(path)
            };
            if removed.is_err() {
                ok = false;
            }
        }
        ok
    }
}

fn logout_command(provider: &str) -> Option<(&'static str, &'static [&'static str])> {
    match provider {
        "claude" => Some(("claude", &["auth", "logout"])),
        "codex" => Some(("codex", &["logout"])),
        "cursor" => Some(("agent", &["logout"])),
        _ => None,
    }
}

async fn perform_logout(
    a: &App,
    id: &str,
    still_allowed: &impl Fn() -> Result<(), ApiError>,
) -> Result<(), ApiError> {
    still_allowed()?;
    if let Some((binary, args)) = logout_command(id) {
        let mut command = providers::cli(a, binary);
        command
            .args(args)
            .env("NO_COLOR", "1")
            .stdout(Stdio::null());
        let status = timeout(Duration::from_secs(20), command.status()).await;
        if id == "claude" {
            // Logout may clear the session and still exit with an error. Ask the same
            // CLI directly, without the pre-logout account or subscription cache.
            still_allowed()?;
            return match providers::signed_in(a, id).await {
                Some(false) => Ok(()),
                Some(true) => Err(conflict("退出登录没有完成，请重试。")),
                None => Err(conflict("无法确认退出结果，请刷新登录状态。")),
            };
        }
        return match status {
            Ok(Ok(status)) if status.success() => Ok(()),
            _ => Err(conflict("退出登录没有完成，请重试。")),
        };
    }
    match id {
        "opencode" => {
            let cleared = timeout(
                Duration::from_secs(30),
                clear_opencode_account(a, still_allowed),
            )
            .await;
            match cleared {
                Ok(Ok(Some(()))) => Ok(()),
                Ok(Err(error)) => Err(error),
                Ok(Ok(None)) | Err(_) => Err(conflict("退出登录没有完成，请重试。")),
            }
        }
        "antigravity" => {
            let home = cli_home_of_app(a);
            antigravity_logout_in(a, &home, providers::antigravity_models(a)).await
        }
        _ => Err(bad("未知的引擎")),
    }
}

fn antigravity_token(home: &std::path::Path) -> Option<std::path::PathBuf> {
    updates::safe_target_under(
        home,
        &[".gemini", "antigravity-cli", "antigravity-oauth-token"],
    )
}

/// A change invalidates cached discovery. Only the CLI determines whether the login works.
pub(crate) fn antigravity_login_time(a: &App) -> Option<std::time::SystemTime> {
    antigravity_token(&cli_home_of_app(a))?
        .symlink_metadata()
        .ok()?
        .modified()
        .ok()
}

/// Standalone ACP sign-in keeps its credential in one file under `~/.gemini/antigravity-cli`.
/// The rest of that directory is the CLI's own state (conversations, brain, MCP, plugins), and
/// `~/.gemini/antigravity` belongs to the IDE, so only the token file is removed.
/// `still_signed_in` is awaited only after the token is gone.
async fn antigravity_logout_in(
    a: &App,
    home: &std::path::Path,
    still_signed_in: impl std::future::Future<Output = Vec<Value>>,
) -> Result<(), ApiError> {
    if let Some(token) = antigravity_token(home) {
        if !remove_paths(a, &[token]).await {
            return Err(conflict("退出登录没有完成，请重试。"));
        }
    }
    a.probes.forget();
    if !still_signed_in.await.is_empty() {
        return Err(conflict(
            "Antigravity 仍在使用本机或 IDE 登录凭证，请在终端或桌面应用中退出。",
        ));
    }
    Ok(())
}

pub async fn logout(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    logout_now(&a, &id).await
}

pub async fn logout_now(a: &App, id: &str) -> ApiResult {
    logout_for(a, id, || Ok(())).await
}

pub async fn logout_for(
    a: &App,
    id: &str,
    still_allowed: impl Fn() -> Result<(), ApiError>,
) -> ApiResult {
    still_allowed()?;
    if !runner::known(id) {
        return Err(bad("未知的引擎"));
    }
    if !runner::enabled(id) {
        return Err(bad(runner::UNAVAILABLE));
    }
    crate::service::wait_terminal_path().await;
    still_allowed()?;
    if !installed(a, id) {
        return Err(conflict("请先安装这个 CLI"));
    }
    let _guard = updates::reserve_cleanup(a, id)
        .ok_or_else(|| conflict("CLI 正在处理消息或设置中，请稍后再试。"))?;
    let result = perform_logout(a, id, &still_allowed).await;
    if result.is_ok() {
        a.cli.0.lock().unwrap().jobs.remove(id);
    }
    clear_provider_state(a, id);
    still_allowed()?;
    result?;
    Ok(Json(json!({ "logged_out": true })))
}

#[cfg(not(windows))]
fn standalone_data_parts(provider: &str) -> Option<&'static [&'static str]> {
    match provider {
        "claude" => Some(&[".local", "share", "claude"]),
        "cursor" => Some(&[".local", "share", "cursor-agent"]),
        "antigravity" => Some(&[".local", "share", "antigravity"]),
        "codex" => Some(&[".local", "share", "codex"]),
        "opencode" => Some(&[".opencode", "bin", "opencode"]),
        _ => None,
    }
}

/// Removing a program and signing out of a provider are independent actions.
enum UninstallPlan {
    Package(packages::Package, std::path::PathBuf),
    Files(Vec<std::path::PathBuf>),
}

fn unknown_install() -> ApiError {
    conflict("无法确认此 CLI 的安装来源，未更改任何文件。")
}

#[cfg(not(windows))]
fn plan_uninstall_unix(
    a: &App,
    home: &std::path::Path,
    path_env: Option<&std::ffi::OsStr>,
    provider: &str,
    binary: &str,
) -> Result<UninstallPlan, ApiError> {
    if provider == "opencode" && a.hooks.policy().shared(a) {
        let target = updates::safe_target_under(home, &[".opencode-team", "opencode"])
            .ok_or_else(|| conflict("这个 CLI 还没有安装"))?;
        return Ok(UninstallPlan::Files(vec![target]));
    }
    let link = readiness::executable_on_path(binary, path_env)
        .ok_or_else(|| conflict("这个 CLI 还没有安装"))?;
    let real = link.canonicalize().map_err(|_| unknown_install())?;
    let root = a.hooks.execution().cli_install_root(a);
    let home = root
        .as_deref()
        .unwrap_or(home)
        .canonicalize()
        .map_err(|_| unknown_install())?;
    let in_home = link
        .parent()
        .and_then(|dir| dir.canonicalize().ok())
        .is_some_and(|dir| dir.starts_with(&home))
        && real.starts_with(&home);
    if !in_home && a.hooks.execution().cli_home(a).is_some() {
        return Err(conflict("请由管理员管理主服务器上的 CLI。"));
    }
    if let Some(package) = packages::identify(provider, &link, &real) {
        // A missing npm executable can be repaired by removing *only* the verified
        // package and launcher in this user's own prefix. Never unlink global files.
        if let packages::Package::Npm { prefix, name } = &package {
            if in_home && package.command(a, path_env, None).is_none() {
                let mut parts = vec!["lib", "node_modules"];
                parts.extend(name.split('/'));
                let dir = updates::safe_target_under(prefix, &parts).ok_or_else(unknown_install)?;
                return Ok(UninstallPlan::Files(vec![link, dir]));
            }
        }
        return Ok(UninstallPlan::Package(package, link));
    }
    if !in_home {
        return Err(unknown_install());
    }
    let mut targets = vec![link.clone()];
    if let Some(parts) = standalone_data_parts(provider) {
        if let Some(data_dir) = updates::safe_target_under(&home, parts) {
            if real.starts_with(&data_dir) && data_dir != link {
                targets.push(data_dir);
            }
        }
    }
    Ok(UninstallPlan::Files(targets))
}

// Only the installation selected for removal is in scope. A different program
// further down PATH can legitimately become visible as soon as this one is removed.
fn confirm_removed(target: &std::path::Path) -> Result<(), ApiError> {
    match std::fs::symlink_metadata(target) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(conflict("卸载 CLI 没有完成，请重试。")),
    }
}

async fn run_uninstall(
    a: &App,
    path_env: Option<&std::ffi::OsStr>,
    plan: UninstallPlan,
) -> Result<(), ApiError> {
    match plan {
        UninstallPlan::Package(package, link) => {
            let cmd = package.command(a, path_env, None).ok_or_else(|| {
                conflict("软件包管理器未能卸载此 CLI。请检查所选电脑的安装权限。")
            })?;
            packages::uninstall(cmd).await?;
            confirm_removed(&link)
        }
        UninstallPlan::Files(targets) => {
            if !remove_paths(a, &targets).await {
                return Err(conflict("卸载 CLI 没有完成，请重试。"));
            }
            targets.iter().try_for_each(|path| confirm_removed(path))
        }
    }
}

#[cfg(not(windows))]
async fn uninstall_unix_in(
    a: &App,
    home: &std::path::Path,
    path_env: Option<&std::ffi::OsStr>,
    provider: &str,
    binary: &str,
    still_allowed: &impl Fn() -> Result<(), ApiError>,
) -> Result<(), ApiError> {
    let plan = plan_uninstall_unix(a, home, path_env, provider, binary)?;
    still_allowed()?;
    run_uninstall(a, path_env, plan).await
}

#[cfg(windows)]
fn plan_uninstall_windows(provider: &str) -> Result<UninstallPlan, ApiError> {
    let selected =
        readiness::windows_program(provider).ok_or_else(|| conflict("这个 CLI 还没有安装"))?;
    let real = selected.canonicalize().map_err(|_| unknown_install())?;
    if let Some(package) = packages::identify(provider, &selected, &real) {
        return Ok(UninstallPlan::Package(package, selected));
    }
    if let Some(target) = readiness::windows_managed_target(provider, &selected) {
        return Ok(UninstallPlan::Files(vec![target]));
    }
    let binary = runner::ENGINES
        .iter()
        .find(|&&(id, _, _)| id == provider)
        .ok_or_else(unknown_install)?
        .2;
    let known = [
        std::env::var_os("USERPROFILE")
            .map(|root| std::path::PathBuf::from(root).join(".local/bin")),
        std::env::var_os("USERPROFILE")
            .filter(|_| provider == "opencode")
            .map(|root| std::path::PathBuf::from(root).join(".opencode/bin")),
        std::env::var_os("LOCALAPPDATA")
            .filter(|_| provider == "codex")
            .map(|root| std::path::PathBuf::from(root).join("Programs/OpenAI/Codex/bin")),
    ];
    if known
        .into_iter()
        .flatten()
        .any(|bin| bin.is_absolute() && selected == bin.join(format!("{binary}.exe")))
    {
        return Ok(UninstallPlan::Files(vec![selected]));
    }
    Err(unknown_install())
}

/// The same check used at removal time. Only the reason goes over the wire.
pub fn uninstall_reason(a: &App, provider: &str) -> Option<String> {
    #[cfg(not(windows))]
    let plan = {
        let (_, _, binary) = runner::ENGINES.iter().find(|(id, _, _)| *id == provider)?;
        let path = a.hooks.execution().cli_path(a);
        plan_uninstall_unix(a, &cli_home_of_app(a), path.as_deref(), provider, binary)
    };
    #[cfg(windows)]
    let plan = {
        let _ = a;
        plan_uninstall_windows(provider)
    };
    plan.err().map(|error| error.1)
}

pub async fn uninstall(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    uninstall_now(&a, &id).await
}

pub async fn uninstall_now(a: &App, id: &str) -> ApiResult {
    uninstall_for(a, id, || Ok(())).await
}

pub async fn uninstall_for(
    a: &App,
    id: &str,
    still_allowed: impl Fn() -> Result<(), ApiError>,
) -> ApiResult {
    still_allowed()?;
    let Some((_, _, binary)) = runner::ENGINES.iter().find(|(p, _, _)| *p == id).copied() else {
        return Err(bad("未知的引擎"));
    };
    if !runner::enabled(id) {
        return Err(bad(runner::UNAVAILABLE));
    }
    crate::service::wait_terminal_path().await;
    still_allowed()?;
    readiness::clear_installed_cache();
    let team_opencode = id == "opencode" && a.hooks.policy().shared(a);
    let present = if team_opencode {
        a.hooks.execution().team_opencode(a).is_some()
    } else {
        runner::cli_installed(a, id)
    };
    if !present {
        return Err(conflict("这个 CLI 还没有安装"));
    }
    let _guard = updates::reserve_cleanup(a, id)
        .ok_or_else(|| conflict("CLI 正在处理消息或设置中，请稍后再试。"))?;
    #[cfg(not(windows))]
    let result = {
        let home = cli_home_of_app(a);
        let cli_path = a.hooks.execution().cli_path(a);
        uninstall_unix_in(a, &home, cli_path.as_deref(), id, binary, &still_allowed).await
    };
    #[cfg(windows)]
    let result = {
        let _ = binary;
        let target = plan_uninstall_windows(id)?;
        still_allowed()?;
        run_uninstall(a, crate::service::resolved_path().as_deref(), target).await
    };
    if result.is_ok() {
        a.cli.0.lock().unwrap().jobs.remove(id);
        a.cli
            .2
            .list
            .lock()
            .unwrap()
            .1
            .retain(|update| update["id"] != id);
    }
    // A manager may report failure after changing the active installation.
    clear_provider_state(a, id);
    still_allowed()?;
    result?;
    let another = !team_opencode && runner::cli_installed(a, id);
    Ok(Json(
        json!({ "uninstalled": true, "another_installation": another }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_the_exchange_has_a_short_deadline_and_a_broken_pipe_is_terminal() {
        let limit = Duration::from_millis(35);
        for sent in [true, false] {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let login = exchange(std::future::pending(), rx, limit);
            tokio::pin!(login);
            assert!(
                timeout(limit * 2, &mut login).await.is_err(),
                "still waiting for a person"
            );
            tx.send(sent).unwrap();
            let err = timeout(Duration::from_secs(1), login)
                .await
                .unwrap()
                .unwrap_err();
            assert_eq!(
                err,
                if sent {
                    "等太久了"
                } else {
                    "这次登录已经结束"
                }
            );
        }
        // A browser callback may finish first, without any manual submission.
        let (_tx, rx) = tokio::sync::oneshot::channel();
        assert!(exchange(std::future::ready(Ok(())), rx, limit)
            .await
            .is_ok());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_unconfirmed_login_requires_the_authorization_command_to_finish() {
        use std::os::unix::fs::PermissionsExt;
        // Give the child only these two commands. Never change PATH for concurrent tests.
        const CHILD: &str = "GENMUBOT_TEST_AUTHORIZE";
        if std::env::var_os(CHILD).is_none() {
            let dir = tempfile::tempdir().unwrap();
            for id in ["claude", "codex"] {
                let cli = dir.path().join(id);
                std::fs::write(
                    &cli,
                    r#"#!/bin/sh
case "$*" in
  "auth status") echo '{"loggedIn":true}' ;;
  "login status") exit 0 ;;
  "auth login"|"login --device-auth") /bin/sleep 0.15; test -f accepted ;;
  *) exit 7 ;;
esac
"#,
                )
                .unwrap();
                std::fs::set_permissions(cli, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "cli_setup::tests::an_unconfirmed_login_requires_the_authorization_command_to_finish"])
                .current_dir(dir.path()).env_clear().env(CHILD, "1")
                .env("HOME", dir.path()).env("TMPDIR", dir.path()).env("PATH", dir.path())
                .output().unwrap();
            assert!(
                child.status.success(),
                "{}",
                String::from_utf8_lossy(&child.stdout)
            );
            return;
        }
        assert_eq!(std::env::var_os("PATH"), std::env::var_os("TMPDIR"));
        let app = crate::solo_app();
        for id in ["claude", "codex"] {
            assert_eq!(
                providers::setup_signed_in(&app, id, false).await,
                Some(true)
            );
            assert!(app.probes.record_login(id, 0, true));
            for accepted in [false, true] {
                if accepted {
                    std::fs::write("accepted", []).unwrap();
                }
                let job = app.cli.begin(id, "signing_in").unwrap();
                let outcome = timeout(Duration::from_secs(5), steps(&app, id, &job, false, false))
                    .await
                    .unwrap();
                assert_eq!(outcome.is_ok(), accepted, "{id}: {outcome:?}");
                settle(&app, id, &job, outcome);
                assert_eq!(app.probes.login_unconfirmed(id), !accepted);
            }
            std::fs::remove_file("accepted").unwrap();
        }
    }

    #[tokio::test]
    async fn a_stale_install_request_reuses_the_now_present_cli_on_each_target() {
        let (mut a, _dir) = crate::tests::with_bot();
        a.catalog_override = Some(json!(runner::ENGINES.map(|(id, _, _)| json!({
            "id":id, "installed":true, "enabled":true
        }))));
        for target in [
            LoginTarget::Local,
            LoginTarget::Remote,
            LoginTarget::Machine,
        ] {
            for (id, _, _) in runner::ENGINES {
                let job = a.cli.begin(id, "installing").unwrap();
                set_up(a.clone(), id.to_owned(), job.clone(), true, target).await;
                assert_eq!(
                    a.cli
                        .with(id, &job, |j| (j.stage, j.url.is_some(), j.stdin.is_some())),
                    Some(("done", false, false)),
                    "{id}"
                );
            }
        }
    }

    #[tokio::test]
    async fn login_confirmation_waits_for_a_positive_probe() {
        let mut status = [Some(false), None, Some(true)].into_iter();
        confirm_sign_in(
            || std::future::ready(status.next().unwrap()),
            Duration::from_secs(2),
            Duration::from_millis(1),
        )
        .await
        .unwrap();
        assert_eq!(status.len(), 0);

        for status in [Some(false), None] {
            assert!(confirm_sign_in(
                || std::future::ready(status),
                Duration::from_millis(30),
                Duration::from_millis(1),
            )
            .await
            .is_err());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn antigravity_login_waits_for_the_code_exchange_even_with_available_models() {
        use std::{io::Write, os::unix::fs::PermissionsExt};

        let (a, dir) = crate::tests::with_bot();
        let provider = "antigravity";
        let (program, args) = sign_in_command(provider).unwrap();
        let cli = dir.path().join(program);
        let mut file = std::fs::File::create(&cli).unwrap();
        writeln!(
            file,
            "#!/bin/sh\nif [ \"$*\" = models ]; then printf 'fixture\\tFixture model\\n'; exit 0; fi\n\
             [ \"$*\" = 'acp --login' ] || exit 9\n\
             printf 'Open https://example.invalid/authorize\\n'\n\
             read -r code || exit 8\n\
             while [ ! -f \"$LOGIN_PROCESSED\" ]; do sleep 0.01; done\n\
             [ \"$code\" = accepted ]"
        )
        .unwrap();
        drop(file);
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();

        for code in ["rejected", "accepted"] {
            let models = Command::new(&cli).arg("models").output().await.unwrap();
            assert!(models.status.success());
            assert_eq!(models.stdout, b"fixture\tFixture model\n");
            let job = a.cli.begin(provider, "signing_in").unwrap();
            let processed = dir.path().join(code);
            let mut command = Command::new(&cli);
            command
                .args(args)
                .env("LOGIN_PROCESSED", &processed)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped());
            let process = run(&a, provider, &job, command, Duration::from_secs(2), true);
            tokio::pin!(process);
            let login_prompt = async {
                while a.cli.snapshot()[0]["url"] != "https://example.invalid/authorize" {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            tokio::select! {
                result = &mut process => panic!("login ended before accepting a code: {result:?}"),
                ready = timeout(Duration::from_secs(1), login_prompt) => ready.unwrap(),
            }
            let Json(submitted) = submit_code(
                State(a.clone()),
                Path(provider.to_owned()),
                Json(SignInCode {
                    code: code.into(),
                    job: Some(job.clone()),
                }),
            )
            .await
            .unwrap();
            assert_eq!(submitted["sent"], true);
            assert!(timeout(Duration::from_millis(30), &mut process)
                .await
                .is_err());
            assert_eq!(a.cli.snapshot()[0]["confirming"], true);
            std::fs::write(processed, []).unwrap();
            let result = process.await;
            assert_eq!(result.is_ok(), code == "accepted");
            settle(&a, provider, &job, result);
            let expected = if code == "accepted" { "done" } else { "failed" };
            assert_eq!(a.cli.snapshot()[0]["stage"], expected);
        }
    }

    #[test]
    fn finishing_setup_refreshes_only_the_affected_cli() {
        for (target, _, _) in runner::ENGINES {
            let a = crate::solo_app();
            let other = if target == "claude" {
                "codex"
            } else {
                "claude"
            };
            for provider in [target, other] {
                a.probes
                    .remember_models(provider, vec![json!({"id": "model"})]);
            }
            let job = a.cli.begin(target, "signing_in").unwrap();
            settle(&a, target, &job, Err("cancelled".into()));
            let mut choice = crate::bot_config::ModelChoice {
                model: Some("model".into()),
                effort: Some("invalid".into()),
                ..Default::default()
            };
            providers::fit_choice(&a, &a.db.lock().unwrap(), other, &mut choice);
            assert_eq!(choice.effort, None, "unrelated {other} lost its model list");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_submission_is_one_shot_and_closes_the_input_before_confirmation() {
        let (a, _dir) = crate::tests::with_bot();
        let id = "claude";
        let job = a.cli.begin(id, "signing_in").unwrap();
        let mut command = Command::new("sh");
        command.args(["-c", "printf 'Open https://example.invalid/start\\n'; read -r answer && [ \"$answer\" = fixture ] || exit 1; cat >/dev/null; echo \"$answer\""])
            .stdin(Stdio::piped()).stdout(Stdio::piped());
        let login = run(&a, id, &job, command, Duration::from_secs(3), false);
        tokio::pin!(login);
        tokio::select! {
            result = &mut login => panic!("login exited before input: {result:?}"),
            _ = async {
                while a.cli.snapshot()[0]["url"].is_null() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            } => {}
        }
        let submit = || {
            submit_code(
                State(a.clone()),
                Path(id.into()),
                Json(SignInCode {
                    code: "fixture".into(),
                    job: Some(job.clone()),
                }),
            )
        };
        let Json(reply) = submit().await.unwrap();
        assert_eq!(reply["sent"], true);
        let waiting = &a.cli.snapshot()[0];
        assert_eq!(waiting["confirming"], true);
        assert_eq!(waiting["takes_code"], false);
        assert!(waiting["url"].is_null());
        assert_eq!(waiting["stage"], "signing_in");
        assert!(submit().await.is_err());
        timeout(Duration::from_secs(1), login)
            .await
            .expect("stdin still open")
            .unwrap();
        assert!(!a.cli.snapshot()[0].to_string().contains("fixture"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_lingering_sign_in_ends_once_the_cli_reports_it() {
        let (a, dir) = crate::tests::with_bot();
        let job = a.cli.begin("codex", "signing_in").unwrap();
        let pid = dir.path().join("pid");
        let mut command = Command::new("sh");
        command
            .args(["-c", "echo $$ > \"$0\"; exec sleep 60"])
            .arg(&pid);
        let login = run(&a, "codex", &job, command, Duration::from_secs(60), false);
        let mut status = [Some(false), Some(false), Some(true)].into_iter();
        let early = timeout(
            Duration::from_secs(10),
            signed_in_early(
                login,
                || std::future::ready(status.next().unwrap()),
                Duration::from_millis(20),
            ),
        )
        .await
        .unwrap();
        assert_eq!(early, Ok(true));
        let pid = std::fs::read_to_string(&pid).unwrap();
        let pid = pid.trim();
        // Yield to the tokio runtime while polling so its SIGCHLD driver reaps the killed child
        // instead of leaving a zombie that `kill -0` still sees on Unix (especially under nextest).
        let gone = timeout(Duration::from_secs(2), async {
            loop {
                let alive = Command::new("kill")
                    .args(["-0", pid])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await
                    .unwrap();
                if !alive.success() {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or(false);
        assert!(gone, "the lingering CLI keeps running");

        // A CLI that exits first decides, as before.
        let failed = signed_in_early(
            std::future::ready(Err("命令没有成功".into())),
            std::future::pending::<Option<bool>>,
            Duration::from_millis(20),
        )
        .await;
        assert_eq!(failed, Err("命令没有成功".into()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cli_exit_zero_is_not_a_confirmed_login() {
        let (a, _dir) = crate::tests::with_bot();
        let provider = "antigravity";
        let job = a.cli.begin(provider, "signing_in").unwrap();
        let mut command = Command::new("sh");
        command.args(["-c", "exit 0"]);
        let outcome = run(&a, provider, &job, command, Duration::from_secs(2), true).await;
        assert_eq!(outcome.unwrap_err(), "请填写授权码。");
        let confirmation = confirm_sign_in(
            || std::future::ready(None),
            Duration::from_millis(30),
            Duration::from_millis(1),
        )
        .await;
        settle(&a, provider, &job, confirmation);
        let failed = &a.cli.snapshot()[0];
        assert_eq!(failed["stage"], "failed");
        assert_eq!(failed["sign_in_failed"], true);

        let install = a.cli.begin(provider, "installing").unwrap();
        settle(
            &a,
            provider,
            &install,
            Err("fixture install failure".into()),
        );
        assert_eq!(a.cli.snapshot()[0]["sign_in_failed"], false);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sign_in_code_accepts_optional_job_and_only_reaches_the_waiting_target() {
        use axum::{body::Body, http::Request, routing::post, Router};
        use tower::ServiceExt;

        let (a, _dir) = crate::tests::with_bot();
        let stale = a.cli.begin("claude", "signing_in").unwrap();
        a.cli.with("claude", &stale, |job| job.stage = "done");
        let current = a.cli.begin("claude", "signing_in").unwrap();
        assert!(a.cli.begin("claude", "signing_in").is_err());
        let mut cli = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = cli.stdin.take();
        a.cli.with("claude", &current, |job| job.stdin = stdin);
        let router = Router::new()
            .route("/providers/{id}/login/code", post(submit_code))
            .with_state(a.clone());
        for (provider, form, expected) in [
            (
                "claude",
                json!({"code":"stale","job":stale}),
                StatusCode::CONFLICT,
            ),
            (
                "claude",
                json!({"code":"wrong","job":""}),
                StatusCode::CONFLICT,
            ),
            (
                "antigravity",
                json!({"code":"wrong target","job":current}),
                StatusCode::CONFLICT,
            ),
            (
                "antigravity",
                json!({"code":"wrong target"}),
                StatusCode::CONFLICT,
            ),
            ("claude", json!({"code":""}), StatusCode::BAD_REQUEST),
            (
                "claude",
                json!({"code":"line\nbreak"}),
                StatusCode::BAD_REQUEST,
            ),
            (
                "claude",
                json!({"code":"x".repeat(2049)}),
                StatusCode::BAD_REQUEST,
            ),
            (
                "claude",
                json!({"code":"bad job","job":42}),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                "claude",
                json!({"code":"extra","extra":true}),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                "claude",
                json!({"code":" desktop ","job":current}),
                StatusCode::OK,
            ),
            ("claude", json!({"code":"repeat"}), StatusCode::CONFLICT),
        ] {
            let request = Request::post(format!("/providers/{provider}/login/code"))
                .header("content-type", "application/json")
                .body(Body::from(form.to_string()))
                .unwrap();
            assert_eq!(
                router.clone().oneshot(request).await.unwrap().status(),
                expected,
                "provider={provider}, form={form}"
            );
        }
        let (other, _other_dir) = crate::tests::with_bot();
        let other_router = Router::new()
            .route("/providers/{id}/login/code", post(submit_code))
            .with_state(other);
        for form in [
            json!({"code":"other account"}),
            json!({"code":"other account","job":current}),
        ] {
            let request = Request::post("/providers/claude/login/code")
                .header("content-type", "application/json")
                .body(Body::from(form.to_string()))
                .unwrap();
            assert_eq!(
                other_router
                    .clone()
                    .oneshot(request)
                    .await
                    .unwrap()
                    .status(),
                StatusCode::CONFLICT
            );
        }
        for stage in ["done", "failed", "installing", "upgrading"] {
            a.cli.with("claude", &current, |job| job.stage = stage);
            for form in [json!({"code":"late"}), json!({"code":"late","job":current})] {
                let request = Request::post("/providers/claude/login/code")
                    .header("content-type", "application/json")
                    .body(Body::from(form.to_string()))
                    .unwrap();
                assert_eq!(
                    router.clone().oneshot(request).await.unwrap().status(),
                    StatusCode::CONFLICT,
                    "stage={stage}, form={form}"
                );
            }
        }
        a.cli
            .with("claude", &current, |job| job.stage = "signing_in");
        a.cli.with("claude", &current, |job| job.stdin = None);
        for form in [
            json!({"code":"no stdin"}),
            json!({"code":"no stdin","job":current}),
        ] {
            let request = Request::post("/providers/claude/login/code")
                .header("content-type", "application/json")
                .body(Body::from(form.to_string()))
                .unwrap();
            assert_eq!(
                router.clone().oneshot(request).await.unwrap().status(),
                StatusCode::CONFLICT
            );
        }
        let result = timeout(Duration::from_secs(3), cli.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.stdout, b"desktop\n");
        // Each successful submission consumes its own prompt, even for older clients.
        for form in [
            json!({"code":"legacy"}),
            json!({"code":"legacy","job":null}),
        ] {
            let _ = cancel_now(&a, "claude").unwrap();
            let job = a.cli.begin("claude", "signing_in").unwrap();
            let mut child = Command::new("cat")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            a.cli.with("claude", &job, |j| j.stdin = child.stdin.take());
            let request = Request::post("/providers/claude/login/code")
                .header("content-type", "application/json")
                .body(Body::from(form.to_string()))
                .unwrap();
            assert_eq!(
                router.clone().oneshot(request).await.unwrap().status(),
                StatusCode::OK
            );
            let reply = timeout(Duration::from_secs(3), child.wait_with_output())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(reply.stdout, b"legacy\n");
        }
    }

    #[test]
    fn a_download_site_out_of_reach_is_told_apart_from_a_failed_install() {
        for output in [
            "curl: (6) Could not resolve host: claude.ai",
            "curl: (7) Failed to connect to chatgpt.com port 443 after 3 ms: Couldn't connect to server",
            "curl: (28) Connection timed out after 10001 milliseconds",
            "curl: (35) LibreSSL SSL_connect: SSL_ERROR_SYSCALL in connection to opencode.ai:443",
            "Error: reqwest::Error { kind: Request, url: \"https://registry.npmjs.org/@openai/codex/latest\", source: hyper_util::client::legacy::Error(Connect, ConnectError(\"tcp connect error\")) }",
        ] {
            assert!(unreachable(output), "{output}");
        }
        for output in [
            "",
            "curl: (22) The requested URL returned error: 404",
            "Error: unsupported platform",
            "curl: (",
        ] {
            assert!(!unreachable(output), "{output}");
        }
    }
    #[test]
    fn opencode_accepts_console_and_legacy_zen_key_formats() {
        assert!(is_console_key("oc_sk_example_fixture"));
        assert!(is_console_key(&format!("sk-{}", "a".repeat(64))));
        for key in [
            "",
            "oc_sk_",
            "oc_sk_two lines",
            "public",
            "sk-ant-synthetic",
            "sk-proj-synthetic",
        ] {
            assert!(!is_console_key(key));
        }
    }

    #[test]
    fn links_and_codes_come_out_of_what_each_cli_prints() {
        let claude = b"Opening browser to sign in\xE2\x80\xA6\nIf the browser didn't open, visit: https://claude.com/cai/oauth/authorize?code=true&state=x\nPaste code here if prompted > ";
        let text = plain(claude);
        assert_eq!(
            link(&text).unwrap(),
            "https://claude.com/cai/oauth/authorize?code=true&state=x"
        );
        assert_eq!(one_time_code(&text), None);
        let codex = "\u{1b}[90mWelcome\u{1b}[0m\n1. Open this link\n   \u{1b}[94mhttps://auth.openai.com/codex/device\u{1b}[0m\n2. Enter this one-time code\n   \u{1b}[94mABCD-EFGH\u{1b}[0m\n";
        let text = plain(codex.as_bytes());
        assert_eq!(link(&text).unwrap(), "https://auth.openai.com/codex/device");
        assert_eq!(one_time_code(&text).unwrap(), "ABCD-EFGH");
        let hyperlink = "\u{1b}]8;;https://a.test\u{7}label\u{1b}]8;;\u{7} done";
        assert_eq!(plain(hyperlink.as_bytes()), "label done");
        assert_eq!(link("see http://plain.test or javascript:alert(1)"), None);
    }
    #[test]
    fn antigravitys_link_comes_out_of_its_terminal() {
        let printed = "\u{1b}[2;1HSelect login method:\u{1b}[3;1H> 1. Google OAuth\r\n\u{1b}[?25l\u{1b}[5;1HYour browser should open automatically. If not:\r\n\u{1b}[6;1Hhttps://accounts.google.com/o/oauth2/auth?redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback&response_type=code\u{1b}[K\r\n\u{1b}[8;1HIf you aren't automatically redirected, paste the authorization code below:\r\n";
        let text = plain(printed.as_bytes());
        assert_eq!(
            link(&text).unwrap(),
            "https://accounts.google.com/o/oauth2/auth?redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback&response_type=code"
        );
        let mut job = Job {
            stage: "signing_in",
            ..Default::default()
        };
        job.absorb("antigravity", printed.as_bytes());
        assert_eq!(job.url.as_deref(), link(&text).as_deref());
    }
    #[test]
    fn terminal_controls_and_redrawn_lines_leave_only_the_text() {
        // `~`-final CSI (bracketed paste), DCS and APC strings, a charset switch, a spinner.
        let printed = "\u{1b}[?2004h\u{1b}[200~keep\u{1b}[201~ this\n\u{1b}P+q544e\u{1b}\\\u{1b}_Gf=24;AAAA\u{1b}\\\u{1b}(Bok\n⠋ Waiting\r⠙ Waiting\rSigned in\r\n";
        assert_eq!(plain(printed.as_bytes()), "keep this\nok\nSigned in\n");
    }
    #[test]
    fn antigravitys_screen_after_the_code_is_not_a_reply() {
        let mut job = Job {
            stage: "signing_in",
            ..Default::default()
        };
        job.absorb("antigravity", b"paste the authorization code below:\r\n");
        let before = job.raw.clone();
        job.sent = true;
        job.absorb(
            "antigravity",
            "\u{1b}[4;1H4\u{1b}[5;1Hfunc main() {}\r\n".as_bytes(),
        );
        assert_eq!(job.raw, before);
        // A line-based CLI can echo the code too. Show status, never that output.
        let mut claude = Job {
            stage: "signing_in",
            sent: true,
            ..Default::default()
        };
        claude.absorb("claude", b"echoed-code\nLogin successful.\n");
        assert!(claude.raw.is_empty());
    }
    #[test]
    fn a_job_keeps_only_the_tail_and_reports_its_link_once() {
        let mut job = Job {
            stage: "signing_in",
            ..Default::default()
        };
        assert!(!job.absorb("claude", b"waiting\nopen https://a.test/"));
        assert!(job.absorb("claude", b"x\n"));
        assert!(!job.absorb("claude", b"open https://a.test/y\n"));
        assert_eq!(job.url.as_deref(), Some("https://a.test/x"));
        job.absorb("claude", &vec![b'x'; TAIL * 2]);
        assert_eq!(job.raw.len(), TAIL);
    }
    #[test]
    fn native_codex_link_requires_the_official_authorization_page_and_a_loopback_callback() {
        let url = "https://auth.openai.com/oauth/authorize?response_type=code&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback&state=synthetic";
        let output = format!("Read https://example.test/help first\r\nOpen {url}\r\n");
        assert_eq!(codex_browser_link(&output).as_deref(), Some(url));
        for (old, new) in [
            ("auth.openai.com", "auth.openai.com.example.test"),
            ("https://", "http://"),
            ("/oauth/authorize", "/other"),
            ("localhost", "example.test"),
            ("localhost", "user%40localhost"),
            ("%2Fauth%2Fcallback", "%2Fother"),
        ] {
            assert_eq!(codex_browser_link(&url.replace(old, new)), None);
        }
    }
    #[test]
    fn windows_installs_and_signs_in_every_cli_it_enables() {
        for (id, _, _) in runner::ENGINES {
            assert!(runner::runs_on_windows(id), "{id}");
            assert_eq!(
                windows_install_operation(id),
                Some(format!("install-{id}").as_str()),
                "{id}"
            );
            assert!(installer(id).is_some(), "{id}");
        }
        assert_eq!(windows_install_operation("gemini"), None);
        assert_eq!(windows_login_operation("cursor", false), "login-cursor");
        assert_eq!(
            windows_login_operation("antigravity", true),
            "login-antigravity"
        );
    }

    #[test]
    fn cursor_windows_release_comes_only_from_its_official_installer() {
        // The head of `https://cursor.com/install?win32=true` on 2026-12-12.
        let script = "$downloadUrl = 'https://downloads.cursor.com/lab/2026.12.10-bbb5732/'\n$version = '2026.12.10-bbb5732'\nfunction Get-Architecture {\n    $versionDir = Get-ChildItem\n";
        assert_eq!(
            cursor_windows_release(script).as_deref(),
            Some("2026.12.10-bbb5732")
        );
        assert_eq!(
            cursor_windows_package("2026.12.10-bbb5732"),
            "https://downloads.cursor.com/lab/2026.12.10-bbb5732/windows/x64/agent-cli-package.zip"
        );
        for altered in [
            script.replace("downloads.cursor.com", "downloads.example.com"),
            script.replace("lab/2026.12.10-bbb5732/", "lab/2026.12.09-aaa0000/"),
            script.replace("'2026.12.10-bbb5732'", "'..\\owner'"),
            script.replace("$version = '2026.12.10-bbb5732'\n", ""),
        ] {
            assert_eq!(cursor_windows_release(&altered), None, "{altered}");
        }
        let hash = "08e09455787ce33d6acde2095e7ebb6f815f0c46028cb99c97c5a9a59da1e39d";
        assert_eq!(
            cursor_checksum(&format!("{hash}  agent-cli-package.zip\n")).as_deref(),
            Some(hash)
        );
        for text in [
            format!("{hash}  agent-cli-package.tar.gz"),
            format!("{}  agent-cli-package.zip", &hash[1..]),
            format!("{}g  agent-cli-package.zip", &hash[1..]),
            String::new(),
        ] {
            assert_eq!(cursor_checksum(&text), None, "{text}");
        }
    }

    #[test]
    fn antigravity_windows_release_comes_only_from_googles_bucket() {
        // `windows_amd64.json` as Google's `install.ps1` read it on 2026-12-12.
        let manifest = json!({
            "version": "1.5.29",
            "url": "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.29-4984632496750592/windows-x64/cli_windows_x64.exe",
            "sha512": "63eefc00e67f8ccde8a0d24abcb1af4a6ebb275f81391ffd2d6393f67048e5368b4bcfa3fcf8eeb73ab219a8ca4ac03fc56eae12ac1154f2507805cc9a0bd4ab"
        });
        let (version, url, hash) = antigravity_windows_release(&manifest).unwrap();
        assert_eq!(version, vec![1, 5, 29]);
        assert_eq!(url, manifest["url"]);
        assert_eq!(hash, manifest["sha512"]);
        for (key, value) in [
            ("version", json!("latest")),
            ("url", json!("http://storage.googleapis.com/antigravity-public/antigravity-cli/a.exe")),
            ("url", json!("https://storage.googleapis.com.example.com/antigravity-public/antigravity-cli/a.exe")),
            ("url", json!("https://storage.googleapis.com/other-bucket/antigravity-cli/a.exe")),
            ("url", json!("https://storage.googleapis.com/antigravity-public/antigravity-cli/a.exe?x=1")),
            ("sha512", json!("63eefc00")),
            ("sha512", Value::Null),
        ] {
            let mut altered = manifest.clone();
            altered[key] = value;
            assert_eq!(antigravity_windows_release(&altered), None, "{altered}");
        }
    }

    proptest::proptest! {
        #[test]
        fn cursor_bundle_version_is_never_a_path(value in "[0-9a-z.:/\\\\-]{0,24}") {
            if readiness::cursor_bundle_version(&value) {
                let mut parts = std::path::Path::new(&value).components();
                proptest::prop_assert!(matches!(
                    (parts.next(), parts.next()),
                    (Some(std::path::Component::Normal(_)), None)
                ));
                proptest::prop_assert!(!value.contains(['/', '\\', ':']) && !value.contains(".."));
            }
        }

        #[test]
        fn cursor_bundle_version_takes_every_release_name(
            date in "[0-9]{4}\\.[0-9]{1,2}\\.[0-9]{1,2}",
            time in proptest::option::of("-[0-9]{2}-[0-9]{2}-[0-9]{2}"),
            commit in "[0-9a-f]{7,12}",
        ) {
            let value = format!("{date}{}-{commit}", time.unwrap_or_default());
            proptest::prop_assert!(readiness::cursor_bundle_version(&value), "{}", value);
        }
    }

    #[test]
    fn windows_codex_remote_login_uses_device_code_instead_of_browser_loopback() {
        assert_eq!(
            windows_login_operation("codex", false),
            "login-codex-device"
        );
        assert_eq!(windows_login_operation("codex", true), "login");
        let mut device = Job {
            stage: "signing_in",
            ..Default::default()
        };
        assert!(device.absorb("codex", b"Open https://auth.openai.com/codex/device\n"));
        // A split device code wakes the page once, just like the link.
        assert!(!device.absorb("codex", b"AAAA-"));
        assert!(device.absorb("codex", b"3333\n"));
        assert!(!device.absorb("codex", b"waiting...\n"));
        assert_eq!(
            device.url.as_deref(),
            Some("https://auth.openai.com/codex/device")
        );
        assert_eq!(device.code.as_deref(), Some("AAAA-3333"));
        let mut browser = Job {
            stage: "signing_in",
            codex_browser: true,
            ..Default::default()
        };
        assert!(!browser.absorb("codex", &device.raw));
        assert_eq!(browser.code, None);
    }
    #[test]
    fn login_codes_stay_in_the_prompt_and_out_of_diagnostics() {
        let app = crate::solo_app();
        for provider in ["codex", "claude", "antigravity"] {
            let job = app.cli.begin(provider, "signing_in").unwrap();
            app.cli.with(provider, &job, |j| {
                j.absorb(provider, b"123456\nPR #123457 is unrelated\n");
            });
            let snapshot = || {
                app.cli
                    .snapshot()
                    .into_iter()
                    .find(|s| s["provider"] == provider)
                    .unwrap()
            };
            assert_eq!(snapshot()["code"], "123456");
            assert!(!snapshot()["output"].as_str().unwrap().contains("123456"));
            settle(&app, provider, &job, Err("invalid code 123456".into()));
            assert!(!snapshot().to_string().contains("123456"));
            assert!(snapshot()["output"]
                .as_str()
                .unwrap()
                .contains("PR #123457"));
        }
    }
    #[test]
    fn a_failed_codex_sign_in_keeps_only_diagnostic_output() {
        let app = crate::solo_app();
        let job = app.cli.begin("codex", "signing_in").unwrap();
        app.cli.with("codex", &job, |j| {
            j.absorb(
                "codex",
                b"Open https://auth.openai.com/codex/device\nAAAA-3333\nAuthorization errored\n",
            )
        });
        settle(&app, "codex", &job, Err("login failed".into()));
        let output = app.cli.with("codex", &job, |j| plain(&j.raw)).unwrap();
        assert_eq!(output, "Authorization errored");
    }
    #[test]
    fn nothing_from_the_request_reaches_a_command() {
        assert!(installer("codex; rm -rf /").is_none());
        assert!(sign_in_command("--help").is_none());
        assert!(logout_command("codex; rm -rf /").is_none());
        for (provider, _, _) in runner::ENGINES {
            let command = installer(provider).unwrap();
            assert!(command.starts_with("curl -fs"));
        }
    }

    /// Removes what the plan names without signing out, so tests never touch a real CLI login.
    #[cfg(unix)]
    async fn remove_only(
        a: &App,
        home: &std::path::Path,
        path_env: &std::ffi::OsStr,
        provider: &str,
    ) -> Result<(), ApiError> {
        let plan = plan_uninstall_unix(a, home, Some(path_env), provider, provider)?;
        run_uninstall(a, Some(path_env), plan).await
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn uninstall_removes_home_standalone_and_npm_clis_and_refuses_outside_home() {
        use std::os::unix::fs::PermissionsExt;

        let a = crate::solo_app();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let system_bin = root.path().join("usr-local-bin");
        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        std::fs::create_dir_all(home.join(".local/share/claude/versions/2.1.4")).unwrap();
        std::fs::create_dir_all(&system_bin).unwrap();

        // 1. Standalone user-home install: symlink `~/.local/bin/claude` -> `~/.local/share/claude/...`
        let real_bin = home.join(".local/share/claude/versions/2.1.4/claude");
        std::fs::write(&real_bin, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&real_bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = home.join(".local/bin/claude");
        std::os::unix::fs::symlink(&real_bin, &link).unwrap();
        // Neighboring binary must remain untouched.
        let keep = home.join(".local/bin/keep-tool");
        std::fs::write(&keep, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&keep, std::fs::Permissions::from_mode(0o700)).unwrap();

        let path = std::env::join_paths([home.join(".local/bin")]).unwrap();
        remove_only(&a, &home, path.as_os_str(), "claude")
            .await
            .unwrap();
        assert!(link.symlink_metadata().is_err());
        assert!(!home.join(".local/share/claude").exists());
        assert!(keep.exists());

        // 2. npm-managed user-home install: removes launcher & package, keeps neighbor.
        let prefix = home.join(".npm-global");
        let pkg_bin = prefix.join("lib/node_modules/@openai/codex/bin/codex");
        std::fs::create_dir_all(pkg_bin.parent().unwrap()).unwrap();
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        std::fs::create_dir_all(prefix.join("lib/node_modules/keep-pkg")).unwrap();
        std::fs::write(&pkg_bin, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&pkg_bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let codex_link = prefix.join("bin/codex");
        std::os::unix::fs::symlink(&pkg_bin, &codex_link).unwrap();
        let npm_path = std::env::join_paths([prefix.join("bin")]).unwrap();
        remove_only(&a, &home, npm_path.as_os_str(), "codex")
            .await
            .unwrap();
        assert!(codex_link.symlink_metadata().is_err());
        assert!(!prefix.join("lib/node_modules/@openai/codex").exists());
        assert!(prefix.join("lib/node_modules/keep-pkg").exists());

        // 3. System binary outside HOME is strictly refused and left untouched.
        let sys_claude = system_bin.join("claude");
        std::fs::write(&sys_claude, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&sys_claude, std::fs::Permissions::from_mode(0o700)).unwrap();
        let sys_path = std::env::join_paths([&system_bin]).unwrap();
        let err = remove_only(&a, &home, sys_path.as_os_str(), "claude")
            .await
            .unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT);
        assert!(sys_claude.exists());

        // A user-local symlink must not turn a system installation into a managed one.
        std::os::unix::fs::symlink(&sys_claude, &link).unwrap();
        let alias_path = std::env::join_paths([link.parent().unwrap()]).unwrap();
        let err = remove_only(&a, &home, alias_path.as_os_str(), "claude")
            .await
            .unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT);
        assert!(link.is_symlink() && sys_claude.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_logout_checks_the_result_and_uninstall_keeps_the_other_copy() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        // Run the actual commands in a process that can see only the two fixture programs.
        if std::env::var_os("CLI_REMOVAL_FIXTURE").is_none() {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("profile");
            let first = home.join("bin");
            let other = dir.path().join("system");
            for bin in [&first, &other] {
                fs::create_dir_all(bin).unwrap();
                let exe = bin.join("claude");
                fs::write(
                    &exe,
                    r#"#!/bin/sh
case "$1 $2" in
  "auth status")
    if [ -f "$HOME/unknown" ]; then exit 1; fi
    if [ -f "$HOME/out" ]; then echo '{"loggedIn":false}'; exit 1; fi
    echo '{"loggedIn":true}'; exit 0 ;;
  "auth logout")
    if [ -f "$HOME/keep" ]; then exit 0; fi
    echo out > "$HOME/out"; exit 1 ;;
esac
exit 2
"#,
                )
                .unwrap();
                fs::set_permissions(exe, fs::Permissions::from_mode(0o700)).unwrap();
            }
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env_clear()
                .env("CLI_REMOVAL_FIXTURE", dir.path())
                .env("HOME", &home)
                .env("TMPDIR", dir.path())
                .env("PATH", std::env::join_paths([&first, &other]).unwrap())
                .current_dir(&home)
                .output()
                .unwrap();
            assert!(
                child.status.success(),
                "{} {}",
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr)
            );
            assert!(!first.join("claude").exists());
            assert!(other.join("claude").is_file());
            return;
        }
        let (a, _dir) = crate::tests::with_bot();
        let home = a.profile.cli_home();
        let root = std::path::PathBuf::from(std::env::var_os("CLI_REMOVAL_FIXTURE").unwrap());
        assert_eq!(home, root.join("profile"));
        assert_eq!(
            readiness::executable_on_path("claude", crate::service::resolved_path().as_deref()),
            Some(home.join("bin/claude"))
        );
        // Exercise the same cached catalogue the settings page reads, before and after.
        async fn row(a: &App) -> Value {
            let Json(mut page) = providers::list(
                State(a.clone()),
                axum::extract::Query(providers::On { computer: None }),
            )
            .await
            .unwrap();
            page["providers"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|row| row["id"] == "claude")
                .unwrap()
                .take()
        }
        let before = row(&a).await;
        assert_eq!(before["signed_in"], true);
        assert!(before["uninstall_reason"].is_null());
        assert_eq!(
            logout_now(&a, "claude").await.unwrap().0["logged_out"],
            true
        );
        assert_eq!(row(&a).await["signed_in"], false);
        fs::remove_file(home.join("out")).unwrap();
        fs::write(home.join("keep"), "").unwrap();
        assert!(logout_now(&a, "claude").await.is_err());
        assert_eq!(row(&a).await["signed_in"], true);
        fs::write(home.join("unknown"), "").unwrap();
        assert_eq!(
            logout_now(&a, "claude").await.unwrap_err().1,
            "无法确认退出结果，请刷新登录状态。"
        );
        fs::remove_file(home.join("unknown")).unwrap();
        fs::remove_file(home.join("keep")).unwrap();
        let reply = uninstall_now(&a, "claude").await.unwrap().0;
        assert_eq!(reply["uninstalled"], true);
        assert_eq!(reply["another_installation"], true);
        let other = row(&a).await;
        assert_eq!(other["installed"], true);
        assert_eq!(
            other["uninstall_reason"],
            "无法确认此 CLI 的安装来源，未更改任何文件。"
        );
        assert!(!home.join("out").exists());
        assert_eq!(other["signed_in"], true);
        assert!(uninstall_now(&a, "claude").await.is_err());
        assert!(!home.join("out").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_refused_uninstall_does_not_sign_out() {
        use std::os::unix::fs::PermissionsExt;

        let mut a = crate::solo_app();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let cli_dir = home.join(".gemini/antigravity-cli");
        std::fs::create_dir_all(&cli_dir).unwrap();
        let token = cli_dir.join("antigravity-oauth-token");
        std::fs::write(&token, "keep-me").unwrap();
        a.profile = Arc::new(crate::service::Profile {
            home: home.clone(),
            codex: home.join(".codex"),
            claude: home.join(".claude"),
            history: None,
        });
        let system_bin = root.path().join("opt-homebrew-bin");
        std::fs::create_dir_all(&system_bin).unwrap();
        let agy = system_bin.join("agy");
        std::fs::write(&agy, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o700)).unwrap();
        let sys_path = std::env::join_paths([&system_bin]).unwrap();

        let checks = std::cell::Cell::new(0);
        let still_allowed = || {
            checks.set(checks.get() + 1);
            Ok(())
        };
        let err = uninstall_unix_in(
            &a,
            &home,
            Some(sys_path.as_os_str()),
            "antigravity",
            "agy",
            &still_allowed,
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT);
        assert_eq!(
            checks.get(),
            0,
            "sign-out must not start before the refusal"
        );
        assert_eq!(std::fs::read_to_string(&token).unwrap(), "keep-me");
        assert!(agy.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn antigravity_logout_removes_only_the_token() {
        let a = crate::solo_app();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let ide_dir = home.join(".gemini/antigravity");
        let cli_dir = home.join(".gemini/antigravity-cli");
        let token = cli_dir.join("antigravity-oauth-token");
        for dir in [
            &ide_dir,
            &cli_dir.join("conversations"),
            &cli_dir.join("brain"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(ide_dir.join("ide.json"), "keep-ide").unwrap();
        std::fs::write(cli_dir.join("conversations/c1.pb"), "keep-conversation").unwrap();
        std::fs::write(cli_dir.join("brain/notes.md"), "keep-brain").unwrap();
        std::fs::write(&token, "clear-me").unwrap();

        // The probe stands in for `agy models`; nothing on PATH runs.
        antigravity_logout_in(&a, &home, async { Vec::new() })
            .await
            .unwrap();
        assert!(token.symlink_metadata().is_err());
        assert_eq!(
            std::fs::read_to_string(cli_dir.join("conversations/c1.pb")).unwrap(),
            "keep-conversation"
        );
        assert_eq!(
            std::fs::read_to_string(cli_dir.join("brain/notes.md")).unwrap(),
            "keep-brain"
        );
        assert!(ide_dir.join("ide.json").exists());

        // A sign-in that outlives the token (IDE or ADC) is reported, not hidden.
        std::fs::write(&token, "clear-me").unwrap();
        let err = antigravity_logout_in(&a, &home, async { vec![json!({ "id": "m" })] })
            .await
            .unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT);
        assert!(token.symlink_metadata().is_err());
        assert!(cli_dir.join("conversations/c1.pb").exists());
        assert!(cli_dir.join("brain/notes.md").exists());
    }

    #[tokio::test]
    async fn logout_and_uninstall_reject_unknown_providers() {
        let a = crate::solo_app();
        let err = logout_now(&a, "not-a-cli").await.unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
        let err = uninstall_now(&a, "not-a-cli").await.unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
    }
}
