//! Owner and helper HTTP endpoints.
use super::*;
use rusqlite::OptionalExtension;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Poll {
    id: String,
    name: String,
    os: String,
    /// Lets the installer tell the copy it just started from one that was here before.
    pid: u32,
    held: bool,
    /// It can show the owner its screen and take their input.
    #[serde(default)]
    screen: bool,
    /// It has no desktop, only a shell for the owner.
    #[serde(default)]
    terminal: bool,
    #[serde(default)]
    permissions: Option<Permissions>,
    /// The bot's action it is still running, while it polls for the owner's screen.
    #[serde(default)]
    busy: Option<String>,
}
/// A helper's long poll. Another of the owner's desktops comes down its own tunnel, as the device
/// that tunnel proved.
pub async fn poll(
    State(a): State<App>,
    peer: Option<axum::Extension<crate::hooks::Peer>>,
    admission: Option<axum::Extension<Arc<dyn crate::hooks::NodeAdmission>>>,
    Json(p): Json<Poll>,
) -> ApiResult {
    // Signed in to the same GenmuID: its tunnel proves the device key its id comes from.
    let Some((id, device)) =
        peer.and_then(|peer| a.hooks.lifecycle().decode_peer_device_id(&peer.0 .0))
    else {
        return Err(bad("电脑信息无效"));
    };
    if p.id != id || !valid_name(&p.name) || !desktop_os(&p.os) {
        return Err(bad("电脑信息无效"));
    }
    let control = a.computers.control(&a, &p.id).map_err(bad)?;
    let mut changed = control.held.subscribe();
    let computer = p.id.clone();
    let inbox = {
        let mut remotes = a.computers.remotes.lock().unwrap();
        if remotes
            .get(&p.id)
            .is_some_and(|remote| remote.device.as_deref() != Some(device.as_slice()))
        {
            return Err(bad("电脑信息无效"));
        }
        let remote = remotes
            .entry(p.id)
            .or_insert_with(|| Remote::new(Some(device)));
        // Its previous action has returned unless it says it is still running it. A restart ends
        // the action too: a data folder has one backend (`service::lock_data`), and an action
        // that is no longer `active` is refused at its next check (`control_status`).
        if remote.active.is_some() && remote.active != p.busy {
            remote.active = None;
        }
        let is_terminal = p.os == "linux" && p.terminal;
        remote.held = p.held;
        remote.screen = p.screen;
        remote.terminal = is_terminal;
        remote.permissions = p.permissions;
        remote.name = p.name;
        remote.os = p.os;
        remote.pid = p.pid;
        remote.helper_seen = Some(Instant::now());
        (remote.inbox.clone(), is_terminal)
    };
    let (inbox, is_terminal) = inbox;
    let desired = *changed.borrow();
    // Held, only a helper that serves the owner's screen has anything to wait for.
    if !is_terminal && (p.held != desired || (desired && !p.screen)) {
        return Ok(Json(json!({"held":desired})));
    }
    let mut inbox = inbox.lock().await;
    // One second at a time, so a waiting helper never holds up a shutdown.
    for _ in 0..POLL_SECONDS {
        if a.shutting_down.load(Ordering::SeqCst) {
            break;
        }
        let next = tokio::select! {
            biased;
            _ = changed.changed() => return Ok(Json(json!({"held":*changed.borrow()}))),
            next = tokio::time::timeout(Duration::from_secs(1), inbox.recv()) => next,
        };
        if let Ok(Some(job)) = next {
            // A call that timed out or was stopped must not fire when the helper next wakes,
            // possibly hours later and long after its grant was checked.
            let mut waiting = a.computers.waiting.lock().unwrap();
            let id = job["id"].as_str().unwrap_or_default();
            let live = waiting.get(id).is_some_and(|call| !call.result.is_closed());
            let take = |waiting: &mut HashMap<String, Pending>| {
                let held = *control.held.borrow();
                // The owner's own looking and input are no bot's action: a takeover has nothing
                // of theirs to stop, and `screen::input` let it in only under the held turn.
                if live && screen::OWNER.contains(&job["tool"].as_str().unwrap_or_default()) {
                    waiting.get_mut(id).unwrap().claimed = true;
                    return Some(held);
                }
                if !held && live {
                    let mut remotes = a.computers.remotes.lock().unwrap();
                    let remote = remotes.get_mut(&computer).unwrap();
                    if remote.active.is_none() {
                        remote.active = Some(id.into());
                        waiting.get_mut(id).unwrap().claimed = true;
                        return Some(false);
                    }
                }
                // Off the queue already: whoever still waits for it hears so now.
                if let Some(call) = waiting.remove(id).filter(|_| !held) {
                    let _ = call
                        .result
                        .send(agent::failed("上一个助手还在执行操作".into()));
                }
                None
            };
            let admitted = admission.as_ref().map(|check| check.0.admit()).transpose();
            let held = match admitted {
                Ok(_admitted) => take(&mut waiting),
                Err(error) => {
                    // The inbox already yielded this operation. Let its caller know it ended.
                    waiting.remove(id);
                    return Err(error);
                }
            };
            drop(waiting);
            if let Some(held) = held {
                let mut reply = json!({"held":held});
                reply["job"] = job;
                return Ok(Json(reply));
            }
        }
    }
    Ok(Json(json!({"held":*control.held.borrow()})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finished {
    job: String,
    result: Value,
}
pub async fn finish(
    State(a): State<App>,
    peer: Option<axum::Extension<crate::hooks::Peer>>,
    Json(f): Json<Finished>,
) -> ApiResult {
    let invalid = || bad("电脑结果身份无效");
    let device = peer
        .map(|peer| {
            a.hooks
                .lifecycle()
                .decode_peer_device_id(&peer.0 .0)
                .map(|(_, key)| key)
                .ok_or_else(invalid)
        })
        .transpose()?;
    let mut waiting = a.computers.waiting.lock().unwrap();
    if waiting
        .get(&f.job)
        .is_some_and(|call| call.device != device || !call.claimed)
    {
        return Err(invalid());
    }
    for remote in a.computers.remotes.lock().unwrap().values_mut() {
        if remote.device == device && remote.active.as_ref() == Some(&f.job) {
            remote.active = None;
        }
    }
    let waiter = waiting.remove(&f.job);
    if let Some(waiter) = waiter {
        let _ = waiter.result.send(f.result);
    }
    Ok(Json(json!({"ok":true})))
}
pub async fn list(
    State(a): State<App>,
    peer: Option<axum::Extension<crate::hooks::Peer>>,
) -> ApiResult {
    let Json(mut listed) = listing(&a).await?;
    listed["here"] = json!(here(&a, peer.as_ref().map(|peer| &peer.0)));
    Ok(Json(listed))
}

/// Only a registered desktop identifies a remote computer; phones prove keys too.
pub(super) fn here(a: &App, peer: Option<&crate::hooks::Peer>) -> Option<String> {
    let Some(peer) = peer else {
        return Some(LOCAL.to_owned());
    };
    let (_, key) = a.hooks.lifecycle().decode_peer_device_id(&peer.0)?;
    a.computers
        .remotes
        .lock()
        .unwrap()
        .iter()
        .find(|(_, remote)| remote.device.as_deref() == Some(key.as_slice()))
        .map(|(id, _)| id.clone())
}

/// Defense-in-depth gate for every `virtual:<bot_id>` endpoint: refuses team mode (`403`) and
/// verifies `bot_id` refers to an existing, non-deleted, non-room, non-special bot (`404`) before
/// any virtual browser operation or lazy Chrome spawn can occur.
pub(super) fn ensure_personal_bot_exists(a: &App, bot_id: &str) -> Result<(), ApiError> {
    if a.in_team() {
        return Err(ApiError(StatusCode::FORBIDDEN, "团队版没有远程屏幕".into()));
    }
    let c = a.read_db();
    let provider: Option<String> = c
        .query_row(
            "SELECT b.provider FROM bots b LEFT JOIN bot_metadata m ON m.bot_id=b.id WHERE b.id=?1 AND m.deleted_at IS NULL",
            [bot_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(provider) = provider else {
        return Err(unknown("找不到这个 Bot"));
    };
    if provider == crate::rooms::PROVIDER || crate::special::is(&c, bot_id)? {
        return Err(unknown("找不到这个 Bot"));
    }
    Ok(())
}

async fn listing(a: &App) -> ApiResult {
    let mut computers = a.computers.list(a).await;
    for computer in computers.iter_mut().skip(1) {
        if computer["id"].as_str().is_some_and(|id| {
            a.hooks
                .execution()
                .desktop_owner(a, id)
                .is_some_and(|(_, isolated)| isolated)
        }) {
            computer["isolated_primary"] = true.into();
        }
    }
    if !a.in_team() {
        let active = a.virtual_browser.active_statuses();
        if !active.is_empty() {
            let c = a.read_db();
            for (bot_id, st) in active {
                let bot_row: Option<(String, String)> = c
                    .query_row(
                        "SELECT b.name, b.provider FROM bots b LEFT JOIN bot_metadata m ON m.bot_id=b.id WHERE b.id=?1 AND m.deleted_at IS NULL",
                        [&bot_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let Some((bot_name, provider)) = bot_row else {
                    continue;
                };
                if provider == crate::rooms::PROVIDER || crate::special::is(&c, &bot_id)? {
                    continue;
                }
                computers.push(json!({
                    "id": crate::virtual_browser::bridge::surface_id_for(&bot_id),
                    "bot_id": bot_id,
                    "name": bot_name,
                    "os": "virtual",
                    "installed": true,
                    "online": true,
                    "screen": true,
                    "terminal": false,
                    "owner_only": false,
                    "control": if st.held { "human" } else { "bot" },
                    "url": st.url,
                    "title": st.title,
                    "can_go_back": st.can_go_back,
                    "can_go_forward": st.can_go_forward,
                }));
            }
        }
    }
    Ok(Json(json!({"computers":computers})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetControl {
    held: bool,
}
#[derive(Default, Deserialize)]
pub struct ControlSource {
    #[serde(default)]
    screen: bool,
}

/// Owner-only, like the rest of /api. Taking effect and stopping an action are separate facts.
pub async fn control(
    State(a): State<App>,
    Path(id): Path<String>,
    Query(source): Query<ControlSource>,
    peer: Option<axum::Extension<crate::hooks::Peer>>,
    Json(r): Json<SetControl>,
) -> ApiResult {
    if let Some(bot_id) = crate::virtual_browser::bridge::bot_id_of(&id) {
        ensure_personal_bot_exists(&a, bot_id)?;
        let mut reply =
            crate::virtual_browser::bridge::handle_control(&a.virtual_browser, bot_id, r.held)
                .await
                .map_err(bad)?;
        a.sync.bump_chat(bot_id);
        let Json(listed) = listing(&a).await?;
        reply["computers"] = listed["computers"].clone();
        return Ok(Json(reply));
    }
    if source.screen {
        screen::target(&a, &id, peer.as_ref().map(|peer| &peer.0))?;
    }
    if id != LOCAL
        && a.computers
            .remotes
            .lock()
            .unwrap()
            .get(&id)
            .is_none_or(|remote| remote.helper_seen.is_none())
    {
        return Err(unknown("找不到这台电脑"));
    }
    let hold = a.computers.control(&a, &id).map_err(bad)?;
    if r.held {
        let changed = {
            let mut lease = hold.looked.lock().unwrap();
            if !*hold.held.borrow() {
                settings::set(
                    &a.db.lock().unwrap(),
                    &format!("computer_control:{id}"),
                    "human",
                )?;
                if let Some(remote) = a.computers.remotes.lock().unwrap().get_mut(&id) {
                    remote.held = false;
                }
            }
            *lease = source.screen.then(|| ScreenLease::Watching(Instant::now()));
            // Cancel running and queued work before waiting for the computer's turn.
            hold.held.send_replace(true);
            source.screen.then(|| hold.held.subscribe())
        };
        if let Some(changed) = changed {
            watch_lease(a.clone(), id.clone(), hold, changed, screen::LEASE, false);
        }
    } else {
        let pending = {
            let mut lease = hold.looked.lock().unwrap();
            if !*hold.held.borrow() {
                None
            } else if let Some(requested @ ScreenLease::Returning(_)) = *lease {
                Some((requested, hold.held.subscribe(), false))
            } else {
                let requested = ScreenLease::Returning(Instant::now());
                *lease = Some(requested);
                hold.held.send_replace(true);
                Some((requested, hold.held.subscribe(), true))
            }
        };
        if let Some((requested, changed, start)) = pending {
            if start {
                watch_lease(
                    a.clone(),
                    id.clone(),
                    hold.clone(),
                    changed.clone(),
                    Duration::ZERO,
                    true,
                );
            }
            let _ = handback(&a, &id, &hold, requested, &changed).await;
        }
    }
    listing(&a).await
}

fn current(hold: &Control, expected: ScreenLease, changed: &watch::Receiver<bool>) -> bool {
    let held = *hold.held.borrow();
    !changed.has_changed().unwrap_or(true) && held && *hold.looked.lock().unwrap() == Some(expected)
}

async fn handback(
    a: &App,
    id: &str,
    hold: &Control,
    expected: ScreenLease,
    changed: &watch::Receiver<bool>,
) -> Result<(), ApiError> {
    let _turn = hold.turn.lock().await;
    if !current(hold, expected, changed) {
        return Ok(());
    }
    let local = id == LOCAL && a.computers.helper().exists();
    let stopped = if id == LOCAL {
        a.computers.local_status_locked(a).await["control"] == "human"
    } else {
        a.computers.remote_phase(id, true) == "human"
    };
    if !current(hold, expected, changed) {
        return Ok(());
    }
    if !stopped {
        return Err(bad("电脑仍在停止或助手失联，请等助手确认停止后再交回。"));
    }
    if local {
        let released = a.computers.local("control", json!({"held":false})).await;
        if !current(hold, expected, changed) {
            // The helper may already have released; bots stay paused until this is restored.
            a.computers.local_status_locked(a).await;
            return Ok(());
        }
        released.and_then(content).map_err(bad)?;
    }
    let released = {
        let mut lease = hold.looked.lock().unwrap();
        if changed.has_changed().unwrap_or(true) || *lease != Some(expected) {
            false
        } else {
            settings::set(
                &a.db.lock().unwrap(),
                &format!("computer_control:{id}"),
                "bot",
            )?;
            *lease = None;
            hold.held.send_replace(false);
            true
        }
    };
    if !released && local {
        a.computers.local_status_locked(a).await;
    }
    Ok(())
}

/// A viewed hold expires after the last frame. An explicit return survives late frames.
pub(super) fn looked(a: &App, id: &str, lease: Duration) {
    let Ok(hold) = a.computers.control(a, id) else {
        return;
    };
    let changed = {
        let mut seen = hold.looked.lock().unwrap();
        if !*hold.held.borrow() || matches!(*seen, Some(ScreenLease::Returning(_))) {
            return;
        }
        let watched = seen.is_some();
        *seen = Some(ScreenLease::Watching(Instant::now()));
        if watched {
            return;
        }
        hold.held.subscribe()
    };
    watch_lease(a.clone(), id.to_owned(), hold, changed, lease, false);
}

fn watch_lease(
    a: App,
    id: String,
    hold: Arc<Control>,
    mut changed: watch::Receiver<bool>,
    lease: Duration,
    mut retry: bool,
) {
    tokio::spawn(async move {
        loop {
            if changed.has_changed().unwrap_or(true) || !*hold.held.borrow() {
                break;
            }
            let Some(expected) = *hold.looked.lock().unwrap() else {
                break;
            };
            let wait = if retry {
                Some(Duration::from_secs(1))
            } else if let ScreenLease::Watching(seen) = expected {
                (seen + lease).checked_duration_since(Instant::now())
            } else {
                None
            };
            if let Some(wait) = wait {
                tokio::select! {
                    _ = changed.changed() => break,
                    _ = tokio::time::sleep(wait) => {}
                }
                retry = false;
                continue;
            }
            retry = handback(&a, &id, &hold, expected, &changed).await.is_err();
        }
    });
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlQuery {
    job: String,
}
/// The Windows input loop checks before each cancellable step. A missing caller also cancels it.
pub async fn control_status(
    State(a): State<App>,
    Path(id): Path<String>,
    Query(q): Query<ControlQuery>,
) -> ApiResult {
    let control = a.computers.control(&a, &id).map_err(bad)?;
    let held = *control.held.borrow();
    let live = a
        .computers
        .waiting
        .lock()
        .unwrap()
        .get(&q.job)
        .is_some_and(|w| !w.result.is_closed());
    let mut remotes = a.computers.remotes.lock().unwrap();
    let active = remotes.get_mut(&id).is_some_and(|r| {
        r.helper_seen = r.helper_seen.map(|_| Instant::now());
        r.active.as_ref() == Some(&q.job)
    });
    Ok(Json(json!({"held":held,"cancel":held || !live || !active})))
}
/// Opens the system prompts on that Mac. The owner flips the switches; nothing here can.
pub async fn permissions(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    let mac = |remote: &Remote| {
        remote.device.is_some() && remote.helper_seen.is_some() && remote.os == "macos"
    };
    if id != LOCAL
        && !a
            .computers
            .remotes
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(mac)
    {
        return Err(unknown("找不到这台电脑"));
    }
    let unavailable = |message| ApiError(StatusCode::SERVICE_UNAVAILABLE, message);
    let reply = a
        .computers
        .run(&id, "request_permissions", json!({}))
        .await
        .map_err(unavailable)?;
    content(reply).map_err(unavailable)?;
    listing(&a).await
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// The caller `key` is the owner's other desktop `pc`.
    struct Desktop;
    impl crate::hooks::LifecycleHooks for Desktop {
        fn remote_session_check(
            &self,
            _: &App,
            peer: &crate::hooks::Peer,
        ) -> Box<dyn Fn() -> bool + Send + Sync + 'static> {
            let signed_in = peer.0 != "signed out";
            Box::new(move || signed_in)
        }
        fn decode_peer_device_id(&self, key: &str) -> Option<(String, Vec<u8>)> {
            (key == "key").then(|| ("pc".into(), vec![1]))
        }
    }
    impl crate::hooks::ServerHooks for Desktop {
        fn lifecycle(&self) -> &dyn crate::hooks::LifecycleHooks {
            self
        }
    }

    fn desktop() -> App {
        let (mut a, _folder) = crate::tests::with_bot();
        a.hooks = Arc::new(Desktop);
        let mut remote = Remote::new(Some(vec![1]));
        remote.helper_seen = Some(Instant::now());
        a.computers
            .remotes
            .lock()
            .unwrap()
            .insert("pc".into(), remote);
        a
    }

    async fn polled(a: &App, pid: u32, busy: Option<&str>) -> Value {
        let said = json!({"id":"pc","name":"PC","os":"windows","pid":pid,"held":false,"screen":true,"busy":busy});
        let peer = Some(axum::Extension(crate::hooks::Peer("key".into())));
        let said = Json(serde_json::from_value(said).unwrap());
        poll(State(a.clone()), peer, None, said).await.unwrap().0
    }

    fn call(a: &App, tool: &'static str) -> tokio::task::JoinHandle<Result<Value, String>> {
        let a = a.clone();
        tokio::spawn(async move { a.computers.run("pc", tool, json!({})).await })
    }

    #[tokio::test]
    async fn a_computer_ends_the_video_of_a_viewer_who_signed_out() {
        let a = desktop();
        for viewer in ["signed in", "signed out"] {
            let to = a.clone();
            let offer = tokio::spawn(async move {
                let peer = Some(axum::Extension(crate::hooks::Peer(viewer.into())));
                let signal = json!({"candidates":[],"watch":{"codecs":["h264"]}});
                let signal = Json(serde_json::from_value(signal).unwrap());
                screen::direct(State(to), Path("pc".into()), peer, signal).await
            });
            let job = polled(&a, 1, None).await["job"].take();
            let text = json!({ "token": viewer }).to_string();
            let result =
                json!({"job":job["id"],"result":{"content":[{"type":"text","text":text}]}});
            let peer = Some(axum::Extension(crate::hooks::Peer("key".into())));
            let result = Json(serde_json::from_value(result).unwrap());
            let _ = finish(State(a.clone()), peer, result).await.unwrap();
            assert_eq!(offer.await.unwrap().unwrap().0["token"], viewer);
        }
        let job = polled(&a, 1, None).await["job"].take();
        assert_eq!(job["tool"], "direct");
        assert_eq!(job["arguments"], json!({"end":["signed out"]}));
    }

    #[tokio::test]
    async fn a_desktop_restarted_during_an_action_takes_the_next_one() {
        let a = desktop();
        let _lost = call(&a, "click");
        let first = polled(&a, 1, None).await["job"]["id"].clone();
        let _next = call(&a, "scroll");
        assert_eq!(polled(&a, 2, None).await["job"]["tool"], "scroll");
        // Were the old process still at it, its next check would end its action.
        let job = first.as_str().unwrap().to_owned();
        let query = Query(ControlQuery { job });
        let said = control_status(State(a), Path("pc".into()), query).await;
        assert_eq!(said.unwrap()["cancel"], true);
    }

    #[tokio::test]
    async fn a_call_sent_while_the_last_action_stops_is_answered_at_once() {
        let a = desktop();
        let _first = call(&a, "click");
        let first = polled(&a, 1, None).await["job"]["id"].clone();
        let next = call(&a, "scroll");
        let answered = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                reply = next => reply.unwrap(),
                _ = polled(&a, 1, first.as_str()) => panic!("the poll goes on"),
            }
        });
        assert_eq!(answered.await.unwrap().unwrap()["isError"], true);
    }

    #[test]
    fn a_desktop_whose_workbench_is_elsewhere_can_be_held() {
        let a = crate::app(crate::desktop_runtime_db().unwrap());
        assert!(!*a.computers.control(&a, LOCAL).unwrap().held.borrow());
    }
}
