//! Command line and files: a bot runs a command, or reads or writes a text file, on another of the
//! owner's computers. The primary checks it like an app (one grant per bot and computer, given on a
//! card) and asks that computer's own Genmubot (`work_computer::ask`), which runs it as the owner.
//! Not a sandbox: whatever the owner may do there, a granted bot may do too.
use super::*;

/// The grant's app id in `computer_grants`, and the name it is listed under.
pub(super) const APP: &str = "shell";
const NAME: &str = "命令行和文件";
/// Its card's path (`computer::ask`), which the team's approvals go by.
pub const PATH: &str = "/命令行和文件";
pub const RUN_COMMAND: &str = "computer_run_command";
pub(super) const TOOLS: [&str; 3] = [RUN_COMMAND, "computer_read_file", "computer_write_file"];
const DEFAULT_SECONDS: u64 = 120;
const MAX_SECONDS: u64 = 600;
/// The longest a command's call may wait: its timeout and the answer's way back.
pub const COMMAND_WAIT: Duration = Duration::from_secs(MAX_SECONDS + 15);
/// The last this much of each of a command's stdout and stderr goes back.
const OUTPUT_LIMIT: usize = 32 * 1024;
/// A file read or written whole, at most this big: an answer from a computer is at most 1 MiB.
const FILE_LIMIT: usize = 256 * 1024;
const COMMAND_LIMIT: usize = 64 * 1024;
#[cfg(windows)]
pub const WINDOWS_DEVICE_SHELL: &str = "--internal-windows-device-shell";

/// A bot's call, on the primary.
pub(super) async fn call(
    a: &App,
    bot: &str,
    task: &str,
    access: Access,
    name: &str,
    arguments: Value,
) -> Result<Value, String> {
    // A team Bot reaches only the computers of whoever started this private turn, through their
    // own workbench, under a grant of theirs.
    let member = a
        .hooks
        .policy()
        .shared(a)
        .then(|| author_workbench(a, bot, task))
        .transpose()?;
    let (target, app) = match &member {
        Some((author, workbench)) => (workbench, member_app(author)),
        None => (a, APP.to_owned()),
    };
    if !target.hooks.policy().own_computer(target) {
        if member.is_some() {
            let _ = withdraw_app(&a.db.lock().unwrap(), &app);
        }
        return Err(crate::hooks::TEAM_OWN_COMPUTER_OFF.into());
    }
    let computer = arguments["computer"]
        .as_str()
        .filter(|id| !id.is_empty() && *id != LOCAL)
        .ok_or("computer 填 computer_list 里 commands 为 true 的电脑 id。")?;
    if target.computers.primary(computer) {
        return Err(
            "那台电脑同时是主人的个人主服务器，团队里不能在它上面运行命令或读写文件。".into(),
        );
    }
    if access == Access::ReadOnly && name != "computer_read_file" {
        return Err(
            "这个 bot 是只读权限，只能读文件，不能运行命令或写文件。告诉用户需要做什么，由用户调高权限。"
                .into(),
        );
    }
    let text = |key: &str| arguments[key].as_str().unwrap_or_default();
    let path = || {
        Some(text("path"))
            .filter(|path| !path.is_empty())
            .ok_or("Give the path")
    };
    let (route, body, wait) = match name {
        "computer_run_command" => {
            let command = text("command");
            if command.trim().is_empty() || command.len() > COMMAND_LIMIT {
                return Err("Give the command, at most 64 KB".into());
            }
            let seconds = arguments["timeout_seconds"]
                .as_u64()
                .unwrap_or(DEFAULT_SECONDS)
                .clamp(1, MAX_SECONDS);
            let body = json!({
                "id":Uuid::new_v4().to_string(),
                "command":command,
                "cwd":arguments["cwd"].as_str().filter(|cwd| !cwd.is_empty()),
                "timeout":seconds
            });
            ("run", body, seconds + 15)
        }
        "computer_read_file" => ("read", json!({"path":path()?}), 30),
        "computer_write_file" => {
            let content = text("content");
            if content.len() > FILE_LIMIT {
                return Err("一次写入的文件不能超过 256 KB。".into());
            }
            ("write", json!({"path":path()?,"content":content}), 30)
        }
        _ => return Err("Unknown tool".into()),
    };
    {
        let c = a.db.lock().unwrap();
        let fail = |_| "Could not check the grant".to_string();
        if !task_granted(&c, bot, task, computer, &app).map_err(fail)? {
            return ask(a, &c, bot, task, computer, &app, NAME)
                .map_err(|_| "Could not ask the owner".into());
        }
    }
    let control = target.computers.control(target, computer)?;
    let mut held = control.held.subscribe();
    if *held.borrow_and_update() {
        return Err("用户正在接管这台电脑，bot 操作已取消。".into());
    }
    let mut running = Running::new(target, computer, body["id"].as_str());
    let request = json!({"method":"POST","path":format!("/api/device/{route}"),"body":body});
    let answered = tokio::select! {
        answered = device_ask(target, computer, request, wait, false) => answered,
        // Dropping the ask stops the command (`Running`).
        _ = held.wait_for(|held| *held) => {
            return Err("用户接管了这台电脑，命令已停止。".into());
        }
        // Turned off for that member while it runs: a team Bot's turn goes on, its command not.
        _ = target.hooks.policy().own_computer_off(target) => {
            return Err(crate::hooks::TEAM_OWN_COMPUTER_OFF.into());
        }
    };
    let (status, answer) = answered.map_err(|error| error.1)?;
    running.id = None;
    if status != 200 {
        return Err(answer["error"]
            .as_str()
            .unwrap_or("那台电脑没有完成这个操作。")
            .into());
    }
    Ok(answer)
}

