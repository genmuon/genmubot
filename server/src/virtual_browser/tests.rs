use super::types::{SurfaceButton, SurfaceInput};
use super::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message;

type HistoryStack = (usize, Vec<(i64, String, String)>);

#[derive(Default)]
struct MockCdpState {
    next_id: AtomicU64,
    contexts: Mutex<Vec<String>>,
    disposed_contexts: Mutex<Vec<String>>,
    navigated: Mutex<Vec<(String, String)>>,
    inputs: Mutex<Vec<(String, String, Value)>>,
    drop_release_reply: AtomicBool,
    screenshot_b64: Mutex<String>,
    screenshot_calls: AtomicUsize,
    cookies_by_context: Mutex<HashMap<String, Vec<Value>>>,
    navigate_delay: Mutex<Option<Duration>>,
    navigate_started: Notify,
    get_cookies_delay: Mutex<Option<Duration>>,
    get_cookies_started: Notify,
    active_connections: AtomicUsize,
    enable_history: AtomicBool,
    real_chromium_navigate: AtomicBool,
    history: Mutex<HashMap<String, HistoryStack>>,
    reload_count: AtomicUsize,
    browser_closes: AtomicUsize,
    runtime_url_override: Mutex<Option<String>>,
}

pub struct MockCdpServer {
    ws_url: String,
    state: Arc<MockCdpState>,
    task: AbortHandle,
}

impl Drop for MockCdpServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Starts a real-Chromium-style mock CDP server (supporting `Page.getNavigationHistory`,
/// `Page.navigateToHistoryEntry`, `Page.reload`) and returns a connected manager for cross-module
/// HTTP route tests.
pub async fn start_mock_manager(data_dir: &Path) -> (MockCdpServer, Arc<VirtualSurfaceManager>) {
    let server = MockCdpServer::start_with_history().await;
    let manager = Arc::new(VirtualSurfaceManager::with_cdp_endpoint(
        data_dir,
        &server.ws_url,
        Duration::from_secs(IDLE_BROWSER_SECS),
    ));
    (server, manager)
}

impl MockCdpServer {
    async fn start_with_history() -> Self {
        let server = Self::start().await;
        server.state.enable_history.store(true, Ordering::SeqCst);
        server
            .state
            .real_chromium_navigate
            .store(true, Ordering::SeqCst);
        server
    }

    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(MockCdpState {
            screenshot_b64: Mutex::new("ZmFrZS1qcGVnLWZyYW1lLTE=".into()),
            ..Default::default()
        });
        let accept_state = state.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let conn_state = accept_state.clone();
                tokio::spawn(async move {
                    let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                        return;
                    };
                    conn_state.active_connections.fetch_add(1, Ordering::SeqCst);
                    let (sink, mut read) = ws.split();
                    let sink = Arc::new(tokio::sync::Mutex::new(sink));
                    while let Some(Ok(msg)) = read.next().await {
                        match msg {
                            Message::Text(text) => {
                                let req: Value =
                                    serde_json::from_str(text.as_str()).unwrap_or_default();
                                let id = req["id"].as_u64().unwrap_or(0);
                                let method = req["method"].as_str().unwrap_or("").to_owned();
                                let params = req["params"].clone();
                                let session_id =
                                    req["sessionId"].as_str().unwrap_or_default().to_owned();

                                let req_state = conn_state.clone();
                                let req_sink = sink.clone();
                                tokio::spawn(async move {
                                    let reply = handle_mock_cdp(
                                        &req_state,
                                        id,
                                        &method,
                                        &params,
                                        &session_id,
                                    )
                                    .await;
                                    if params["type"] == "mouseReleased"
                                        && req_state
                                            .drop_release_reply
                                            .swap(false, Ordering::SeqCst)
                                    {
                                        return;
                                    }
                                    let _ = req_sink
                                        .lock()
                                        .await
                                        .send(Message::text(reply.to_string()))
                                        .await;
                                });
                            }
                            Message::Close(_) => break,
                            _ => {}
                        }
                    }
                    conn_state.active_connections.fetch_sub(1, Ordering::SeqCst);
                });
            }
        })
        .abort_handle();

        Self {
            ws_url: format!("ws://{addr}/devtools/browser/mock"),
            state,
            task,
        }
    }
}

