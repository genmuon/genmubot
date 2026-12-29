//! A screen's video straight between the two devices, where their networks let it. Each side
//! learns its public address from STUN on the socket it will use; the primary passes the
//! addresses, a one-time key and a token between them; the computer sends to the viewer first so
//! its NAT lets the viewer in, and the viewer dials over QUIC, the key pinned. The token is the
//! viewer's proof. Where no address answers, the video crosses the relay as before.
use super::*;
use base64::Engine;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, SubjectPublicKeyInfoDer};
use serde::Serialize;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};
use tokio::io::AsyncBufRead;

const STUN_SERVERS: &[&str] = &[
    "stun.cloudflare.com:3478",
    "stun.l.google.com:19302",
    "stun1.l.google.com:19302",
];
const COOKIE: [u8; 4] = 0x2112_A442u32.to_be_bytes();
const ALPN: &[u8] = b"genmubot-screen";
/// 4-byte magic prefix identifying a multiplexed control stream (bidi stream #2+).
const CONTROL_MAGIC: &[u8; 4] = b"CTL1";
/// Maximum control frame line size (64 KiB).
pub const MAX_CONTROL_LINE: usize = 64 * 1024;
/// How long the computer waits for its viewer to dial in.
const WAIT: Duration = Duration::from_secs(15);
const DIAL: Duration = Duration::from_secs(4);
/// Control RPC round-trip timeout over an active QUIC connection (>= host 15s helper timeout).
const CONTROL_TIMEOUT: Duration = Duration::from_secs(16);
/// Multi-NIC IPv4 + IPv6 LAN candidates plus reflexive STUN candidates.
const PEERS: usize = 16;
/// Caps simultaneous waiting offers and active direct streams on one computer.
const MAX_OFFERS: usize = 8;

pub(super) fn offers() -> Arc<tokio::sync::Semaphore> {
    static OFFERS: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    OFFERS
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(MAX_OFFERS)))
        .clone()
}

fn is_ipv6_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
        IpAddr::V4(_) => false,
    }
}

fn valid_peer(peer: SocketAddr) -> bool {
    if peer.port() == 0 {
        return false;
    }
    match peer.ip() {
        IpAddr::V4(v4) => !v4.is_unspecified() && !v4.is_multicast() && !v4.is_broadcast(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return !v4.is_unspecified() && !v4.is_multicast() && !v4.is_broadcast();
            }
            !v6.is_unspecified() && !v6.is_multicast() && !is_ipv6_link_local(IpAddr::V6(v6))
        }
    }
}

fn addr_for_socket(socket_is_v6: bool, target: SocketAddr) -> Option<SocketAddr> {
    match (socket_is_v6, target) {
        (true, SocketAddr::V4(v4)) => Some(SocketAddr::V6(SocketAddrV6::new(
            v4.ip().to_ipv6_mapped(),
            v4.port(),
            0,
            0,
        ))),
        (true, SocketAddr::V6(_)) => Some(target),
        (false, SocketAddr::V4(_)) => Some(target),
        (false, SocketAddr::V6(_)) => None,
    }
}

fn normalize_addr(addr: SocketAddr) -> SocketAddr {
    match addr {
        SocketAddr::V6(v6) => match v6.ip().to_ipv4_mapped() {
            Some(v4) => SocketAddr::new(IpAddr::V4(v4), v6.port()),
            None => addr,
        },
        SocketAddr::V4(_) => addr,
    }
}

/// What the viewer sends through the primary: where it can be reached and what it can show.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Signal {
    pub(super) candidates: Vec<SocketAddr>,
    pub(super) watch: screen::Watch,
}

/// Moves on when this desktop's account or primary changes (`close_sessions`).
static SESSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Ends every offer and video of the session before.
pub(super) fn close() {
    SESSION.fetch_add(1, Ordering::SeqCst);
}

/// True until the session it was taken in is closed.
pub(super) fn session() -> impl Fn() -> bool + Send + Sync + 'static {
    let at = SESSION.load(Ordering::SeqCst);
    move || SESSION.load(Ordering::SeqCst) == at
}

/// The tokens of the offers and videos going on.
static GOING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Ends those the primary names: their viewer is gone.
pub(super) fn end(tokens: &[Value]) {
    let named = |token: &String| tokens.iter().any(|gone| gone == token);
    GOING.lock().unwrap().retain(|token| !named(token));
}

type ControlFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), (u16, String)>> + Send>>;
type ControlHandler = Arc<dyn Fn(Value) -> ControlFuture + Send + Sync>;

async fn serve_control_stream(
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    on_input: Option<ControlHandler>,
    current: Arc<dyn Fn() -> bool + Send + Sync>,
) {
    let mut magic = [0u8; 4];
    if tokio::time::timeout(CONTROL_TIMEOUT, recv.read_exact(&mut magic))
        .await
        .ok()
        .and_then(Result::ok)
        .is_none()
    {
        return;
    }
    if &magic != CONTROL_MAGIC {
        return;
    }
    let mut reader = tokio::io::BufReader::new(recv);
    while current() {
        let line = match crate::mcp::read_line(&mut reader, MAX_CONTROL_LINE).await {
            // One cut off before its end was given up.
            Ok(Some(line)) if line.ends_with(b"\n") => line,
            _ => break,
        };
        if !current() {
            break;
        }
        if line.trim_ascii().is_empty() {
            continue;
        }
        let frame: Value = match serde_json::from_slice(&line) {
            Ok(v) => v,
            Err(_) => {
                let resp = json!({"type":"err","status":400,"error":"输入无效"}).to_string() + "\n";
                if send.write_all(resp.as_bytes()).await.is_err() {
                    break;
                }
                continue;
            }
        };
        let mut reply = match frame["type"].as_str() {
            Some("ping") => json!({"type":"pong"}),
            Some("input") => {
                let payload = frame["payload"].clone();
                let outcome = match &on_input {
                    Some(handler) => handler(payload).await,
                    None => Err((503, "不支持的电脑操作。".into())),
                };
                match outcome {
                    Ok(()) => json!({"type":"ok"}),
                    Err((status, error)) => json!({"type":"err","status":status,"error":error}),
                }
            }
            _ => json!({"type":"err","status":400,"error":"输入无效"}),
        };
        if let Some(id) = frame.get("id") {
            reply["id"] = id.clone();
        }
        let out = reply.to_string() + "\n";
        if send.write_all(out.as_bytes()).await.is_err() {
            break;
        }
    }
    let _ = send.finish();
}

