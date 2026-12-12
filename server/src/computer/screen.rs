//! The owner's own eyes and hands on a computer, from another of their devices.
//! None of the bots' rules apply: the whole screen, no grants, no blocked apps. A bot cannot
//! come this way, because these routes are POSTs behind the owner's CSRF token.
use super::*;
use serde::Serialize;
use sha2::{Digest, Sha256};

/// Response header indicating how a remote screen stream (or P2P control RPC) is transported:
/// `direct` (P2P QUIC), `relay` (HTTP/2 tunnel), or `local` (same machine).
pub const TRANSPORT_HEADER: &str = "x-genmubot-transport";

/// A frame or a click is quick; a helper slower than this has stalled.
const SECONDS: u64 = 15;
/// The page asks for the next picture under a second after the last; two stalled ones apart,
/// nobody is looking any more.
#[cfg(not(test))]
pub(super) const LEASE: Duration = Duration::from_secs(2 * SECONDS);
/// Tests verify real lease expiration without sleeping 30 seconds, while keeping headroom for
/// concurrent tests that send input shortly after taking screen control.
#[cfg(test)]
pub(super) const LEASE: Duration = Duration::from_millis(1500);
/// Maximum clipboard UTF-8 payload (1 MiB).
const MAX_CLIPBOARD_BYTES: usize = 1024 * 1024;
/// Maximum display ID length.
const MAX_DISPLAY_ID_LEN: usize = 64;
/// Maximum modifier keys attached to a pointer/scroll event.
const MAX_MODIFIERS: usize = 4;

fn is_false(value: &bool) -> bool {
    !*value
}

pub(super) fn deserialize_opt_display<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum DisplayId {
        Text(String),
        Num(u64),
    }
    Ok(
        Option::<DisplayId>::deserialize(deserializer)?.map(|id| match id {
            DisplayId::Text(s) => s,
            DisplayId::Num(n) => n.to_string(),
        }),
    )
}

pub(super) fn valid_display(display: &Option<String>) -> bool {
    match display {
        None => true,
        Some(id) => {
            !id.is_empty()
                && id.len() <= MAX_DISPLAY_ID_LEN
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        }
    }
}

fn valid_modifier(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "cmd"
            | "command"
            | "ctrl"
            | "control"
            | "shift"
            | "alt"
            | "option"
            | "meta"
            | "super"
            | "win"
    )
}

fn valid_modifiers(modifiers: &[String]) -> bool {
    modifiers.len() <= MAX_MODIFIERS && modifiers.iter().all(|m| valid_modifier(m))
}

fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 40 && !key.chars().any(char::is_control)
}

