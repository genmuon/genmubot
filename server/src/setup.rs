//! Setting up a NAS or Linux install from a browser instead of a terminal (deploy/nas/README.md):
//! while the install is not set up and `GENMUBOT_SETUP_PORT` names a port, a loopback page
//! signs in with the email code and finishes, then closes. Only someone holding the
//! setup code it prints and keeps in the private `setup-code` file can use it.
//! Also `genmubot check`: whether Claude Code's and Codex's sandboxes can work on this machine.
use super::*;
use axum::response::Html;
use std::sync::atomic::{AtomicBool, AtomicU32};
use tokio::sync::Notify;

/// The setup code is checked this many times wrong, then the page refuses until a restart.
const TRIES: u32 = 10;
const LISTEN: std::net::Ipv4Addr = std::net::Ipv4Addr::LOCALHOST;

pub type Finish = Box<
    dyn Fn(
            App,
        )
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, ApiError>> + Send>>
        + Send
        + Sync,
>;

struct Setup {
    a: App,
    code: String,
    wrong: AtomicU32,
    done: AtomicBool,
    /// This page's own code was verified since its last Send code: only then is a saved session
    /// the one to finish with (a retry after the relay refused), never an earlier account's.
    verified: AtomicBool,
    problem: Option<SetupProblem>,
    finish: Finish,
    closed: Notify,
}

/// Why the CLIs' sandboxes cannot work here, or `None`. `trial` also runs bwrap once, which is
/// meaningful only where the CLIs themselves run (not in a team entry).
#[derive(Debug, PartialEq)]
pub struct SetupProblem {
    line: &'static str,
    detail: Option<String>,
}
impl From<&'static str> for SetupProblem {
    fn from(line: &'static str) -> Self {
        Self { line, detail: None }
    }
}
impl SetupProblem {
    fn in_language(&self, locale: &str) -> String {
        let line = settings::translated(locale, "server", self.line);
        match &self.detail {
            Some(detail) => line.replace("{0}", detail),
            None => line.to_owned(),
        }
    }
}
impl std::fmt::Display for SetupProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.in_language("zh"))
    }
}

pub fn problem(trial: bool) -> Option<SetupProblem> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    problem_in(std::path::Path::new("/"), trial)
}

fn problem_in(root: &std::path::Path, trial: bool) -> Option<SetupProblem> {
    let read = |path: &str| {
        std::fs::read_to_string(root.join(path))
            .ok()
            .map(|s| s.trim().to_owned())
    };
    // Synology's kernel is built without user namespaces: the entry is missing altogether.
    if std::fs::symlink_metadata(root.join("proc/self/ns/user")).is_err() {
        return Some("这台机器的系统不支持用户命名空间，Claude Code 和 Codex 的沙箱起不来。请改用 Genmubot 虚拟机镜像。".into());
    }
    if read("proc/sys/user/max_user_namespaces").as_deref() == Some("0")
        || read("proc/sys/kernel/unprivileged_userns_clone").as_deref() == Some("0")
    {
        return Some("这台机器关掉了用户命名空间。请在主机上运行 sudo sysctl user.max_user_namespaces=15000 kernel.unprivileged_userns_clone=1，或改用 Genmubot 虚拟机镜像。".into());
    }
    // Ubuntu 24.04 denies them to containers too.
    if read("proc/sys/kernel/apparmor_restrict_unprivileged_userns").as_deref() == Some("1") {
        return Some("这台机器的 AppArmor 不让程序建用户命名空间。请在主机上运行 sudo sysctl kernel.apparmor_restrict_unprivileged_userns=0，或改用 Genmubot 虚拟机镜像。".into());
    }
    if trial {
        let ran = std::process::Command::new(root.join("usr/bin/bwrap"))
            .args([
                "--unshare-user",
                "--unshare-pid",
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--tmpfs",
                "/tmp",
                "--",
                "/bin/true",
            ])
            .output();
        match ran {
            Ok(out) if out.status.success() => {}
            Ok(out) => {
                return Some(SetupProblem { line: "沙箱试运行失败：{0}。请确认使用 Genmubot 自带的 Docker 配置，或改用 Genmubot 虚拟机镜像。", detail: Some(String::from_utf8_lossy(&out.stderr).trim().to_owned()) })
            }
            Err(error) => return Some(SetupProblem { line: "沙箱试运行失败：无法运行 bubblewrap：{0}", detail: Some(error.to_string()) }),
        }
    }
    None
}