/// This computer's side, offered to `signal.candidates`: waits for one viewer, sends what `open`
/// reads until either end stops or `current` turns false. The offer goes back through the primary.
#[cfg(test)]
pub(super) async fn host<F, Fut, R>(
    viewer: &[SocketAddr],
    open: F,
    current: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<Value, String>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<R, String>> + Send,
    R: AsyncBufRead + Unpin + Send,
{
    host_with_control(viewer, open, None, current).await
}

async fn host_with_control<F, Fut, R>(
    viewer: &[SocketAddr],
    open: F,
    on_input: Option<ControlHandler>,
    current: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<Value, String>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<R, String>> + Send,
    R: AsyncBufRead + Unpin + Send,
{
    let current: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(current);
    if !current() {
        return Err("ended".into());
    }
    let permit = offers()
        .try_acquire_owned()
        .map_err(|_| "busy".to_owned())?;
    let (socket, candidates) = socket().await?;
    let socket_is_v6 = socket.local_addr().is_ok_and(|addr| addr.is_ipv6());
    // The viewer's NAT drops these; this one's now lets the viewer's first packet in.
    for peer in viewer
        .iter()
        .copied()
        .filter(|p| valid_peer(*p))
        .take(PEERS)
    {
        if let Some(target) = addr_for_socket(socket_is_v6, peer) {
            let _ = socket.send_to(&[0], target).await;
        }
    }
    let base64 = base64::engine::general_purpose::STANDARD;
    let (key, spki) = key()?;
    let token = random::<32>()?;
    let name = base64.encode(token);
    let endpoint = quinn::Endpoint::new(
        quinn::EndpointConfig::default(),
        Some(server(key)?),
        socket.into_std().map_err(failed)?,
        Arc::new(quinn::TokioRuntime),
    )
    .map_err(failed)?;
    let offer = json!({
        "candidates":candidates,
        "key":base64.encode(spki),
        "token":name,
    });
    GOING.lock().unwrap().push(name.clone());
    tokio::spawn(async move {
        let _permit = permit;
        let still_active = current.clone();
        let served = async {
            let (connection, mut send) = tokio::time::timeout(WAIT, async {
                let incoming = endpoint.accept().await?;
                let connection = incoming.await.ok()?;
                let (send, mut recv) = connection.accept_bi().await.ok()?;
                let mut said = [0; 32];
                recv.read_exact(&mut said).await.ok()?;
                // One try: the next comer is not let in either.
                let diff = said
                    .iter()
                    .zip(token)
                    .fold(0u8, |acc, (&a, b)| acc | (a ^ b));
                if std::hint::black_box(diff) != 0 {
                    return None;
                }
                Some((connection, send))
            })
            .await
            .ok()??;
            if !still_active() {
                return None;
            }
            let mut reader = open().await.ok()?;
            // Confirm auth + helper start before the viewer commits to this direct stream.
            send.write_all(&[1]).await.ok()?;
            // Accept multiplexed CTL1 control streams concurrently with the video stream.
            let ctrl_conn = connection.clone();
            let ctrl_active = still_active.clone();
            let ctrl_task = tokio::spawn(async move {
                while ctrl_active() {
                    let Ok((csend, crecv)) = ctrl_conn.accept_bi().await else {
                        break;
                    };
                    let handler = on_input.clone();
                    let active = ctrl_active.clone();
                    tokio::spawn(async move {
                        serve_control_stream(csend, crecv, handler, active).await;
                    });
                }
            });
            // A still screen writes nothing for a while: the viewer leaving must end it anyway.
            tokio::select! {
                copied = tokio::io::copy_buf(&mut reader, &mut send) => {
                    if copied.is_ok() {
                        let _ = send.finish();
                        connection.closed().await;
                    }
                }
                _ = connection.closed() => {}
            }
            ctrl_task.abort();
            Some(())
        };
        let ended = async {
            while current() && GOING.lock().unwrap().contains(&name) {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        };
        tokio::select! {
            biased;
            _ = ended => {}
            _ = served => {}
        }
        endpoint.close(0u32.into(), b"");
        GOING.lock().unwrap().retain(|going| *going != name);
    });
    Ok(offer)
}

/// This computer's own screen, offered as `host` for as long as `current`.
pub(super) async fn offer(
    a: &App,
    signal: Signal,
    current: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<Value, String> {
    let watch = serde_json::to_value(&signal.watch).map_err(failed)?;
    let current: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(current);
    let app_for_video = a.clone();
    let app_for_ctrl = a.clone();
    let current_for_ctrl = current.clone();
    let on_input: ControlHandler = Arc::new(move |payload: Value| {
        let a = app_for_ctrl.clone();
        let current = current_for_ctrl.clone();
        Box::pin(async move {
            if !current() {
                return Err((503, "电脑操作所属会话已变化。".into()));
            }
            let parsed: screen::Input =
                serde_json::from_value(payload).map_err(|_| (400, "输入无效".to_owned()))?;
            if !parsed.valid() {
                return Err((400, "输入无效".to_owned()));
            }
            let control = a.computers.control(&a, LOCAL).map_err(|e| (503, e))?;
            let _turn = control.turn.lock().await;
            if !current() {
                return Err((503, "电脑操作所属会话已变化。".into()));
            }
            if !a.computers.held(&a) {
                return Err((409, "先接管这台电脑，再操作。".to_owned()));
            }
            let check = current.clone();
            let reply = tokio::time::timeout(
                Duration::from_secs(15),
                a.computers
                    .local_checked("input", json!(parsed), move |_| check()),
            )
            .await
            .map_err(|_| (503, "电脑操作超时了。".to_owned()))?
            .map_err(|e| (503, e))?;
            if reply["isError"] == true {
                return Err((
                    503,
                    text_of(&reply).unwrap_or("电脑操作失败了。").to_owned(),
                ));
            }
            Ok(())
        })
    });
    host_with_control(
        &signal.candidates,
        move || async move { app_for_video.computers.stream_local(watch).await },
        Some(on_input),
        move || current(),
    )
    .await
}

struct ControlStream {
    send: quinn::SendStream,
    recv: tokio::io::BufReader<quinn::RecvStream>,
}

struct ControlInner {
    connection: quinn::Connection,
    stream: tokio::sync::Mutex<Option<ControlStream>>,
}

/// Client-side multiplexed QUIC control channel (`CTL1`) piggybacking on a live direct `Video`
/// connection for low-latency P2P input and ping/pong RTT measurement.
#[derive(Clone)]
pub struct ControlChannel {
    inner: Arc<ControlInner>,
}

impl ControlChannel {
    fn new(connection: quinn::Connection) -> Self {
        Self {
            inner: Arc::new(ControlInner {
                connection,
                stream: tokio::sync::Mutex::new(None),
            }),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.inner.connection.close_reason().is_some()
    }

    /// `Err`: the frame did not reach the computer. `None`: it went out and no answer came.
    async fn exchange(&self, frame: Value) -> Result<Option<Value>, String> {
        if self.is_closed() {
            return Err("closed".into());
        }
        let wire = frame.to_string() + "\n";
        if wire.len() > MAX_CONTROL_LINE {
            return Err("control frame too large".into());
        }
        let mut slot = self.inner.stream.lock().await;
        // Back in its slot once the answer is read: given up before that, the stream goes too, and
        // the next caller does not take the late answer for its own.
        let mut stream = match slot.take() {
            Some(stream) => stream,
            None => {
                let (mut send, recv) =
                    tokio::time::timeout(CONTROL_TIMEOUT, self.inner.connection.open_bi())
                        .await
                        .map_err(failed)?
                        .map_err(failed)?;
                tokio::time::timeout(CONTROL_TIMEOUT, send.write_all(CONTROL_MAGIC))
                    .await
                    .map_err(failed)?
                    .map_err(failed)?;
                ControlStream {
                    send,
                    recv: tokio::io::BufReader::new(recv),
                }
            }
        };
        tokio::time::timeout(CONTROL_TIMEOUT, stream.send.write_all(wire.as_bytes()))
            .await
            .map_err(failed)?
            .map_err(failed)?;
        let answer = async {
            let line = crate::mcp::read_line(&mut stream.recv, MAX_CONTROL_LINE).await;
            serde_json::from_slice(&line.ok()??).ok()
        };
        let reply = tokio::time::timeout(CONTROL_TIMEOUT, answer).await;
        let reply = reply.ok().flatten();
        if reply.is_some() {
            *slot = Some(stream);
        }
        Ok(reply)
    }

    pub async fn ping(&self) -> Result<(), String> {
        match self.exchange(json!({"type":"ping"})).await? {
            Some(reply) if reply["type"] == "pong" => Ok(()),
            _ => Err("unexpected control reply".into()),
        }
    }

    /// Sends an input event over the direct P2P QUIC control stream.
    /// Returns `Err(_)` when it may be sent again (caller should fall back to HTTP relay), or
    /// `Ok(Ok(()))` / `Ok(Err((status, msg)))` for an explicit host application reply. A click or a
    /// key press without a reply may have gone in, so it is `Ok(Err(_))` too and not sent twice.
    pub async fn input(&self, payload: Value) -> Result<Result<(), (u16, String)>, String> {
        // Twice does no harm, and a button or a key must not stay down.
        let repeatable = matches!(
            payload["kind"].as_str(),
            Some("move" | "mouse_up" | "key_up")
        );
        let frame = json!({"type":"input","payload":payload});
        // Its `\n` needs room too.
        if frame.to_string().len() >= MAX_CONTROL_LINE {
            return Ok(Err((413, "附件过大".to_owned())));
        }
        let Some(reply) = self.exchange(frame).await? else {
            if repeatable {
                return Err("no control reply".into());
            }
            return Ok(Err((
                502,
                "没收到结果，可能已经生效。先看看有没有变化，再决定要不要重试。".into(),
            )));
        };
        match reply["type"].as_str() {
            Some("ok") => Ok(Ok(())),
            Some("err") => {
                let status = reply["status"].as_u64().unwrap_or(503) as u16;
                let error = reply["error"]
                    .as_str()
                    .unwrap_or("电脑操作失败了。")
                    .to_owned();
                Ok(Err((status, error)))
            }
            _ => Err("unexpected control reply".into()),
        }
    }
}

/// The video as it comes, for as long as this is kept.
pub struct Video {
    recv: quinn::RecvStream,
    connection: quinn::Connection,
    _endpoint: quinn::Endpoint,
}

impl Drop for Video {
    /// Said at once, not left for the computer to find out when it next writes.
    fn drop(&mut self) {
        self.connection.close(0u32.into(), b"");
    }
}

impl Video {
    pub fn control_channel(&self) -> ControlChannel {
        ControlChannel::new(self.connection.clone())
    }

    pub fn body(self) -> axum::body::Body {
        axum::body::Body::from_stream(futures_util::stream::unfold(self, |mut video| async move {
            match video.recv.read_chunk(1 << 16, true).await {
                Ok(Some(chunk)) => Some((Ok::<_, std::io::Error>(chunk.bytes), video)),
                _ => None,
            }
        }))
    }
}

/// The viewer's side: `signal` takes this side's addresses to the computer and brings its offer.
pub async fn watch<F, Fut>(signal: F) -> Result<Video, String>
where
    F: FnOnce(Vec<SocketAddr>) -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>>,
{
    let (socket, candidates) = socket().await?;
    let offer = signal(candidates).await?;
    let base64 = base64::engine::general_purpose::STANDARD;
    let field = |name: &str| {
        base64
            .decode(offer[name].as_str().unwrap_or_default())
            .map_err(failed)
    };
    let (key, token) = (field("key")?, field("token")?);
    let peers: Vec<SocketAddr> =
        serde_json::from_value(offer["candidates"].clone()).map_err(failed)?;
    if token.len() != 32 || peers.is_empty() {
        return Err("offer".into());
    }
    let mut endpoint = quinn::Endpoint::new(
        quinn::EndpointConfig::default(),
        None,
        socket.into_std().map_err(failed)?,
        Arc::new(quinn::TokioRuntime),
    )
    .map_err(failed)?;
    endpoint.set_default_client_config(client(key)?);
    // Every address at once: the first to answer, LAN or NAT, carries the video.
    let dials: Vec<_> = peers
        .into_iter()
        .filter(|peer| valid_peer(*peer))
        .take(PEERS)
        .filter_map(|peer| endpoint.connect(peer, "genmubot").ok())
        .collect();
    if dials.is_empty() {
        return Err("dial".into());
    }
    let (connection, _) = tokio::time::timeout(DIAL, futures_util::future::select_ok(dials))
        .await
        .map_err(failed)?
        .map_err(failed)?;
    let (mut send, mut recv) = connection.open_bi().await.map_err(failed)?;
    send.write_all(&token).await.map_err(failed)?;
    let _ = send.finish();
    let mut ack = [0u8; 1];
    tokio::time::timeout(DIAL, recv.read_exact(&mut ack))
        .await
        .map_err(failed)?
        .map_err(failed)?;
    if ack != [1] {
        return Err("refused".into());
    }
    Ok(Video {
        recv,
        connection,
        _endpoint: endpoint,
    })
}

fn failed(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes)
        .map_err(|_| "random")?;
    Ok(bytes)
}

/// Binds a dual-stack IPv6 UDP socket (`IPV6_V6ONLY = false`) so one `quinn::Endpoint` can dial
/// and accept both IPv4 and IPv6 peers, falling back to an IPv4-only socket if IPv6 is disabled.
async fn bind_udp_socket() -> Result<(tokio::net::UdpSocket, bool), String> {
    if let Ok(sock) = bind_dual_stack_v6() {
        return Ok((sock, true));
    }
    let sock = tokio::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .await
        .map_err(failed)?;
    Ok((sock, false))
}

#[cfg(unix)]
fn bind_dual_stack_v6() -> std::io::Result<tokio::net::UdpSocket> {
    use std::os::unix::io::FromRawFd;
    // SAFETY: option and address pointers point at live locals whose sizes are passed alongside;
    // `fd` is a fresh socket closed on every error path and handed exactly once to UdpSocket.
    unsafe {
        let fd = libc::socket(libc::AF_INET6, libc::SOCK_DGRAM, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) != 0 {
            let err = std::io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }
        let v6only: libc::c_int = 0;
        if libc::setsockopt(
            fd,
            libc::IPPROTO_IPV6,
            libc::IPV6_V6ONLY,
            (&v6only as *const libc::c_int).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        ) != 0
        {
            let err = std::io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }
        let mut addr: libc::sockaddr_in6 = std::mem::zeroed();
        addr.sin6_family = libc::AF_INET6 as libc::sa_family_t;
        addr.sin6_port = 0;
        if libc::bind(
            fd,
            (&addr as *const libc::sockaddr_in6).cast(),
            size_of::<libc::sockaddr_in6>() as libc::socklen_t,
        ) != 0
        {
            let err = std::io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }
        let std_sock = std::net::UdpSocket::from_raw_fd(fd);
        std_sock.set_nonblocking(true)?;
        tokio::net::UdpSocket::from_std(std_sock)
    }
}

#[cfg(windows)]
fn bind_dual_stack_v6() -> std::io::Result<tokio::net::UdpSocket> {
    use std::os::windows::io::{FromRawSocket, RawSocket};
    use windows_sys::Win32::Networking::WinSock::{
        bind, closesocket, ioctlsocket, setsockopt, socket as ws_socket, AF_INET6, FIONBIO,
        INVALID_SOCKET, IPPROTO_IPV6, IPV6_V6ONLY, SOCKADDR_IN6, SOCK_DGRAM,
    };
    // Ensure Winsock is initialized via std before calling raw WinSock APIs.
    let _ = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    // SAFETY: Winsock is initialized above; option and address pointers point at live locals whose
    // sizes are passed alongside; `s` is closed on each error path and handed once to UdpSocket.
    unsafe {
        let s = ws_socket(i32::from(AF_INET6), SOCK_DGRAM, 0);
        if s == INVALID_SOCKET {
            return Err(std::io::Error::last_os_error());
        }
        let v6only: i32 = 0;
        if setsockopt(
            s,
            IPPROTO_IPV6,
            IPV6_V6ONLY,
            (&v6only as *const i32).cast(),
            size_of::<i32>() as i32,
        ) != 0
        {
            let err = std::io::Error::last_os_error();
            closesocket(s);
            return Err(err);
        }
        let addr = SOCKADDR_IN6 {
            sin6_family: AF_INET6,
            ..Default::default()
        };
        if bind(
            s,
            (&addr as *const SOCKADDR_IN6).cast(),
            size_of::<SOCKADDR_IN6>() as i32,
        ) != 0
        {
            let err = std::io::Error::last_os_error();
            closesocket(s);
            return Err(err);
        }
        let mut nonblocking: u32 = 1;
        if ioctlsocket(s, FIONBIO, &mut nonblocking) != 0 {
            let err = std::io::Error::last_os_error();
            closesocket(s);
            return Err(err);
        }
        let std_sock = std::net::UdpSocket::from_raw_socket(s as RawSocket);
        tokio::net::UdpSocket::from_std(std_sock)
    }
}

fn push_unique_candidate(out: &mut Vec<SocketAddr>, addr: SocketAddr) {
    if !valid_peer(addr) || addr.ip().is_loopback() {
        return;
    }
    if let IpAddr::V4(v4) = addr.ip() {
        if v4.is_link_local() {
            return;
        }
    }
    if !out.contains(&addr) {
        out.push(addr);
    }
}

/// Enumerates local IPv4 and global/ULA IPv6 LAN candidates across all UP non-loopback
/// interfaces, prioritizing default-route addresses and deduplicating results.
fn local_candidates(v4_port: u16, v6_port: Option<u16>) -> Vec<SocketAddr> {
    let mut found = Vec::new();
    // Prioritize default-route IPv4 and IPv6 addresses via non-sending UDP connect probes.
    if let Ok(ip) = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).and_then(|probe| {
        probe.connect((Ipv4Addr::new(1, 1, 1, 1), 53))?;
        probe.local_addr().map(|a| a.ip())
    }) {
        push_unique_candidate(&mut found, SocketAddr::new(ip, v4_port));
    }
    if let Some(v6_port) = v6_port {
        if let Ok(ip) = std::net::UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).and_then(|probe| {
            probe.connect((
                Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111),
                53,
            ))?;
            probe.local_addr().map(|a| a.ip())
        }) {
            push_unique_candidate(&mut found, SocketAddr::new(ip, v6_port));
        }
    }
    enumerate_interface_candidates(v4_port, v6_port, &mut found);
    found
}

#[cfg(unix)]
fn enumerate_interface_candidates(v4_port: u16, v6_port: Option<u16>, found: &mut Vec<SocketAddr>) {
    // SAFETY: getifaddrs returns a null-terminated list that stays valid until the Guard frees it
    // at scope end; each sockaddr is cast only after checking non-null and its sa_family.
    unsafe {
        let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut head) != 0 || head.is_null() {
            return;
        }
        struct Guard(*mut libc::ifaddrs);
        impl Drop for Guard {
            fn drop(&mut self) {
                // SAFETY: self.0 is the non-null head from getifaddrs, freed exactly once here.
                unsafe { libc::freeifaddrs(self.0) };
            }
        }
        let _guard = Guard(head);
        let mut cur = head;
        while let Some(ifa) = cur.as_ref() {
            cur = ifa.ifa_next;
            let flags = ifa.ifa_flags;
            if (flags & libc::IFF_UP as u32) == 0
                || (flags & libc::IFF_LOOPBACK as u32) != 0
                || ifa.ifa_addr.is_null()
            {
                continue;
            }
            let family = i32::from((*ifa.ifa_addr).sa_family);
            if family == libc::AF_INET {
                let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                push_unique_candidate(found, SocketAddr::new(IpAddr::V4(ip), v4_port));
            } else if family == libc::AF_INET6 {
                if let Some(v6_port) = v6_port {
                    let sin6 = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                    let ip = Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                    push_unique_candidate(found, SocketAddr::new(IpAddr::V6(ip), v6_port));
                }
            }
        }
    }
}