async fn helper(a: &App, id: &str, tool: &str, arguments: Value) -> Result<Value, ApiError> {
    let unavailable = |message: String| ApiError(StatusCode::SERVICE_UNAVAILABLE, message);
    let reply = tokio::time::timeout(
        Duration::from_secs(SECONDS),
        a.computers.run(id, tool, arguments),
    )
    .await
    .map_err(|_| unavailable("电脑操作超时了。".into()))?
    .map_err(unavailable)?;
    if reply["isError"] == true {
        return Err(unavailable(
            text_of(&reply).unwrap_or("电脑操作失败了。").to_owned(),
        ));
    }
    Ok(reply)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Look {
    /// The picture the caller is already showing: the same one is not sent twice.
    #[serde(default)]
    pub(super) seen: String,
    /// The video shows it already: only keep the held turn, as a picture would.
    #[serde(default)]
    pub(super) watching: bool,
    /// Optional display identifier for multi-monitor capture.
    #[serde(default, deserialize_with = "deserialize_opt_display")]
    pub(super) display: Option<String>,
}
/// The screen as it is now, bots at work included. Nothing is kept here.
pub async fn screen(
    State(a): State<App>,
    Path(id): Path<String>,
    peer: Option<axum::Extension<crate::hooks::Peer>>,
    Json(r): Json<Look>,
) -> ApiResult {
    if !valid_display(&r.display) {
        return Err(bad("输入无效"));
    }
    if let Some(bot_id) = crate::virtual_browser::bridge::bot_id_of(&id) {
        routes::ensure_personal_bot_exists(&a, bot_id)?;
        let seen = (!r.seen.is_empty()).then_some(r.seen);
        let reply = crate::virtual_browser::bridge::handle_screen(
            &a.virtual_browser,
            bot_id,
            seen,
            r.watching,
        )
        .await
        .map_err(bad)?;
        return Ok(Json(reply));
    }
    target(&a, &id, peer.as_ref().map(|peer| &peer.0))?;
    routes::looked(&a, &id, LEASE);
    if r.watching {
        return Ok(Json(json!({"mark":r.seen})));
    }
    let args = match r.display {
        Some(display) => json!({"display": display}),
        None => json!({}),
    };
    let reply = helper(&a, &id, "screen", args).await?;
    let image = reply["content"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|item| item["data"].as_str())
        .ok_or_else(|| bad("无法读取电脑操作助手的回复。"))?;
    let mark = format!("{:x}", Sha256::digest(image))[..16].to_owned();
    Ok(Json(if mark == r.seen {
        json!({"mark":mark})
    } else {
        json!({"mark":mark,"image":image})
    }))
}

/// What the viewer can take: the codecs it decodes in hardware, the most pictures a second its
/// display shows, the longest edge worth sending, and the bit rate to start at and stay under.
/// The computer sends no more than its own screen and refresh rate.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Watch {
    codecs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    long_edge: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bitrate: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bitrate_max: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_opt_display"
    )]
    pub(super) display: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub(super) audio: bool,
}

fn no_video() -> ApiError {
    bad("这台电脑还不能传视频。")
}

impl Watch {
    fn check(&self) -> Result<(), ApiError> {
        let codecs = |c: &String| matches!(c.as_str(), "hevc" | "h264");
        if self.codecs.is_empty() || !self.codecs.iter().all(codecs) {
            return Err(no_video());
        }
        if !valid_display(&self.display) {
            return Err(bad("输入无效"));
        }
        Ok(())
    }
}

fn video(body: axum::body::Body, transport: &'static str) -> axum::response::Response {
    use axum::response::IntoResponse;
    (
        [
            (axum::http::header::CONTENT_TYPE, "application/octet-stream"),
            (
                axum::http::HeaderName::from_static(TRANSPORT_HEADER),
                transport,
            ),
        ],
        body,
    )
        .into_response()
}

/// Where the computer can be reached straight, for a viewer that offers the same (direct.rs).
/// Another computer answers on its poll.
pub async fn direct(
    State(a): State<App>,
    Path(id): Path<String>,
    peer: Option<axum::Extension<crate::hooks::Peer>>,
    Json(mut s): Json<direct::Signal>,
) -> ApiResult {
    target(&a, &id, peer.as_ref().map(|peer| &peer.0))?;
    if !valid_display(&s.display) {
        return Err(bad("输入无效"));
    }
    if s.watch.display.is_none() {
        s.watch.display = s.display.take();
    }
    s.watch.check()?;
    Ok(Json(offered(&a, &id, s).await?))
}

async fn offered(a: &App, id: &str, s: direct::Signal) -> Result<Value, ApiError> {
    if id == LOCAL {
        // Only the relay brings anyone to this computer's own screen (`target`): its video lasts
        // as long as the session that let them in.
        let current = a.hooks.lifecycle().remote_session_check(a);
        return direct::offer(a, s, current).await.map_err(|_| no_video());
    }
    if !a
        .computers
        .remotes
        .lock()
        .unwrap()
        .get(id)
        .is_some_and(|remote| remote.os == "macos" || remote.os == "windows")
    {
        return Err(no_video());
    }
    let reply = helper(a, id, "direct", json!(s)).await?;
    text_of(&reply)
        .and_then(|text| serde_json::from_str(text).ok())
        .ok_or_else(no_video)
}