async fn handle_mock_cdp(
    state: &Arc<MockCdpState>,
    id: u64,
    method: &str,
    params: &Value,
    session_id: &str,
) -> Value {
    let result = match method {
        "Target.createBrowserContext" => {
            let seq = state.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            let ctx_id = format!("ctx-{seq}");
            state.contexts.lock().unwrap().push(ctx_id.clone());
            json!({ "browserContextId": ctx_id })
        }
        "Target.disposeBrowserContext" => {
            if let Some(ctx_id) = params["browserContextId"].as_str() {
                state
                    .disposed_contexts
                    .lock()
                    .unwrap()
                    .push(ctx_id.to_owned());
            }
            json!({})
        }
        "Target.createTarget" => {
            let seq = state.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            json!({ "targetId": format!("target-{seq}") })
        }
        "Target.attachToTarget" => {
            let seq = state.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            json!({ "sessionId": format!("session-{seq}") })
        }
        "Target.closeTarget"
        | "Page.enable"
        | "Runtime.enable"
        | "Fetch.enable"
        | "Fetch.continueRequest"
        | "Fetch.failRequest"
        | "Emulation.setDeviceMetricsOverride" => json!({}),
        "Page.navigate" => {
            let url = params["url"].as_str().unwrap_or_default().to_owned();
            state.navigate_started.notify_waiters();
            let delay = *state.navigate_delay.lock().unwrap();
            if let Some(delay) = delay {
                tokio::time::sleep(delay).await;
            }
            state
                .navigated
                .lock()
                .unwrap()
                .push((session_id.to_owned(), url.clone()));
            if state.enable_history.load(Ordering::SeqCst) {
                let entry_id = state.next_id.fetch_add(1, Ordering::SeqCst) as i64 + 1;
                let title = format!("Title for {url}");
                let mut histories = state.history.lock().unwrap();
                let (idx, entries) = histories
                    .entry(session_id.to_owned())
                    .or_insert_with(|| (0, vec![(0, "about:blank".into(), String::new())]));
                entries.truncate(*idx + 1);
                entries.push((entry_id, url.clone(), title));
                *idx = entries.len() - 1;
            }
            if state.real_chromium_navigate.load(Ordering::SeqCst) {
                // Real Chromium Page.navigate only returns frameId/loaderId.
                json!({
                    "frameId": "frame-1",
                    "loaderId": "loader-1"
                })
            } else {
                json!({
                    "frameId": "frame-1",
                    "url": url,
                    "title": "Mock Page"
                })
            }
        }
        "Page.getNavigationHistory" if state.enable_history.load(Ordering::SeqCst) => {
            let mut histories = state.history.lock().unwrap();
            let (idx, entries) = histories
                .entry(session_id.to_owned())
                .or_insert_with(|| (0, vec![(0, "about:blank".into(), String::new())]));
            let json_entries: Vec<Value> = entries
                .iter()
                .map(|(eid, url, title)| json!({ "id": eid, "url": url, "title": title }))
                .collect();
            json!({
                "currentIndex": *idx,
                "entries": json_entries,
            })
        }
        "Page.navigateToHistoryEntry" if state.enable_history.load(Ordering::SeqCst) => {
            let target_id = params["entryId"].as_i64().unwrap_or(-1);
            let mut histories = state.history.lock().unwrap();
            if let Some((idx, entries)) = histories.get_mut(session_id) {
                if let Some(pos) = entries.iter().position(|(eid, _, _)| *eid == target_id) {
                    *idx = pos;
                }
            }
            json!({})
        }
        "Browser.close" => {
            state.browser_closes.fetch_add(1, Ordering::SeqCst);
            json!({})
        }
        "Page.reload" => {
            state.reload_count.fetch_add(1, Ordering::SeqCst);
            json!({})
        }
        "Page.captureScreenshot" => {
            state.screenshot_calls.fetch_add(1, Ordering::SeqCst);
            let data = state.screenshot_b64.lock().unwrap().clone();
            json!({ "data": data })
        }
        "Input.dispatchMouseEvent" | "Input.dispatchKeyEvent" | "Input.insertText" => {
            state.inputs.lock().unwrap().push((
                session_id.to_owned(),
                method.to_owned(),
                params.clone(),
            ));
            json!({})
        }
        "Runtime.evaluate" => {
            let url = state
                .runtime_url_override
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| "https://example.com/dashboard".into());
            json!({
                "result": {
                    "type": "object",
                    "value": {
                        "url": url,
                        "title": "Dashboard",
                        "text": "Welcome to Dashboard Sign in",
                        "interactive": [
                            {
                                "tag": "button",
                                "role": "button",
                                "label": "Sign in",
                                "href": null,
                                "input_type": null,
                                "x": 0.5,
                                "y": 0.25
                            }
                        ]
                    }
                }
            })
        }
        "Storage.getCookies" => {
            state.get_cookies_started.notify_one();
            let delay = *state.get_cookies_delay.lock().unwrap();
            if let Some(delay) = delay {
                tokio::time::sleep(delay).await;
            }
            let ctx_id = params["browserContextId"].as_str().unwrap_or_default();
            let cookies = state
                .cookies_by_context
                .lock()
                .unwrap()
                .get(ctx_id)
                .cloned()
                .unwrap_or_default();
            json!({ "cookies": cookies })
        }
        "Storage.setCookies" => {
            let ctx_id = params["browserContextId"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let cookies = params["cookies"].as_array().cloned().unwrap_or_default();
            state
                .cookies_by_context
                .lock()
                .unwrap()
                .insert(ctx_id, cookies);
            json!({})
        }
        other => {
            return json!({
                "id": id,
                "error": {
                    "code": -32601,
                    "message": format!("method not mocked: {other}")
                }
            });
        }
    };
    json!({ "id": id, "result": result })
}

#[tokio::test]
async fn a_lost_click_ack_requires_a_fresh_bot_observation_before_more_input() {
    let data = tempfile::tempdir().unwrap();
    let (server, manager) = start_mock_manager(data.path()).await;
    let bot = "checkout";
    let surface = bridge::surface_id_for(bot);
    let click =
        || bridge::execute_browser_tool(&manager, bot, "browser_click", json!({"x":0.5,"y":0.5}));
    let shot = || SurfaceCmd::Screenshot { seen_mark: None };
    manager
        .execute_bot_command(bot, &surface, shot())
        .await
        .unwrap();
    let submits = || {
        server
            .state
            .inputs
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, _, params)| params["type"] == "mouseReleased")
            .count()
    };
    for confirmed in 1..=2 {
        server
            .state
            .drop_release_reply
            .store(true, Ordering::SeqCst);
        assert!(tokio::time::timeout(Duration::from_millis(700), click())
            .await
            .is_err());
        assert_eq!(submits(), confirmed);
        // A human's passive screen refresh must not acknowledge the bot's write.
        manager
            .execute_owner_command(bot, &surface, shot())
            .await
            .unwrap();
        let error = click().await.unwrap_err();
        assert!(error.contains("outcome unknown") && error.contains("browser_read"));
        assert_eq!(submits(), confirmed);
        if confirmed == 1 {
            manager
                .execute_bot_command(bot, &surface, shot())
                .await
                .unwrap();
        } else {
            manager.get_dom_summary(bot, &surface).await.unwrap();
        }
    }
    click().await.unwrap();
    assert_eq!(submits(), 3);
}