/// A command still going there when its call is dropped (the task stopped) is stopped too, and
/// the owner's takeover isn't done (`remote_phase`) until that computer says it stopped.
/// `id` is emptied once the answer is in.
struct Running {
    a: App,
    computer: String,
    id: Option<String>,
}
impl Running {
    fn new(a: &App, computer: &str, id: Option<&str>) -> Self {
        a.computers.command(computer, true);
        Self {
            a: a.clone(),
            computer: computer.to_owned(),
            id: id.map(str::to_owned),
        }
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        let (a, computer) = (self.a.clone(), std::mem::take(&mut self.computer));
        let Some(id) = self.id.take() else {
            a.computers.command(&computer, false);
            return;
        };
        let request = json!({"method":"POST","path":"/api/device/stop","body":{"id":id}});
        tokio::spawn(async move {
            let stopped = device_ask(&a, &computer, request, 15, true).await;
            // Not heard back: it ends by its own time limit at the latest.
            if !stopped.is_ok_and(|(status, _)| status == 200) {
                tokio::time::sleep(COMMAND_WAIT).await;
            }
            a.computers.command(&computer, false);
        });
    }
}

async fn device_ask(
    a: &App,
    computer: &str,
    request: Value,
    seconds: u64,
    stopping: bool,
) -> Result<(u16, Value), ApiError> {
    use hooks::AskKind;
    let kind = if stopping {
        AskKind::DeviceStop
    } else {
        AskKind::Device
    };
    a.hooks
        .execution()
        .ask_for(
            a,
            computer,
            None,
            kind,
            request,
            Duration::from_secs(seconds),
            #[cfg(unix)]
            None,
        )
        .await
}

/// Once the entry turns a member's own computers off: their grants and the cards still asking for
/// one go, so turning it on again asks afresh.
pub fn withdraw(c: &Connection) -> rusqlite::Result<()> {
    withdraw_app(c, APP)
}

/// A grant's app: `shell`, or in the team Bots' workbench `shell:<the member it is for>`.
pub(super) fn is_app(app: &str) -> bool {
    app == APP
        || app
            .strip_prefix(APP)
            .is_some_and(|rest| rest.starts_with(':'))
}

pub(super) fn member_app(member: &str) -> String {
    format!("{APP}:{member}")
}

const PRIVATE_ONLY: &str =
    "团队 Bot 只能在发起人和它的私密对话里，用发起人自己的电脑。告诉用户到私密对话里再说一次。";

/// The author of this private turn of a team Bot, and their own workbench, which their
/// computers answer.
pub(super) fn author_workbench(a: &App, bot: &str, task: &str) -> Result<(String, App), String> {
    a.hooks
        .execution()
        .author_workbench(a, bot, task)
        .ok_or_else(|| PRIVATE_ONLY.to_owned())?
        .map_err(|_| PRIVATE_ONLY.into())
}

/// The team Bots' grants for one member's own computers, and the cards asking for one.
#[cfg(unix)]
pub fn withdraw_member(c: &Connection, member: &str) -> rusqlite::Result<()> {
    withdraw_app(c, &member_app(member))
}