fn keep_watching(a: App, id: String) -> tokio::task::AbortHandle {
    tokio::spawn(async move {
        loop {
            routes::looked(&a, &id, LEASE);
            tokio::time::sleep(LEASE / 3).await;
        }
    })
    .abort_handle()
}

struct StopLease(tokio::task::AbortHandle);
impl Drop for StopLease {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The screen as video, for as long as the reply is read (docs/computer-use.md). This computer's
/// own comes from its helper (or Windows hardware streamer); another's goes straight over P2P
/// QUIC when networks allow, falling back to a one-time relayed video stream through the primary.
pub async fn stream(
    State(a): State<App>,
    Path(id): Path<String>,
    peer: Option<axum::Extension<crate::hooks::Peer>>,
    Json(w): Json<Watch>,
) -> Result<axum::response::Response, ApiError> {
    target(&a, &id, peer.as_ref().map(|peer| &peer.0))?;
    w.check()?;
    if id != LOCAL {
        let (on, of) = (&a, id.as_str());
        let watch_for_relay = w.clone();
        let straight = direct::watch(|candidates| async move {
            let signal = direct::Signal {
                candidates,
                watch: w,
                display: None,
            };
            offered(on, of, signal).await.map_err(|error| error.1)
        })
        .await;
        if let Ok(straight) = straight {
            a.computers
                .set_direct_control(&id, straight.control_channel());
            return Ok(video(straight.body(), "direct"));
        }
        if !a
            .computers
            .remotes
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|remote| remote.os == "macos" || remote.os == "windows")
        {
            return Err(no_video());
        }
        let (token, ready, rx) = a
            .computers
            .create_relay_stream(&id)
            .map_err(|_| no_video())?;
        let dispatch = tokio::time::timeout(
            Duration::from_secs(8),
            a.computers.run(
                &id,
                "relay_stream",
                json!({"token": token, "watch": watch_for_relay}),
            ),
        )
        .await;
        let dispatched_ok = matches!(dispatch, Ok(Ok(ref reply)) if reply["isError"] != true);
        if !dispatched_ok {
            a.computers.remove_relay_stream(&token);
            return Err(no_video());
        }
        let connected = tokio::time::timeout(Duration::from_secs(8), ready).await;
        if !matches!(connected, Ok(Ok(()))) {
            a.computers.remove_relay_stream(&token);
            return Err(no_video());
        }
        let looking = StopLease(keep_watching(a.clone(), id.clone()));
        let body = futures_util::stream::unfold((rx, looking), |(mut rx, stop)| async move {
            rx.recv()
                .await
                .map(|chunk| (Ok::<_, std::io::Error>(chunk), (rx, stop)))
        });
        return Ok(video(axum::body::Body::from_stream(body), "relay"));
    }
    #[cfg(not(any(unix, windows)))]
    return Err(no_video());
    #[cfg(any(unix, windows))]
    {
        let transport = if peer.is_some() { "relay" } else { "local" };
        let reader = a
            .computers
            .stream_local(serde_json::to_value(&w).unwrap())
            .await
            .map_err(|message| ApiError(StatusCode::SERVICE_UNAVAILABLE, message))?;
        // Watching keeps a held turn, as asking for pictures does, until the reply is dropped.
        let looking = StopLease(keep_watching(a.clone(), id.clone()));
        let body =
            futures_util::stream::unfold((reader, looking), |(mut reader, stop)| async move {
                use tokio::io::AsyncReadExt;
                let mut chunk = Vec::with_capacity(1 << 16);
                match reader.read_buf(&mut chunk).await {
                    Ok(0) | Err(_) => None,
                    Ok(_) => Some((
                        Ok::<_, std::io::Error>(axum::body::Bytes::from(chunk)),
                        (reader, stop),
                    )),
                }
            });
        Ok(video(axum::body::Body::from_stream(body), transport))
    }
}

