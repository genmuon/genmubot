//! A Linux computer has no desktop to show its owner: they get its shell instead. One shell per
//! computer, kept running when the page closes, so it comes back as it was left. Like the screen,
//! only the owner comes this way, behind their CSRF token; no bot does. Each bot's project folder
//! can have a shell of its own too, on any Mac or Linux server, for its owner to work beside it.
use super::*;
#[cfg(unix)]
use base64::Engine;
use serde::Serialize;
#[cfg(unix)]
use std::collections::VecDeque;
#[cfg(unix)]
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
#[cfg(unix)]
use std::process::{Command, Stdio};

/// Where a shell is offered: a Linux computer outside team containers.
pub(super) const OFFERED: bool = cfg!(target_os = "linux");

/// Whether this backend offers a local Linux terminal to its owner.
pub(super) fn offered(a: &crate::App) -> bool {
    OFFERED && a.hooks.policy().member(a).is_none()
}

/// Whether a Bot's folder can be opened in a shell (`/api/computers/bot:{id}/terminal`): on a
/// Unix backend outside a team, whose workbench has no remote screen and refuses [`route`].
/// Bootstrap tells the client so, and the chat's side panel shows its Terminal tab only then.
pub fn bot_shells(a: &crate::App) -> bool {
    cfg!(unix) && a.hooks.policy().member(a).is_none()
}

/// What a page that opens later can still read back.
#[cfg(unix)]
const KEPT: usize = 1 << 20;
/// A read with nothing new waits this long, under the 15 seconds a helper is given.
const WAIT: Duration = Duration::from_secs(8);
/// A single write wait before declaring a stalled PTY unresponsive.
#[cfg(unix)]
const WRITE_WAIT: Duration = Duration::from_secs(5);
/// A paste, at most (fits inside the 64 KiB JSON body limit even after escaping).
#[cfg(unix)]
const INPUT: usize = 32 * 1024;

#[derive(Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Keys typed, to write; without it, the step reads what the shell said from `from` on.
    #[serde(default)]
    pub(super) input: Option<String>,
    /// Which shell the reader has been reading, and how far.
    #[serde(default)]
    pub(super) shell: u64,
    #[serde(default)]
    pub(super) from: u64,
    /// Optional terminal size: sent on open, restart, or explicit resize; omitted on passive reads.
    #[serde(default)]
    pub(super) cols: Option<u16>,
    #[serde(default)]
    pub(super) rows: Option<u16>,
    /// A new shell, after the last one ended.
    #[serde(default)]
    pub(super) restart: bool,
}

#[cfg(unix)]
struct Shell {
    id: u64,
    pid: u32,
    master: std::fs::File,
    size: (u16, u16),
    out: Arc<Mutex<Out>>,
}

#[cfg(unix)]
#[derive(Default)]
struct Out {
    bytes: VecDeque<u8>,
    /// The offset of `bytes[0]` in everything this shell said.
    start: u64,
    alive: bool,
}

/// The computer's shell under `""`, a bot's under `bot:<id>`.
#[cfg(unix)]
static SHELLS: Mutex<std::collections::BTreeMap<String, Shell>> =
    Mutex::new(std::collections::BTreeMap::new());