#[tokio::test]
async fn multi_bot_browser_context_isolation_and_storage_persistence() {
    let server = MockCdpServer::start().await;
    let data_dir = tempfile::tempdir().unwrap();
    let manager = VirtualSurfaceManager::with_cdp_endpoint(
        data_dir.path(),
        &server.ws_url,
        Duration::from_secs(IDLE_BROWSER_SECS),
    );

    let alpha = manager
        .ensure_surface("bot-alpha", "surf-alpha")
        .await
        .unwrap();
    let beta = manager
        .ensure_surface("bot-beta", "surf-beta")
        .await
        .unwrap();
    assert_ne!(alpha.browser_context_id, beta.browser_context_id);
    assert_eq!(server.state.contexts.lock().unwrap().len(), 2);

    // Cross-bot access to another bot's surface is forbidden.
    let err = manager
        .execute_bot_command(
            "bot-beta",
            "surf-alpha",
            SurfaceCmd::Navigate {
                url: "https://example.com".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, SurfaceError::Forbidden(_)));

    // Seed a cookie in bot-alpha's BrowserContext, close surface, verify disk persistence.
    let cookie = json!({
        "name": "session_token",
        "value": "alpha-secret",
        "domain": "example.com",
        "path": "/"
    });
    server
        .state
        .cookies_by_context
        .lock()
        .unwrap()
        .insert(alpha.browser_context_id.clone(), vec![cookie.clone()]);

    manager.close_surface("surf-alpha").await.unwrap();
    assert!(server
        .state
        .disposed_contexts
        .lock()
        .unwrap()
        .contains(&alpha.browser_context_id));

    let profile_dir = manager.bot_profile_dir("bot-alpha").unwrap();
    assert!(profile_dir.join(STORAGE_FILE_NAME).is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = std::fs::metadata(&profile_dir)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let file_mode = std::fs::metadata(profile_dir.join(STORAGE_FILE_NAME))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }

    // Re-opening bot-alpha creates a new BrowserContext and restores saved cookies.
    let reopened = manager
        .ensure_surface("bot-alpha", "surf-alpha-2")
        .await
        .unwrap();
    assert_ne!(reopened.browser_context_id, alpha.browser_context_id);
    let restored = server
        .state
        .cookies_by_context
        .lock()
        .unwrap()
        .get(&reopened.browser_context_id)
        .cloned()
        .unwrap_or_default();
    assert_eq!(restored, vec![cookie]);

    manager.shutdown_all().await;
}