fn withdraw_app(c: &Connection, app: &str) -> rusqlite::Result<()> {
    c.execute("DELETE FROM computer_grants WHERE app=?1", [app])?;
    // A delegated task's yes, kept on its card (`task_granted`), ends too.
    c.execute(
        "UPDATE connector_actions SET result=json_set(result,'$.expires_at',0)
         WHERE status='executed' AND connector=?1 AND json_extract(request,'$.body.task_only')=1
         AND json_extract(request,'$.body.app')=?2",
        [CONNECTOR, app],
    )?;
    let pending: Vec<(String, String)> = c
        .prepare(
            "SELECT id,task_id FROM connector_actions WHERE status='pending' AND connector=?1
             AND json_extract(request,'$.body.app')=?2",
        )?
        .query_map([CONNECTOR, app], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, task) in pending {
        approvals::cancel_action(c, &task, &id)?;
    }
    Ok(())
}

/// What a computer answers its owner's own primary, or the owner's own workbench in a team.
/// Mounted for that one only (`work_computer::desktop::answering`).
pub fn routes() -> axum::Router<App> {
    axum::Router::new()
        .route("/api/device/run", post(run))
        .route("/api/device/read", post(read))
        .route("/api/device/write", post(write))
        .route("/api/device/stop", post(stop))
}

/// Only the signed-in account's own personal primary, or its own workbench in a team (not one
/// handed to it), may ask.
fn own(target: &crate::hooks::RemoteTarget) -> Result<(), ApiError> {
    (target.own() || target.team_own())
        .then_some(())
        .ok_or_else(|| {
            ApiError(
                StatusCode::FORBIDDEN,
                "只有自己的主服务器能在这台电脑上运行命令。".into(),
            )
        })
}

/// The owner's home folder and shell. `cli_home` where the system is not asked: a desktop
/// backend's own HOME is the app's profile.
fn account(a: &App) -> (PathBuf, Option<String>) {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if let Some((home, shell)) = crate::service::account() {
        return (home, Some(shell));
    }
    #[cfg(unix)]
    let shell = std::env::var("SHELL").ok();
    #[cfg(not(unix))]
    let shell = None;
    (a.profile.cli_home().to_path_buf(), shell)
}

/// `~/x` from the home folder, a relative path from there too.
fn place(path: &str, home: &std::path::Path) -> PathBuf {
    match path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        Some(rest) => home.join(rest),
        None if path == "~" => home.into(),
        None => home.join(path),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Run {
    id: String,
    command: String,
    cwd: Option<String>,
    timeout: u64,
}

#[cfg(unix)]
type ProcessTree = u32;
#[cfg(windows)]
type ProcessTree = std::os::windows::io::OwnedHandle;

pub(super) enum DeviceRunState {
    Queued,
    Running(ProcessTree),
    Stopped,
    Finished,
}

pub struct DeviceRun {
    hub: Arc<Hub>,
    id: String,
}

pub fn queue_device_run(a: &App, request: &Value) -> Option<Arc<DeviceRun>> {
    use std::collections::btree_map::Entry;
    if request["method"] != "POST" || request["path"] != "/api/device/run" {
        return None;
    }
    let id = request["body"]["id"].as_str()?.to_owned();
    let mut running = a.computers.device_runs.lock().unwrap();
    let Entry::Vacant(slot) = running.entry(id.clone()) else {
        return None;
    };
    slot.insert(DeviceRunState::Queued);
    Some(Arc::new(DeviceRun {
        hub: a.computers.clone(),
        id,
    }))
}

impl Drop for DeviceRun {
    fn drop(&mut self) {
        let mut running = self.hub.device_runs.lock().unwrap();
        if let Some(DeviceRunState::Running(process)) = running.remove(&self.id) {
            let _ = kill(&process);
        }
    }
}

fn kill(process: &ProcessTree) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        // SAFETY: the command was started as its own process group; never the server's.
        if unsafe { libc::kill(-(*process as i32), libc::SIGKILL) } == 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            return Ok(());
        }
        Err(error)
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        // SAFETY: the live Job Object contains this device command and its descendants.
        if unsafe { TerminateJobObject(process.as_raw_handle(), 1) } != 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
}

