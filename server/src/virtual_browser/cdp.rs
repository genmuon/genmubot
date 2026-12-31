//! Async Chrome DevTools Protocol client over a private pipe or WebSocket.
//!
//! Supports flat-session multiplexing (`sessionId` per isolated `BrowserContext` / target),
//! normalized `0.0..=1.0` input dispatch mapped to a `1280x800` viewport, SHA-256 screenshot
//! deduplication matching Genmubot's Remote Screen protocol, compact DOM snapshots for LLM web
//! tools, and per-`BrowserContext` cookie export/restore.

use super::types::{SurfaceButton, SurfaceInput};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, oneshot, watch, Semaphore};
use tokio::task::AbortHandle;
use tokio_tungstenite::tungstenite::Message;

pub const DEFAULT_VIEWPORT_WIDTH: u32 = 1280;
pub const DEFAULT_VIEWPORT_HEIGHT: u32 = 800;
pub const DEFAULT_JPEG_QUALITY: u8 = 75;
pub const DEFAULT_CDP_TIMEOUT: Duration = Duration::from_secs(30);
const DNS_LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_INFLIGHT_FETCH_EVENTS: usize = 64;
/// Matches Genmubot's Remote Screen mark length (`server/src/computer/screen.rs`).
pub const SCREENSHOT_MARK_LEN: usize = 16;
/// The viewer sends a smooth scroll in steps of four points.
const SMOOTH_SCROLL_PIXELS: f64 = 4.0;
const SCROLL_PIXELS_PER_LINE: f64 = 40.0;
/// How long a page dialog waits for an answer before it is cancelled. Its texts say a minute.
pub const DIALOG_WAIT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 60 });
const MAX_DIALOG_CHARS: usize = 2000;

/// A page's `alert`, `confirm`, `prompt` or `beforeunload` question. In a headless browser nobody
/// sees it, and the page stands still until it is answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageDialog {
    kind: String,
    pub message: String,
    default_text: String,
    opened: Instant,
}

impl PageDialog {
    fn new(event: &Value) -> Self {
        let text = |key: &str| {
            let text = event[key].as_str().unwrap_or_default();
            text.chars().take(MAX_DIALOG_CHARS).collect::<String>()
        };
        let mut message = text("message");
        // Chrome words this question itself and sends none.
        if message.is_empty() && event["type"] == "beforeunload" {
            message = "Leave site? Changes you made may not be saved.".into();
        }
        Self {
            kind: text("type"),
            message,
            default_text: text("defaultPrompt"),
            opened: Instant::now(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CdpError {
    Connect(String),
    Closed,
    Timeout(String),
    Protocol {
        code: i64,
        message: String,
    },
    InvalidInput(String),
    Navigation(String),
    InvalidResponse(String),
    /// The page is waiting on a dialog, so the command cannot finish until it is answered.
    Dialog(PageDialog),
}

impl std::fmt::Display for CdpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect(msg) => write!(f, "CDP connect failed: {msg}"),
            Self::Closed => write!(f, "CDP WebSocket connection closed"),
            Self::Timeout(method) => write!(f, "CDP command timed out: {method}"),
            Self::Protocol { code, message } => write!(f, "CDP error {code}: {message}"),
            Self::InvalidInput(msg) => write!(f, "invalid surface input: {msg}"),
            Self::Navigation(msg) => write!(f, "navigation failed: {msg}"),
            Self::InvalidResponse(msg) => write!(f, "unexpected CDP response: {msg}"),
            Self::Dialog(dialog) => {
                write!(
                    f,
                    "the page waits on its {} dialog: {:?}. Answer it with browser_type, dialog \"ok\" or \"cancel\"",
                    dialog.kind, dialog.message
                )?;
                if dialog.kind == "prompt" {
                    write!(f, "; text replaces its {:?}", dialog.default_text)?;
                }
                f.write_str(". After a minute it is cancelled.")
            }
        }
    }
}

impl std::error::Error for CdpError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width: DEFAULT_VIEWPORT_WIDTH,
            height: DEFAULT_VIEWPORT_HEIGHT,
        }
    }
}