/// `genmubot check`.
pub fn check_command() -> Result<String, String> {
    match problem(true) {
        Some(problem) => Err(problem.to_string()),
        None => Ok("可以：这台机器能跑 Claude Code 和 Codex 的沙箱，按 Docker 版装。".into()),
    }
}

/// The port to offer the page on, if any.
pub fn port() -> Option<u16> {
    std::env::var("GENMUBOT_SETUP_PORT")
        .ok()?
        .parse()
        .ok()
        .filter(|port| *port != 0)
}

/// Left once this machine is set up, by the page or by `genmubot login`, only after the primary
/// was designated: the setup page is offered until then, and the VM's first boot
/// (deploy/vm/firstboot.sh) goes on from there even after a restart in between.
pub fn is_done(data: &std::path::Path) -> bool {
    data.join("setup-done").exists()
}

/// No 0/O, 1/I/L: the code is read off one screen and typed on another.
const LETTERS: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";

/// Eight letters easy to read off one screen; `normalize` gives them back from what was typed.
pub fn random_code() -> String {
    Uuid::new_v4().as_bytes()[..8]
        .iter()
        .map(|b| LETTERS[*b as usize % LETTERS.len()] as char)
        .collect()
}

pub fn normalize(code: &str) -> String {
    code.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

pub fn mark_done(data: &std::path::Path) {
    if let Err(error) = std::fs::write(data.join("setup-done"), "") {
        eprintln!("Could not note that setup is done: {error}");
    }
}

/// Serves the page until `finish` has succeeded once. `data` keeps the setup code for a console.
pub async fn serve(
    a: App,
    port: u16,
    data: std::path::PathBuf,
    problem: Option<SetupProblem>,
    finish: Finish,
) -> std::io::Result<()> {
    let code = random_code();
    let saved = data.join("setup-code");
    std::fs::write(&saved, &code)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&saved, std::fs::Permissions::from_mode(0o600))?;
    }
    let listener = tokio::net::TcpListener::bind((LISTEN, port)).await?;
    println!(
        "还没设置：在本设备的浏览器打开 http://127.0.0.1:{port}，远程访问先建立 SSH 隧道。设置码 {code}"
    );
    if let Some(problem) = &problem {
        eprintln!("{problem}");
    }
    let s = Arc::new(Setup {
        a,
        code,
        wrong: AtomicU32::new(0),
        done: AtomicBool::new(false),
        verified: AtomicBool::new(false),
        problem,
        finish,
        closed: Notify::new(),
    });
    let router = Router::new()
        .route(
            "/",
            get(|headers: HeaderMap| async move {
                Html(
                    include_str!(concat!(env!("OUT_DIR"), "/setup.html"))
                        .replace("__LOCALE__", settings::browser_language(&headers)),
                )
            }),
        )
        .route("/setup/status", get(status))
        .route("/setup/start", post(start))
        .route("/setup/resend", post(resend))
        .route("/setup/verify", post(verify))
        .route("/setup/move", post(take_place))
        .with_state(s.clone());
    let waiting = s.clone();
    let served = axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            waiting.closed.notified().await;
            // Let the finished page's answer reach the browser first.
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        })
        .await;
    let _ = std::fs::remove_file(saved);
    if s.done.load(Ordering::SeqCst) {
        mark_done(&data);
    }
    served
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    code: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    locale: String,
    #[serde(default)]
    otp: String,
}