async fn run(
    State(a): State<App>,
    axum::Extension(crate::providers::NodeContext(target)): axum::Extension<
        crate::providers::NodeContext,
    >,
    queued: Option<axum::Extension<Arc<DeviceRun>>>,
    Json(r): Json<Run>,
) -> ApiResult {
    own(&target)?;
    let Some(queued) = queued
        .map(|axum::Extension(queued)| queued)
        .filter(|queued| queued.id == r.id && Arc::ptr_eq(&queued.hub, &a.computers))
    else {
        return Err(bad("这条命令已经结束或已被接收。"));
    };
    let stopped_before_launch = || {
        Json(
            json!({"exit_code":null,"stdout":"","stderr":"","truncated":false,
                    "timed_out":false,"stopped":true}),
        )
    };
    let (home, shell) = account(&a);
    let dir = r
        .cwd
        .as_deref()
        .map_or_else(|| home.clone(), |cwd| place(cwd, &home));
    if !dir.is_dir() {
        return Err(bad(format!("这台电脑上没有目录 {}", dir.display())));
    }
    let limit = Duration::from_secs(r.timeout.clamp(1, MAX_SECONDS));
    let mut command = shell_command(shell, &r.command, &home)
        .map_err(|error| bad(format!("命令没能启动：{error}")))?;
    command
        .current_dir(&dir)
        .stdin(if cfg!(windows) {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = {
        let mut running = a.computers.device_runs.lock().unwrap();
        let Some(state @ DeviceRunState::Queued) = running.get_mut(&queued.id) else {
            return Ok(stopped_before_launch());
        };
        let child = command
            .spawn()
            .map_err(|error| bad(format!("命令没能启动：{error}")))?;
        #[cfg(unix)]
        {
            let id = child.id().ok_or_else(|| bad("没有命令进程 ID"))?;
            *state = DeviceRunState::Running(id);
        }
        #[cfg(windows)]
        let _ = state;
        child
    };
    #[cfg(windows)]
    let launch_until = tokio::time::Instant::now() + Duration::from_secs(5);
    #[cfg(windows)]
    let (process, mut input) = tokio::time::timeout_at(
        launch_until,
        crate::runner::windows::start_setup(&mut child),
    )
    .await
    .map_err(|_| bad("命令启动超时。"))?
    .map_err(|error| bad(format!("命令没能启动：{error}")))?;
    #[cfg(windows)]
    {
        use tokio::io::AsyncWriteExt;
        {
            let mut running = a.computers.device_runs.lock().unwrap();
            let Some(state @ DeviceRunState::Queued) = running.get_mut(&queued.id) else {
                return Ok(stopped_before_launch());
            };
            *state = DeviceRunState::Running(process);
        }
        tokio::time::timeout_at(launch_until, input.write_all(r.command.as_bytes()))
            .await
            .map_err(|_| bad("命令启动超时。"))?
            .map_err(|error| bad(format!("命令没能启动：{error}")))?;
        drop(input);
    }
    let (stdout, stderr) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let (mut out, mut err) = (tokio::spawn(tail(stdout)), tokio::spawn(tail(stderr)));
    // Until its output ends too: a child left in the background may hold it open, and the
    // timeout and a stop still reach that child.
    // A reader that already ended keeps its result: its handle can't be awaited twice.
    let (mut out_done, mut err_done) = (None, None);
    let finished = tokio::time::timeout(limit, async {
        let status = child.wait().await;
        out_done = Some((&mut out).await);
        err_done = Some((&mut err).await);
        status
    })
    .await;
    let timed_out = finished.is_err();
    let stopped = {
        let mut running = a.computers.device_runs.lock().unwrap();
        let state = running.get_mut(&queued.id).unwrap();
        if let DeviceRunState::Running(process) = state {
            if !timed_out || kill(process).is_ok() {
                *state = DeviceRunState::Finished;
            }
        }
        matches!(state, DeviceRunState::Stopped)
    };
    // Killed: what it wrote, unless something that left its group still holds the pipes.
    let grace = Duration::from_secs(5);
    let (status, stdout, stderr) = tokio::join!(
        async {
            match finished {
                Ok(status) => status.ok(),
                Err(_) => tokio::time::timeout(grace, child.wait()).await.ok()?.ok(),
            }
        },
        finish_tail(out, out_done, grace),
        finish_tail(err, err_done, grace),
    );
    let code = status.and_then(|status| status.code());
    let (stdout, out_cut) = stdout;
    let (stderr, err_cut) = stderr;
    Ok(Json(json!({
        "exit_code":code,
        "stdout":stdout,
        "stderr":stderr,
        "truncated":out_cut || err_cut,
        "timed_out":timed_out,
        "stopped":stopped
    })))
}

/// The user's own login shell on a Mac or Linux, PowerShell on Windows.
fn shell_command(
    shell: Option<String>,
    line: &str,
    home: &std::path::Path,
) -> std::io::Result<tokio::process::Command> {
    #[cfg(windows)]
    {
        let _ = (shell, line);
        let mut command = tokio::process::Command::new(std::env::current_exe()?);
        command
            .arg(WINDOWS_DEVICE_SHELL)
            // The shell it starts inherits these.
            .env("HOME", home)
            .env("USERPROFILE", home)
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        Ok(command)
    }
    #[cfg(not(windows))]
    {
        let shell = shell
            .into_iter()
            .chain([
                "/bin/zsh".to_owned(),
                "/bin/bash".to_owned(),
                "/bin/sh".to_owned(),
            ])
            .find(|shell| std::path::Path::new(shell).is_file())
            .unwrap_or_else(|| "/bin/sh".into());
        use std::os::unix::process::CommandExt;
        let mut command = crate::service::tokio_command(&shell);
        command
            .args(["-l", "-c", line])
            .env("HOME", home)
            .env("SHELL", &shell);
        command.as_std_mut().process_group(0);
        Ok(command)
    }
}

/// On Windows the shell can only start once the device server has assigned this bridge to a job.
#[cfg(windows)]
pub async fn windows_device_shell() -> Result<(), Box<dyn std::error::Error>> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;
    let mut stdin = crate::runner::windows::await_launch()
        .await?
        .take((COMMAND_LIMIT + 1) as u64);
    let mut line = String::new();
    stdin.read_to_string(&mut line).await?;
    if line.trim().is_empty() || line.len() > COMMAND_LIMIT {
        return Err("Give the command, at most 64 KB".into());
    }
    // Into a pipe, Windows PowerShell writes the console's code page (936, 932…), not UTF-8.
    let line = format!(
        "try {{ [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false }} catch {{}}; {line}"
    );
    let status = tokio::process::Command::new("powershell.exe")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &line,
        ])
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .status()
        .await?;
    std::process::exit(status.code().unwrap_or(1));
}