#[cfg(windows)]
fn enumerate_interface_candidates(v4_port: u16, v6_port: Option<u16>, found: &mut Vec<SocketAddr>) {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
        GAA_FLAG_SKIP_MULTICAST, IF_TYPE_SOFTWARE_LOOPBACK, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6,
    };
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    let mut buf: Vec<u64> = vec![0; (size as usize).div_ceil(size_of::<u64>())];
    for _ in 0..3 {
        // SAFETY: `buf` is u64-aligned and holds at least `size` bytes (resized whenever the API
        // reports a larger size); a null reserved pointer is required.
        let rc = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_UNSPEC),
                flags,
                std::ptr::null(),
                buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>(),
                &mut size,
            )
        };
        if rc == ERROR_BUFFER_OVERFLOW {
            buf.resize((size as usize).div_ceil(size_of::<u64>()), 0);
            continue;
        }
        if rc != NO_ERROR || (size as usize) < size_of::<IP_ADAPTER_ADDRESSES_LH>() {
            return;
        }
        // SAFETY: on success `buf` holds the adapter list the API wrote; its Next links stay inside
        // `buf`, which outlives this block, and sockaddrs are cast only after length/family checks.
        unsafe {
            let mut adapter = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
            while !adapter.is_null() {
                let a = &*adapter;
                adapter = a.Next;
                if a.OperStatus != IfOperStatusUp || a.IfType == IF_TYPE_SOFTWARE_LOOPBACK {
                    continue;
                }
                let mut unicast = a.FirstUnicastAddress;
                while !unicast.is_null() {
                    let u = &*unicast;
                    unicast = u.Next;
                    let sa = u.Address.lpSockaddr;
                    let sa_len = u.Address.iSockaddrLength;
                    if sa.is_null() || sa_len < size_of::<u16>() as i32 {
                        continue;
                    }
                    let family = (*sa).sa_family;
                    if family == AF_INET && sa_len >= size_of::<SOCKADDR_IN>() as i32 {
                        let sin = &*(sa as *const SOCKADDR_IN);
                        let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.S_un.S_addr));
                        push_unique_candidate(found, SocketAddr::new(IpAddr::V4(ip), v4_port));
                    } else if family == AF_INET6 && sa_len >= size_of::<SOCKADDR_IN6>() as i32 {
                        if let Some(v6_port) = v6_port {
                            let sin6 = &*(sa as *const SOCKADDR_IN6);
                            let ip = Ipv6Addr::from(sin6.sin6_addr.u.Byte);
                            push_unique_candidate(found, SocketAddr::new(IpAddr::V6(ip), v6_port));
                        }
                    }
                }
            }
        }
        return;
    }
}