#[tokio::test]
async fn navigate_and_screenshot_sha256_mark_dedup() {
    let server = MockCdpServer::start().await;
    let data_dir = tempfile::tempdir().unwrap();
    let manager = VirtualSurfaceManager::with_cdp_endpoint(
        data_dir.path(),
        &server.ws_url,
        Duration::from_secs(IDLE_BROWSER_SECS),
    );

    let nav_reply = manager
        .execute_bot_command(
            "bot-nav",
            "surf-nav",
            SurfaceCmd::Navigate {
                url: "https://example.com/login".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        nav_reply,
        SurfaceReplyPayload::Ack {
            url: Some("https://example.com/login".into()),
            title: Some("Mock Page".into()),
        }
    );
    assert!(server
        .state
        .navigated
        .lock()
        .unwrap()
        .iter()
        .any(|(_, url)| url == "https://example.com/login"));

    // First screenshot returns full base64 + 16-hex SHA-256 mark.
    let first = manager
        .execute_owner_command(
            "bot-nav",
            "surf-nav",
            SurfaceCmd::Screenshot { seen_mark: None },
        )
        .await
        .unwrap();
    let (mark1, b64_1) = match first {
        SurfaceReplyPayload::Screenshot { mark, jpeg_base64 } => (mark, jpeg_base64),
        other => panic!("unexpected reply: {other:?}"),
    };
    assert_eq!(mark1.len(), 16);
    assert_eq!(b64_1.as_deref(), Some("ZmFrZS1qcGVnLWZyYW1lLTE="));

    // Second screenshot with matching seen_mark deduplicates payload to None.
    let deduped = manager
        .execute_owner_command(
            "bot-nav",
            "surf-nav",
            SurfaceCmd::Screenshot {
                seen_mark: Some(mark1.clone()),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        deduped,
        SurfaceReplyPayload::Screenshot {
            mark: mark1.clone(),
            jpeg_base64: None,
        }
    );

    // Once the screen changes, screenshot transmits the new base64 and new mark.
    *server.state.screenshot_b64.lock().unwrap() = "ZmFrZS1qcGVnLWZyYW1lLTI=".into();
    let updated = manager
        .execute_owner_command(
            "bot-nav",
            "surf-nav",
            SurfaceCmd::Screenshot {
                seen_mark: Some(mark1.clone()),
            },
        )
        .await
        .unwrap();
    match updated {
        SurfaceReplyPayload::Screenshot { mark, jpeg_base64 } => {
            assert_ne!(mark, mark1);
            assert_eq!(jpeg_base64.as_deref(), Some("ZmFrZS1qcGVnLWZyYW1lLTI="));
        }
        other => panic!("unexpected reply: {other:?}"),
    }

    // Compact DOM snapshot for LLM web tools.
    let dom = manager
        .get_dom_summary("bot-nav", "surf-nav")
        .await
        .unwrap();
    assert_eq!(dom.title, "Dashboard");
    assert_eq!(dom.interactive.len(), 1);
    assert_eq!(dom.interactive[0].label, "Sign in");

    manager.shutdown_all().await;
}

#[tokio::test]
async fn takeover_preempts_inflight_bot_action_and_persists_on_release() {
    let server = MockCdpServer::start().await;
    let data_dir = tempfile::tempdir().unwrap();
    let manager = Arc::new(VirtualSurfaceManager::with_cdp_endpoint(
        data_dir.path(),
        &server.ws_url,
        Duration::from_secs(IDLE_BROWSER_SECS),
    ));

    let info = manager
        .ensure_surface("bot-takeover", "surf-takeover")
        .await
        .unwrap();

    // Make navigation take 5 seconds so Takeover arrives mid-flight.
    *server.state.navigate_delay.lock().unwrap() = Some(Duration::from_secs(5));
    let notified = server.state.navigate_started.notified();

    let bot_mgr = manager.clone();
    let bot_task = tokio::spawn(async move {
        bot_mgr
            .execute_bot_command(
                "bot-takeover",
                "surf-takeover",
                SurfaceCmd::Navigate {
                    url: "https://example.com/slow".into(),
                },
            )
            .await
    });

    notified.await;

    // Human clicks Takeover: immediately cancels in-flight bot action.
    let acquired = manager
        .execute_owner_command("bot-takeover", "surf-takeover", SurfaceCmd::AcquireTakeover)
        .await
        .unwrap();
    assert_eq!(acquired, SurfaceReplyPayload::TakeoverState { held: true });
    assert!(manager.is_takeover_held("surf-takeover"));

    let bot_outcome = tokio::time::timeout(Duration::from_secs(1), bot_task)
        .await
        .expect("bot action must be preempted immediately")
        .unwrap();
    assert_eq!(bot_outcome, Err(SurfaceError::TakeoverActive));

    // While held, any new bot action is also rejected immediately.
    *server.state.navigate_delay.lock().unwrap() = None;
    let blocked = manager
        .execute_bot_command(
            "bot-takeover",
            "surf-takeover",
            SurfaceCmd::Navigate {
                url: "https://example.com/blocked".into(),
            },
        )
        .await;
    assert_eq!(blocked, Err(SurfaceError::TakeoverActive));

    // Simulate human login setting a cookie during takeover, then releasing takeover.
    let login_cookie = json!({
        "name": "auth",
        "value": "human-logged-in",
        "domain": "example.com"
    });
    server
        .state
        .cookies_by_context
        .lock()
        .unwrap()
        .insert(info.browser_context_id.clone(), vec![login_cookie.clone()]);

    let released = manager
        .execute_owner_command("bot-takeover", "surf-takeover", SurfaceCmd::ReleaseTakeover)
        .await
        .unwrap();
    assert_eq!(released, SurfaceReplyPayload::TakeoverState { held: false });
    assert!(!manager.is_takeover_held("surf-takeover"));

    // Storage was exported and persisted on ReleaseTakeover.
    let profile_dir = manager.bot_profile_dir("bot-takeover").unwrap();
    let saved = load_bot_storage(&profile_dir).unwrap().unwrap();
    assert_eq!(saved.cookies, vec![login_cookie]);

    // Control returns cleanly to the bot.
    let resumed = manager
        .execute_bot_command(
            "bot-takeover",
            "surf-takeover",
            SurfaceCmd::Navigate {
                url: "https://example.com/after-login".into(),
            },
        )
        .await
        .unwrap();
    assert!(matches!(resumed, SurfaceReplyPayload::Ack { .. }));

    manager.shutdown_all().await;
}

#[tokio::test]
async fn owner_input_rejected_unless_held_and_maps_normalized_coords() {
    let server = MockCdpServer::start().await;
    let data_dir = tempfile::tempdir().unwrap();
    let manager = VirtualSurfaceManager::with_cdp_endpoint(
        data_dir.path(),
        &server.ws_url,
        Duration::from_secs(IDLE_BROWSER_SECS),
    );

    manager
        .ensure_surface("bot-input", "surf-input")
        .await
        .unwrap();

    // Owner input MUST be rejected unless held == true.
    let rejected = manager
        .execute_owner_command(
            "bot-input",
            "surf-input",
            SurfaceCmd::Input {
                input: SurfaceInput::Click {
                    x: 0.5,
                    y: 0.25,
                    right: false,
                    button: None,
                    count: 1,
                    display: None,
                },
            },
        )
        .await;
    assert_eq!(rejected, Err(SurfaceError::TakeoverRequired));
    assert!(server.state.inputs.lock().unwrap().is_empty());

    // Acquire takeover, then send normalized click + text + key.
    manager
        .execute_owner_command("bot-input", "surf-input", SurfaceCmd::AcquireTakeover)
        .await
        .unwrap();

    manager
        .execute_owner_command(
            "bot-input",
            "surf-input",
            SurfaceCmd::Input {
                input: SurfaceInput::Click {
                    x: 0.5,
                    y: 0.25,
                    right: false,
                    button: None,
                    count: 1,
                    display: None,
                },
            },
        )
        .await
        .unwrap();
    manager
        .execute_owner_command(
            "bot-input",
            "surf-input",
            SurfaceCmd::Input {
                input: SurfaceInput::Text {
                    text: "hello@genmubot.com".into(),
                },
            },
        )
        .await
        .unwrap();
    manager
        .execute_owner_command(
            "bot-input",
            "surf-input",
            SurfaceCmd::Input {
                input: SurfaceInput::Key {
                    key: "Enter".into(),
                },
            },
        )
        .await
        .unwrap();

    let inputs = server.state.inputs.lock().unwrap().clone();
    // Click sends mouseMoved + mousePressed + mouseReleased at (0.5*1280, 0.25*800) = (640, 200).
    let pressed = inputs
        .iter()
        .find(|(_, method, params)| {
            method == "Input.dispatchMouseEvent" && params["type"] == "mousePressed"
        })
        .expect("expected mousePressed event");
    assert_eq!(pressed.2["x"].as_f64(), Some(640.0));
    assert_eq!(pressed.2["y"].as_f64(), Some(200.0));
    assert_eq!(pressed.2["button"].as_str(), Some("left"));

    assert!(inputs.iter().any(|(_, method, params)| {
        method == "Input.insertText" && params["text"] == "hello@genmubot.com"
    }));
    assert!(inputs.iter().any(|(_, method, params)| {
        method == "Input.dispatchKeyEvent"
            && params["type"] == "keyDown"
            && params["key"] == "Enter"
            && params["text"] == "\r"
    }));

    manager.shutdown_all().await;
}

#[tokio::test]
async fn idle_reaper_auto_shuts_down_browser_and_preserves_storage() {
    let server = MockCdpServer::start().await;
    let data_dir = tempfile::tempdir().unwrap();
    let manager = VirtualSurfaceManager::with_cdp_endpoint(
        data_dir.path(),
        &server.ws_url,
        Duration::from_millis(120),
    );

    let info = manager
        .ensure_surface("bot-idle", "surf-idle")
        .await
        .unwrap();
    assert!(manager.is_browser_running());

    let cookie = json!({
        "name": "persist_me",
        "value": "survived-idle-reap",
        "domain": "example.com"
    });
    server
        .state
        .cookies_by_context
        .lock()
        .unwrap()
        .insert(info.browser_context_id.clone(), vec![cookie.clone()]);

    // Wait for the background idle reaper to shut down the browser host.
    let deadline = Instant::now() + Duration::from_secs(2);
    while manager.is_browser_running() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        !manager.is_browser_running(),
        "idle reaper should have shut down the shared browser"
    );
    assert_eq!(manager.active_surface_count(), 0);
    let disconnect_deadline = Instant::now() + Duration::from_secs(1);
    while server.state.active_connections.load(Ordering::SeqCst) > 0
        && Instant::now() < disconnect_deadline
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(server.state.active_connections.load(Ordering::SeqCst), 0);

    // Persistent storage survived idle shutdown on disk.
    let profile_dir = manager.bot_profile_dir("bot-idle").unwrap();
    let saved = load_bot_storage(&profile_dir).unwrap().unwrap();
    assert_eq!(saved.cookies, vec![cookie.clone()]);

    // A new web task transparently reconnects and restores cookies.
    let restarted = manager
        .ensure_surface("bot-idle", "surf-idle")
        .await
        .unwrap();
    assert!(manager.is_browser_running());
    let restored = server
        .state
        .cookies_by_context
        .lock()
        .unwrap()
        .get(&restarted.browser_context_id)
        .cloned()
        .unwrap_or_default();
    assert_eq!(restored, vec![cookie]);

    manager.shutdown_all().await;
}

/// Like Chrome, the stand-in hands over to a browser already using its folder and ends.
#[cfg(unix)]
#[tokio::test]
async fn a_browser_left_by_a_killed_server_is_closed_and_not_reused() {
    use std::os::unix::fs::PermissionsExt;
    let (left, fresh) = (MockCdpServer::start().await, MockCdpServer::start().await);
    let data = tempfile::tempdir().unwrap();
    let profiles = data.path().join(BROWSER_PROFILES_DIR);
    let old = profiles.join(SHARED_HOST_PROFILE);
    std::fs::create_dir_all(&old).unwrap();
    let port = left.ws_url.split([':', '/']).nth(4).unwrap();
    std::fs::write(
        old.join("DevToolsActivePort"),
        format!("{port}\n/devtools/browser/mock"),
    )
    .unwrap();
    let in_use = HostProfile::new(&profiles).unwrap();
    std::fs::copy(
        old.join("DevToolsActivePort"),
        in_use.dir.path().join("DevToolsActivePort"),
    )
    .unwrap();
    let browser = data.path().join("browser");
    std::fs::write(
        &browser,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do case \"$a\" in --user-data-dir=*) d=\"${{a#*=}}\";; esac; done\n\
             [ -e \"$d/DevToolsActivePort\" ] && exit 0\n\
             echo 'DevTools listening on {}' >&2\nexec sleep 60\n",
            fresh.ws_url
        ),
    )
    .unwrap();
    std::fs::set_permissions(&browser, std::fs::Permissions::from_mode(0o700)).unwrap();

    let host = launch_shared_browser(&browser, &profiles, Viewport::default(), 1)
        .await
        .unwrap();
    host.client.create_browser_context().await.unwrap();
    assert_eq!(fresh.state.contexts.lock().unwrap().len(), 1);
    assert_eq!(left.state.browser_closes.load(Ordering::SeqCst), 1);
    assert!(!old.exists());
    host.stop().await;
    let kept: Vec<_> = std::fs::read_dir(&profiles)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(kept, [in_use.dir.path()]);
}