#[cfg(unix)]
static SAID: tokio::sync::Notify = tokio::sync::Notify::const_new();
#[cfg(unix)]
static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[cfg(unix)]
fn winsize(cols: u16, rows: u16) -> libc::winsize {
    libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

#[cfg(unix)]
fn os_error() -> String {
    "终端打不开。".into()
}

#[cfg(unix)]
fn open_pty_cloexec(cols: u16, rows: u16) -> Result<(OwnedFd, OwnedFd), String> {
    // SAFETY: posix_openpt takes only flags and returns a new fd or -1; no memory is involved.
    let master_fd = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
    if master_fd < 0 {
        return Err(os_error());
    }
    // SAFETY: master_fd was just returned non-negative by posix_openpt and nothing else owns it.
    let master = unsafe { OwnedFd::from_raw_fd(master_fd) };
    // Ensure O_CLOEXEC even on platforms where posix_openpt ignores it.
    // SAFETY: `master` is a live fd owned by this function; F_SETFD takes an int argument.
    if unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(os_error());
    }
    // SAFETY: both calls take only the live PTY master fd owned by `master`.
    if unsafe { libc::grantpt(master.as_raw_fd()) } != 0
        || unsafe { libc::unlockpt(master.as_raw_fd()) } != 0
    {
        return Err(os_error());
    }
    #[cfg(target_os = "linux")]
    let slave_fd = {
        let mut name = [0 as libc::c_char; 256];
        // SAFETY: `name` is a writable buffer of exactly `name.len()` bytes for ptsname_r.
        if unsafe { libc::ptsname_r(master.as_raw_fd(), name.as_mut_ptr(), name.len()) } != 0 {
            return Err(os_error());
        }
        // SAFETY: ptsname_r succeeded, so `name` holds a NUL-terminated path inside the buffer.
        unsafe {
            libc::open(
                name.as_ptr(),
                libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC,
            )
        }
    };
    #[cfg(not(target_os = "linux"))]
    let slave_fd = {
        // SAFETY: called only while holding `SHELLS`, serializing `ptsname`'s static buffer;
        // `master` is a live PTY master fd.
        let name = unsafe { libc::ptsname(master.as_raw_fd()) };
        if name.is_null() {
            return Err(os_error());
        }
        // SAFETY: `name` is non-null and NUL-terminated from ptsname; SHELLS is still held.
        unsafe { libc::open(name, libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) }
    };
    if slave_fd < 0 {
        return Err(os_error());
    }
    // SAFETY: slave_fd was just returned non-negative by open and nothing else owns it.
    let slave = unsafe { OwnedFd::from_raw_fd(slave_fd) };
    let size = winsize(cols, rows);
    // SAFETY: `slave` is a live tty fd and TIOCSWINSZ reads a `winsize` that outlives the call.
    let _ = unsafe { libc::ioctl(slave.as_raw_fd(), libc::TIOCSWINSZ as _, &size) };
    // SAFETY: both fcntl calls take only the live `master` fd and int flags.
    let flags = unsafe { libc::fcntl(master.as_raw_fd(), libc::F_GETFL) };
    if flags < 0
        || unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
    {
        return Err(os_error());
    }
    Ok((master, slave))
}

#[cfg(unix)]
/// Close every running shell and discard its buffered history (e.g. on account switch or shutdown).
pub(super) fn close() {
    let old = std::mem::take(&mut *SHELLS.lock().unwrap());
    hang_up(old.into_values());
}

/// The same for a deleted bot's shell alone.
pub fn close_bot_shell(bot: &str) {
    #[cfg(unix)]
    {
        let old = SHELLS.lock().unwrap().remove(&format!("bot:{bot}"));
        hang_up(old.into_iter());
    }
    #[cfg(not(unix))]
    let _ = bot;
}

#[cfg(unix)]
fn hang_up(shells: impl Iterator<Item = Shell>) {
    for shell in shells {
        // SAFETY: kill takes no pointers; the shell called setsid, so -pid is its process group.
        let _ = unsafe { libc::kill(-(shell.pid as libc::pid_t), libc::SIGHUP) };
        shell.out.lock().unwrap().alive = false;
        drop(shell);
        SAID.notify_waiters();
    }
}

#[cfg(not(unix))]
pub(super) fn close() {}

#[cfg(unix)]
/// Write all bytes to a non-blocking PTY master within `timeout`, retrying `EINTR`/`WouldBlock`.
fn write_bounded(
    master: &mut std::fs::File,
    bytes: &[u8],
    timeout: Duration,
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + timeout;
    let mut written = 0;
    while written < bytes.len() {
        match master.write(&bytes[written..]) {
            Ok(0) => return Err("终端已经结束".into()),
            Ok(n) => written += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) else {
                    return Err("终端没有响应。".into());
                };
                let ms = left.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
                let mut pfd = libc::pollfd {
                    fd: master.as_raw_fd(),
                    events: libc::POLLOUT,
                    revents: 0,
                };
                // SAFETY: `pfd` is one valid pollfd on the stack, matching nfds = 1.
                let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
                if rc == 0 {
                    return Err("终端没有响应。".into());
                }
                if rc < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err("终端已经结束".into());
                }
                if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                    return Err("终端已经结束".into());
                }
            }
            Err(_) => return Err("终端已经结束".into()),
        }
    }
    Ok(())
}