/// Secondary desktop upload endpoint for the one-time relay video fallback (`POST /api/computers/relay-stream/{token}`).
pub async fn relay_stream(
    State(a): State<App>,
    Path(token): Path<String>,
    peer: Option<axum::Extension<crate::hooks::Peer>>,
    body: axum::body::Body,
) -> Result<StatusCode, ApiError> {
    use futures_util::StreamExt;
    if a.hooks.policy().shared(&a) {
        return Err(ApiError(StatusCode::FORBIDDEN, "团队版没有远程屏幕".into()));
    }
    let Some((computer_id, device)) =
        peer.and_then(|peer| a.hooks.lifecycle().decode_peer_device_id(&peer.0 .0))
    else {
        return Err(ApiError(StatusCode::UNAUTHORIZED, "电脑信息无效".into()));
    };
    let known = a
        .computers
        .remotes
        .lock()
        .unwrap()
        .get(&computer_id)
        .is_some_and(|remote| remote.device.as_deref() == Some(device.as_slice()));
    if !known {
        return Err(ApiError(StatusCode::FORBIDDEN, "电脑信息无效".into()));
    }
    let tx = a
        .computers
        .take_relay_stream(&token, &computer_id)
        .map_err(|status| ApiError(status, "电脑信息无效".into()))?;
    let mut chunks = body.into_data_stream();
    loop {
        let next = tokio::select! {
            biased;
            _ = tx.closed() => break,
            chunk = chunks.next() => chunk,
        };
        let Some(chunk) = next else {
            break;
        };
        let Ok(bytes) = chunk else {
            break;
        };
        if bytes.is_empty() {
            continue;
        }
        if tx.send(bytes).await.is_err() {
            break;
        }
    }
    Ok(StatusCode::OK)
}

/// What a helper does for the owner alone. A machine that dials in takes these whoever holds
/// control; a bot's tools never carry these names.
pub(super) const OWNER: [&str; 10] = [
    "screen",
    "input",
    "request_permissions",
    "terminal",
    "direct",
    "relay_stream",
    "displays",
    "clipboard",
    "power",
    "files",
];

pub(super) fn target(a: &App, id: &str, peer: Option<&crate::hooks::Peer>) -> Result<(), ApiError> {
    if routes::here(a, peer).as_deref() == Some(id) {
        return Err(bad("不能远程控制本设备。"));
    }
    let remotes = a.computers.remotes.lock().unwrap();
    // A helper installed before it could do this says nothing, and stays out.
    if id != LOCAL && !remotes.get(id).is_some_and(|remote| remote.screen) {
        return Err(bad("这台电脑还不支持远程屏幕。"));
    }
    Ok(())
}