/// Combines LAN candidates with high-priority reflexive (STUN) candidates while staying within
/// `PEERS` so STUN addresses are never evicted when a host has many local interfaces.
fn merge_candidates(local: Vec<SocketAddr>, extra: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let mut extra_unique = Vec::new();
    for addr in extra {
        if valid_peer(addr) && !extra_unique.contains(&addr) {
            extra_unique.push(addr);
            if extra_unique.len() == PEERS {
                break;
            }
        }
    }
    let max_local = PEERS.saturating_sub(extra_unique.len());
    let mut out = Vec::with_capacity(PEERS);
    for addr in local {
        if !valid_peer(addr) || out.contains(&addr) {
            continue;
        }
        if out.len() < max_local || extra_unique.contains(&addr) {
            out.push(addr);
        }
        if out.len() == PEERS {
            return out;
        }
    }
    for addr in extra_unique {
        if !out.contains(&addr) && out.len() < PEERS {
            out.push(addr);
        }
    }
    out
}

/// The socket QUIC will use, and the addresses it answers on: this computer's LAN interfaces
/// (IPv4 + IPv6), and the public address its NAT shows the world via STUN.
async fn socket() -> Result<(tokio::net::UdpSocket, Vec<SocketAddr>), String> {
    let (socket, dual_stack) = bind_udp_socket().await?;
    let port = socket.local_addr().map_err(failed)?.port();
    let local = local_candidates(port, dual_stack.then_some(port));
    let extra = if cfg!(test) {
        vec![SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port)]
    } else {
        stun(&socket, dual_stack).await
    };
    Ok((socket, merge_candidates(local, extra)))
}

