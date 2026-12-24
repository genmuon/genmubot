//! One of the owner's other desktops, Mac, Windows or Linux. Its backend only forwards to the
//! primary, so it dials in there through its tunnel, and hands what the owner asks for to the
//! helper beside it, or on Windows does it itself; Linux gives its shell. A Mac or Windows
//! desktop takes a bot's call too (`hands`, `windows_bot`), checked on the primary first; Linux
//! is the owner's alone, and the primary sends it none.
use super::*;

/// A desktop's id in the primary's list, from the device key its tunnels prove. The prefix
/// predates Windows desktops.
pub fn id(device: &str) -> Option<String> {
    identity(device).map(|(id, _)| id)
}

pub(super) fn identity(device: &str) -> Option<(String, Vec<u8>)> {
    crate::default_lifecycle_hooks().decode_peer_device_id(device)
}

/// What the owner called this computer in System Settings.
pub async fn name() -> Option<String> {
    static NAME: tokio::sync::OnceCell<Option<String>> = tokio::sync::OnceCell::const_new();
    let read = || async {
        #[cfg(windows)]
        let said = std::env::var("COMPUTERNAME").ok()?;
        #[cfg(target_os = "linux")]
        let said = tokio::fs::read_to_string("/proc/sys/kernel/hostname")
            .await
            .ok()?;
        #[cfg(not(any(windows, target_os = "linux")))]
        let said = {
            let said = tokio::process::Command::new("/usr/sbin/scutil")
                .args(["--get", "ComputerName"])
                .output()
                .await
                .ok()?;
            String::from_utf8(said.stdout).ok()?
        };
        let name: String = said
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            // A name is at most 100 bytes on the primary.
            .take(25)
            .collect();
        (!name.is_empty()).then_some(name)
    };
    NAME.get_or_init(read).await.clone()
}