fn file_target(a: &App, id: &str, peer: Option<&crate::hooks::Peer>) -> Result<(), ApiError> {
    if routes::here(a, peer).as_deref() == Some(id) {
        return Err(bad("不能远程控制本设备。"));
    }
    let remotes = a.computers.remotes.lock().unwrap();
    if id != LOCAL
        && !remotes
            .get(id)
            .is_some_and(|remote| remote.screen || remote.terminal)
    {
        return Err(bad("这台电脑还不支持远程屏幕。"));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

/// Positions are fractions of the screen, so they hold at whatever size the picture was shown.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
pub enum Input {
    Click {
        x: f64,
        y: f64,
        #[serde(default)]
        right: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        button: Option<Button>,
        /// Which press of a double or triple click this one is.
        #[serde(default = "one")]
        count: u8,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_opt_display"
        )]
        display: Option<String>,
    },
    Drag {
        x: f64,
        y: f64,
        to_x: f64,
        to_y: f64,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_opt_display"
        )]
        display: Option<String>,
    },
    /// In lines of the wheel (or pixel deltas when `smooth` is true).
    Scroll {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        #[serde(default, skip_serializing_if = "is_false")]
        smooth: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        modifiers: Vec<String>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_opt_display"
        )]
        display: Option<String>,
    },
    Move {
        x: f64,
        y: f64,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_opt_display"
        )]
        display: Option<String>,
    },
    MouseDown {
        x: f64,
        y: f64,
        #[serde(default)]
        button: Button,
        #[serde(default = "one")]
        count: u8,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        modifiers: Vec<String>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_opt_display"
        )]
        display: Option<String>,
    },
    MouseUp {
        x: f64,
        y: f64,
        #[serde(default)]
        button: Button,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        modifiers: Vec<String>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_opt_display"
        )]
        display: Option<String>,
    },
    Text {
        text: String,
    },
    Key {
        key: String,
    },
    KeyDown {
        key: String,
    },
    KeyUp {
        key: String,
    },
}
fn one() -> u8 {
    1
}
impl Input {
    pub(super) fn valid(&self) -> bool {
        let on_screen = |points: &[f64]| {
            points
                .iter()
                .all(|n| n.is_finite() && (0.0..=1.0).contains(n))
        };
        match self {
            Self::Click {
                x,
                y,
                count,
                display,
                ..
            } => on_screen(&[*x, *y]) && (1..=3).contains(count) && valid_display(display),
            Self::Drag {
                x,
                y,
                to_x,
                to_y,
                display,
            } => on_screen(&[*x, *y, *to_x, *to_y]) && valid_display(display),
            Self::Scroll {
                x,
                y,
                dx,
                dy,
                smooth,
                modifiers,
                display,
            } => {
                let limit = if *smooth { 2000.0 } else { 100.0 };
                on_screen(&[*x, *y])
                    && dx.is_finite()
                    && dy.is_finite()
                    && dx.abs() <= limit
                    && dy.abs() <= limit
                    && valid_modifiers(modifiers)
                    && valid_display(display)
            }
            Self::Move { x, y, display } => on_screen(&[*x, *y]) && valid_display(display),
            Self::MouseDown {
                x,
                y,
                count,
                modifiers,
                display,
                ..
            } => {
                on_screen(&[*x, *y])
                    && (1..=3).contains(count)
                    && valid_modifiers(modifiers)
                    && valid_display(display)
            }
            Self::MouseUp {
                x,
                y,
                modifiers,
                display,
                ..
            } => on_screen(&[*x, *y]) && valid_modifiers(modifiers) && valid_display(display),
            Self::Text { text } => !text.is_empty() && text.len() <= 4000,
            Self::Key { key } | Self::KeyDown { key } | Self::KeyUp { key } => valid_key(key),
        }
    }
}