impl Viewport {
    /// Maps normalized `0.0..=1.0` coordinates into viewport CSS pixels.
    pub fn map_normalized(self, x: f64, y: f64) -> (f64, f64) {
        (
            (x * f64::from(self.width)).clamp(0.0, f64::from(self.width)),
            (y * f64::from(self.height)).clamp(0.0, f64::from(self.height)),
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageInfo {
    pub url: String,
    pub title: String,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenshotResult {
    pub mark: String,
    pub jpeg_base64: Option<String>,
    pub page_info: PageInfo,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InteractiveElement {
    pub tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_type: Option<String>,
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DomSummary {
    pub url: String,
    pub title: String,
    pub text: String,
    pub interactive: Vec<InteractiveElement>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BotStorageSnapshot {
    #[serde(default)]
    pub cookies: Vec<Value>,
    #[serde(default)]
    pub saved_at_ms: u64,
}

/// Computes the 16-hex-char SHA-256 deduplication mark matching Genmubot's Remote Screen protocol.
pub fn compute_screenshot_mark(jpeg_base64: &str) -> String {
    let digest = Sha256::digest(jpeg_base64.as_bytes());
    let mut hex = String::with_capacity(SCREENSHOT_MARK_LEN);
    for byte in digest.iter().take(SCREENSHOT_MARK_LEN / 2) {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn unbracket_host(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host)
}

fn is_blocked_hostname(host: &str) -> bool {
    let d = unbracket_host(host)
        .trim_end_matches('.')
        .to_ascii_lowercase();
    d.is_empty()
        || d == "localhost"
        || d.ends_with(".localhost")
        || d.ends_with(".local")
        || d.ends_with(".internal")
        || d.ends_with(".home.arpa")
}

/// Validates a navigation target URL: `about:blank`, or `http(s)` to a public host. Loopback,
/// private, link-local and CGNAT addresses are refused so a Bot cannot read the local API or LAN.
pub fn validate_navigation_url(url: &str) -> Result<(), CdpError> {
    let trimmed = url.trim();
    if trimmed == "about:blank" {
        return Ok(());
    }
    let reject = |why: &str| Err(CdpError::InvalidInput(format!("{why}: {trimmed}")));
    let Ok(parsed) = reqwest::Url::parse(trimmed) else {
        return reject("invalid URL");
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return reject("unsupported URL scheme (only http/https/about:blank allowed)");
    }
    let Some(host) = parsed.host_str() else {
        return reject("local and private network addresses are not allowed");
    };
    let unbracketed = unbracket_host(host);
    let private = if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        !public_ip(ip)
    } else {
        is_blocked_hostname(unbracketed)
    };
    if private {
        return Err(CdpError::InvalidInput(
            "This isolated browser cannot reach local or private addresses. Use the project's existing hosted preview or view it on the computer running the project.".into(),
        ));
    }
    Ok(())
}

pub fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || a == 0
                || (a == 100 && (64..128).contains(&b))
                || fake_ip(ip)
                || a >= 240)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public_ip(v4.into());
            }
            let seg = v6.segments();
            let first = seg[0];
            // Block IPv4-compatible IPv6 (::/96), NAT64 (64:ff9b::/96, 64:ff9b:1::/48),
            // and SIIT IPv4-translated (::ffff:0:0:0/96) prefixes alongside local/multicast ranges.
            let is_ipv4_compat = seg[..6] == [0, 0, 0, 0, 0, 0];
            let is_nat64 = (seg[0] == 0x0064
                && seg[1] == 0xff9b
                && seg[2] == 0
                && seg[3] == 0
                && seg[4] == 0
                && seg[5] == 0)
                || (seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2] == 0x0001);
            let is_siit = seg[..6] == [0, 0, 0, 0, 0xffff, 0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || is_ipv4_compat
                || is_nat64
                || is_siit
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80
                || (first & 0xffc0) == 0xfec0)
        }
    }
}

/// Where proxy apps point every host name in fake-IP mode (198.18.0.0/15). Never public.
fn fake_ip(ip: IpAddr) -> bool {
    matches!(ip.to_canonical(), IpAddr::V4(v4) if matches!(v4.octets(), [198, 18..=19, ..]))
}

/// Resolves `(host, port)` with a bounded timeout and fails closed unless every resolved IP is
/// publicly routable according to [`public_ip`].
pub async fn resolve_public_addrs(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    if port == 0 {
        return Err("port 0 is not allowed".into());
    }
    let unbracketed = unbracket_host(host.trim());
    if unbracketed.is_empty()
        || unbracketed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err("invalid host".into());
    }
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        if !public_ip(ip) {
            return Err("local and private network addresses are not allowed".into());
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    if is_blocked_hostname(unbracketed) {
        return Err("local and private network addresses are not allowed".into());
    }
    let addrs = tokio::time::timeout(
        DNS_LOOKUP_TIMEOUT,
        tokio::net::lookup_host((unbracketed, port)),
    )
    .await
    .map_err(|_| "DNS lookup timed out".to_string())?
    .map_err(|_| "DNS lookup failed".to_string())?;
    all_public(addrs.collect())
}

/// What a host name came to, refused unless every address is public.
fn all_public(resolved: Vec<SocketAddr>) -> Result<Vec<SocketAddr>, String> {
    if resolved.is_empty() {
        return Err("DNS lookup returned no addresses".into());
    }
    if resolved.iter().any(|addr| fake_ip(addr.ip())) {
        return Err("a VPN or proxy app on this computer answers DNS with placeholder (fake-IP) addresses, so the site cannot be checked; exclude Genmubot in that app or turn off its fake-IP DNS".into());
    }
    if resolved.iter().any(|addr| !public_ip(addr.ip())) {
        return Err("local and private network addresses are not allowed".into());
    }
    Ok(resolved)
}

/// Validates a navigation target URL syntactically and via bounded fail-closed DNS resolution.
pub async fn validate_navigation_target(url: &str) -> Result<(), CdpError> {
    validate_navigation_url(url)?;
    let trimmed = url.trim();
    if trimmed == "about:blank" {
        return Ok(());
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| CdpError::InvalidInput(format!("invalid URL: {trimmed}")))?;
    let (Some(host), Some(port)) = (parsed.host_str(), parsed.port_or_known_default()) else {
        return Err(CdpError::InvalidInput(format!(
            "local and private network addresses are not allowed: {trimmed}"
        )));
    };
    resolve_public_addrs(host, port)
        .await
        .map(|_| ())
        .map_err(|reason| CdpError::InvalidInput(format!("{reason}: {trimmed}")))
}

async fn is_fetch_request_allowed(url: &str, resource_type: &str) -> bool {
    let trimmed = url.trim();
    if trimmed == "about:blank" {
        return true;
    }
    let Ok(parsed) = reqwest::Url::parse(trimmed) else {
        return false;
    };
    match parsed.scheme() {
        "http" | "https" => validate_navigation_target(trimmed).await.is_ok(),
        "data" | "blob" => matches!(resource_type, "Image" | "Font" | "Stylesheet" | "Media"),
        _ => false,
    }
}

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, CdpError>>>>>;

struct PendingCleanup {
    id: u64,
    pending: PendingMap,
}

impl Drop for PendingCleanup {
    fn drop(&mut self) {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}

#[derive(Clone)]
struct CdpTransport {
    tx: mpsc::UnboundedSender<Message>,
    pending: PendingMap,
    next_id: Arc<AtomicU64>,
    closed: Arc<AtomicBool>,
    timeout: Duration,
    /// The pages, by session, that wait on a dialog.
    dialogs: Arc<watch::Sender<HashMap<String, PageDialog>>>,
}

impl CdpTransport {
    fn note_dialog(&self, event: &Value) {
        let Some(session) = event["sessionId"].as_str() else {
            return;
        };
        match event["method"].as_str() {
            Some("Page.javascriptDialogOpening") => {
                let dialog = PageDialog::new(&event["params"]);
                self.dialogs.send_modify(|open| {
                    open.insert(session.to_owned(), dialog);
                });
            }
            Some("Page.javascriptDialogClosed") => self.forget_dialog(session),
            _ => {}
        }
    }

    fn forget_dialog(&self, session: &str) {
        self.dialogs.send_modify(|open| {
            open.remove(session);
        });
    }

    async fn send(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Result<Value, CdpError> {
        self.send_with_timeout(method, params, session_id, self.timeout)
            .await
    }

    async fn send_with_timeout(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
        timeout: Duration,
    ) -> Result<Value, CdpError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(CdpError::Closed);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, reply_tx);
        let _cleanup = PendingCleanup {
            id,
            pending: self.pending.clone(),
        };

        let mut payload = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        if let Some(sid) = session_id {
            payload["sessionId"] = json!(sid);
        }

        self.tx
            .send(Message::text(payload.to_string()))
            .map_err(|_| CdpError::Closed)?;

        tokio::time::timeout(timeout, reply_rx)
            .await
            .map_err(|_| CdpError::Timeout(method.to_owned()))?
            .map_err(|_| CdpError::Closed)?
    }
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|stopped| *stopped).await;
}

async fn handle_fetch_request_paused(
    transport: CdpTransport,
    sem: Arc<Semaphore>,
    session_id: Option<String>,
    request_id: String,
    url: String,
    resource_type: String,
) {
    let Ok(_permit) = sem.acquire_owned().await else {
        return;
    };
    if is_fetch_request_allowed(&url, &resource_type).await {
        let res = transport
            .send(
                "Fetch.continueRequest",
                json!({ "requestId": request_id }),
                session_id.as_deref(),
            )
            .await;
        if res.is_ok() {
            return;
        }
    }
    let fail_timeout = transport.timeout.min(Duration::from_secs(5));
    let _ = transport
        .send_with_timeout(
            "Fetch.failRequest",
            json!({
                "requestId": request_id,
                "errorReason": "BlockedByClient",
            }),
            session_id.as_deref(),
            fail_timeout,
        )
        .await;
}

/// Multiplexed browser-level CDP WebSocket client.
pub struct CdpClient {
    transport: CdpTransport,
    shutdown_tx: Arc<watch::Sender<bool>>,
    tasks: Mutex<Vec<AbortHandle>>,
}

impl CdpClient {
    pub async fn connect(ws_url: &str) -> Result<Self, CdpError> {
        Self::connect_with_timeout(ws_url, DEFAULT_CDP_TIMEOUT).await
    }

    pub async fn connect_with_timeout(ws_url: &str, timeout: Duration) -> Result<Self, CdpError> {
        let (ws_stream, _) =
            tokio::time::timeout(timeout, tokio_tungstenite::connect_async(ws_url))
                .await
                .map_err(|_| CdpError::Timeout("connect".into()))?
                .map_err(|e| CdpError::Connect(e.to_string()))?;

        let (sink, stream) = ws_stream.split();
        Ok(Self::from_parts(sink, stream, timeout))
    }