#[test]
fn detect_system_browser_honors_override_and_rejects_missing() {
    let dir = tempfile::tempdir().unwrap();
    let fake_browser = dir.path().join("chrome-stub");
    std::fs::write(&fake_browser, b"#!/bin/sh\n").unwrap();

    let found = detect_system_browser_with_override(Some(fake_browser.to_str().unwrap()));
    assert_eq!(found, Some(fake_browser));

    let missing = dir.path().join("does-not-exist");
    let not_found = detect_system_browser_with_override(Some(missing.to_str().unwrap()));
    assert_eq!(not_found, None);
}

#[tokio::test]
async fn navigation_history_back_forward_reload_and_owner_navigate() {
    let server = MockCdpServer::start_with_history().await;
    let data_dir = tempfile::tempdir().unwrap();
    let manager = VirtualSurfaceManager::with_cdp_endpoint(
        data_dir.path(),
        &server.ws_url,
        Duration::from_secs(IDLE_BROWSER_SECS),
    );

    // Status before any surface exists must be None without spawning Chromium.
    assert!(manager.status_for("bot-h").is_none());
    assert!(!manager.is_browser_running());

    let surface_id = bridge::surface_id_for("bot-h");
    let nav1 = manager
        .execute_bot_command(
            "bot-h",
            &surface_id,
            SurfaceCmd::Navigate {
                url: "https://example.com/one".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        nav1,
        SurfaceReplyPayload::Ack {
            url: Some("https://example.com/one".into()),
            title: Some("Title for https://example.com/one".into()),
        }
    );

    let st1 = manager.status_for("bot-h").unwrap();
    assert_eq!(st1.url, "https://example.com/one");
    assert_eq!(st1.title, "Title for https://example.com/one");
    assert!(st1.can_go_back); // about:blank is entry 0
    assert!(!st1.can_go_forward);
    assert!(!st1.held);

    // Owner navigate / back / forward / reload are rejected unless takeover is held.
    for cmd in [
        SurfaceCmd::Navigate {
            url: "https://example.com/two".into(),
        },
        SurfaceCmd::Back,
        SurfaceCmd::Forward,
        SurfaceCmd::Reload,
    ] {
        let err = manager
            .execute_owner_command("bot-h", &surface_id, cmd)
            .await
            .unwrap_err();
        assert_eq!(err, SurfaceError::TakeoverRequired);
    }

    // Acquire takeover and navigate to a second URL as owner.
    manager
        .execute_owner_command("bot-h", &surface_id, SurfaceCmd::AcquireTakeover)
        .await
        .unwrap();
    manager
        .execute_owner_command(
            "bot-h",
            &surface_id,
            SurfaceCmd::Navigate {
                url: "https://example.com/two".into(),
            },
        )
        .await
        .unwrap();
    let st2 = manager.status_for("bot-h").unwrap();
    assert_eq!(st2.url, "https://example.com/two");
    assert!(st2.can_go_back);
    assert!(!st2.can_go_forward);
    assert!(st2.held);

    // The denied navigation never reaches CDP. Each permitted navigation reaches it once.
    assert_eq!(server.state.navigated.lock().unwrap().len(), 2);

    // Go back -> returns to /one with can_go_forward = true.
    let back = manager
        .execute_owner_command("bot-h", &surface_id, SurfaceCmd::Back)
        .await
        .unwrap();
    assert_eq!(
        back,
        SurfaceReplyPayload::Ack {
            url: Some("https://example.com/one".into()),
            title: Some("Title for https://example.com/one".into()),
        }
    );
    let st_back = manager.status_for("bot-h").unwrap();
    assert_eq!(st_back.url, "https://example.com/one");
    assert!(st_back.can_go_back);
    assert!(st_back.can_go_forward);

    // Go forward -> returns to /two.
    manager
        .execute_owner_command("bot-h", &surface_id, SurfaceCmd::Forward)
        .await
        .unwrap();
    let st_fwd = manager.status_for("bot-h").unwrap();
    assert_eq!(st_fwd.url, "https://example.com/two");
    assert!(st_fwd.can_go_back);
    assert!(!st_fwd.can_go_forward);

    // Reload increments reload_count and preserves URL.
    manager
        .execute_owner_command("bot-h", &surface_id, SurfaceCmd::Reload)
        .await
        .unwrap();
    assert_eq!(server.state.reload_count.load(Ordering::SeqCst), 1);
    assert_eq!(
        manager.status_for("bot-h").unwrap().url,
        "https://example.com/two"
    );

    manager.shutdown_all().await;
}

#[tokio::test]
async fn redirect_ssrf_blocks_screenshot_dom_summary_and_history_back() {
    let server = MockCdpServer::start_with_history().await;
    let data_dir = tempfile::tempdir().unwrap();
    let manager = VirtualSurfaceManager::with_cdp_endpoint(
        data_dir.path(),
        &server.ws_url,
        Duration::from_secs(IDLE_BROWSER_SECS),
    );

    let surface_id = bridge::surface_id_for("bot-ssrf");
    manager
        .execute_bot_command(
            "bot-ssrf",
            &surface_id,
            SurfaceCmd::Navigate {
                url: "https://example.com/safe".into(),
            },
        )
        .await
        .unwrap();

    // Simulate a server-side redirect or click-through onto disallowed URLs.
    for forbidden_url in [
        "file:///etc/passwd",
        "chrome://settings",
        "devtools://devtools/bundled/inspector.html",
        "http://127.0.0.1:4317/api/bots",
    ] {
        {
            let mut histories = server.state.history.lock().unwrap();
            for (idx, entries) in histories.values_mut() {
                entries[*idx].1 = forbidden_url.to_owned();
            }
        }
        *server.state.runtime_url_override.lock().unwrap() = Some(forbidden_url.to_owned());

        let calls_before = server.state.screenshot_calls.load(Ordering::SeqCst);
        let shot_err = manager
            .execute_owner_command(
                "bot-ssrf",
                &surface_id,
                SurfaceCmd::Screenshot { seen_mark: None },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(shot_err, SurfaceError::Cdp(CdpError::InvalidInput(_))),
            "screenshot must reject {forbidden_url}, got {shot_err:?}"
        );
        assert_eq!(
            server.state.screenshot_calls.load(Ordering::SeqCst),
            calls_before,
            "Page.captureScreenshot must not be called for {forbidden_url}"
        );

        let dom_err = manager
            .get_dom_summary("bot-ssrf", &surface_id)
            .await
            .unwrap_err();
        assert!(
            matches!(dom_err, SurfaceError::Cdp(CdpError::InvalidInput(_))),
            "get_dom_summary must reject {forbidden_url}, got {dom_err:?}"
        );
        assert!(
            server
                .state
                .navigated
                .lock()
                .unwrap()
                .last()
                .is_some_and(|(_, u)| u == "about:blank"),
            "observing disallowed URL {forbidden_url} must reset tab to about:blank"
        );
    }

    // Now set history to [http://127.0.0.1:4317/api/bots, https://example.com/safe] at idx 1,
    // and verify Back rejects the poisoned previous history entry BEFORE navigating.
    {
        let mut histories = server.state.history.lock().unwrap();
        for (idx, entries) in histories.values_mut() {
            *entries = vec![
                (10, "http://127.0.0.1:4317/api/bots".into(), "Local".into()),
                (11, "https://example.com/safe".into(), "Safe".into()),
            ];
            *idx = 1;
        }
    }
    manager
        .execute_owner_command("bot-ssrf", &surface_id, SurfaceCmd::AcquireTakeover)
        .await
        .unwrap();
    let back_err = manager
        .execute_owner_command("bot-ssrf", &surface_id, SurfaceCmd::Back)
        .await
        .unwrap_err();
    assert!(matches!(
        back_err,
        SurfaceError::Cdp(CdpError::InvalidInput(_))
    ));

    manager.shutdown_all().await;
}

#[tokio::test]
async fn takeover_lease_auto_releases_and_persists_cookies() {
    let server = MockCdpServer::start().await;
    let data_dir = tempfile::tempdir().unwrap();
    let manager = VirtualSurfaceManager::new(
        VirtualSurfaceConfig::new(data_dir.path())
            .with_cdp_endpoint(&server.ws_url)
            .with_idle_timeout(Duration::from_secs(60))
            .with_takeover_lease(Duration::from_millis(120)),
    );

    let info = manager
        .ensure_surface("bot-lease", "virtual:bot-lease")
        .await
        .unwrap();
    manager
        .execute_owner_command(
            "bot-lease",
            "virtual:bot-lease",
            SurfaceCmd::AcquireTakeover,
        )
        .await
        .unwrap();
    assert!(manager.is_takeover_held("virtual:bot-lease"));

    let cookie = json!({
        "name": "lease_cookie",
        "value": "saved-on-timeout",
        "domain": "example.com"
    });
    server
        .state
        .cookies_by_context
        .lock()
        .unwrap()
        .insert(info.browser_context_id.clone(), vec![cookie.clone()]);

    // Wait for the takeover lease watchdog to auto-release and persist cookies.
    let deadline = Instant::now() + Duration::from_secs(2);
    while manager.is_takeover_held("virtual:bot-lease") && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        !manager.is_takeover_held("virtual:bot-lease"),
        "abandoned takeover should auto-release after lease expiry"
    );

    let profile_dir = manager.bot_profile_dir("bot-lease").unwrap();
    let saved = load_bot_storage(&profile_dir).unwrap().unwrap();
    assert_eq!(saved.cookies, vec![cookie]);

    // Bot actions work again immediately after lease auto-release.
    let res = manager
        .execute_bot_command(
            "bot-lease",
            "virtual:bot-lease",
            SurfaceCmd::Navigate {
                url: "https://example.com/resumed".into(),
            },
        )
        .await
        .unwrap();
    assert!(matches!(res, SurfaceReplyPayload::Ack { .. }));

    manager.shutdown_all().await;
}