/// Goes in only while the owner holds control, so it never crosses a bot's own input.
pub async fn input(
    State(a): State<App>,
    Path(id): Path<String>,
    peer: Option<axum::Extension<crate::hooks::Peer>>,
    Json(r): Json<Input>,
) -> ApiResult {
    if !r.valid() {
        return Err(bad("输入无效"));
    }
    if let Some(bot_id) = crate::virtual_browser::bridge::bot_id_of(&id) {
        routes::ensure_personal_bot_exists(&a, bot_id)?;
        a.virtual_browser.touch_owner(bot_id);
        let reply =
            crate::virtual_browser::bridge::handle_input(&a.virtual_browser, bot_id, json!(r))
                .await
                .map_err(|msg| {
                    if msg.contains("takeover") || msg.contains("held") {
                        conflict("先接管这台电脑，再操作。")
                    } else {
                        bad(msg)
                    }
                })?;
        return Ok(Json(reply));
    }
    target(&a, &id, peer.as_ref().map(|peer| &peer.0))?;
    let control = a.computers.control(&a, &id).map_err(bad)?;
    let changed = control.held.subscribe();
    let _turn = control.turn.lock().await;
    let held = *control.held.borrow();
    let returning = matches!(
        *control.looked.lock().unwrap(),
        Some(ScreenLease::Returning(_))
    );
    if !held || returning || changed.has_changed().unwrap_or(true) {
        return Err(conflict("先接管这台电脑，再操作。"));
    }
    let payload = json!(r);
    if id != LOCAL {
        if let Some(channel) = a.computers.direct_control(&id) {
            match channel.input(payload.clone()).await {
                Ok(Ok(())) => return Ok(Json(json!({"ok":true}))),
                Ok(Err((400, msg))) => return Err(bad(msg)),
                Ok(Err((409, _))) => {
                    if channel.is_closed() {
                        a.computers.clear_direct_control(&id);
                    }
                }
                Ok(Err((status, msg))) => {
                    let code =
                        StatusCode::from_u16(status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
                    return Err(ApiError(code, msg));
                }
                Err(_) => {
                    if channel.is_closed() {
                        a.computers.clear_direct_control(&id);
                    }
                }
            }
        }
    }
    helper(&a, &id, "input", payload).await?;
    Ok(Json(json!({"ok":true})))
}

fn fallback_displays() -> Value {
    json!({
        "displays": [{
            "id": "main",
            "name": "Main Display",
            "width": 0,
            "height": 0,
            "main": true
        }]
    })
}

/// Enumerates connected displays on the target computer (with safe single-display fallback
/// for helpers that do not implement `displays` yet).
pub async fn displays(
    State(a): State<App>,
    Path(id): Path<String>,
    peer: Option<axum::Extension<crate::hooks::Peer>>,
) -> ApiResult {
    target(&a, &id, peer.as_ref().map(|peer| &peer.0))?;
    let unavailable = |message: String| ApiError(StatusCode::SERVICE_UNAVAILABLE, message);
    let reply = tokio::time::timeout(
        Duration::from_secs(SECONDS),
        a.computers.run(&id, "displays", json!({})),
    )
    .await
    .map_err(|_| unavailable("电脑操作超时了。".into()))?
    .map_err(unavailable)?;
    if reply["isError"] == true {
        return Ok(Json(fallback_displays()));
    }
    let parsed = text_of(&reply)
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(|v| v["displays"].is_array());
    Ok(Json(parsed.unwrap_or_else(fallback_displays)))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClipboardAsk {
    action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

/// Owner-only clipboard read/write (UTF-8 <= 1 MiB). Writing requires active human takeover.
pub async fn clipboard(
    State(a): State<App>,
    Path(id): Path<String>,
    peer: Option<axum::Extension<crate::hooks::Peer>>,
    Json(r): Json<ClipboardAsk>,
) -> ApiResult {
    match r.action.as_str() {
        "read" => {
            if r.text.is_some() {
                return Err(bad("输入无效"));
            }
        }
        "write" => {
            let Some(text) = &r.text else {
                return Err(bad("输入无效"));
            };
            if text.len() > MAX_CLIPBOARD_BYTES {
                return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE, "附件过大".into()));
            }
        }
        _ => return Err(bad("输入无效")),
    }
    target(&a, &id, peer.as_ref().map(|peer| &peer.0))?;
    if r.action == "write" {
        let control = a.computers.control(&a, &id).map_err(bad)?;
        let changed = control.held.subscribe();
        let _turn = control.turn.lock().await;
        let held = *control.held.borrow();
        let returning = matches!(
            *control.looked.lock().unwrap(),
            Some(ScreenLease::Returning(_))
        );
        if !held || returning || changed.has_changed().unwrap_or(true) {
            return Err(conflict("先接管这台电脑，再操作。"));
        }
        helper(&a, &id, "clipboard", json!(r)).await?;
        return Ok(Json(json!({"ok":true})));
    }
    let reply = helper(&a, &id, "clipboard", json!(r)).await?;
    let parsed = text_of(&reply)
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .unwrap_or_else(|| json!({"text": text_of(&reply).unwrap_or("")}));
    Ok(Json(parsed))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PowerAsk {
    action: String,
}

/// Owner-only display wake or workstation lock.
pub async fn power(
    State(a): State<App>,
    Path(id): Path<String>,
    peer: Option<axum::Extension<crate::hooks::Peer>>,
    Json(r): Json<PowerAsk>,
) -> ApiResult {
    if !matches!(r.action.as_str(), "wake" | "lock") {
        return Err(bad("输入无效"));
    }
    target(&a, &id, peer.as_ref().map(|peer| &peer.0))?;
    helper(&a, &id, "power", json!(r)).await?;
    Ok(Json(json!({"ok":true})))
}

/// Owner-only chunked file transfer into `~/Desktop` or `~/Downloads`.
pub async fn files_route(
    State(a): State<App>,
    Path(id): Path<String>,
    peer: Option<axum::Extension<crate::hooks::Peer>>,
    Json(body): Json<Value>,
) -> ApiResult {
    // Validate request shape before forwarding.
    let _: files::FileRequest =
        serde_json::from_value(body.clone()).map_err(|_| bad("输入无效"))?;
    file_target(&a, &id, peer.as_ref().map(|peer| &peer.0))?;
    if id == LOCAL {
        let out = files::handle_json(body).await.map_err(bad)?;
        return Ok(Json(out));
    }
    let reply = helper(&a, &id, "files", body).await?;
    let parsed = text_of(&reply)
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .ok_or_else(|| bad("无法读取电脑操作助手的回复。"))?;
    Ok(Json(parsed))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PingAsk {
    #[serde(default)]
    ts: u64,
}

/// Fast zero-DB RTT echo for remote control latency HUD.
pub async fn ping(
    State(a): State<App>,
    Path(id): Path<String>,
    peer: Option<axum::Extension<crate::hooks::Peer>>,
    Json(r): Json<PingAsk>,
) -> ApiResult {
    if let Some(bot_id) = crate::virtual_browser::bridge::bot_id_of(&id) {
        routes::ensure_personal_bot_exists(&a, bot_id)?;
    } else {
        target(&a, &id, peer.as_ref().map(|peer| &peer.0))?;
    }
    if id != LOCAL {
        if let Some(channel) = a.computers.direct_control(&id) {
            if let Ok(pong) = channel.ping(r.ts).await {
                return Ok(Json(pong));
            }
            if channel.is_closed() {
                a.computers.clear_direct_control(&id);
            }
        }
    }
    let server_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Ok(Json(json!({"ts": r.ts, "server_ms": server_ms})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserAsk {
    action: String,
    #[serde(default)]
    url: Option<String>,
}

/// Owner-only virtual browser controls (`navigate`, `back`, `forward`, `reload`, `close`, `status`)
/// for `POST /api/computers/virtual:<bot_id>/browser`.
pub async fn browser(
    State(a): State<App>,
    Path(id): Path<String>,
    Json(r): Json<BrowserAsk>,
) -> ApiResult {
    let Some(bot_id) = crate::virtual_browser::bridge::bot_id_of(&id) else {
        return Err(bad("不支持的电脑操作。"));
    };
    routes::ensure_personal_bot_exists(&a, bot_id)?;
    match r.action.as_str() {
        "navigate" => {
            if r.url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none()
            {
                return Err(bad("输入无效"));
            }
        }
        "back" | "forward" | "reload" | "close" | "status" => {
            if r.url.is_some() {
                return Err(bad("输入无效"));
            }
        }
        _ => return Err(bad("输入无效")),
    }
    let reply = crate::virtual_browser::bridge::handle_browser(
        &a.virtual_browser,
        bot_id,
        &r.action,
        r.url.as_deref(),
    )
    .await
    .map_err(|err| match err {
        crate::virtual_browser::SurfaceError::TakeoverRequired => {
            conflict("先接管这台电脑，再操作。")
        }
        other => bad(other.to_string()),
    })?;
    if r.action != "status" {
        a.sync.bump_chat(bot_id);
    }
    Ok(Json(reply))
}