async fn finish_tail(
    mut reader: tokio::task::JoinHandle<(String, bool)>,
    done: Option<Result<(String, bool), tokio::task::JoinError>>,
    grace: Duration,
) -> (String, bool) {
    if let Some(done) = done {
        return done.unwrap_or_default();
    }
    if let Ok(done) = tokio::time::timeout(grace, &mut reader).await {
        return done.unwrap_or_default();
    }
    reader.abort();
    (String::new(), true)
}

/// The last `OUTPUT_LIMIT` bytes of a stream, and whether anything before them was dropped.
async fn tail(mut stream: impl tokio::io::AsyncRead + Unpin) -> (String, bool) {
    use tokio::io::AsyncReadExt;
    let (mut kept, mut cut, mut chunk) = (Vec::new(), false, [0u8; 8192]);
    while let Ok(n) = stream.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        kept.extend_from_slice(&chunk[..n]);
        if kept.len() > OUTPUT_LIMIT {
            kept.drain(..kept.len() - OUTPUT_LIMIT);
            cut = true;
        }
    }
    (String::from_utf8_lossy(&kept).into_owned(), cut)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stop {
    id: String,
}

async fn stop(
    State(a): State<App>,
    axum::Extension(crate::providers::NodeContext(target)): axum::Extension<
        crate::providers::NodeContext,
    >,
    Json(s): Json<Stop>,
) -> ApiResult {
    own(&target)?;
    let mut running = a.computers.device_runs.lock().unwrap();
    if let Some(state) = running.get_mut(&s.id) {
        if let DeviceRunState::Running(process) = state {
            kill(process).map_err(|error| {
                ApiError(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("无法停止命令：{error}"),
                )
            })?;
        }
        *state = DeviceRunState::Stopped;
    }
    Ok(Json(json!({"ok":true})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    path: String,
    content: Option<String>,
}

async fn read(
    State(a): State<App>,
    axum::Extension(crate::providers::NodeContext(target)): axum::Extension<
        crate::providers::NodeContext,
    >,
    Json(f): Json<File>,
) -> ApiResult {
    own(&target)?;
    let path = place(&f.path, &account(&a).0);
    // At most one byte past the limit is read: a size on disk is no bound (`/dev/zero` has none).
    let read = async {
        use tokio::io::AsyncReadExt;
        let file = tokio::fs::File::open(&path).await?;
        let mut bytes = Vec::new();
        file.take(FILE_LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        std::io::Result::Ok(bytes)
    };
    let bytes = tokio::time::timeout(Duration::from_secs(20), read)
        .await
        .map_err(|_| bad(format!("{} 没有读完。", path.display())))?
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => bad(format!("这台电脑上没有文件 {}", path.display())),
            _ => bad(format!("读不了 {}：{error}", path.display())),
        })?;
    if bytes.len() > FILE_LIMIT {
        return Err(bad(
            "文件超过 256 KB。用 computer_run_command 只取需要的部分。",
        ));
    }
    let content = String::from_utf8(bytes)
        .map_err(|_| bad("这不是文本文件。用 computer_run_command 转换成文本后再读。"))?;
    Ok(Json(json!({"path":path,"content":content})))
}

async fn write(
    State(a): State<App>,
    axum::Extension(crate::providers::NodeContext(target)): axum::Extension<
        crate::providers::NodeContext,
    >,
    Json(f): Json<File>,
) -> ApiResult {
    own(&target)?;
    let content = f.content.ok_or_else(|| bad("请填写文件内容。"))?;
    if content.len() > FILE_LIMIT {
        return Err(bad("一次写入的文件不能超过 256 KB。"));
    }
    let path = place(&f.path, &account(&a).0);
    let parent = path.parent().ok_or_else(|| bad("路径无效"))?;
    // Check the existing ancestor before creating directories underneath it.
    if parent
        .ancestors()
        .find(|base| base.exists())
        .is_none_or(|base| {
            genmubot_own(&a, base)
                || !parent.strip_prefix(base).is_ok_and(|missing| {
                    missing
                        .components()
                        .all(|part| part != std::path::Component::ParentDir)
                })
        })
    {
        return Err(bad("不能改 Genmubot 自己的数据。"));
    }
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|error| bad(format!("建不了目录 {}：{error}", parent.display())))?;
    // A link already there is checked where it leads; one that leads nowhere is refused.
    let existing = tokio::fs::symlink_metadata(&path).await.is_ok();
    if genmubot_own(&a, parent) || (existing && genmubot_own(&a, &path)) {
        return Err(bad("不能改 Genmubot 自己的数据。"));
    }
    tokio::fs::write(&path, content)
        .await
        .map_err(|error| bad(format!("写不了 {}：{error}", path.display())))?;
    Ok(Json(json!({"path":path,"written":true})))
}