    /// Chromium's debugging pipe frames JSON with NUL. Keep the same backpressure,
    /// cancellation and session routing as the WebSocket transport.
    pub(super) fn over_pipe(
        reader: impl tokio::io::AsyncRead + Unpin + Send + 'static,
        writer: impl tokio::io::AsyncWrite + Unpin + Send + 'static,
    ) -> Self {
        use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
        let sink = futures_util::sink::unfold(writer, |mut writer, msg: Message| async move {
            writer.write_all(&msg.into_data()).await?;
            writer.write_all(&[0]).await?;
            writer.flush().await?;
            Ok::<_, std::io::Error>(writer)
        });
        let stream =
            futures_util::stream::unfold(BufReader::new(reader), |mut reader| async move {
                let mut frame = Vec::new();
                let count = (&mut reader)
                    .take(64 * 1024 * 1024 + 1)
                    .read_until(0, &mut frame)
                    .await
                    .ok()?;
                if count == 0 || frame.pop() != Some(0) {
                    return None;
                }
                Some((
                    String::from_utf8(frame).map(|json| Message::Text(json.into())),
                    reader,
                ))
            });
        Self::from_parts(sink, stream, DEFAULT_CDP_TIMEOUT)
    }

    fn from_parts<W, R, E>(sink: W, stream: R, timeout: Duration) -> Self
    where
        W: futures_util::Sink<Message> + Send + 'static,
        W::Error: Send,
        R: futures_util::Stream<Item = Result<Message, E>> + Send + 'static,
        E: Send + 'static,
    {
        let mut ws_sink = Box::pin(sink);
        let mut ws_read = Box::pin(stream);
        let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let shutdown_tx = Arc::new(shutdown_tx);
        let transport = CdpTransport {
            tx,
            pending,
            next_id: Arc::new(AtomicU64::new(1)),
            closed,
            timeout,
            dialogs: Default::default(),
        };

        let writer_closed = transport.closed.clone();
        let writer_pending = transport.pending.clone();
        let writer_shutdown = shutdown_tx.clone();
        let writer_handle = tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if ws_sink.send(msg).await.is_err() {
                    break;
                }
            }
            let _ = ws_sink.close().await;
            writer_closed.store(true, Ordering::SeqCst);
            let _ = writer_shutdown.send(true);
            fail_all_pending(&writer_pending);
        })
        .abort_handle();

        let reader_transport = transport.clone();
        let reader_shutdown_tx = shutdown_tx.clone();
        let fetch_sem = Arc::new(Semaphore::new(MAX_INFLIGHT_FETCH_EVENTS));
        let reader_handle = tokio::spawn(async move {
            while let Some(item) = ws_read.next().await {
                match item {
                    Ok(Message::Text(text)) => {
                        if let Ok(value) = serde_json::from_str::<Value>(text.as_str()) {
                            if let Some(id) = value.get("id").and_then(Value::as_u64) {
                                let waiter = reader_transport
                                    .pending
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(&id);
                                if let Some(tx_reply) = waiter {
                                    let reply = if let Some(err) = value.get("error") {
                                        Err(CdpError::Protocol {
                                            code: err
                                                .get("code")
                                                .and_then(Value::as_i64)
                                                .unwrap_or(-1),
                                            message: err
                                                .get("message")
                                                .and_then(Value::as_str)
                                                .unwrap_or("unknown CDP error")
                                                .to_owned(),
                                        })
                                    } else {
                                        Ok(value.get("result").cloned().unwrap_or(Value::Null))
                                    };
                                    let _ = tx_reply.send(reply);
                                }
                            } else if value.get("method").and_then(Value::as_str)
                                == Some("Fetch.requestPaused")
                            {
                                if let Some(request_id) = value
                                    .get("params")
                                    .and_then(|p| p.get("requestId"))
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_owned)
                                {
                                    let url = value
                                        .get("params")
                                        .and_then(|p| p.get("request"))
                                        .and_then(|r| r.get("url"))
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_owned();
                                    let resource_type = value
                                        .get("params")
                                        .and_then(|p| p.get("resourceType"))
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_owned();
                                    let session_id = value
                                        .get("sessionId")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned);
                                    let fetch_transport = reader_transport.clone();
                                    let sem = fetch_sem.clone();
                                    let mut task_shutdown = shutdown_rx.clone();
                                    tokio::spawn(async move {
                                        tokio::select! {
                                            biased;
                                            _ = wait_for_shutdown(&mut task_shutdown) => {}
                                            _ = handle_fetch_request_paused(
                                                fetch_transport,
                                                sem,
                                                session_id,
                                                request_id,
                                                url,
                                                resource_type,
                                            ) => {}
                                        }
                                    });
                                }
                            } else {
                                reader_transport.note_dialog(&value);
                            }
                        }
                    }
                    Ok(Message::Ping(payload)) => {
                        let _ = reader_transport.tx.send(Message::Pong(payload));
                    }
                    Ok(Message::Close(_)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            reader_transport.closed.store(true, Ordering::SeqCst);
            let _ = reader_shutdown_tx.send(true);
            fail_all_pending(&reader_transport.pending);
        })
        .abort_handle();

        Self {
            transport,
            shutdown_tx,
            tasks: Mutex::new(vec![writer_handle, reader_handle]),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.transport.closed.load(Ordering::SeqCst)
    }

    /// Sends a single CDP JSON-RPC command (browser-level if `session_id` is `None`, or
    /// session-scoped via CDP flat-session multiplexing when `Some`).
    pub async fn send(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Result<Value, CdpError> {
        self.transport.send(method, params, session_id).await
    }

    pub async fn create_browser_context(&self) -> Result<String, CdpError> {
        let res = self
            .send(
                "Target.createBrowserContext",
                json!({ "disposeOnDetach": true }),
                None,
            )
            .await?;
        res.get("browserContextId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| CdpError::InvalidResponse("missing browserContextId".into()))
    }

    pub async fn dispose_browser_context(&self, browser_context_id: &str) -> Result<(), CdpError> {
        self.send(
            "Target.disposeBrowserContext",
            json!({ "browserContextId": browser_context_id }),
            None,
        )
        .await?;
        Ok(())
    }

    pub async fn create_target(
        &self,
        url: &str,
        browser_context_id: &str,
        viewport: Viewport,
    ) -> Result<String, CdpError> {
        let res = self
            .send(
                "Target.createTarget",
                json!({
                    "url": url,
                    "browserContextId": browser_context_id,
                    "width": viewport.width,
                    "height": viewport.height,
                }),
                None,
            )
            .await?;
        res.get("targetId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| CdpError::InvalidResponse("missing targetId".into()))
    }

    pub async fn attach_to_target(&self, target_id: &str) -> Result<String, CdpError> {
        let res = self
            .send(
                "Target.attachToTarget",
                json!({
                    "targetId": target_id,
                    "flatten": true,
                }),
                None,
            )
            .await?;
        res.get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| CdpError::InvalidResponse("missing sessionId".into()))
    }

    pub async fn close_target(&self, target_id: &str) -> Result<(), CdpError> {
        self.send("Target.closeTarget", json!({ "targetId": target_id }), None)
            .await?;
        Ok(())
    }

    pub async fn get_cookies(&self, browser_context_id: &str) -> Result<Vec<Value>, CdpError> {
        let res = self
            .send(
                "Storage.getCookies",
                json!({ "browserContextId": browser_context_id }),
                None,
            )
            .await?;
        Ok(res
            .get("cookies")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    pub async fn set_cookies(
        &self,
        browser_context_id: &str,
        cookies: &[Value],
    ) -> Result<(), CdpError> {
        if cookies.is_empty() {
            return Ok(());
        }
        self.send(
            "Storage.setCookies",
            json!({
                "browserContextId": browser_context_id,
                "cookies": cookies,
            }),
            None,
        )
        .await?;
        Ok(())
    }

    pub fn close(&self) {
        self.transport.closed.store(true, Ordering::SeqCst);
        let _ = self.shutdown_tx.send(true);
        let _ = self.transport.tx.send(Message::Close(None));
        fail_all_pending(&self.transport.pending);
        for handle in self
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            handle.abort();
        }
    }
}

impl Drop for CdpClient {
    fn drop(&mut self) {
        self.close();
    }
}

fn fail_all_pending(pending: &PendingMap) {
    let waiters: Vec<_> = pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, tx)| tx)
        .collect();
    for tx in waiters {
        let _ = tx.send(Err(CdpError::Closed));
    }
}

/// Session-scoped CDP handle bound to a single bot's isolated `BrowserContext` and target page.
pub struct CdpSession {
    client: Arc<CdpClient>,
    browser_context_id: String,
    target_id: String,
    session_id: String,
    viewport: Viewport,
    /// The button the owner holds down, which every move until its release must name.
    held: Mutex<Option<SurfaceButton>>,
}

impl CdpSession {
    pub fn new(
        client: Arc<CdpClient>,
        browser_context_id: String,
        target_id: String,
        session_id: String,
        viewport: Viewport,
    ) -> Self {
        Self {
            client,
            browser_context_id,
            target_id,
            session_id,
            viewport,
            held: Mutex::default(),
        }
    }

    fn hold(&self, button: Option<SurfaceButton>) {
        *self.held.lock().unwrap_or_else(|e| e.into_inner()) = button;
    }

    #[cfg(test)]
    pub fn browser_context_id(&self) -> &str {
        &self.browser_context_id
    }

    #[cfg(test)]
    pub fn target_id(&self) -> &str {
        &self.target_id
    }

    /// Sends one command for the page, which a dialog that is open or opens meanwhile ends.
    async fn send(&self, method: &str, params: Value) -> Result<Value, CdpError> {
        let mut dialogs = self.client.transport.dialogs.subscribe();
        tokio::select! {
            biased;
            Ok(open) = dialogs.wait_for(|open| open.contains_key(&self.session_id)) => {
                Err(CdpError::Dialog(open[&self.session_id].clone()))
            }
            reply = self.client.send(method, params, Some(&self.session_id)) => reply,
        }
    }

    pub fn dialog(&self) -> Option<PageDialog> {
        let open = self.client.transport.dialogs.borrow();
        open.get(&self.session_id).cloned()
    }

    /// Answers the page's dialog. `text` fills a prompt, which otherwise keeps its own.
    pub async fn answer_dialog(&self, accept: bool, text: Option<String>) -> Result<(), CdpError> {
        let text = text.or_else(|| self.dialog().map(|dialog| dialog.default_text));
        self.client
            .send(
                "Page.handleJavaScriptDialog",
                json!({ "accept": accept, "promptText": text.unwrap_or_default() }),
                Some(&self.session_id),
            )
            .await?;
        Ok(())
    }

    /// Cancels a dialog nobody answered in time, which would keep its page still for good.
    pub async fn cancel_forgotten_dialog(&self) {
        if self
            .dialog()
            .is_some_and(|dialog| dialog.opened.elapsed() >= DIALOG_WAIT)
        {
            // First, so that a dialog the browser no longer has cannot block the page either.
            self.client.transport.forget_dialog(&self.session_id);
            let _ = self.answer_dialog(false, None).await;
        }
    }

    /// Enables Page/Runtime/Fetch domains and configures the canonical `1280x800` viewport.
    pub async fn init_page(&self) -> Result<(), CdpError> {
        self.send("Page.enable", json!({})).await?;
        self.send("Runtime.enable", json!({})).await?;
        self.send(
            "Fetch.enable",
            json!({
                "patterns": [{ "urlPattern": "*" }],
            }),
        )
        .await?;
        self.send(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": self.viewport.width,
                "height": self.viewport.height,
                "deviceScaleFactor": 1,
                "mobile": false,
            }),
        )
        .await?;
        Ok(())
    }

    /// Leaves the page whatever dialog it shows. One that keeps opening them can only be left this
    /// way, because another page of its site would wait for its script to end.
    /// Known limit: once that script itself has asked for such a page, only closing helps.
    async fn reset_to_blank(&self) {
        let page = Some(self.session_id.as_str());
        let mut dialogs = self.client.transport.dialogs.subscribe();
        let left = async {
            let blank = json!({ "url": "about:blank" });
            let _ = self.client.send("Page.navigate", blank, page).await;
            // The script runs on until the blank page has taken over.
            let _ = self.navigation_history().await;
            let _ = dialogs
                .wait_for(|open| !open.contains_key(&self.session_id))
                .await;
        };
        let _ = tokio::time::timeout(Duration::from_secs(3), left).await;
    }

    /// Without a lookup, whose failure would throw away an open page. What a page connects to is
    /// held to public addresses by the proxy.
    async fn ensure_allowed_current_url(&self, url: &str) -> Result<(), CdpError> {
        if let Err(err) = validate_navigation_url(url) {
            self.reset_to_blank().await;
            return Err(err);
        }
        Ok(())
    }

    fn history(res: &Value) -> Result<(usize, &[Value]), CdpError> {
        let idx = res
            .get("currentIndex")
            .and_then(Value::as_i64)
            .ok_or_else(|| CdpError::InvalidResponse("missing currentIndex".into()))?;
        let entries = res
            .get("entries")
            .and_then(Value::as_array)
            .ok_or_else(|| CdpError::InvalidResponse("missing navigation entries".into()))?;
        if idx < 0 || (idx as usize) >= entries.len() {
            return Err(CdpError::InvalidResponse(
                "navigation currentIndex out of range".into(),
            ));
        }
        Ok((idx as usize, entries))
    }

    fn page_at(entries: &[Value], idx: usize) -> PageInfo {
        let current = &entries[idx];
        PageInfo {
            url: current["url"].as_str().unwrap_or_default().to_owned(),
            title: current["title"].as_str().unwrap_or_default().to_owned(),
            can_go_back: idx > 0,
            can_go_forward: idx + 1 < entries.len(),
        }
    }

    /// The browser refuses to tell the history for the moment in which one page takes over from
    /// another. A dialog counts only after that, as those of a page that is left are closed.
    async fn navigation_history(&self) -> Result<Value, CdpError> {
        let page = Some(self.session_id.as_str());
        let mut tries = 0;
        let told = loop {
            let ask = "Page.getNavigationHistory";
            let told = self.client.send(ask, json!({}), page).await;
            if tries == 50 || !matches!(told, Err(CdpError::Protocol { .. })) {
                break told;
            }
            tries += 1;
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        self.dialog()
            .map_or(told, |dialog| Err(CdpError::Dialog(dialog)))
    }

    /// The current page's URL, title, and back/forward history capabilities.
    pub async fn page_info(&self) -> Result<PageInfo, CdpError> {
        let res = self.navigation_history().await?;
        let (idx, entries) = Self::history(&res)?;
        Ok(Self::page_at(entries, idx))
    }

    /// Navigates the isolated page via `Page.navigate`.
    pub async fn navigate(&self, url: &str) -> Result<PageInfo, CdpError> {
        validate_navigation_target(url).await?;
        // As in a browser window, a page can be left while it shows a dialog. Only the one that asks
        // whether to leave is answered first.
        let shown = self.dialog();
        if shown.is_some_and(|dialog| dialog.kind != "beforeunload") {
            self.reset_to_blank().await;
        }
        let res = self.send("Page.navigate", json!({ "url": url })).await?;
        if let Some(err) = res
            .get("errorText")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return Err(CdpError::Navigation(err.to_owned()));
        }
        let mut info = match self.page_info().await {
            Err(err @ CdpError::Dialog(_)) => return Err(err),
            page => page.unwrap_or_default(),
        };
        // The new page may not be in the history yet.
        if info.url.is_empty() || (info.url == "about:blank" && url.trim() != "about:blank") {
            info.url = url.to_owned();
        }
        self.ensure_allowed_current_url(&info.url).await?;
        Ok(info)
    }

    async fn navigate_history(&self, delta: isize) -> Result<PageInfo, CdpError> {
        let res = self.navigation_history().await?;
        let (idx, entries) = Self::history(&res)?;
        let Some(target) = idx.checked_add_signed(delta).and_then(|i| entries.get(i)) else {
            let info = Self::page_at(entries, idx);
            self.ensure_allowed_current_url(&info.url).await?;
            return Ok(info);
        };
        let target_url = target
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default();
        validate_navigation_target(target_url).await?;
        let entry_id = target
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| CdpError::InvalidResponse("missing navigation entry id".into()))?;
        self.send(
            "Page.navigateToHistoryEntry",
            json!({ "entryId": entry_id }),
        )
        .await?;
        let info = self.page_info().await?;
        self.ensure_allowed_current_url(&info.url).await?;
        Ok(info)
    }

    /// Navigates one step back in the page's navigation history after validating the target URL.
    pub async fn go_back(&self) -> Result<PageInfo, CdpError> {
        self.navigate_history(-1).await
    }

    /// Navigates one step forward in the page's navigation history after validating the target URL.
    pub async fn go_forward(&self) -> Result<PageInfo, CdpError> {
        self.navigate_history(1).await
    }

    /// Reloads the current page after validating its URL against SSRF rules.
    pub async fn reload(&self) -> Result<PageInfo, CdpError> {
        let before = self.page_info().await?;
        self.ensure_allowed_current_url(&before.url).await?;
        self.send("Page.reload", json!({})).await?;
        let after = self.page_info().await?;
        self.ensure_allowed_current_url(&after.url).await?;
        Ok(after)
    }

    /// Captures a JPEG screenshot via `Page.captureScreenshot` with SHA-256 mark deduplication.
    ///
    /// Re-validates the page's current URL against `validate_navigation_url` before capturing so
    /// redirects or clicks onto `file://`, `chrome://`, `devtools://`, or private/local addresses
    /// are never exposed. When `seen_mark` equals the computed 16-hex-char SHA-256 mark,
    /// `jpeg_base64` is omitted (`None`) to avoid resending unchanged frames over Remote Screen.
    pub async fn screenshot_jpeg(
        &self,
        seen_mark: Option<&str>,
    ) -> Result<ScreenshotResult, CdpError> {
        let page_info = self.page_info().await?;
        self.ensure_allowed_current_url(&page_info.url).await?;
        let mut res = self
            .send(
                "Page.captureScreenshot",
                json!({
                    "format": "jpeg",
                    "quality": DEFAULT_JPEG_QUALITY,
                }),
            )
            .await?;
        let data = match res.get_mut("data").map(Value::take) {
            Some(Value::String(data)) if !data.is_empty() => data,
            _ => return Err(CdpError::InvalidResponse("missing screenshot data".into())),
        };
        let mark = compute_screenshot_mark(&data);
        let jpeg_base64 = (seen_mark != Some(mark.as_str())).then_some(data);
        Ok(ScreenshotResult {
            mark,
            jpeg_base64,
            page_info,
        })
    }

    /// Dispatches normalized `SurfaceInput` events to the page via CDP Input domain commands. The
    /// caller has checked `valid()`.
    pub async fn dispatch_input(&self, input: &SurfaceInput) -> Result<(), CdpError> {
        match input {
            SurfaceInput::Click {
                x,
                y,
                right,
                button,
                count,
                ..
            } => {
                let (px, py) = self.viewport.map_normalized(*x, *y);
                let resolved = button.unwrap_or(if *right {
                    SurfaceButton::Right
                } else {
                    SurfaceButton::Left
                });
                let (btn_name, buttons) = cdp_mouse_button(resolved);
                self.send(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseMoved",
                        "x": px,
                        "y": py,
                    }),
                )
                .await?;
                self.send(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mousePressed",
                        "x": px,
                        "y": py,
                        "button": btn_name,
                        "buttons": buttons,
                        "clickCount": *count,
                    }),
                )
                .await?;
                self.send(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseReleased",
                        "x": px,
                        "y": py,
                        "button": btn_name,
                        "buttons": 0,
                        "clickCount": *count,
                    }),
                )
                .await?;
            }
            SurfaceInput::Move { x, y, .. } => {
                let (px, py) = self.viewport.map_normalized(*x, *y);
                let held = *self.held.lock().unwrap_or_else(|e| e.into_inner());
                let (btn_name, buttons) = held.map_or(("none", 0), cdp_mouse_button);
                self.send(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseMoved",
                        "x": px,
                        "y": py,
                        "button": btn_name,
                        "buttons": buttons,
                    }),
                )
                .await?;
            }
            SurfaceInput::MouseDown {
                x,
                y,
                button,
                count,
                modifiers,
                ..
            } => {
                let (px, py) = self.viewport.map_normalized(*x, *y);
                let (btn_name, buttons) = cdp_mouse_button(*button);
                let mods = modifier_mask(modifiers);
                self.hold(Some(*button));
                self.send(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseMoved",
                        "x": px,
                        "y": py,
                        "modifiers": mods,
                    }),
                )
                .await?;
                self.send(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mousePressed",
                        "x": px,
                        "y": py,
                        "button": btn_name,
                        "buttons": buttons,
                        "clickCount": *count,
                        "modifiers": mods,
                    }),
                )
                .await?;
            }
            SurfaceInput::MouseUp {
                x,
                y,
                button,
                modifiers,
                ..
            } => {
                let (px, py) = self.viewport.map_normalized(*x, *y);
                let (btn_name, _) = cdp_mouse_button(*button);
                let mods = modifier_mask(modifiers);
                self.hold(None);
                self.send(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseReleased",
                        "x": px,
                        "y": py,
                        "button": btn_name,
                        "buttons": 0,
                        "clickCount": 1,
                        "modifiers": mods,
                    }),
                )
                .await?;
            }
            SurfaceInput::Drag {
                x, y, to_x, to_y, ..
            } => {
                let (px, py) = self.viewport.map_normalized(*x, *y);
                let (end_x, end_y) = self.viewport.map_normalized(*to_x, *to_y);
                self.send(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseMoved",
                        "x": px,
                        "y": py,
                    }),
                )
                .await?;
                self.send(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mousePressed",
                        "x": px,
                        "y": py,
                        "button": "left",
                        "buttons": 1,
                        "clickCount": 1,
                    }),
                )
                .await?;
                self.send(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseMoved",
                        "x": end_x,
                        "y": end_y,
                        "button": "left",
                        "buttons": 1,
                    }),
                )
                .await?;
                self.send(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseReleased",
                        "x": end_x,
                        "y": end_y,
                        "button": "left",
                        "buttons": 0,
                        "clickCount": 1,
                    }),
                )
                .await?;
            }
            SurfaceInput::Scroll {
                x,
                y,
                dx,
                dy,
                smooth,
                modifiers,
                ..
            } => {
                let (px, py) = self.viewport.map_normalized(*x, *y);
                // Positive is up and left for a wheel, down and right for the browser.
                let pixels = if *smooth {
                    -SMOOTH_SCROLL_PIXELS
                } else {
                    -SCROLL_PIXELS_PER_LINE
                };
                let mods = modifier_mask(modifiers);
                self.send(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseWheel",
                        "x": px,
                        "y": py,
                        "deltaX": dx * pixels,
                        "deltaY": dy * pixels,
                        "modifiers": mods,
                    }),
                )
                .await?;
            }
            SurfaceInput::Text { text } => {
                self.send("Input.insertText", json!({ "text": text }))
                    .await?;
            }
            SurfaceInput::Key { key } => {
                let spec = parse_key_spec(key);
                self.dispatch_key_down(&spec).await?;
                self.dispatch_key_up(&spec).await?;
            }
            SurfaceInput::KeyDown { key } => {
                let spec = parse_key_spec(key);
                self.dispatch_key_down(&spec).await?;
            }
            SurfaceInput::KeyUp { key } => {
                let spec = parse_key_spec(key);
                self.dispatch_key_up(&spec).await?;
            }
        }
        Ok(())
    }

    async fn dispatch_key_down(&self, spec: &KeySpec) -> Result<(), CdpError> {
        self.send("Input.dispatchKeyEvent", key_down_event(spec))
            .await?;
        Ok(())
    }

    async fn dispatch_key_up(&self, spec: &KeySpec) -> Result<(), CdpError> {
        self.send(
            "Input.dispatchKeyEvent",
            json!({
                "type": "keyUp",
                "key": spec.key,
                "code": spec.code,
                "modifiers": spec.modifiers,
                "windowsVirtualKeyCode": spec.vk_code,
                "nativeVirtualKeyCode": spec.vk_code,
            }),
        )
        .await?;
        Ok(())
    }

    /// Evaluates a compact accessibility/text snapshot script via `Runtime.evaluate` for LLM web
    /// tools, returning visible text and normalized coordinates of interactive controls.
    pub async fn get_dom_summary(&self) -> Result<DomSummary, CdpError> {
        const DOM_SNAPSHOT_JS: &str = r#"(() => {
            const vw = Math.max(window.innerWidth || 1280, 1);
            const vh = Math.max(window.innerHeight || 800, 1);
            const text = (document.body ? document.body.innerText : '')
                .replace(/\s+/g, ' ')
                .trim()
                .slice(0, 8000);
            const selector = 'a[href],button,input,textarea,select,[role="button"],[role="link"]';
            const nodes = Array.from(document.querySelectorAll(selector));
            const interactive = [];
            for (const el of nodes) {
                if (interactive.length >= 100) break;
                const rect = el.getBoundingClientRect();
                if (rect.width <= 0 || rect.height <= 0) continue;
                const cx = (rect.left + rect.width / 2) / vw;
                const cy = (rect.top + rect.height / 2) / vh;
                if (cx < 0 || cx > 1 || cy < 0 || cy > 1) continue;
                const label = (
                    el.getAttribute('aria-label') ||
                    el.innerText ||
                    el.getAttribute('placeholder') ||
                    el.getAttribute('title') ||
                    el.getAttribute('name') ||
                    ''
                ).replace(/\s+/g, ' ').trim().slice(0, 160);
                interactive.push({
                    tag: el.tagName.toLowerCase(),
                    role: el.getAttribute('role') || null,
                    label,
                    href: el.getAttribute('href') || null,
                    input_type: el.getAttribute('type') || null,
                    x: Number(cx.toFixed(4)),
                    y: Number(cy.toFixed(4)),
                });
            }
            return {
                url: String(window.location ? window.location.href : ''),
                title: String(document.title || ''),
                text,
                interactive,
            };
        })()"#;

        let res = self
            .send(
                "Runtime.evaluate",
                json!({
                    "expression": DOM_SNAPSHOT_JS,
                    "returnByValue": true,
                    "awaitPromise": false,
                }),
            )
            .await?;

        if let Some(exc) = res.get("exceptionDetails") {
            let msg = exc
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("Runtime.evaluate threw exception");
            return Err(CdpError::InvalidResponse(msg.to_owned()));
        }

        let value = res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .ok_or_else(|| CdpError::InvalidResponse("missing Runtime.evaluate value".into()))?;
        let summary: DomSummary =
            serde_json::from_value(value).map_err(|e| CdpError::InvalidResponse(e.to_string()))?;
        // Reject any disallowed scheme (file://, chrome://, devtools://, ...) or private redirect.
        self.ensure_allowed_current_url(&summary.url).await?;
        Ok(summary)
    }

    /// Exports cookies from this session's isolated `BrowserContext` for disk persistence.
    pub async fn export_storage(&self) -> Result<BotStorageSnapshot, CdpError> {
        let cookies = self.client.get_cookies(&self.browser_context_id).await?;
        let saved_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Ok(BotStorageSnapshot {
            cookies,
            saved_at_ms,
        })
    }

    /// Restores previously persisted cookies into this session's isolated `BrowserContext`.
    pub async fn restore_storage(&self, snapshot: &BotStorageSnapshot) -> Result<(), CdpError> {
        self.client
            .set_cookies(&self.browser_context_id, &snapshot.cookies)
            .await
    }

    /// Closes this target and disposes its isolated `BrowserContext`.
    pub async fn close(&self) -> Result<(), CdpError> {
        let _ = self.client.close_target(&self.target_id).await;
        self.client
            .dispose_browser_context(&self.browser_context_id)
            .await
    }
}