#[tokio::test]
async fn extended_owner_inputs_dispatch_move_middle_smooth_scroll_and_key_hold() {
    let server = MockCdpServer::start().await;
    let data_dir = tempfile::tempdir().unwrap();
    let manager = VirtualSurfaceManager::with_cdp_endpoint(
        data_dir.path(),
        &server.ws_url,
        Duration::from_secs(IDLE_BROWSER_SECS),
    );

    let surface_id = bridge::surface_id_for("bot-ext");
    manager
        .execute_owner_command("bot-ext", &surface_id, SurfaceCmd::AcquireTakeover)
        .await
        .unwrap();

    for input in [
        SurfaceInput::Move {
            x: 0.25,
            y: 0.5,
            display: None,
        },
        SurfaceInput::MouseDown {
            x: 0.5,
            y: 0.5,
            button: SurfaceButton::Middle,
            count: 1,
            modifiers: vec!["ctrl".into()],
            display: None,
        },
        SurfaceInput::Move {
            x: 0.75,
            y: 0.5,
            display: None,
        },
        SurfaceInput::MouseUp {
            x: 0.5,
            y: 0.5,
            button: SurfaceButton::Middle,
            modifiers: vec!["ctrl".into()],
            display: None,
        },
        SurfaceInput::Move {
            x: 1.0,
            y: 0.5,
            display: None,
        },
        SurfaceInput::Scroll {
            x: 0.5,
            y: 0.5,
            dx: -10.0,
            dy: 25.0,
            smooth: true,
            modifiers: vec!["shift".into()],
            display: None,
        },
        SurfaceInput::KeyDown {
            key: "delete".into(),
        },
        SurfaceInput::KeyUp {
            key: "delete".into(),
        },
    ] {
        manager
            .execute_owner_command("bot-ext", &surface_id, SurfaceCmd::Input { input })
            .await
            .unwrap();
    }

    let inputs = server.state.inputs.lock().unwrap().clone();
    assert!(inputs.iter().any(|(_, m, p)| {
        m == "Input.dispatchMouseEvent"
            && p["type"] == "mousePressed"
            && p["button"] == "middle"
            && p["buttons"] == 4
            && p["modifiers"] == 2
    }));
    // A drag names its button on every move until the release, and on none after it.
    let moved_at = |x: f64| {
        let (_, _, p) = inputs
            .iter()
            .find(|(_, _, p)| p["type"] == "mouseMoved" && p["x"] == x)
            .unwrap();
        (p["button"].clone(), p["buttons"].clone())
    };
    assert_eq!(moved_at(320.0), (json!("none"), json!(0)));
    assert_eq!(moved_at(960.0), (json!("middle"), json!(4)));
    assert_eq!(moved_at(1280.0), (json!("none"), json!(0)));
    assert!(inputs.iter().any(|(_, m, p)| {
        m == "Input.dispatchMouseEvent"
            && p["type"] == "mouseWheel"
            && p["deltaX"] == -10.0
            && p["deltaY"] == 25.0
            && p["modifiers"] == 8
    }));
    assert!(inputs.iter().any(|(_, m, p)| {
        m == "Input.dispatchKeyEvent"
            && p["type"] == "rawKeyDown"
            && p["key"] == "Backspace"
            && p["windowsVirtualKeyCode"] == 8
    }));
    assert!(inputs.iter().any(|(_, m, p)| {
        m == "Input.dispatchKeyEvent"
            && p["type"] == "keyUp"
            && p["key"] == "Backspace"
            && p["windowsVirtualKeyCode"] == 8
    }));

    manager.shutdown_all().await;
}