async fn stun_probe(
    socket: &tokio::net::UdpSocket,
    dual_stack: bool,
    server: SocketAddr,
) -> Option<SocketAddr> {
    let target = addr_for_socket(dual_stack, server)?;
    let id = random::<12>().ok()?;
    let mut request = [0; 20];
    request[1] = 1;
    request[4..8].copy_from_slice(&COOKIE);
    request[8..].copy_from_slice(&id);
    let mut reply = [0; 512];
    for _ in 0..2 {
        if socket.send_to(&request, target).await.is_err() {
            return None;
        }
        let read = tokio::time::timeout(Duration::from_millis(350), socket.recv_from(&mut reply));
        if let Ok(Ok((read, from))) = read.await {
            if normalize_addr(from) == server {
                if let Some(mapped) = mapped(&reply[..read], &id) {
                    return Some(mapped);
                }
            }
        }
    }
    None
}

async fn stun(socket: &tokio::net::UdpSocket, dual_stack: bool) -> Vec<SocketAddr> {
    let probe_all = async {
        let mut results = Vec::new();
        let mut got_v4 = false;
        let mut got_v6 = !dual_stack;
        for host in STUN_SERVERS {
            let Ok(Ok(addrs)) =
                tokio::time::timeout(Duration::from_millis(500), tokio::net::lookup_host(*host))
                    .await
            else {
                continue;
            };
            let addrs: Vec<SocketAddr> = addrs.collect();
            if !got_v4 {
                if let Some(v4) = addrs.iter().copied().find(SocketAddr::is_ipv4) {
                    if let Some(m) = stun_probe(socket, dual_stack, v4).await {
                        results.push(m);
                        got_v4 = true;
                    }
                }
            }
            if !got_v6 {
                if let Some(v6) = addrs.iter().copied().find(SocketAddr::is_ipv6) {
                    if let Some(m) = stun_probe(socket, dual_stack, v6).await {
                        if !results.contains(&m) {
                            results.push(m);
                        }
                        got_v6 = true;
                    }
                }
            }
            if got_v4 && got_v6 {
                break;
            }
        }
        results
    };
    tokio::time::timeout(Duration::from_secs(2), probe_all)
        .await
        .unwrap_or_default()
}