fn cdp_mouse_button(button: SurfaceButton) -> (&'static str, u32) {
    match button {
        SurfaceButton::Left => ("left", 1),
        SurfaceButton::Right => ("right", 2),
        SurfaceButton::Middle => ("middle", 4),
    }
}

fn modifier_bit(name: &str) -> u32 {
    match name.to_ascii_lowercase().as_str() {
        "alt" | "option" => 1,
        "ctrl" | "control" => 2,
        "meta" | "cmd" | "command" | "super" | "win" => 4,
        "shift" => 8,
        _ => 0,
    }
}

fn modifier_mask(modifiers: &[String]) -> u32 {
    modifiers
        .iter()
        .fold(0, |acc, m| acc | modifier_bit(m.trim()))
}

#[derive(Debug, PartialEq, Eq)]
pub struct KeySpec {
    pub key: String,
    pub code: String,
    pub vk_code: u32,
    pub modifiers: u32,
    pub text: Option<String>,
}

fn key_down_event(spec: &KeySpec) -> Value {
    // Only "keyDown" goes on to the key press that types the text or submits the form.
    let mut down = json!({
        "type": if spec.text.is_some() { "keyDown" } else { "rawKeyDown" },
        "key": spec.key,
        "code": spec.code,
        "modifiers": spec.modifiers,
        "windowsVirtualKeyCode": spec.vk_code,
        "nativeVirtualKeyCode": spec.vk_code,
    });
    if let Some(ref text) = spec.text {
        down["text"] = json!(text);
        down["unmodifiedText"] = json!(text);
    }
    // The system, not the page, turns a real cmd+a into this; a sent key has to name it.
    if spec.modifiers == 4 && spec.key.eq_ignore_ascii_case("a") {
        down["commands"] = json!(["selectAll"]);
    }
    down
}