#[tokio::test]
async fn renewed_and_reacquired_lease_is_not_revoked_by_stale_reaper_or_release() {
    let server = MockCdpServer::start().await;
    let data_dir = tempfile::tempdir().unwrap();
    let manager = Arc::new(VirtualSurfaceManager::new(
        VirtualSurfaceConfig::new(data_dir.path())
            .with_cdp_endpoint(&server.ws_url)
            .with_idle_timeout(Duration::from_secs(60))
            .with_takeover_lease(Duration::from_secs(2)),
    ));

    let surface_id = bridge::surface_id_for("bot-gen");
    manager
        .execute_owner_command("bot-gen", &surface_id, SurfaceCmd::AcquireTakeover)
        .await
        .unwrap();
    assert!(manager.is_takeover_held(&surface_id));

    // 1. Reaper TOCTOU: force the lease to look expired, slow down Storage.getCookies,
    // then renew via touch_owner mid-persist. The stale reaper must NOT revoke the lease.
    {
        let surfaces = manager.inner.surfaces.lock().unwrap();
        let entry = surfaces.get(&surface_id).unwrap();
        if let Some(expired_at) = Instant::now().checked_sub(Duration::from_secs(5)) {
            *entry.last_owner_seen.lock().unwrap() = expired_at;
        }
    }
    *server.state.get_cookies_delay.lock().unwrap() = Some(Duration::from_millis(150));
    let reap_started = server.state.get_cookies_started.notified();
    let inner_for_reap = manager.inner.clone();
    let reap_task = tokio::spawn(async move {
        inner_for_reap.reap_expired_takeovers().await;
    });
    reap_started.await;

    manager.touch_owner("bot-gen");
    reap_task.await.unwrap();
    assert!(
        manager.is_takeover_held(&surface_id),
        "renewed lease must not be revoked by a stale reaper generation"
    );

    // 2. ReleaseTakeover TOCTOU: start ReleaseTakeover while Storage.getCookies is slow,
    // then re-acquire takeover mid-persist. The stale ReleaseTakeover must NOT revoke it.
    let release_started = server.state.get_cookies_started.notified();
    let mgr_for_release = manager.clone();
    let sid_for_release = surface_id.clone();
    let release_task = tokio::spawn(async move {
        mgr_for_release
            .execute_owner_command("bot-gen", &sid_for_release, SurfaceCmd::ReleaseTakeover)
            .await
    });
    release_started.await;

    manager
        .execute_owner_command("bot-gen", &surface_id, SurfaceCmd::AcquireTakeover)
        .await
        .unwrap();
    let release_reply = release_task.await.unwrap().unwrap();
    assert_eq!(
        release_reply,
        SurfaceReplyPayload::TakeoverState { held: true }
    );
    assert!(
        manager.is_takeover_held(&surface_id),
        "re-acquired takeover must not be revoked by an older ReleaseTakeover"
    );

    *server.state.get_cookies_delay.lock().unwrap() = None;
    manager.shutdown_all().await;
}