impl Setup {
    fn allow(&self, asked: &Asked) -> Result<(), ApiError> {
        if self.done.load(Ordering::SeqCst) {
            return Err(conflict("已经设置好了"));
        }
        if self.wrong.load(Ordering::SeqCst) >= TRIES {
            return Err(ApiError(
                StatusCode::TOO_MANY_REQUESTS,
                "设置码错太多次，请重启 Genmubot 换一个新的设置码".into(),
            ));
        }
        if normalize(&asked.code) != self.code {
            self.wrong.fetch_add(1, Ordering::SeqCst);
            return Err(ApiError(StatusCode::FORBIDDEN, "设置码不对".into()));
        }
        match &self.problem {
            Some(problem) => Err(conflict(&problem.in_language(&asked.locale))),
            None => Ok(()),
        }
    }
}

fn in_language(locale: &str, error: ApiError) -> ApiError {
    ApiError(
        error.0,
        settings::translated(locale, "server", &error.1).to_owned(),
    )
}

async fn status(
    State(s): State<Arc<Setup>>,
    Query(asked): Query<HashMap<String, String>>,
) -> Json<Value> {
    let locale = asked.get("locale").map_or("en", String::as_str);
    let mut moving = s.a.hooks.lifecycle().primary_move_status(&s.a);
    if let Some(error) = moving["error"]
        .as_str()
        .map(|error| settings::translated(locale, "server", error).to_owned())
    {
        moving["error"] = json!(error);
    }
    Json(json!({
        "problem": s.problem.as_ref().map(|problem| problem.in_language(locale)),
        "done": s.done.load(Ordering::SeqCst),
        "move": moving,
    }))
}

async fn start(State(s): State<Arc<Setup>>, Json(asked): Json<Asked>) -> ApiResult {
    let locale = asked.locale.clone();
    begin(&s, asked)
        .await
        .map_err(|error| in_language(&locale, error))
}

async fn resend(State(s): State<Arc<Setup>>, Json(asked): Json<Asked>) -> ApiResult {
    let locale = asked.locale.clone();
    again(&s, &asked)
        .await
        .map_err(|error| in_language(&locale, error))
}

async fn verify(State(s): State<Arc<Setup>>, Json(asked): Json<Asked>) -> ApiResult {
    let locale = asked.locale.clone();
    end(&s, &asked)
        .await
        .map_err(|error| in_language(&locale, error))
}

async fn begin(s: &Setup, asked: Asked) -> ApiResult {
    s.allow(&asked)?;
    s.verified.store(false, Ordering::SeqCst);
    let body = json!({"email": asked.email, "locale": asked.locale});
    let started =
        s.a.hooks
            .lifecycle()
            .setup_genmu(&s.a, crate::hooks::GenmuSetupStep::Start, body)
            .await?;
    Ok(Json(json!({
        "email_hint": started["email_hint"],
        "policies": started["policies"],
    })))
}

async fn again(s: &Setup, asked: &Asked) -> ApiResult {
    s.allow(asked)?;
    s.a.hooks
        .lifecycle()
        .setup_genmu(&s.a, crate::hooks::GenmuSetupStep::Resend, json!({}))
        .await
}