pub fn parse_key_spec(raw: &str) -> KeySpec {
    let mut modifiers: u32 = 0;
    let parts: Vec<&str> = raw
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let main = if parts.len() > 1 {
        for &m in &parts[..parts.len() - 1] {
            modifiers |= modifier_bit(m);
        }
        parts[parts.len() - 1]
    } else {
        raw.trim()
    };

    let lower = main.to_ascii_lowercase();
    let shifted = (modifiers & 8) != 0;
    let text_allowed = modifiers == 0 || modifiers == 8;
    let punct = |unshifted: &str, shifted_str: &str, code: &str, vk_code: u32| {
        let key = if shifted { shifted_str } else { unshifted };
        KeySpec {
            key: key.into(),
            code: code.into(),
            vk_code,
            modifiers,
            text: text_allowed.then(|| key.into()),
        }
    };

    match lower.as_str() {
        "enter" | "return" => KeySpec {
            key: "Enter".into(),
            code: "Enter".into(),
            vk_code: 13,
            modifiers,
            text: text_allowed.then(|| "\r".into()),
        },
        "tab" => KeySpec {
            key: "Tab".into(),
            code: "Tab".into(),
            vk_code: 9,
            modifiers,
            text: None,
        },
        "escape" | "esc" => KeySpec {
            key: "Escape".into(),
            code: "Escape".into(),
            vk_code: 27,
            modifiers,
            text: None,
        },
        "delete" | "backspace" => KeySpec {
            key: "Backspace".into(),
            code: "Backspace".into(),
            vk_code: 8,
            modifiers,
            text: None,
        },
        "del" | "forwarddelete" => KeySpec {
            key: "Delete".into(),
            code: "Delete".into(),
            vk_code: 46,
            modifiers,
            text: None,
        },
        "space" | " " => KeySpec {
            key: " ".into(),
            code: "Space".into(),
            vk_code: 32,
            modifiers,
            text: text_allowed.then(|| " ".into()),
        },
        "arrowup" | "up" => KeySpec {
            key: "ArrowUp".into(),
            code: "ArrowUp".into(),
            vk_code: 38,
            modifiers,
            text: None,
        },
        "arrowdown" | "down" => KeySpec {
            key: "ArrowDown".into(),
            code: "ArrowDown".into(),
            vk_code: 40,
            modifiers,
            text: None,
        },
        "arrowleft" | "left" => KeySpec {
            key: "ArrowLeft".into(),
            code: "ArrowLeft".into(),
            vk_code: 37,
            modifiers,
            text: None,
        },
        "arrowright" | "right" => KeySpec {
            key: "ArrowRight".into(),
            code: "ArrowRight".into(),
            vk_code: 39,
            modifiers,
            text: None,
        },
        "home" => KeySpec {
            key: "Home".into(),
            code: "Home".into(),
            vk_code: 36,
            modifiers,
            text: None,
        },
        "end" => KeySpec {
            key: "End".into(),
            code: "End".into(),
            vk_code: 35,
            modifiers,
            text: None,
        },
        "page_up" | "pageup" => KeySpec {
            key: "PageUp".into(),
            code: "PageUp".into(),
            vk_code: 33,
            modifiers,
            text: None,
        },
        "page_down" | "pagedown" => KeySpec {
            key: "PageDown".into(),
            code: "PageDown".into(),
            vk_code: 34,
            modifiers,
            text: None,
        },
        "comma" | "," => punct(",", "<", "Comma", 188),
        "period" | "." => punct(".", ">", "Period", 190),
        "slash" | "/" => punct("/", "?", "Slash", 191),
        "backslash" | "\\" => punct("\\", "|", "Backslash", 220),
        "minus" | "-" => punct("-", "_", "Minus", 189),
        "equal" | "=" => punct("=", "+", "Equal", 187),
        "leftbracket" | "[" => punct("[", "{", "BracketLeft", 219),
        "rightbracket" | "]" => punct("]", "}", "BracketRight", 221),
        "semicolon" | ";" => punct(";", ":", "Semicolon", 186),
        "quote" | "'" => punct("'", "\"", "Quote", 222),
        "grave" | "`" => punct("`", "~", "Backquote", 192),
        other => {
            if let Some(num) = other.strip_prefix('f').and_then(|s| s.parse::<u32>().ok()) {
                if (1..=12).contains(&num) {
                    let name = format!("F{num}");
                    return KeySpec {
                        key: name.clone(),
                        code: name,
                        vk_code: 111 + num,
                        modifiers,
                        text: None,
                    };
                }
            }
            let mut chars = main.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                let vk = if ch.is_ascii_alphanumeric() {
                    u32::from(ch.to_ascii_uppercase() as u8)
                } else {
                    0
                };
                let code = if ch.is_ascii_alphabetic() {
                    format!("Key{}", ch.to_ascii_uppercase())
                } else if ch.is_ascii_digit() {
                    format!("Digit{ch}")
                } else {
                    main.to_owned()
                };
                let key = if modifiers == 8 {
                    main.to_ascii_uppercase()
                } else {
                    main.to_owned()
                };
                let text = text_allowed.then(|| key.clone());
                KeySpec {
                    key,
                    code,
                    vk_code: vk,
                    modifiers,
                    text,
                }
            } else {
                KeySpec {
                    key: main.to_owned(),
                    code: main.to_owned(),
                    vk_code: 0,
                    modifiers,
                    text: None,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_preview_points_to_the_originating_computer_or_hosted_preview() {
        for host in ["localhost", "127.0.0.1", "[::1]"] {
            let url = format!("http://{host}:3000/demo");
            let reason = validate_navigation_url(&url).unwrap_err().to_string();
            assert!(reason.contains("hosted preview"));
            assert!(reason.contains("computer running the project"));
        }
    }

    #[test]
    fn navigation_refuses_local_and_private_hosts() {
        for ok in ["about:blank", "https://example.com/a", "http://8.8.8.8/"] {
            assert!(validate_navigation_url(ok).is_ok(), "{ok}");
        }
        for bad in [
            "file:///etc/passwd",
            "chrome://settings",
            "devtools://devtools/bundled/inspector.html",
            "http://127.0.0.1:4317/api/bots",
            "http://localhost:4317/",
            "http://app.localhost/",
            "http://printer.local/",
            "http://metadata.google.internal/",
            "http://[::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://192.168.1.250/",
            "http://10.0.0.1/",
            "http://169.254.169.254/latest/meta-data",
            "http://100.100.1.1/",
            "http://0.0.0.0:4317/",
            "http://[fd00::1]/",
            "http://[::127.0.0.1]/",
            "http://[64:ff9b::127.0.0.1]/",
            "http://[::ffff:0:127.0.0.1]/",
            "http://[fec0::1]/",
            "http://[ff02::1]/",
            "http://198.18.0.1/",
            "http://224.0.0.1/",
            "http://240.0.0.1/",
        ] {
            assert!(validate_navigation_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn public_ip_rejects_private_special_and_embedded_ipv4_ranges() {
        for allowed in [
            "8.8.8.8",
            "1.1.1.1",
            "93.184.216.34",
            "198.20.0.1",
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
            "::ffff:8.8.8.8",
        ] {
            let ip: IpAddr = allowed.parse().unwrap();
            assert!(public_ip(ip), "expected public IP: {allowed}");
        }
        for blocked in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.255.254",
            "224.0.0.1",
            "239.255.255.255",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::127.0.0.1",
            "::8.8.8.8",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:0:127.0.0.1",
            "::ffff:0:8.8.8.8",
            "64:ff9b::127.0.0.1",
            "64:ff9b::169.254.169.254",
            "64:ff9b::8.8.8.8",
            "64:ff9b:1::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "fec0::1",
            "feff::1",
            "ff00::1",
            "ff02::1",
        ] {
            let ip: IpAddr = blocked.parse().unwrap();
            assert!(
                !public_ip(ip),
                "expected non-public IP to be blocked: {blocked}"
            );
        }
    }

    #[test]
    fn a_host_name_with_a_placeholder_address_is_refused_with_the_reason() {
        let said = |ips: &[&str]| {
            let at = |ip: &&str| SocketAddr::new(ip.parse().unwrap(), 443);
            all_public(ips.iter().map(at).collect())
        };
        assert_eq!(said(&["8.8.8.8", "1.1.1.1"]).unwrap().len(), 2);
        assert!(said(&["fd00::1", "198.18.0.5"])
            .unwrap_err()
            .contains("fake-IP"));
        assert!(said(&["8.8.8.8", "10.0.0.1"])
            .unwrap_err()
            .contains("private"));
    }

    #[tokio::test]
    async fn validate_navigation_target_fails_closed_on_dns_errors_and_private_ips() {
        assert!(validate_navigation_target("about:blank").await.is_ok());
        assert!(validate_navigation_target("https://8.8.8.8/").await.is_ok());
        for bad in [
            "https://definitely-does-not-exist.invalid/",
            "http://127.0.0.1:4317/api/bots",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::ffff:127.0.0.1]/",
            "http://[64:ff9b::127.0.0.1]/",
            "http://[::ffff:0:127.0.0.1]/",
            "file:///etc/passwd",
        ] {
            let err = validate_navigation_target(bad).await.unwrap_err();
            assert!(
                matches!(err, CdpError::InvalidInput(_)),
                "expected InvalidInput for {bad}, got {err:?}"
            );
        }
    }

    #[tokio::test]
    async fn cdp_client_handles_fetch_request_paused_without_blocking_commands() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let decisions = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let decisions_srv = decisions.clone();

        let srv = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let (mut sink, mut read) = ws.split();

            // Push a batch of Fetch.requestPaused events covering blocked and allowed URLs.
            for (req_id, url, rtype) in [
                ("req-file", "file:///etc/passwd", "Document"),
                ("req-chrome", "chrome://settings", "Document"),
                (
                    "req-devtools",
                    "devtools://devtools/bundled/inspector.html",
                    "Document",
                ),
                ("req-local", "http://127.0.0.1:4317/api/bots", "XHR"),
                (
                    "req-data-doc",
                    "data:text/html,<script>alert(1)</script>",
                    "Document",
                ),
                ("req-data-img", "data:image/png;base64,AA==", "Image"),
                ("req-blank", "about:blank", "Document"),
                ("req-public", "https://8.8.8.8/ok", "Document"),
            ] {
                let ev = json!({
                    "method": "Fetch.requestPaused",
                    "sessionId": "s-1",
                    "params": {
                        "requestId": req_id,
                        "request": { "url": url },
                        "resourceType": rtype,
                    }
                });
                sink.send(Message::text(ev.to_string())).await.unwrap();
            }

            while let Some(Ok(msg)) = read.next().await {
                let Message::Text(text) = msg else {
                    continue;
                };
                let req: Value = serde_json::from_str(text.as_str()).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap().to_owned();
                if method == "Fetch.failRequest" || method == "Fetch.continueRequest" {
                    let req_id = req["params"]["requestId"].as_str().unwrap().to_owned();
                    decisions_srv.lock().unwrap().insert(req_id, method);
                }
                let reply = json!({ "id": id, "result": { "ok": true } });
                if sink.send(Message::text(reply.to_string())).await.is_err() {
                    break;
                }
            }
        });

        let client = CdpClient::connect(&format!("ws://{addr}/devtools/browser/test"))
            .await
            .unwrap();

        // Regular request-response commands must work concurrently with Fetch event handling.
        let ping = client
            .send(
                "Runtime.evaluate",
                json!({ "expression": "1+1" }),
                Some("s-1"),
            )
            .await
            .unwrap();
        assert_eq!(ping["ok"], true);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while decisions.lock().unwrap().len() < 8 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let map = decisions.lock().unwrap().clone();
        assert_eq!(
            map.get("req-file").map(String::as_str),
            Some("Fetch.failRequest")
        );
        assert_eq!(
            map.get("req-chrome").map(String::as_str),
            Some("Fetch.failRequest")
        );
        assert_eq!(
            map.get("req-devtools").map(String::as_str),
            Some("Fetch.failRequest")
        );
        assert_eq!(
            map.get("req-local").map(String::as_str),
            Some("Fetch.failRequest")
        );
        assert_eq!(
            map.get("req-data-doc").map(String::as_str),
            Some("Fetch.failRequest")
        );
        assert_eq!(
            map.get("req-data-img").map(String::as_str),
            Some("Fetch.continueRequest")
        );
        assert_eq!(
            map.get("req-blank").map(String::as_str),
            Some("Fetch.continueRequest")
        );
        assert_eq!(
            map.get("req-public").map(String::as_str),
            Some("Fetch.continueRequest")
        );

        client.close();
        srv.abort();
    }

    #[test]
    fn key_spec_maps_backspace_delete_paging_function_and_punctuation_keys() {
        // Backspace vs forward Delete matching client-rune/src/view/panels/screen/input.rs.
        for raw in ["delete", "Delete", "backspace", "Backspace"] {
            let spec = parse_key_spec(raw);
            assert_eq!(spec.key, "Backspace", "{raw}");
            assert_eq!(spec.code, "Backspace", "{raw}");
            assert_eq!(spec.vk_code, 8, "{raw}");
        }
        for raw in ["del", "DEL", "forwarddelete", "ForwardDelete"] {
            let spec = parse_key_spec(raw);
            assert_eq!(spec.key, "Delete", "{raw}");
            assert_eq!(spec.code, "Delete", "{raw}");
            assert_eq!(spec.vk_code, 46, "{raw}");
        }

        // PageUp / PageDown (both underscore and concatenated spellings).
        for raw in ["page_up", "pageup"] {
            let spec = parse_key_spec(raw);
            assert_eq!(spec.key, "PageUp", "{raw}");
            assert_eq!(spec.vk_code, 33, "{raw}");
        }
        for raw in ["page_down", "pagedown"] {
            let spec = parse_key_spec(raw);
            assert_eq!(spec.key, "PageDown", "{raw}");
            assert_eq!(spec.vk_code, 34, "{raw}");
        }

        // F1..F12 -> vk 112..123.
        for n in 1..=12u32 {
            let spec = parse_key_spec(&format!("f{n}"));
            assert_eq!(spec.key, format!("F{n}"));
            assert_eq!(spec.code, format!("F{n}"));
            assert_eq!(spec.vk_code, 111 + n);
        }

        // US-ANSI punctuation keys (unshifted & shifted).
        let puncts = [
            ("comma", ",", "<", "Comma", 188),
            ("period", ".", ">", "Period", 190),
            ("slash", "/", "?", "Slash", 191),
            ("backslash", "\\", "|", "Backslash", 220),
            ("minus", "-", "_", "Minus", 189),
            ("equal", "=", "+", "Equal", 187),
            ("leftbracket", "[", "{", "BracketLeft", 219),
            ("rightbracket", "]", "}", "BracketRight", 221),
            ("semicolon", ";", ":", "Semicolon", 186),
            ("quote", "'", "\"", "Quote", 222),
            ("grave", "`", "~", "Backquote", 192),
        ];
        for (name, unshifted, shifted, code, vk) in puncts {
            let spec = parse_key_spec(name);
            assert_eq!(spec.key, unshifted, "{name}");
            assert_eq!(spec.code, code, "{name}");
            assert_eq!(spec.vk_code, vk, "{name}");
            assert_eq!(spec.text.as_deref(), Some(unshifted), "{name}");

            let shifted_spec = parse_key_spec(&format!("shift+{name}"));
            assert_eq!(shifted_spec.key, shifted, "shift+{name}");
            assert_eq!(shifted_spec.code, code, "shift+{name}");
            assert_eq!(shifted_spec.vk_code, vk, "shift+{name}");
            assert_eq!(shifted_spec.modifiers, 8, "shift+{name}");
            assert_eq!(shifted_spec.text.as_deref(), Some(shifted), "shift+{name}");
        }

        assert_eq!(parse_key_spec("shift+a").text.as_deref(), Some("A"));
        assert_eq!(parse_key_spec("return").text.as_deref(), Some("\r"));

        // Modifiers with chords suppress text insertion.
        for raw in ["cmd+a", "ctrl+enter", "alt+space"] {
            assert_eq!(parse_key_spec(raw).text, None, "{raw}");
        }
        let commands = |raw: &str| key_down_event(&parse_key_spec(raw))["commands"].clone();
        for raw in ["cmd+a", "meta+A"] {
            assert_eq!(commands(raw), json!(["selectAll"]), "{raw}");
        }
        for raw in ["a", "ctrl+a", "cmd+shift+a", "cmd+c"] {
            assert!(commands(raw).is_null(), "{raw}");
        }
        let chord = parse_key_spec("cmd+shift+leftbracket");
        assert_eq!(chord.code, "BracketLeft");
        assert_eq!(chord.vk_code, 219);
        assert_eq!(chord.modifiers, 4 | 8);
        assert_eq!(chord.text, None);
    }
}