#[cfg(unix)]
/// The owner's login shell in their home (or a bot's folder), with a clean environment: nothing
/// of this server's own settings leaks into it.
fn open(cols: u16, rows: u16, dir: Option<&std::path::Path>) -> Result<Shell, String> {
    let (master, slave) = open_pty_cloexec(cols, rows)?;
    let master = std::fs::File::from(master);
    // Clone the reader FD before spawning so an EMFILE failure can never orphan a child.
    let mut reader = master.try_clone().map_err(|_| os_error())?;
    // The account's own home and shell: a desktop backend's HOME is the app's isolated profile.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let account = crate::service::account();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let account: Option<(std::path::PathBuf, String)> = None;
    let (home, shell) = account.unzip();
    let shell = shell
        .into_iter()
        .chain(std::env::var("SHELL").ok())
        .chain(["/bin/bash".to_owned(), "/bin/sh".to_owned()])
        .find(|shell| std::path::Path::new(shell).is_file())
        .ok_or("这台电脑上没有 shell")?;
    let home = home
        .map(|home| home.to_string_lossy().into_owned())
        .into_iter()
        .chain(std::env::var("HOME").ok())
        .find(|home| std::path::Path::new(home).is_dir())
        .unwrap_or_else(|| "/".into());
    // An app opened from Finder has no locale, and the shell would show Chinese as escapes.
    let locale = ["LANG", "LC_ALL", "LC_CTYPE"]
        .iter()
        .all(|name| std::env::var_os(name).is_none())
        .then_some(if cfg!(target_os = "macos") {
            "en_US.UTF-8"
        } else {
            "C.UTF-8"
        });
    let mut command = Command::new(&shell);
    command
        .arg("-l")
        .env_clear()
        .envs(
            ["USER", "LOGNAME", "LANG", "LC_ALL", "LC_CTYPE", "TZ"]
                .into_iter()
                .filter_map(|name| Some((name, std::env::var(name).ok()?))),
        )
        .envs(crate::service::resolved_path().map(|path| ("PATH", path)))
        .envs(locale.map(|locale| ("LANG", locale)))
        .env("HOME", &home)
        .env("SHELL", &shell)
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .current_dir(dir.filter(|dir| dir.is_dir()).unwrap_or(home.as_ref()))
        .stdin(Stdio::from(slave.try_clone().map_err(|_| os_error())?))
        .stdout(Stdio::from(slave.try_clone().map_err(|_| os_error())?))
        .stderr(Stdio::from(slave));
    // Its own session, with the terminal as its controlling one, as a login does.
    // SAFETY: the pre_exec closure only calls async-signal-safe setsid and ioctl, allocates
    // nothing and touches no locks, so it is sound to run in the forked child.
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(|_| os_error())?;
    let pid = child.id();
    // The terminal's other end closes with the shell, not with this server's copies of it.
    drop(command);
    let out = Arc::new(Mutex::new(Out {
        alive: true,
        ..Default::default()
    }));
    let said = out.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 16 * 1024];
        // Linux answers EIO once the shell and everything it started have let go.
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let mut out = said.lock().unwrap();
                    out.bytes.extend(&chunk[..n]);
                    let over = out.bytes.len().saturating_sub(KEPT);
                    out.bytes.drain(..over);
                    out.start += over as u64;
                    drop(out);
                    SAID.notify_waiters();
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    let mut pfd = libc::pollfd {
                        fd: reader.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    // SAFETY: `pfd` is one valid pollfd on the stack, matching nfds = 1.
                    let rc = unsafe { libc::poll(&mut pfd, 1, -1) };
                    if rc < 0 {
                        let err = std::io::Error::last_os_error();
                        if err.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    if (pfd.revents & libc::POLLIN) == 0
                        && (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0
                    {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = child.wait();
        said.lock().unwrap().alive = false;
        SAID.notify_waiters();
    });
    Ok(Shell {
        id: NEXT.fetch_add(1, Ordering::SeqCst),
        pid,
        master,
        size: (cols, rows),
        out,
    })
}

#[cfg(unix)]
/// A step on this computer's own shell.
pub(super) async fn step(arguments: Value) -> Result<Value, String> {
    step_in(String::new(), None, arguments).await
}

#[cfg(unix)]
/// A step: write the keys, or wait for what the shell `key` says next.
async fn step_in(
    key: String,
    dir: Option<std::path::PathBuf>,
    arguments: Value,
) -> Result<Value, String> {
    let step: Step = serde_json::from_value(arguments).map_err(|_| "终端请求无效")?;
    let requested_size = match (step.cols, step.rows) {
        (Some(cols), Some(rows)) if (1..=1000).contains(&cols) && (1..=1000).contains(&rows) => {
            Some((cols, rows))
        }
        (None, None) => None,
        _ => return Err("终端大小无效".into()),
    };
    if step.input.as_ref().is_some_and(|input| input.len() > INPUT) {
        return Err("一次粘贴的内容太长".into());
    }
    let (id, master, out) = {
        let mut shells = SHELLS.lock().unwrap();
        let ended = shells
            .get(&key)
            .is_some_and(|shell| !shell.out.lock().unwrap().alive);
        if !shells.contains_key(&key) || (step.restart && ended) {
            let (cols, rows) = requested_size.unwrap_or((80, 24));
            shells.insert(key.clone(), open(cols, rows, dir.as_deref())?);
        }
        let shell = shells.get_mut(&key).unwrap();
        if let Some((cols, rows)) = requested_size {
            if shell.size != (cols, rows) {
                let size = winsize(cols, rows);
                // SAFETY: the shell's master fd is live while it sits in SHELLS (lock held), and
                // TIOCSWINSZ reads a `winsize` that outlives the call.
                unsafe { libc::ioctl(shell.master.as_raw_fd(), libc::TIOCSWINSZ as _, &size) };
                shell.size = (cols, rows);
            }
        }
        let master = shell.master.try_clone().map_err(|_| os_error())?;
        (shell.id, master, shell.out.clone())
    };
    if let Some(input) = step.input {
        // A program that stops reading fills the terminal; bound the wait off async threads.
        let mut master = master;
        tokio::task::spawn_blocking(move || {
            write_bounded(&mut master, input.as_bytes(), WRITE_WAIT)
        })
        .await
        .map_err(|_| "终端写入失败")??;
        return Ok(json!({"ok":true}));
    }
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        // Subscribed before looking, so nothing said in between is missed.
        let said = SAID.notified();
        tokio::pin!(said);
        said.as_mut().enable();
        {
            let out = out.lock().unwrap();
            let end = out.start + out.bytes.len() as u64;
            // A reader of another shell, or one too far behind, starts again from what is kept.
            let from = if step.shell == id && (out.start..=end).contains(&step.from) {
                step.from
            } else {
                out.start
            };
            if from < end || !out.alive || tokio::time::Instant::now() >= deadline {
                let skip = (from - out.start) as usize;
                let (head, tail) = out.bytes.as_slices();
                let mut data = Vec::with_capacity(out.bytes.len() - skip);
                if skip < head.len() {
                    data.extend_from_slice(&head[skip..]);
                    data.extend_from_slice(tail);
                } else {
                    data.extend_from_slice(&tail[skip - head.len()..]);
                }
                return Ok(json!({
                    "shell":id,
                    "from":from,
                    "data":base64::engine::general_purpose::STANDARD.encode(data),
                    "next":end,
                    "alive":out.alive,
                }));
            }
        }
        let _ = tokio::time::timeout_at(deadline, said).await;
    }
}