/// The address in a STUN binding success (RFC 8489), supporting both IPv4 and IPv6.
fn mapped(reply: &[u8], id: &[u8; 12]) -> Option<SocketAddr> {
    if reply.len() < 20 || reply[..2] != [1, 1] || reply[4..8] != COOKIE || reply[8..20] != *id {
        return None;
    }
    let msg_len = u16::from_be_bytes([reply[2], reply[3]]) as usize;
    let end = (20 + msg_len).min(reply.len());
    let mut fallback = None;
    let mut at = 20;
    while at + 4 <= end {
        let kind = u16::from_be_bytes([reply[at], reply[at + 1]]);
        let length = u16::from_be_bytes([reply[at + 2], reply[at + 3]]) as usize;
        let value_end = at.checked_add(4)?.checked_add(length)?;
        let value = reply[..end].get(at + 4..value_end)?;
        if matches!(kind, 0x0001 | 0x0020) && length >= 2 {
            let xor = kind == 0x0020;
            let parsed = match value[1] {
                // IPv4 (family == 1): 8-byte attribute
                1 if length >= 8 => {
                    let mut port = u16::from_be_bytes([value[2], value[3]]);
                    let mut ip = [value[4], value[5], value[6], value[7]];
                    if xor {
                        port ^= 0x2112;
                        ip.iter_mut()
                            .zip(COOKIE)
                            .for_each(|(byte, mask)| *byte ^= mask);
                    }
                    Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(ip)), port))
                }
                // IPv6 (family == 2): 20-byte attribute XORed with COOKIE || transaction_id
                2 if length >= 20 => {
                    let mut port = u16::from_be_bytes([value[2], value[3]]);
                    let mut ip = [0u8; 16];
                    ip.copy_from_slice(&value[4..20]);
                    if xor {
                        port ^= 0x2112;
                        for (byte, mask) in ip[..4].iter_mut().zip(COOKIE) {
                            *byte ^= mask;
                        }
                        for (byte, mask) in ip[4..16].iter_mut().zip(id.iter().copied()) {
                            *byte ^= mask;
                        }
                    }
                    Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(ip)), port))
                }
                _ => None,
            };
            if let Some(addr) = parsed {
                if xor {
                    return Some(addr);
                }
                if fallback.is_none() {
                    fallback = Some(addr);
                }
            }
        }
        at += 4 + length.div_ceil(4) * 4;
    }
    fallback
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// A key for this one offer, sent as a raw public key (RFC 7250): no certificate to make.
fn key() -> Result<(Arc<rustls::sign::CertifiedKey>, Vec<u8>), String> {
    let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
        .map_err(|_| "key")?;
    let signing = provider()
        .key_provider
        .load_private_key(PrivateKeyDer::Pkcs8(pkcs8.as_ref().to_vec().into()))
        .map_err(failed)?;
    let spki = signing.public_key().ok_or("key")?.to_vec();
    let certified =
        rustls::sign::CertifiedKey::new(vec![CertificateDer::from(spki.clone())], signing);
    Ok((Arc::new(certified), spki))
}

fn transport() -> Arc<quinn::TransportConfig> {
    let mut transport = quinn::TransportConfig::default();
    transport
        .max_concurrent_bidi_streams(8u32.into())
        .max_concurrent_uni_streams(0u32.into())
        .keep_alive_interval(Some(Duration::from_secs(5)))
        .max_idle_timeout(Some(WAIT.try_into().unwrap()))
        .stream_receive_window((8u32 << 20).into())
        .receive_window((8u32 << 20).into())
        // Known limit: a fixed 1 MiB in flight bounds the delay a slow line adds (and keeps a
        // fast one near 400 Mbps at 20 ms); tune from the line itself if that proves short.
        .send_window(1 << 20);
    Arc::new(transport)
}

fn server(key: Arc<rustls::sign::CertifiedKey>) -> Result<quinn::ServerConfig, String> {
    let mut tls = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(failed)?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(
            rustls::server::AlwaysResolvesServerRawPublicKeys::new(key),
        ));
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(tls).map_err(failed)?;
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    config.transport_config(transport());
    Ok(config)
}

fn client(key: Vec<u8>) -> Result<quinn::ClientConfig, String> {
    let provider = provider();
    let mut tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(failed)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned(key, provider)))
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let crypto = quinn::crypto::rustls::QuicClientConfig::try_from(tls).map_err(failed)?;
    let mut config = quinn::ClientConfig::new(Arc::new(crypto));
    config.transport_config(transport());
    Ok(config)
}