async fn end(s: &Setup, asked: &Asked) -> ApiResult {
    s.allow(asked)?;
    // Verified by an earlier try whose finish failed (the relay refused, say): finish again.
    if !s.verified.load(Ordering::SeqCst) {
        let body = json!({"code": asked.otp.trim(), "accepted": true});
        let _ =
            s.a.hooks
                .lifecycle()
                .setup_genmu(&s.a, crate::hooks::GenmuSetupStep::Verify, body)
                .await?;
        s.verified.store(true, Ordering::SeqCst);
    }
    // One finish at a time; a second browser waits for the first.
    if s.done.swap(true, Ordering::SeqCst) {
        return Err(conflict("已经设置好了"));
    }
    match (s.finish)(s.a.clone()).await {
        // The GenmuID has another primary: the page asks whether this one takes its place.
        Ok(done) if done["kind"] == "elsewhere" => {
            s.done.store(false, Ordering::SeqCst);
            Ok(Json(done))
        }
        Ok(done) => {
            s.closed.notify_one();
            Ok(Json(done))
        }
        Err(error) => {
            s.done.store(false, Ordering::SeqCst);
            Err(error)
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Moving {
    code: String,
    #[serde(default)]
    locale: String,
    /// A backup folder on this machine, when the old primary is gone.
    #[serde(default)]
    from: Option<std::path::PathBuf>,
    #[serde(default)]
    empty: bool,
}

async fn take_place(State(s): State<Arc<Setup>>, Json(moving): Json<Moving>) -> ApiResult {
    let locale = moving.locale.clone();
    replace(&s, moving)
        .await
        .map_err(|error| in_language(&locale, error))
}

/// This server in place of the GenmuID's primary, once the page signed in. Done, it is set up
/// and restarts with the data it took over: the container's restart policy brings it back.
async fn replace(s: &Arc<Setup>, moving: Moving) -> ApiResult {
    let asked = Asked {
        code: moving.code,
        email: String::new(),
        locale: String::new(),
        otp: String::new(),
    };
    s.allow(&asked)?;
    if !s.verified.load(Ordering::SeqCst) {
        return Err(conflict("请先登录 GenmuID"));
    }
    if s.done.swap(true, Ordering::SeqCst) {
        return Err(conflict("已经设置好了"));
    }
    let task =
        s.a.hooks
            .lifecycle()
            .primary_move_take_place(&s.a, json!({"from": moving.from, "empty": moving.empty}))
            .await;
    let task = match task {
        Ok(task) => task,
        Err(error) => {
            s.done.store(false, Ordering::SeqCst);
            return Err(error);
        }
    };
    let after = s.clone();
    tokio::spawn(async move {
        if matches!(task.await, Ok(Ok(()))) {
            mark_done(&after.a.data_dir());
            // Long enough for the page, asking every 2 seconds, to read that it is done.
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            after.closed.notify_one();
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            restart();
        } else {
            after.done.store(false, Ordering::SeqCst);
        }
    });
    Ok(Json(s.a.hooks.lifecycle().primary_move_status(&s.a)))
}

/// Stops as a SIGTERM would, so the data that was taken over is opened afresh on the way back.
fn restart() {
    #[cfg(unix)]
    // SAFETY: signalling this process itself; the server's own handler takes it.
    unsafe {
        libc::kill(libc::getpid(), libc::SIGTERM);
    }
    #[cfg(not(unix))]
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_failure_translates_the_template_before_inserting_system_output() {
        let problem = SetupProblem {
            line: "沙箱试运行失败：无法运行 bubblewrap：{0}",
            detail: Some("system detail".to_string()),
        };
        for (locale, _) in settings::LANGUAGES {
            let text = problem.in_language(locale);
            assert!(
                text.contains("system detail") && !text.contains("{0}"),
                "{locale}"
            );
            if locale != "zh" {
                assert!(!text.starts_with("沙箱试运行失败"), "{locale}");
            }
        }
    }

    #[test]
    fn the_setup_listener_is_loopback_only() {
        let listener = std::net::TcpListener::bind((LISTEN, 0)).unwrap();
        assert!(listener.local_addr().unwrap().ip().is_loopback());
    }

    #[test]
    fn each_kernel_setting_that_stops_the_sandboxes_is_named() {
        let root = tempfile::tempdir().unwrap();
        let put = |path: &str, text: &str| {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        // Synology: no user namespace entry at all.
        assert!(problem_in(root.path(), false)
            .unwrap()
            .to_string()
            .contains("不支持用户命名空间"));
        put("proc/self/ns/user", "");
        assert_eq!(problem_in(root.path(), false), None);
        put("proc/sys/user/max_user_namespaces", "0\n");
        assert!(problem_in(root.path(), false)
            .unwrap()
            .to_string()
            .contains("max_user_namespaces"));
        put("proc/sys/user/max_user_namespaces", "63736\n");
        put(
            "proc/sys/kernel/apparmor_restrict_unprivileged_userns",
            "1\n",
        );
        assert!(problem_in(root.path(), false)
            .unwrap()
            .to_string()
            .contains("AppArmor"));
        put(
            "proc/sys/kernel/apparmor_restrict_unprivileged_userns",
            "0\n",
        );
        assert_eq!(problem_in(root.path(), false), None);
        assert!(problem_in(root.path(), true)
            .unwrap()
            .to_string()
            .contains("无法运行 bubblewrap"));
        if !cfg!(target_os = "linux") {
            assert_eq!(problem(true), None);
        }
    }

    #[tokio::test]
    async fn the_setup_code_gates_every_step_and_wrong_ones_run_out() {
        let finish: Finish = Box::new(|_| Box::pin(async { Ok(json!({"kind": "personal"})) }));
        let s = Setup {
            a: app(Connection::open_in_memory().unwrap()),
            code: "ABCDEFGH".into(),
            wrong: AtomicU32::new(0),
            done: AtomicBool::new(false),
            verified: AtomicBool::new(false),
            problem: None,
            finish,
            closed: Notify::new(),
        };
        let asked = |code: &str| Asked {
            code: code.into(),
            email: String::new(),
            locale: String::new(),
            otp: String::new(),
        };
        assert!(s.allow(&asked("abcd-efgh")).is_ok());
        assert!(s.allow(&asked(" abcd efgh ")).is_ok());
        for _ in 0..TRIES {
            assert_eq!(
                s.allow(&asked("WRONG")).unwrap_err().0,
                StatusCode::FORBIDDEN
            );
        }
        assert_eq!(
            s.allow(&asked("ABCDEFGH")).unwrap_err().0,
            StatusCode::TOO_MANY_REQUESTS
        );
        let s = Setup {
            problem: Some("请改用虚拟机".into()),
            wrong: AtomicU32::new(0),
            ..s
        };
        assert_eq!(
            s.allow(&asked("ABCDEFGH")).unwrap_err().0,
            StatusCode::CONFLICT
        );
        s.done.store(true, Ordering::SeqCst);
        assert!(s
            .allow(&asked("ABCDEFGH"))
            .unwrap_err()
            .1
            .contains("已经设置好"));
    }

    #[tokio::test]
    async fn another_primary_leaves_setup_open_and_moving_needs_the_sign_in() {
        let finish: Finish = Box::new(|_| {
            Box::pin(async { Ok(json!({"kind": "elsewhere", "name": "Studio", "online": true})) })
        });
        let s = Arc::new(Setup {
            a: app(Connection::open_in_memory().unwrap()),
            code: "ABCDEFGH".into(),
            wrong: AtomicU32::new(0),
            done: AtomicBool::new(false),
            verified: AtomicBool::new(false),
            problem: None,
            finish,
            closed: Notify::new(),
        });
        let moving = || Moving {
            code: "ABCDEFGH".into(),
            locale: String::new(),
            from: None,
            empty: true,
        };
        assert!(replace(&s, moving())
            .await
            .unwrap_err()
            .1
            .contains("请先登录"));
        // Signed in already, so finishing asks the relay only.
        s.verified.store(true, Ordering::SeqCst);
        let asked = Asked {
            code: "ABCDEFGH".into(),
            email: String::new(),
            locale: String::new(),
            otp: String::new(),
        };
        let Json(done) = end(&s, &asked).await.unwrap();
        assert_eq!(done["kind"], "elsewhere");
        assert!(!s.done.load(Ordering::SeqCst));
        // A move that cannot start leaves the page free to try again.
        assert!(replace(&s, moving()).await.is_err());
        assert!(!s.done.load(Ordering::SeqCst));
    }

    #[test]
    fn setup_accepts_account_fields_and_rejects_share_credentials() {
        let body = json!({"code": "ABCDEFGH", "email": "person@example.test", "locale": "en", "otp": "123456"});
        assert!(serde_json::from_value::<Asked>(body.clone()).is_ok());
        for field in ["share", "share_user", "share_password"] {
            let mut asked = body.clone();
            asked[field] = "".into();
            assert!(serde_json::from_value::<Asked>(asked).is_err(), "{field}");
        }
    }
}