#[tokio::test]
async fn owner_screenshot_does_not_spawn_bot_close_guards_takeover_and_status_preserves_lease() {
    let server = MockCdpServer::start_with_history().await;
    let data_dir = tempfile::tempdir().unwrap();
    let manager = VirtualSurfaceManager::with_cdp_endpoint(
        data_dir.path(),
        &server.ws_url,
        Duration::from_secs(IDLE_BROWSER_SECS),
    );

    let surface_id = bridge::surface_id_for("bot-p2");

    // Owner Screenshot on a closed/nonexistent surface must return NotFound without spawning.
    let err = manager
        .execute_owner_command(
            "bot-p2",
            &surface_id,
            SurfaceCmd::Screenshot { seen_mark: None },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, SurfaceError::NotFound(_)));
    assert!(!manager.is_browser_running());

    // handle_screen maps missing surface to active=false without spawning.
    let scr = bridge::handle_screen(&manager, "bot-p2", None, false)
        .await
        .unwrap();
    assert_eq!(scr, json!({ "active": false, "mark": "" }));
    assert!(!manager.is_browser_running());

    // Acquire takeover, verify read-only status does NOT bump lease_gen.
    manager
        .execute_owner_command("bot-p2", &surface_id, SurfaceCmd::AcquireTakeover)
        .await
        .unwrap();
    let gen_before = {
        let surfaces = manager.inner.surfaces.lock().unwrap();
        surfaces
            .get(&surface_id)
            .unwrap()
            .lease_gen
            .load(Ordering::SeqCst)
    };
    let st = bridge::handle_browser(&manager, "bot-p2", "status", None)
        .await
        .unwrap();
    assert_eq!(st["active"], true);
    let gen_after = {
        let surfaces = manager.inner.surfaces.lock().unwrap();
        surfaces
            .get(&surface_id)
            .unwrap()
            .lease_gen
            .load(Ordering::SeqCst)
    };
    assert_eq!(
        gen_before, gen_after,
        "read-only status action must not refresh takeover lease"
    );

    // Bot SurfaceCmd::Close must be rejected while takeover is held.
    let close_err = manager
        .execute_bot_command("bot-p2", &surface_id, SurfaceCmd::Close)
        .await
        .unwrap_err();
    assert_eq!(close_err, SurfaceError::TakeoverActive);
    assert!(manager.is_takeover_held(&surface_id));

    // Owner Close succeeds even while held, and subsequent owner Screenshot returns NotFound.
    manager
        .execute_owner_command("bot-p2", &surface_id, SurfaceCmd::Close)
        .await
        .unwrap();
    let after_close = manager
        .execute_owner_command(
            "bot-p2",
            &surface_id,
            SurfaceCmd::Screenshot { seen_mark: None },
        )
        .await
        .unwrap_err();
    assert!(matches!(after_close, SurfaceError::NotFound(_)));

    manager.shutdown_all().await;
}