pub fn spawn(a: App) {
    tokio::spawn(async move {
        let mut line = a.hooks.lifecycle().new_remote_line();
        let mut bound: Option<crate::hooks::RemoteTarget> = None;
        let mut held = None;
        // Shell output goes back on its own line while the next step is being waited for.
        let results = Arc::new(tokio::sync::Mutex::new(
            a.hooks.lifecycle().new_remote_line(),
        ));
        let shell_slots = Arc::new(tokio::sync::Semaphore::new(4));
        // A bot's action asks on its own line whether it may go on.
        let checks = Arc::new(tokio::sync::Mutex::new(
            a.hooks.lifecycle().new_remote_line(),
        ));
        // The bot's action runs beside the poll, so the owner's screen keeps coming meanwhile.
        let running: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
        while !a.shutting_down.load(Ordering::SeqCst) {
            let served = async {
                let target = a.hooks.lifecycle().own_remote_target(&a)?;
                if bound.as_ref().is_some_and(|old| !old.ptr_eq(&target)) {
                    terminal::close();
                    direct::close();
                    if !release(&a, &mut held).await {
                        return None;
                    }
                }
                bound = Some(target.clone());
                let current = {
                    let a = a.clone();
                    let target = target.clone();
                    move || {
                        !a.shutting_down.load(Ordering::SeqCst)
                            && a.hooks.lifecycle().is_remote_target_current(&a, &target)
                            && a.hooks.policy().account(&a).as_deref() == Some(&target.owner)
                    }
                };
                let (id, _) = a
                    .hooks
                    .lifecycle()
                    .decode_peer_device_id(&a.hooks.lifecycle().remote_device_public_key(&a)?)?;
                let (observed, mut said) = announce(&a, &id).await?;
                let busy = running.lock().unwrap().clone();
                if let Some(job) = &busy {
                    // Not held for the owner's input until the bot's action has returned.
                    said["busy"] = json!(job);
                    said["held"] = json!(false);
                }
                let reported_held = said["held"] == true;
                let reply = a
                    .hooks
                    .lifecycle()
                    .remote_post(&a, &target, &mut line, "/api/computers/poll", said)
                    .await?;
                if terminal::offered(&a) {
                    shell(&a, &target, &results, &shell_slots, reply);
                    return Some(());
                }
                let job = reply["job"]["id"].as_str().unwrap_or_default().to_owned();
                let bot = |tool: String, arguments: Value| {
                    let answer = job.clone();
                    let (owner, line_to, results, running) =
                        (a.clone(), target.clone(), results.clone(), running.clone());
                    let (a, target, checks, id) =
                        (a.clone(), target.clone(), checks.clone(), id.clone());
                    #[cfg(not(windows))]
                    let app = a.clone();
                    // The primary says whether the owner took over or the call was dropped;
                    // an unanswered check stops the action too.
                    let go = move || {
                        let (a, target, checks) = (a.clone(), target.clone(), checks.clone());
                        let path = format!("/api/computers/{id}/control?job={job}");
                        async move {
                            let mut line = checks.lock().await;
                            let said = a
                                .hooks
                                .lifecycle()
                                .remote_fetch(&a, &target, &mut line, &path);
                            said.await.is_some_and(|said| said["cancel"] == false)
                                && a.hooks.lifecycle().is_remote_target_current(&a, &target)
                                && a.hooks.policy().account(&a).as_deref() == Some(&target.owner)
                        }
                    };
                    let work = async move {
                        #[cfg(windows)]
                        {
                            super::windows_bot::run(&tool, arguments, go).await
                        }
                        #[cfg(not(windows))]
                        {
                            hands(&app, &tool, arguments, go).await
                        }
                    };
                    *running.lock().unwrap() = Some(answer.clone());
                    let (a, target) = (owner, line_to);
                    tokio::spawn(async move {
                        let result = work.await;
                        if !a.shutting_down.load(Ordering::SeqCst)
                            && a.hooks.lifecycle().is_remote_target_current(&a, &target)
                        {
                            let body = job_reply(&answer, result);
                            let mut line = results.lock().await;
                            a.hooks
                                .lifecycle()
                                .remote_post(&a, &target, &mut line, "/api/computers/result", body)
                                .await;
                        }
                        // A later action may have started while this result was being taken.
                        let mut running = running.lock().unwrap();
                        if running.as_ref() == Some(&answer) {
                            *running = None;
                        }
                    });
                };
                let relay = {
                    let a = a.clone();
                    let target = target.clone();
                    move |token: String, body: axum::body::Body| {
                        tokio::spawn(async move {
                            let path = format!("/api/computers/relay-stream/{token}");
                            let _ = a
                                .hooks
                                .lifecycle()
                                .remote_post_stream(&a, &target, &path, body)
                                .await;
                        });
                    }
                };
                let handing_over = (busy.is_some() || !reported_held)
                    && reply["held"] == true
                    && reply["job"].is_null();
                if let Some(done) =
                    serve_with_relay(&a, &mut held, observed, reply, current, bot, relay).await?
                {
                    a.hooks
                        .lifecycle()
                        .remote_post(&a, &target, &mut line, "/api/computers/result", done)
                        .await?;
                }
                // Asked to hand over while the bot or helper still winds down: avoid tight-polling.
                if handing_over {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                Some(())
            };
            if served.await.is_none() {
                if bound.take().is_some() {
                    terminal::close();
                    direct::close();
                }
                release(&a, &mut held).await;
                // Known limit: a fixed wait, whether nobody is signed in, the primary is away or
                // too old to know Macs, or another account's backend has the helper. Back off
                // further if this ever gets noisy.
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        }
        terminal::close();
        direct::close();
        release(&a, &mut held).await;
    });
}

// Move potentially large files and screenshots into the response without reserializing them.
fn job_reply(id: impl serde::Serialize, done: Result<Value, String>) -> Value {
    let mut reply = json!({"job":id});
    reply["result"] = done.unwrap_or_else(failed);
    reply
}

pub(super) fn failed(message: String) -> Value {
    json!({"isError":true,"content":[{"type":"text","text":message}]})
}

/// A Linux computer's step, run beside the poll: a read waits for the shell, and the keys typed
/// meanwhile must not wait behind it.
fn shell(
    a: &App,
    target: &crate::hooks::RemoteTarget,
    results: &Arc<tokio::sync::Mutex<crate::hooks::RemoteLine>>,
    slots: &Arc<tokio::sync::Semaphore>,
    mut reply: Value,
) {
    if !reply["job"]["id"].is_string() {
        return;
    }
    let mut job = reply["job"].take();
    let Ok(permit) = slots.clone().try_acquire_owned() else {
        return;
    };
    let (a, target, results) = (a.clone(), target.clone(), results.clone());
    tokio::spawn(async move {
        let _permit = permit;
        let still_owner = !a.shutting_down.load(Ordering::SeqCst)
            && a.hooks.lifecycle().is_remote_target_current(&a, &target)
            && a.hooks.policy().account(&a).as_deref() == Some(&target.owner);
        if !still_owner {
            return;
        }
        let arguments = job["arguments"].take();
        let done = match job["tool"].as_str() {
            Some("terminal") => terminal::step(arguments).await,
            Some("files") => files::handle(&a, arguments).await,
            _ => Err("这台电脑只有终端。".into()),
        };
        let body = job_reply(&job["id"], done);
        let mut line = results.lock().await;
        a.hooks
            .lifecycle()
            .remote_post(&a, &target, &mut line, "/api/computers/result", body)
            .await;
    });
}

/// What this computer says on its poll, and whether its helper is held as it says so.
pub(super) async fn announce(a: &App, id: &str) -> Option<(bool, Value)> {
    if terminal::offered(a) {
        let name = name().await.unwrap_or_else(|| "Linux".into());
        let said = json!({"id":id,"name":name,"os":"linux","pid":std::process::id(),"held":false,"terminal":true});
        return Some((false, said));
    }
    let local_name = name()
        .await
        .unwrap_or_else(|| if cfg!(windows) { "Windows" } else { "Mac" }.into());
    let os = if cfg!(windows) { "windows" } else { "macos" };
    let live_reply = |status: &Value| -> Option<(bool, Value)> {
        let status: Value = serde_json::from_str(text_of(status)?).ok()?;
        a.computers.remember_local_permissions(&status);
        let held = status["held"] == true;
        let said = json!({
            "id":id,
            "name":local_name,
            "os":os,
            "pid":std::process::id(),
            // Held only once the helper has stopped what a bot was doing.
            "held":held && status["active"] != true,
            "screen":true,
            "permissions":{
                "accessibility":status["accessibility"] == true,
                "screen_recording":status["screen_recording"] == true
            }
        });
        Some((held, said))
    };
    match a.computers.local_if_running("status", json!({})).await {
        Some(Ok(status)) => live_reply(&status),
        Some(Err(_)) => None,
        None => {
            if !a.computers.helper().exists() {
                return None;
            }
            if cfg!(target_os = "macos") && a.computers.claim_passive_permission_probe() {
                if let Ok(Ok(status)) = tokio::time::timeout(
                    Duration::from_secs(3),
                    a.computers.local("status", json!({})),
                )
                .await
                {
                    if let Some(reply) = live_reply(&status) {
                        return Some(reply);
                    }
                }
                a.computers.cached_local_permissions()?;
            }
            let mut said = json!({
                "id":id,
                "name":local_name,
                "os":os,
                "pid":std::process::id(),
                "held":false,
                "screen":true,
            });
            if let Some(permissions) = a.computers.cached_local_permissions() {
                said["permissions"] = permissions;
            }
            Some((false, said))
        }
    }
}

pub(super) struct Held {
    peer: [u8; 32],
    changed: watch::Receiver<bool>,
}

impl Held {
    fn owns(&self, control: &Control) -> bool {
        !self.changed.has_changed().unwrap_or(true) && !*control.held.borrow()
    }
}

/// Do not launch a helper to clean up a former session, or release a later local hold.
async fn release(a: &App, held: &mut Option<Held>) -> bool {
    a.computers.set_remote_held(false);
    let Some(lease) = held.as_ref() else {
        return true;
    };
    let Ok(control) = a.computers.control(a, LOCAL) else {
        return false;
    };
    let _turn = control.turn.lock().await;
    if !lease.owns(&control) {
        *held = None;
        return true;
    }
    let released = a
        .computers
        .release_remote(lease.peer, |_| lease.owns(&control))
        .await;
    if released.is_ok_and(|reply| reply.is_none_or(|reply| content(reply).is_ok()))
        || !lease.owns(&control)
    {
        *held = None;
        true
    } else {
        false
    }
}

/// A bot's call on this Mac, by the helper beside it. Stopped from the primary, the call is
/// dropped: the helper sees its caller go at its next cancellation checkpoint, and this Mac
/// reports the owner's hold only once the helper is idle again (`announce`).
#[cfg(not(windows))]
async fn hands<G: std::future::Future<Output = bool>>(
    a: &App,
    tool: &str,
    arguments: Value,
    mut go: impl FnMut() -> G,
) -> Result<Value, String> {
    if !go().await {
        return Err(STOPPED.into());
    }
    let watch = async {
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if !go().await {
                break;
            }
        }
    };
    tokio::select! {
        done = a.computers.local_checked(tool, arguments, |_| true) => done,
        () = watch => Err(STOPPED.into()),
    }
}

#[cfg(not(windows))]
const STOPPED: &str = "用户正在接管这台电脑，或这次操作已停止。";

/// Each helper write rechecks the session after connecting, not just after the long poll.
/// A bot's call is handed to `bot` to start, never while the owner holds this computer; it
/// answers the primary itself.
#[cfg(all(test, target_os = "macos"))]
pub(super) async fn serve(
    a: &App,
    lease: &mut Option<Held>,
    observed: bool,
    reply: &Value,
    current: impl Fn() -> bool + Send + Sync + 'static,
    bot: impl FnOnce(String, Value),
) -> Option<Option<Value>> {
    serve_with_relay(a, lease, observed, reply.clone(), current, bot, |_, _| {}).await
}

pub(super) async fn serve_with_relay(
    a: &App,
    lease: &mut Option<Held>,
    observed: bool,
    mut reply: Value,
    current: impl Fn() -> bool + Send + Sync + 'static,
    bot: impl FnOnce(String, Value),
    relay: impl FnOnce(String, axum::body::Body),
) -> Option<Option<Value>> {
    let check = {
        let a = a.clone();
        Arc::new(move || !a.shutting_down.load(Ordering::SeqCst) && current())
    };
    let current = || check();
    if !current() {
        return None;
    }
    // Handing back must not resume an action on a window the bot saw before the owner's turn.
    #[cfg(windows)]
    if reply["held"] == true {
        super::windows_bot::forget();
    }
    if reply["held"] == false && !release(a, lease).await {
        return None;
    }
    let control = a.computers.control(a, LOCAL).ok()?;
    let _turn = control.turn.lock().await;
    if lease.as_ref().is_some_and(|lease| !lease.owns(&control)) {
        *lease = None;
        a.computers.set_remote_held(false);
    }
    if reply["held"] == true && !observed && lease.is_none() && !*control.held.borrow() {
        let changed = control.held.subscribe();
        let set = a
            .computers
            .local_checked("control", json!({"held":true}), |peer| {
                if !current() || *control.held.borrow() || changed.has_changed().unwrap_or(true) {
                    return false;
                }
                let Some(peer) = peer else { return false };
                *lease = Some(Held {
                    peer,
                    changed: changed.clone(),
                });
                true
            })
            .await;
        set.and_then(content).ok()?;
    }
    a.computers
        .set_remote_held(reply["held"] == true && lease.is_some());
    if !current() {
        return None;
    }
    let arguments = reply
        .get_mut("job")
        .and_then(|job| job.get_mut("arguments"))
        .map(Value::take)
        .unwrap_or_default();
    let job = &reply["job"];
    let Some(tool) = job["tool"].as_str() else {
        return Some(None);
    };
    let done = if tool == "direct" {
        // The video goes straight to the viewer, not down this poll.
        match serde_json::from_value(arguments) {
            Ok(signal) => {
                let session = direct::session();
                let still = check.clone();
                direct::offer(a, signal, move || session() && still())
                    .await
                    .map(|offer| {
                        json!({"isError":false,"content":[{"type":"text","text":offer.to_string()}]})
                    })
            }
            Err(_) => Err("这台电脑还不能传视频。".into()),
        }
    } else if tool == "relay_stream" {
        #[cfg(any(unix, windows))]
        {
            let token = arguments["token"].as_str().unwrap_or_default().to_owned();
            let valid_token = token.len() >= 32
                && token.len() <= 64
                && token.bytes().all(|b| b.is_ascii_hexdigit());
            let watch: Result<screen::Watch, _> =
                serde_json::from_value(arguments["watch"].clone());
            match (valid_token, watch) {
                (true, Ok(watch_cfg)) => match direct::offers().try_acquire_owned() {
                    Ok(permit) => {
                        let watch_val = serde_json::to_value(&watch_cfg).unwrap_or_default();
                        match a.computers.stream_local(watch_val).await {
                            Ok(reader) => {
                                let session = direct::session();
                                let still = check.clone();
                                let stream = futures_util::stream::unfold(
                                    (reader, session, still, permit),
                                    |(mut reader, session, still, permit)| async move {
                                        use tokio::io::AsyncReadExt;
                                        loop {
                                            if !session() || !still() {
                                                return None;
                                            }
                                            let mut chunk = Vec::with_capacity(1 << 16);
                                            match tokio::time::timeout(
                                                Duration::from_secs(1),
                                                reader.read_buf(&mut chunk),
                                            )
                                            .await
                                            {
                                                Ok(Ok(0)) | Ok(Err(_)) => return None,
                                                Ok(Ok(_)) => {
                                                    return Some((
                                                        Ok::<_, std::io::Error>(
                                                            axum::body::Bytes::from(chunk),
                                                        ),
                                                        (reader, session, still, permit),
                                                    ));
                                                }
                                                Err(_) => continue,
                                            }
                                        }
                                    },
                                );
                                relay(token, axum::body::Body::from_stream(stream));
                                Ok(json!({"isError":false,"content":[{"type":"text","text":"ok"}]}))
                            }
                            Err(err) => Err(err),
                        }
                    }
                    Err(_) => Err("busy".into()),
                },
                _ => Err("这台电脑还不能传视频。".into()),
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = relay;
            Err("这台电脑还不能传视频。".into())
        }
    } else if tool == "files" {
        files::handle(a, arguments).await
    } else if screen::OWNER.contains(&tool) {
        #[cfg(windows)]
        let windows_busy = tool == "input" && super::windows_bot::busy();
        #[cfg(not(windows))]
        let windows_busy = false;
        if windows_busy {
            Err("The action is still stopping.".into())
        } else {
            a.computers
                .local_checked(tool, arguments, |peer| {
                    current()
                        && (tool != "input"
                            || lease.as_ref().is_some_and(|lease| {
                                lease.owns(&control) && Some(lease.peer) == peer
                            }))
                })
                .await
        }
    } else if reply["held"] != false || lease.is_some() || *control.held.borrow() {
        Err("用户正在接管这台电脑，bot 操作已取消。".into())
    } else {
        bot(tool.to_owned(), arguments);
        return Some(None);
    };
    if !current() {
        return None;
    }
    Some(Some(job_reply(&job["id"], done)))
}

#[cfg(all(test, unix))]
tokio::task_local! {
    static SEND_PAUSE: (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
}

#[cfg(all(test, unix))]
pub(super) async fn pause_send() {
    if let Ok((reached, resume)) = SEND_PAUSE.try_with(Clone::clone) {
        reached.notify_one();
        resume.notified().await;
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    fn no_bot(_: String, _: Value) {
        panic!("no bot here");
    }

    struct Helper {
        app: App,
        _dir: tempfile::TempDir,
        seen: Arc<Mutex<Vec<Value>>>,
        current: Arc<AtomicBool>,
        expire_on_hold: Arc<AtomicBool>,
    }

    impl Helper {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let c = Connection::open_in_memory().unwrap();
            init_db(&c).unwrap();
            let mut app = app(c);
            app.computers = Arc::new(Hub::new(dir.path().into()));
            let listener =
                tokio::net::UnixListener::bind(dir.path().join("computer-use.sock")).unwrap();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let current = Arc::new(AtomicBool::new(true));
            let expire_on_hold = Arc::new(AtomicBool::new(false));
            let (calls, active, expire) = (seen.clone(), current.clone(), expire_on_hold.clone());
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let mut line = String::new();
                    if BufReader::new(&mut stream)
                        .read_line(&mut line)
                        .await
                        .unwrap()
                        == 0
                    {
                        continue;
                    }
                    let call: Value = serde_json::from_str(&line).unwrap();
                    if call["tool"] == "control"
                        && call["arguments"]["held"] == true
                        && expire.swap(false, Ordering::SeqCst)
                    {
                        active.store(false, Ordering::SeqCst);
                    }
                    calls.lock().unwrap().push(call);
                    let reply = json!({"isError":false,"content":[]}).to_string() + "\n";
                    let _ = stream.write_all(reply.as_bytes()).await;
                }
            });
            Self {
                app,
                _dir: dir,
                seen,
                current,
                expire_on_hold,
            }
        }
    }

    #[tokio::test]
    async fn a_session_expiring_after_helper_connection_sends_no_command() {
        let helper = Helper::new();
        let reached = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        let request = {
            let app = helper.app.clone();
            let current = helper.current.clone();
            let (reached, resume) = (reached.clone(), resume.clone());
            tokio::spawn(async move {
                SEND_PAUSE
                    .scope((reached, resume), async {
                        let mut lease = None;
                        serve(
                            &app,
                            &mut lease,
                            false,
                            &json!({"job":{"id":"fixture","tool":"screen"}}),
                            move || current.load(Ordering::SeqCst),
                            no_bot,
                        )
                        .await
                    })
                    .await
            })
        };
        reached.notified().await;
        helper.current.store(false, Ordering::SeqCst);
        resume.notify_one();
        assert!(request.await.unwrap().is_none());
        assert!(helper.seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_bots_call_reaches_this_computers_hands_only_while_nobody_holds_it() {
        let helper = Helper::new();
        let called = Arc::new(Mutex::new(Vec::new()));
        let job =
            json!({"held":false,"job":{"id":"fixture","tool":"click","arguments":{"app":"1"}}});
        let serve_bot = async |lease: &mut Option<Held>, reply: &Value| {
            let calls = called.clone();
            let bot = move |tool: String, arguments: Value| {
                calls.lock().unwrap().push((tool, arguments));
            };
            serve(&helper.app, lease, false, reply, || true, bot)
                .await
                .unwrap()
        };
        let mut lease = None;
        // Started, it answers the primary itself and leaves the poll free.
        assert!(serve_bot(&mut lease, &job).await.is_none());
        assert_eq!(
            *called.lock().unwrap(),
            [("click".to_owned(), json!({"app":"1"}))]
        );
        // Held here, or by the primary's word, it never reaches the bot's hands.
        let control = helper.app.computers.control(&helper.app, LOCAL).unwrap();
        control.held.send_replace(true);
        let refused = serve_bot(&mut lease, &job).await.unwrap();
        assert_eq!(refused["result"]["isError"], true);
        control.held.send_replace(false);
        let held = json!({"held":true,"job":{"id":"fixture","tool":"click","arguments":{}}});
        assert_eq!(
            serve_bot(&mut lease, &held).await.unwrap()["result"]["isError"],
            true
        );
        assert_eq!(called.lock().unwrap().len(), 1);
        assert!(helper
            .seen
            .lock()
            .unwrap()
            .iter()
            .all(|call| call["tool"] == "control"));
        // On a Mac the helper beside it does the work, unless the primary has said stop.
        let done = hands(&helper.app, "click", json!({"app":"1"}), || async { true })
            .await
            .unwrap();
        assert_eq!(done["isError"], false);
        assert_eq!(helper.seen.lock().unwrap().last().unwrap()["tool"], "click");
        let before = helper.seen.lock().unwrap().len();
        let stopped = hands(&helper.app, "click", json!({}), || async { false }).await;
        assert_eq!(stopped.unwrap_err(), STOPPED);
        assert_eq!(helper.seen.lock().unwrap().len(), before);
    }

    #[tokio::test]
    async fn another_mac_offers_its_video_straight_and_sends_nothing_down_the_poll() {
        let helper = Helper::new();
        let mut lease = None;
        let job = json!({"held":false,"job":{"id":"fixture","tool":"direct","arguments":{
            "candidates":["127.0.0.1:9"],"watch":{"codecs":["hevc"]}
        }}});
        let done = serve(&helper.app, &mut lease, false, &job, || true, no_bot)
            .await
            .unwrap()
            .unwrap();
        let offer: Value = serde_json::from_str(text_of(&done["result"]).unwrap()).unwrap();
        assert!(offer["candidates"]
            .as_array()
            .is_some_and(|c| !c.is_empty()));
        assert!(offer["key"].is_string() && offer["token"].is_string());
        // The helper is asked only once a viewer has dialled in with the token.
        assert!(helper.seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn shutdown_does_not_start_another_remote_operation() {
        let helper = Helper::new();
        helper.app.shutting_down.store(true, Ordering::SeqCst);
        let mut lease = None;
        assert!(serve(
            &helper.app,
            &mut lease,
            false,
            &json!({"held":true,"job":{"id":"fixture","tool":"input"}}),
            || true,
            no_bot,
        )
        .await
        .is_none());
        assert!(helper.seen.lock().unwrap().is_empty());
        assert!(lease.is_none());
    }

    #[tokio::test]
    async fn viewing_and_permissions_do_not_take_an_existing_local_hold() {
        let helper = Helper::new();
        helper
            .app
            .computers
            .control(&helper.app, LOCAL)
            .unwrap()
            .held
            .send_replace(true);
        let mut lease = None;
        for tool in ["screen", "request_permissions"] {
            let done = serve(
                &helper.app,
                &mut lease,
                true,
                &json!({"held":true,"job":{"id":"fixture","tool":tool}}),
                || true,
                no_bot,
            )
            .await
            .unwrap()
            .unwrap();
            assert_ne!(done["result"]["isError"], true);
            assert!(lease.is_none());
        }
        assert!(release(&helper.app, &mut lease).await);
        let seen = helper.seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen.iter().all(|call| call["tool"] != "control"));
    }

    #[tokio::test]
    async fn an_expired_remote_hold_releases_only_its_own_unchanged_helper() {
        let helper = Helper::new();
        let mut lease = None;
        helper.expire_on_hold.store(true, Ordering::SeqCst);
        let current = helper.current.clone();
        assert!(serve(
            &helper.app,
            &mut lease,
            false,
            &json!({"held":true,"job":{"id":"fixture","tool":"input"}}),
            move || current.load(Ordering::SeqCst),
            no_bot,
        )
        .await
        .is_none());
        assert!(lease.is_some());
        assert_eq!(
            helper.seen.lock().unwrap().len(),
            1,
            "no input follows an expired hold"
        );
        assert!(release(&helper.app, &mut lease).await);
        assert!(lease.is_none());
        assert_eq!(helper.seen.lock().unwrap()[1]["arguments"]["held"], false);

        helper.current.store(true, Ordering::SeqCst);
        // A hold that was already present belongs to somebody else.
        let _ = serve(
            &helper.app,
            &mut lease,
            true,
            &json!({"held":true}),
            || true,
            no_bot,
        )
        .await
        .unwrap();
        assert!(lease.is_none());
        assert!(release(&helper.app, &mut lease).await);
        assert_eq!(helper.seen.lock().unwrap().len(), 2);

        // A later local takeover supersedes this agent's own hold.
        let _ = serve(
            &helper.app,
            &mut lease,
            false,
            &json!({"held":true}),
            || true,
            no_bot,
        )
        .await
        .unwrap();
        helper
            .app
            .computers
            .control(&helper.app, LOCAL)
            .unwrap()
            .held
            .send_replace(true);
        assert!(release(&helper.app, &mut lease).await);
        assert_eq!(helper.seen.lock().unwrap().len(), 3);

        helper
            .app
            .computers
            .control(&helper.app, LOCAL)
            .unwrap()
            .held
            .send_replace(false);
        let _ = serve(
            &helper.app,
            &mut lease,
            false,
            &json!({"held":true}),
            || true,
            no_bot,
        )
        .await
        .unwrap();
        let _ = serve(
            &helper.app,
            &mut lease,
            true,
            &json!({"held":true,"job":{"id":"fixture","tool":"input"}}),
            || true,
            no_bot,
        )
        .await
        .unwrap();
        assert_eq!(helper.seen.lock().unwrap().len(), 5);
        // The process identity changed: never send cleanup to the new helper.
        lease.as_mut().unwrap().peer = [0; 32];
        let rejected = serve(
            &helper.app,
            &mut lease,
            true,
            &json!({"held":true,"job":{"id":"fixture","tool":"input"}}),
            || true,
            no_bot,
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(rejected["result"]["isError"], true);
        assert!(release(&helper.app, &mut lease).await);
        assert_eq!(helper.seen.lock().unwrap().len(), 5);
    }

    #[tokio::test]
    async fn relay_stream_job_starts_local_stream_in_background_without_blocking_poll() {
        use futures_util::StreamExt;
        let dir = tempfile::tempdir().unwrap();
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        let mut app = app(c);
        app.computers = Arc::new(Hub::new(dir.path().into()));
        let listener =
            tokio::net::UnixListener::bind(dir.path().join("computer-use.sock")).unwrap();
        let received_watch = Arc::new(Mutex::new(None::<Value>));
        let seen_watch = received_watch.clone();
        let finish_stream = Arc::new(tokio::sync::Notify::new());
        let finish_bg = finish_stream.clone();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut line = String::new();
                BufReader::new(&mut stream)
                    .read_line(&mut line)
                    .await
                    .unwrap();
                let call: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(call["tool"], "stream");
                *seen_watch.lock().unwrap() = Some(call["arguments"].clone());
                let ack = json!({"isError":false,"content":[]}).to_string() + "\n";
                stream.write_all(ack.as_bytes()).await.unwrap();
                stream.write_all(b"framed-video-and-audio").await.unwrap();
                finish_bg.notified().await;
            }
        });

        let token = "0123456789abcdef0123456789abcdef";
        let job = json!({
            "held": false,
            "job": {
                "id": "relay-job-1",
                "tool": "relay_stream",
                "arguments": {
                    "token": token,
                    "watch": { "codecs": ["h264"], "audio": true }
                }
            }
        });
        let captured = Arc::new(Mutex::new(None::<(String, axum::body::Body)>));
        let cap_ref = captured.clone();
        let mut lease = None;
        let done = serve_with_relay(
            &app,
            &mut lease,
            false,
            job,
            || true,
            no_bot,
            move |tok, body| {
                *cap_ref.lock().unwrap() = Some((tok, body));
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(done["result"]["isError"], false, "{done}");
        assert_eq!(text_of(&done["result"]), Some("ok"));
        assert_eq!(
            received_watch.lock().unwrap().as_ref().unwrap()["audio"],
            true
        );

        finish_stream.notify_one();
        let (got_token, body) = captured.lock().unwrap().take().unwrap();
        assert_eq!(got_token, token);
        let chunks: Vec<_> = body.into_data_stream().collect().await;
        let bytes: Vec<u8> = chunks.into_iter().flat_map(|c| c.unwrap()).collect();
        assert_eq!(bytes, b"framed-video-and-audio");
    }

    #[tokio::test]
    async fn passive_announce_and_local_status_do_not_spawn_idle_helper_when_permissions_granted() {
        let dir = tempfile::tempdir().unwrap();
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        let mut app = app(c);
        app.computers = Arc::new(Hub::new(dir.path().into()));
        // Installed bundle present, but no helper socket listening (helper exited after idle).
        std::fs::create_dir(app.computers.helper()).unwrap();
        app.computers.remember_local_permissions(&json!({
            "accessibility": true,
            "screen_recording": true
        }));

        let (held, said) = announce(&app, "mac-idle123456").await.unwrap();
        assert!(!held);
        assert_eq!(said["held"], false);
        assert_eq!(said["screen"], true);
        assert_eq!(said["permissions"]["accessibility"], true);
        assert_eq!(said["permissions"]["screen_recording"], true);

        let local = app.computers.local_status(&app).await;
        assert_eq!(local["installed"], true);
        assert_eq!(local["online"], true);
        assert_eq!(local["screen"], true);
        assert_eq!(local["control"], "bot");
        assert_eq!(local["permissions"]["accessibility"], true);
        assert_eq!(local["permissions"]["screen_recording"], true);
    }

    #[tokio::test]
    async fn local_status_and_announce_probe_when_permissions_unknown_or_denied() {
        let dir = tempfile::tempdir().unwrap();
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        let mut app = app(c);
        app.computers = Arc::new(Hub::new(dir.path().into()));
        std::fs::create_dir(app.computers.helper()).unwrap();

        // Unknown permissions: must claim a probe instead of staying passive with null permissions.
        assert!(!app.computers.local_permissions_granted());
        assert!(app.computers.claim_passive_permission_probe());
        // Rate-limited within REPROBE_INTERVAL so a missing helper is not spammed every poll.
        assert!(!app.computers.claim_passive_permission_probe());

        // Denied permission cached: explicit local_status must still probe a live helper and
        // refresh the cached permissions instead of serving stale `false`.
        app.computers.remember_local_permissions(&json!({
            "accessibility": true,
            "screen_recording": false
        }));
        assert!(!app.computers.local_permissions_granted());

        let listener =
            tokio::net::UnixListener::bind(dir.path().join("computer-use.sock")).unwrap();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut line = String::new();
                BufReader::new(&mut stream)
                    .read_line(&mut line)
                    .await
                    .unwrap();
                let payload = json!({
                    "accessibility": true,
                    "screen_recording": true,
                    "held": false,
                    "active": false
                })
                .to_string();
                let reply =
                    json!({"isError": false, "content": [{"type": "text", "text": payload}]})
                        .to_string()
                        + "\n";
                stream.write_all(reply.as_bytes()).await.unwrap();
            }
        });

        let local = app.computers.local_status(&app).await;
        assert_eq!(local["online"], true);
        assert_eq!(local["permissions"]["accessibility"], true);
        assert_eq!(local["permissions"]["screen_recording"], true);
        assert!(app.computers.local_permissions_granted());
        assert!(!app.computers.claim_passive_permission_probe());
    }
}
