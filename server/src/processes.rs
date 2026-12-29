//! What a bot started and left running after its runs ended, such as a dev server it detached.
//! Only a workspace Genmubot made counts: nothing but the bot works there, unlike the owner's
//! own folders, where their editor and terminal sit too.
use super::*;
use std::path::{Path as FsPath, PathBuf};

#[derive(Debug, PartialEq)]
struct Process {
    pid: u32,
    command: String,
    cwd: PathBuf,
}

#[cfg(any(unix, test))]
/// `lsof -Fpcn` prints a `p` line, then its `c` and `n` lines, for each process.
fn parse_lsof(text: &str) -> Vec<Process> {
    let mut found: Vec<Process> = Vec::new();
    for line in text.lines() {
        let (tag, value) = line.split_at(line.len().min(1));
        match tag {
            "p" => found.extend(value.parse().ok().map(|pid| Process {
                pid,
                command: String::new(),
                cwd: PathBuf::new(),
            })),
            "c" => found
                .last_mut()
                .into_iter()
                .for_each(|p| p.command = value.into()),
            "n" => found
                .last_mut()
                .into_iter()
                .for_each(|p| p.cwd = value.into()),
            _ => {}
        }
    }
    found
}
/// Windows has no cheap way to read another process's working folder.
// Known limit: so nothing is listed there; read the PEB through NtQueryInformationProcess if it matters.
#[cfg(windows)]
fn everyone() -> Vec<Process> {
    Vec::new()
}
/// Every process of this user with its working folder.
#[cfg(unix)]
fn everyone() -> Vec<Process> {
    if cfg!(target_os = "linux") {
        // SAFETY: getuid takes no arguments, cannot fail and touches no memory.
        let me = unsafe { libc::getuid() };
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        return dir
            .flatten()
            .filter_map(|entry| {
                use std::os::unix::fs::MetadataExt;
                let pid = entry.file_name().to_str()?.parse().ok()?;
                (entry.metadata().ok()?.uid() == me).then_some(())?;
                Some(Process {
                    pid,
                    command: std::fs::read_to_string(entry.path().join("comm"))
                        .ok()?
                        .trim()
                        .into(),
                    cwd: std::fs::read_link(entry.path().join("cwd")).ok()?,
                })
            })
            .collect();
    }
    // SAFETY: getuid takes no arguments, cannot fail and touches no memory.
    let me = unsafe { libc::getuid() }.to_string();
    std::process::Command::new("lsof")
        .args(["-a", "-d", "cwd", "-u", &me, "-Fpcn"])
        // An app opened from Finder has no locale, and then non-ASCII bytes come out escaped.
        .env("LC_ALL", "en_US.UTF-8")
        .output()
        .map(|out| parse_lsof(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or_default()
}
fn left_behind(all: Vec<Process>, workspace: &FsPath) -> Vec<Process> {
    let me = std::process::id();
    all.into_iter()
        .filter(|p| p.pid != me && p.cwd.starts_with(workspace))
        .collect()
}
/// The whole command line says which server it is; the name alone is just `node`.
fn command_line(p: Process) -> Process {
    let said = std::process::Command::new("ps")
        .args(["-o", "args=", "-p", &p.pid.to_string()])
        // Many Linux systems have no locale but this one, and macOS may not have it.
        .env(
            "LC_ALL",
            if cfg!(target_os = "macos") {
                "en_US.UTF-8"
            } else {
                "C.UTF-8"
            },
        )
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_default();
    Process {
        command: if said.is_empty() { p.command } else { said },
        ..p
    }
}
/// Whether any run, this bot's or another pointed at the same folder, works in or above it:
/// its engine and what that is doing are in the workspace too.
fn busy_in(a: &App, c: &Connection, workspace: &FsPath) -> rusqlite::Result<bool> {
    let mut projects: Vec<String> = c
        .prepare("SELECT x.project FROM task_context x JOIN tasks t ON t.id=x.task_id WHERE t.status='running'")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let ending: Vec<String> = a.stops.lock().unwrap().keys().cloned().collect();
    for task in ending {
        if let Ok((_, project, _)) = task_context::get(c, &task) {
            projects.push(project);
        }
    }
    Ok(projects.iter().any(|p| {
        let p = FsPath::new(p).canonicalize().unwrap_or_else(|_| p.into());
        p.starts_with(workspace) || workspace.starts_with(&p)
    }))
}
/// An engine kept warm for the next message is Genmubot's, not something the bot left.
fn kept_warm(a: &App, p: &Process) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: getpgid takes no pointers; a pid that is gone gives -1.
        let group = unsafe { libc::getpgid(p.pid as i32) };
        a.warm_pool
            .groups()
            .iter()
            .any(|warm| *warm as i32 == group)
    }
    #[cfg(not(unix))]
    {
        let _ = (a, p);
        false
    }
}
/// Nothing while anything runs there.
fn of_bot(a: &App, bot: &str) -> Result<Vec<Process>, ApiError> {
    let workspace = {
        let c = a.read_db();
        let project: String =
            c.query_row("SELECT project FROM bots WHERE id=?1", [bot], |r| r.get(0))?;
        match bot_config::managed_project(a, &c, bot, &project) {
            Some(w) if !busy_in(a, &c, &w)? => Some(w),
            _ => None,
        }
    };
    Ok(workspace.map_or_else(Vec::new, |w| {
        left_behind(everyone(), &w)
            .into_iter()
            .filter(|p| !kept_warm(a, p))
            .map(command_line)
            .collect()
    }))
}
pub async fn list(State(a): State<App>, Path(bot): Path<String>) -> ApiResult {
    let found = tokio::task::spawn_blocking(move || of_bot(&a, &bot))
        .await
        .map_err(|_| bad("没能列出进程"))??;
    Ok(Json(json!(found
        .iter()
        .map(|p| json!({"pid":p.pid,"command":p.command}))
        .collect::<Vec<_>>())))
}
#[cfg(windows)]
fn send_sigterm(_: u32) -> Result<(), ApiError> {
    Err(bad("这个 Windows 试用版不能管理 Bot 进程"))
}
#[cfg(unix)]
fn send_sigterm(pid: u32) -> Result<(), ApiError> {
    // SAFETY: kill takes no pointers; `stop` only passes a pid listed from /proc or lsof, so it
    // is a positive pid, never 0 or -1.
    if unsafe { libc::kill(pid as i32, libc::SIGTERM) } != 0 {
        return Err(bad(format!(
            "没能发送 SIGTERM：{}",
            std::io::Error::last_os_error()
        )));
    }
    Ok(())
}
/// Only one of the bot's own: any other pid is refused.
pub async fn stop(State(a): State<App>, Path((bot, pid)): Path<(String, u32)>) -> ApiResult {
    let found = tokio::task::spawn_blocking(move || of_bot(&a, &bot))
        .await
        .map_err(|_| bad("没能列出进程"))??;
    if !found.iter().any(|p| p.pid == pid) {
        return Err(bad("这不是这个 Bot 留下的进程"));
    }
    send_sigterm(pid)?;
    Ok(Json(json!({ "signalled": pid })))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn failed_sigterm_reports_the_os_error() {
        // A positive PID beyond the OS limit; never use -1 (which signals many processes).
        let error = send_sigterm(i32::MAX as u32).unwrap_err();
        assert_eq!(error.0, StatusCode::BAD_REQUEST);
        assert_eq!(
            error.1,
            format!(
                "没能发送 SIGTERM：{}",
                std::io::Error::from_raw_os_error(libc::ESRCH)
            )
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn a_process_ignoring_sigterm_is_still_listed() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};

        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("机器 人");
        std::fs::create_dir(&workspace).unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex',?1)",
            [workspace.to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b',?1)",
            [workspace.to_str().unwrap()],
        )
        .unwrap();
        let mut a = app(c);
        a.workspace_root = Arc::new(root.path().canonicalize().unwrap());
        let mut child = Command::new("/bin/sh")
            .args(["-c", "trap '' TERM; printf 'ready\\n'; read line", "机器"])
            .current_dir(&workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        assert_eq!(ready, "ready\n");
        let pid = child.id();
        let warm = a.warm_pool.seed_for_test(&workspace).await;
        assert!(everyone().iter().any(|p| p.pid == warm));
        let response = stop(State(a.clone()), Path(("b".into(), pid)))
            .await
            .unwrap();
        assert!(child.try_wait().unwrap().is_none());
        let current = list(State(a), Path("b".into())).await.unwrap();
        // Closing stdin lets this test's shell exit on its own, even when assertions fail.
        drop(child.stdin.take());
        child.wait().unwrap();
        assert_eq!(response.0, json!({ "signalled": pid }));
        let current = current.0.as_array().unwrap();
        // Only what the bot left, not the Codex kept warm for it.
        assert_eq!(current.len(), 1, "{current:?}");
        assert_eq!(current[0]["pid"], pid);
        assert!(current[0]["command"].as_str().unwrap().ends_with("机器"));
    }
    #[test]
    fn only_what_runs_in_the_bots_workspace_is_its_own() {
        let all = parse_lsof(
            "p101\ncnode\nfcwd\nn/w/bots/b1\np102\nczsh\nfcwd\nn/Users/me/project\np103\ncpython3\nfcwd\nn/w/bots/b1/site\np104\ncvim\nfcwd\nn/w/bots/b10\n",
        );
        assert_eq!(all.len(), 4);
        assert_eq!(
            left_behind(all, FsPath::new("/w/bots/b1"))
                .iter()
                .map(|p| (p.pid, p.command.as_str()))
                .collect::<Vec<_>>(),
            [(101, "node"), (103, "python3")]
        );
    }
    #[tokio::test]
    async fn a_pid_that_is_not_the_bots_is_never_signalled() {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex','/tmp')",
            [],
        )
        .unwrap();
        let a = app(c);
        let me = std::process::id();
        let refused = stop(State(a), Path(("b".into(), me))).await;
        assert!(refused.is_err());
    }
    #[test]
    fn another_bots_run_in_the_same_workspace_hides_the_list() {
        let d = tempfile::tempdir().unwrap();
        let w = d.path().canonicalize().unwrap().join("b1");
        std::fs::create_dir_all(w.join("site")).unwrap();
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        let sub = w.join("site").to_str().unwrap().to_owned();
        c.execute_batch(&format!(
            "INSERT INTO bots(id,name,provider,project) VALUES('b2','Other','codex','{sub}');
INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b2','p','completed','k');
DELETE FROM task_context WHERE task_id='t'; INSERT INTO task_context VALUES('t','codex','{sub}',0);"
        ))
        .unwrap();
        let a = app(c);
        let busy = |a: &App| busy_in(a, &a.db.lock().unwrap(), &w).unwrap();
        assert!(!busy(&a));
        a.db.lock()
            .unwrap()
            .execute("UPDATE tasks SET status='running'", [])
            .unwrap();
        assert!(busy(&a));
        // A run elsewhere doesn't count.
        assert!(!busy_in(
            &a,
            &a.db.lock().unwrap(),
            &d.path().canonicalize().unwrap().join("b3")
        )
        .unwrap());
    }
}