/// Genmubot's own data here, links followed.
fn genmubot_own(a: &App, dir: &std::path::Path) -> bool {
    let Ok(dir) = dir.canonicalize() else {
        return true;
    };
    a.data_dir()
        .canonicalize()
        .is_ok_and(|own| dir.starts_with(own))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_placed_from_the_home_folder() {
        let home = std::path::Path::new("/home/me");
        assert_eq!(place("~/a/b", home), home.join("a/b"));
        assert_eq!(place("~", home), home);
        assert_eq!(place("a", home), home.join("a"));
        assert_eq!(place("/etc/hosts", home), PathBuf::from("/etc/hosts"));
    }

    #[cfg(windows)]
    #[test]
    fn a_command_runs_from_the_accounts_home_not_the_apps_profile() {
        let mut a = crate::solo_app();
        let mut profile = (*a.profile).clone();
        profile.history = Some("C:\\Users\\ann".into());
        a.profile = Arc::new(profile);
        let (home, shell) = account(&a);
        assert_eq!(home, PathBuf::from("C:\\Users\\ann"));
        let command = shell_command(shell, "dir", &home).unwrap();
        for name in ["HOME", "USERPROFILE"] {
            assert!(command
                .as_std()
                .get_envs()
                .any(|(key, value)| key == name && value == Some(home.as_os_str())));
        }
    }

    #[tokio::test]
    async fn only_the_end_of_a_long_output_is_kept() {
        let long = vec![b'x'; OUTPUT_LIMIT + 10]
            .into_iter()
            .chain(*b"end")
            .collect::<Vec<_>>();
        let (kept, cut) = tail(long.as_slice()).await;
        assert!(cut);
        assert_eq!(kept.len(), OUTPUT_LIMIT);
        assert!(kept.ends_with("end"));
        assert_eq!(tail(&b"short"[..]).await, ("short".into(), false));
    }
}