#[cfg(not(unix))]
pub(super) async fn step(_: Value) -> Result<Value, String> {
    Err("这台电脑没有终端。".into())
}

#[cfg(not(unix))]
async fn step_in(_: String, _: Option<std::path::PathBuf>, _: Value) -> Result<Value, String> {
    Err("这台电脑没有终端。".into())
}

/// The owner's step on one of their computers: this one, or another that dials in.
pub async fn route(
    State(a): State<App>,
    Path(id): Path<String>,
    peer: Option<axum::Extension<crate::hooks::Peer>>,
    Json(asked): Json<Step>,
) -> ApiResult {
    if a.hooks.policy().member(&a).is_some() {
        return Err(ApiError(StatusCode::FORBIDDEN, "团队版没有远程屏幕".into()));
    }
    if routes::here(&a, peer.as_ref().map(|peer| &peer.0)).as_deref() == Some(id.as_str()) {
        return Err(bad("不能远程控制本设备。"));
    }
    let arguments = json!(asked);
    let reply = if let Some(bot) = id.strip_prefix("bot:") {
        let dir: Option<String> = {
            let c = a.db.lock().unwrap_or_else(|e| e.into_inner());
            c.query_row(
                "SELECT project FROM bots WHERE id=?1
                  AND NOT EXISTS(SELECT 1 FROM bot_metadata WHERE bot_id=?1 AND deleted_at IS NOT NULL)",
                [bot],
                |r| r.get(0),
            )
            .optional()?
        };
        let dir = dir.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "没有这个 Bot".into()))?;
        tokio::time::timeout(
            WAIT + Duration::from_secs(7),
            step_in(id.clone(), Some(dir.into()), arguments),
        )
        .await
        .unwrap_or_else(|_| Err("终端没有响应。".into()))
    } else if id == LOCAL {
        if !offered(&a) {
            return Err(bad("这台电脑没有终端。"));
        }
        tokio::time::timeout(WAIT + Duration::from_secs(7), step(arguments))
            .await
            .unwrap_or_else(|_| Err("终端没有响应。".into()))
    } else {
        if !a
            .computers
            .remotes
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|remote| remote.terminal)
        {
            return Err(bad("这台电脑没有终端。"));
        }
        tokio::time::timeout(
            WAIT + Duration::from_secs(7),
            a.computers.run(&id, "terminal", arguments),
        )
        .await
        .unwrap_or_else(|_| Err("终端没有响应。".into()))
        .and_then(|reply| match reply["isError"] == true {
            true => Err(text_of(&reply).unwrap_or("终端没有响应。").to_owned()),
            false => Ok(reply),
        })
    };
    reply
        .map(Json)
        .map_err(|message| ApiError(StatusCode::SERVICE_UNAVAILABLE, message))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    async fn read(shell: u64, from: u64) -> Value {
        step(json!({"cols":80,"rows":24,"shell":shell,"from":from}))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn the_shell_runs_what_is_typed_and_a_later_page_reads_it_back() {
        let typed = json!({"cols":80,"rows":24,"input":"printf 'he''llo\\n'; exit\n"});
        assert_eq!(step(typed).await.unwrap(), json!({"ok":true}));
        let (mut said, mut shell, mut from) = (Vec::new(), 0, 0);
        loop {
            let reply = read(shell, from).await;
            shell = reply["shell"].as_u64().unwrap();
            let data = reply["data"].as_str().unwrap();
            said.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .unwrap(),
            );
            from = reply["next"].as_u64().unwrap();
            if reply["alive"] == false {
                break;
            }
        }
        assert!(String::from_utf8_lossy(&said).contains("hello"));
        // Opened again, the page gets everything kept from the start.
        let again = read(shell, u64::MAX).await;
        assert_eq!(again["from"], 0);
        assert_eq!(again["next"], from);
        // Passive reads without cols/rows keep the current size without resizing.
        let passive = step(json!({"shell":shell,"from":from})).await.unwrap();
        assert_eq!(passive["shell"], shell);
        assert!(step(json!({"cols":80})).await.is_err());
        // An ended shell stays ended until a new one is asked for.
        let restarted = step(json!({"cols":80,"rows":24,"restart":true,"input":"exit\n"}));
        restarted.await.unwrap();
        let next_shell = read(shell, from).await["shell"].as_u64().unwrap();
        assert_ne!(next_shell, shell);
        assert!(step(json!({"cols":0,"rows":24})).await.is_err());
        // A bot's shell is its own, and starts in its folder.
        let folder = tempfile::tempdir().unwrap();
        let typed = json!({"cols":80,"rows":24,"input":"pwd; exit\n"});
        step_in("bot:b".into(), Some(folder.path().into()), typed)
            .await
            .unwrap();
        let mut said = Vec::new();
        let (mut shell, mut from) = (0, 0);
        loop {
            let reply = step_in("bot:b".into(), None, json!({"shell":shell,"from":from}))
                .await
                .unwrap();
            shell = reply["shell"].as_u64().unwrap();
            said.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(reply["data"].as_str().unwrap())
                    .unwrap(),
            );
            from = reply["next"].as_u64().unwrap();
            if reply["alive"] == false {
                break;
            }
        }
        let folder = folder.path().canonicalize().unwrap();
        assert!(String::from_utf8_lossy(&said).contains(folder.to_str().unwrap()));
        assert_ne!(shell, next_shell);
        // Deleting the bot ends its shell, and it cannot be opened again.
        let (a, _folder) = crate::tests::with_bot();
        let ask = |a: &App| {
            let step = serde_json::from_value(json!({"input":"\n","restart":true})).unwrap();
            route(State(a.clone()), Path("bot:b".into()), None, Json(step))
        };
        let _ = ask(&a).await.unwrap();
        let _ = crate::bot_config::delete(State(a.clone()), Path("b".into()))
            .await
            .unwrap();
        assert!(!SHELLS.lock().unwrap().contains_key("bot:b"));
        assert_eq!(ask(&a).await.unwrap_err().0, StatusCode::NOT_FOUND);
        // Closing drops every shell and clears its history so a later account never sees it.
        close();
        assert!(SHELLS.lock().unwrap().is_empty());
    }
}