/// Only the key the primary passed on: no name, no authority, no expiry to check.
#[derive(Debug)]
struct Pinned(Vec<u8>, Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        if end_entity.as_ref() != self.0 {
            return Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls13RequiredForQuic,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signed: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature_with_raw_key(
            message,
            &SubjectPublicKeyInfoDer::from(key.as_ref()),
            signed,
            &self.1.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        vec![rustls::SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    #[test]
    fn a_stun_reply_gives_the_address_the_nat_shows() {
        let id = [7; 12];
        let mut reply = vec![1, 1, 0, 12];
        reply.extend(COOKIE);
        reply.extend(id);
        // XOR-MAPPED-ADDRESS 203.0.113.9:40000.
        let port = 40000u16 ^ 0x2112;
        let ip = [203u8, 0, 113, 9];
        reply.extend([0x00, 0x20, 0, 8, 0, 1]);
        reply.extend(port.to_be_bytes());
        reply.extend(ip.iter().zip(COOKIE).map(|(byte, mask)| byte ^ mask));
        assert_eq!(
            mapped(&reply, &id),
            Some("203.0.113.9:40000".parse().unwrap())
        );
        assert_eq!(mapped(&reply, &[0; 12]), None, "someone else's answer");
    }

    #[test]
    fn stun_reply_parses_rfc8489_ipv6_xor_mapped_and_mapped_addresses() {
        let id = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let v6: Ipv6Addr = "2001:db8:abcd::42".parse().unwrap();
        let port: u16 = 54321;
        let mut mask = [0u8; 16];
        mask[..4].copy_from_slice(&COOKIE);
        mask[4..].copy_from_slice(&id);
        let mut xored = v6.octets();
        for (b, m) in xored.iter_mut().zip(mask) {
            *b ^= m;
        }
        // XOR-MAPPED-ADDRESS (0x0020), family = 2 (IPv6), length = 20.
        let mut reply = vec![1, 1, 0, 24];
        reply.extend(COOKIE);
        reply.extend(id);
        reply.extend([0x00, 0x20, 0, 20, 0, 2]);
        reply.extend((port ^ 0x2112).to_be_bytes());
        reply.extend(xored);
        assert_eq!(
            mapped(&reply, &id),
            Some(SocketAddr::new(IpAddr::V6(v6), port))
        );
        assert_eq!(mapped(&reply, &[9; 12]), None);

        // Plain MAPPED-ADDRESS (0x0001), family = 2 (IPv6).
        let mut plain = vec![1, 1, 0, 24];
        plain.extend(COOKIE);
        plain.extend(id);
        plain.extend([0x00, 0x01, 0, 20, 0, 2]);
        plain.extend(port.to_be_bytes());
        plain.extend(v6.octets());
        assert_eq!(
            mapped(&plain, &id),
            Some(SocketAddr::new(IpAddr::V6(v6), port))
        );
    }

    #[test]
    fn valid_peer_accepts_ipv4_global_and_ula_ipv6_and_rejects_link_local_multicast() {
        assert!(valid_peer("192.168.1.5:4317".parse().unwrap()));
        assert!(valid_peer("127.0.0.1:4317".parse().unwrap()));
        assert!(valid_peer("[::1]:4317".parse().unwrap()));
        assert!(valid_peer("[2001:db8::1]:4317".parse().unwrap()));
        assert!(valid_peer("[fd12:3456:789a::1]:4317".parse().unwrap()));
        // Reject port 0, unspecified, multicast, broadcast, and IPv6 link-local (fe80::/10).
        assert!(!valid_peer("192.168.1.5:0".parse().unwrap()));
        assert!(!valid_peer("0.0.0.0:4317".parse().unwrap()));
        assert!(!valid_peer("[::]:4317".parse().unwrap()));
        assert!(!valid_peer("224.0.0.1:4317".parse().unwrap()));
        assert!(!valid_peer("255.255.255.255:4317".parse().unwrap()));
        assert!(!valid_peer(
            "[::ffff:255.255.255.255]:4317".parse().unwrap()
        ));
        assert!(!valid_peer("[ff02::1]:4317".parse().unwrap()));
        assert!(!valid_peer("[fe80::1]:4317".parse().unwrap()));
        assert!(!valid_peer("[febf::1]:4317".parse().unwrap()));
    }

    #[test]
    fn stun_mapped_respects_msg_len_boundary_with_trailing_bytes() {
        let id = [3; 12];
        // Header declares msg_len = 8, but the XOR-MAPPED-ADDRESS attribute claims length = 8
        // (requiring 12 bytes total: 4-byte attr header + 8-byte value). Trailing bytes make
        // reply.len() large enough, yet mapped() must stop at 20 + msg_len.
        let mut reply = vec![1, 1, 0, 8];
        reply.extend(COOKIE);
        reply.extend(id);
        let port = 40000u16 ^ 0x2112;
        let ip = [203u8, 0, 113, 9];
        reply.extend([0x00, 0x20, 0, 8, 0, 1]);
        reply.extend(port.to_be_bytes());
        reply.extend(ip.iter().zip(COOKIE).map(|(byte, mask)| byte ^ mask));
        assert_eq!(mapped(&reply, &id), None);
    }

    #[test]
    fn merge_candidates_preserves_stun_when_local_exceeds_peer_cap() {
        let local: Vec<SocketAddr> = (1..=20u8)
            .map(|i| SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, i)), 44_444))
            .collect();
        let stun_v4: SocketAddr = "203.0.113.10:55555".parse().unwrap();
        let stun_v6: SocketAddr = "[2001:db8::99]:55555".parse().unwrap();
        let merged = merge_candidates(local, vec![stun_v4, stun_v6]);
        assert_eq!(merged.len(), PEERS);
        assert!(merged.contains(&stun_v4), "IPv4 STUN candidate evicted");
        assert!(merged.contains(&stun_v6), "IPv6 STUN candidate evicted");
        // First local (default-route) candidate stays at the front.
        assert_eq!(merged[0], "10.0.0.1:44444".parse().unwrap());
    }

    #[test]
    fn local_candidates_and_stun_fallback_list_are_populated() {
        assert!(STUN_SERVERS.len() >= 3);
        assert!(STUN_SERVERS.contains(&"stun.cloudflare.com:3478"));
        assert!(STUN_SERVERS.contains(&"stun.l.google.com:19302"));
        assert!(STUN_SERVERS.contains(&"stun1.l.google.com:19302"));
        assert_eq!(PEERS, 16);

        let candidates = local_candidates(44_444, Some(44_444));
        // Every returned candidate is valid, non-loopback, non-link-local, and unique.
        let mut unique = std::collections::HashSet::new();
        for addr in &candidates {
            assert!(valid_peer(*addr), "invalid candidate {addr}");
            assert!(!addr.ip().is_loopback(), "loopback candidate {addr}");
            assert!(
                !is_ipv6_link_local(addr.ip()),
                "link-local candidate {addr}"
            );
            assert_eq!(addr.port(), 44_444);
            assert!(unique.insert(*addr), "duplicate candidate {addr}");
        }
        assert!(
            !candidates.is_empty(),
            "expected at least one non-loopback LAN candidate"
        );
    }

    #[tokio::test]
    async fn the_video_comes_straight_from_the_computer_to_the_viewer_holding_the_token() {
        let video = watch(|candidates| async move {
            host(&candidates, || async { Ok(&b"pictures"[..]) }, || true).await
        })
        .await
        .unwrap();
        let got: Vec<_> = video.body().into_data_stream().collect().await;
        let got: Vec<u8> = got.into_iter().flat_map(|chunk| chunk.unwrap()).collect();
        assert_eq!(got, b"pictures");

        // A wrong token is rejected before watch() returns, and the computer never opens the helper.
        let opened = Arc::new(AtomicBool::new(false));
        let seen = opened.clone();
        let refused = watch(|candidates| async move {
            let mut offer = host(
                &candidates,
                move || async move {
                    seen.store(true, Ordering::SeqCst);
                    Ok(&b"pictures"[..])
                },
                || true,
            )
            .await?;
            offer["token"] = json!(base64::engine::general_purpose::STANDARD.encode([0; 32]));
            Ok(offer)
        })
        .await;
        assert!(refused.is_err());
        assert!(!opened.load(Ordering::SeqCst));

        // Another key in the offer: the viewer does not talk to it.
        let wrong = watch(|candidates| async move {
            let mut offer = host(&candidates, || async { Ok(&b"pictures"[..]) }, || true).await?;
            offer["key"] = json!(base64::engine::general_purpose::STANDARD.encode(key()?.1));
            Ok(offer)
        })
        .await;
        assert!(wrong.is_err());
    }

    #[tokio::test]
    async fn the_video_ends_with_the_session_that_offered_it() {
        let current = Arc::new(AtomicBool::new(true));
        let still = current.clone();
        // A still screen: nothing written, and nothing ends on its own.
        let (_screen, reader) = tokio::io::duplex(64);
        let video = watch(|candidates| async move {
            host(
                &candidates,
                || async { Ok(tokio::io::BufReader::new(reader)) },
                move || still.load(Ordering::SeqCst),
            )
            .await
        })
        .await
        .unwrap();
        let mut body = video.body().into_data_stream();
        current.store(false, Ordering::SeqCst);
        let ended = tokio::time::timeout(Duration::from_secs(5), body.next()).await;
        assert!(matches!(ended, Ok(None)), "signed out, still watched");
    }

    #[tokio::test]
    async fn only_the_video_the_primary_names_ends() {
        let mut videos = Vec::new();
        for _ in 0..2 {
            let (screen, reader) = tokio::io::duplex(64);
            let token = Arc::new(Mutex::new(Value::Null));
            let said = token.clone();
            let video = watch(|candidates| async move {
                let pictures = || async { Ok(tokio::io::BufReader::new(reader)) };
                let offer = host(&candidates, pictures, || true).await?;
                *said.lock().unwrap() = offer["token"].clone();
                Ok(offer)
            })
            .await
            .unwrap();
            let token = token.lock().unwrap().clone();
            videos.push((video.body().into_data_stream(), token, screen));
        }
        let (mut kept, _, mut screen) = videos.remove(0);
        let (mut dropped, token, _still) = videos.remove(0);
        end(&[token]);
        let ended = tokio::time::timeout(Duration::from_secs(5), dropped.next()).await;
        assert!(
            matches!(ended, Ok(None)),
            "its viewer is gone, still watched"
        );
        tokio::io::AsyncWriteExt::write_all(&mut screen, b"picture")
            .await
            .unwrap();
        let next = tokio::time::timeout(Duration::from_secs(5), kept.next()).await;
        assert_eq!(&next.unwrap().unwrap().unwrap()[..], b"picture");
    }

    #[tokio::test]
    async fn control_stream_handles_ping_and_input_over_loopback_quic() {
        let (_screen, reader) = tokio::io::duplex(64);
        let held = Arc::new(AtomicBool::new(false));
        let received = Arc::new(Mutex::new(Vec::<Value>::new()));
        let held_for_host = held.clone();
        let recv_for_host = received.clone();
        let on_input: ControlHandler = Arc::new(move |payload: Value| {
            let held = held_for_host.clone();
            let received = recv_for_host.clone();
            Box::pin(async move {
                let parsed: screen::Input = serde_json::from_value(payload.clone())
                    .map_err(|_| (400, "输入无效".into()))?;
                if !parsed.valid() {
                    return Err((400, "输入无效".into()));
                }
                if !held.load(Ordering::SeqCst) {
                    return Err((409, "先接管这台电脑，再操作。".into()));
                }
                received.lock().unwrap().push(payload);
                Ok(())
            })
        });

        let video = watch(|candidates| async move {
            host_with_control(
                &candidates,
                || async { Ok(tokio::io::BufReader::new(reader)) },
                Some(on_input),
                || true,
            )
            .await
        })
        .await
        .unwrap();

        let ctrl = video.control_channel();
        assert!(!ctrl.is_closed());

        // Ping/pong works over CTL1 stream.
        ctrl.ping().await.unwrap();

        // Input rejected with 409 when takeover is not active.
        let denied = ctrl
            .input(json!({"kind":"move","x":0.5,"y":0.5}))
            .await
            .unwrap();
        assert!(matches!(denied, Err((409, _))));

        // Input rejected with 400 when coordinates are invalid.
        held.store(true, Ordering::SeqCst);
        let invalid = ctrl
            .input(json!({"kind":"move","x":1.5,"y":0.5}))
            .await
            .unwrap();
        assert!(matches!(invalid, Err((400, _))));

        // Valid input succeeds while held and is delivered directly to the host handler.
        let ok = ctrl
            .input(json!({"kind":"mouse_down","x":0.25,"y":0.75,"button":"middle","count":1}))
            .await
            .unwrap();
        assert_eq!(ok, Ok(()));
        assert_eq!(received.lock().unwrap().len(), 1);
        assert_eq!(received.lock().unwrap()[0]["kind"], "mouse_down");
        assert_eq!(received.lock().unwrap()[0]["button"], "middle");

        // Oversized frames are rejected locally before touching CTL1, keeping the stream healthy.
        let huge = "a".repeat(MAX_CONTROL_LINE);
        let too_big = ctrl
            .input(json!({"kind":"text","text":huge}))
            .await
            .unwrap();
        assert!(matches!(too_big, Err((413, _))));
        assert!(ctrl.ping().await.is_ok());

        // Dropping the video stream closes the QUIC connection and control channel.
        drop(video);
        assert!(ctrl.is_closed());
        assert!(ctrl.ping().await.is_err());
    }

    /// The app gives an input up before a stuck computer answers it. That answer is nobody's.
    #[tokio::test]
    async fn an_input_given_up_leaves_no_answer_for_the_next_one() {
        let (_screen, reader) = tokio::io::duplex(64);
        let (seen, mut inputs) = tokio::sync::mpsc::unbounded_channel();
        let stuck = Arc::new(tokio::sync::Semaphore::new(0));
        let gate = stuck.clone();
        let on_input: ControlHandler = Arc::new(move |payload: Value| {
            let (seen, gate) = (seen.clone(), gate.clone());
            Box::pin(async move {
                seen.send(payload["text"].clone()).unwrap();
                let _ = gate.acquire().await;
                Ok(())
            })
        });
        let video = watch(|candidates| async move {
            host_with_control(
                &candidates,
                || async { Ok(tokio::io::BufReader::new(reader)) },
                Some(on_input),
                || true,
            )
            .await
        })
        .await
        .unwrap();
        let ctrl = video.control_channel();
        tokio::select! {
            answered = ctrl.input(json!({"text":"a"})) => panic!("{answered:?}"),
            text = inputs.recv() => assert_eq!(text, Some(json!("a"))),
        }
        stuck.add_permits(1);
        assert_eq!(ctrl.ping().await, Ok(()));
        assert_eq!(ctrl.input(json!({"text":"b"})).await, Ok(Ok(())));
        assert_eq!(inputs.recv().await, Some(json!("b")));
        // Given up while it was written: all of it but the end of the line went out.
        let (mut send, mut recv) = ctrl.inner.connection.open_bi().await.unwrap();
        let cut = b"CTL1{\"type\":\"input\",\"payload\":{\"text\":\"c\"}}";
        send.write_all(cut).await.unwrap();
        drop(send);
        assert!(recv.read_to_end(64).await.unwrap().is_empty());
        assert!(inputs.try_recv().is_err());
    }

    /// The line breaks once an input has gone out: it may have run.
    #[tokio::test]
    async fn an_input_without_an_answer_is_sent_again_only_where_twice_does_no_harm() {
        for (kind, again) in [("click", false), ("key", false), ("mouse_up", true)] {
            let (_screen, reader) = tokio::io::duplex(64);
            let (seen, mut inputs) = tokio::sync::mpsc::unbounded_channel();
            let on_input: ControlHandler = Arc::new(move |_| {
                seen.send(()).unwrap();
                Box::pin(std::future::pending())
            });
            let video = watch(|candidates| async move {
                host_with_control(
                    &candidates,
                    || async { Ok(tokio::io::BufReader::new(reader)) },
                    Some(on_input),
                    || true,
                )
                .await
            })
            .await
            .unwrap();
            let ctrl = video.control_channel();
            let breaks = async {
                inputs.recv().await;
                drop(video);
            };
            let (answer, ()) = tokio::join!(ctrl.input(json!({"kind":kind})), breaks);
            assert_eq!(answer.is_err(), again, "{kind}: {answer:?}");
        }
    }
}
