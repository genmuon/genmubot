//! In-process loopback HTTP forward & CONNECT proxy enforcing pre-connection SSRF protection for
//! the shared headless browser host.
//!
//! Every outbound TCP connection from Chromium (top-level navigations, HTTP redirects, `<iframe>`s,
//! subresources, XHR/fetch, and WebSockets) passes through this proxy (`--proxy-server` +
//! `--proxy-bypass-list=<-loopback>`). Before opening an upstream socket, the proxy resolves DNS
//! with a bounded timeout, fails closed on any DNS error or empty result, verifies every resolved
//! IP against [`super::cdp::public_ip`], and dials the validated [`SocketAddr`] directly to defeat
//! DNS rebinding.

use super::cdp::resolve_public_addrs;
use std::net::{Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Semaphore};

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_CONCURRENT_CONNS: usize = 256;
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(15);
const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

const RESP_400: &[u8] =
    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const RESP_403: &[u8] = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const RESP_502: &[u8] =
    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const RESP_200_TUNNEL: &[u8] = b"HTTP/1.1 200 Connection Established\r\n\r\n";

/// Loopback SSRF-filtering forward/CONNECT proxy owned by a single `SharedBrowserHost`.
pub struct EgressProxy {
    addr: SocketAddr,
    /// The proxy's tasks end when this is dropped.
    _open: watch::Sender<()>,
}

impl EgressProxy {
    pub async fn start() -> Result<Self, std::io::Error> {
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
        let addr = listener.local_addr()?;
        let (open, mut closed) = watch::channel(());
        let permits = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNS));

        tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    biased;
                    _ = closed.changed() => break,
                    res = listener.accept() => res,
                };
                let Ok((stream, _peer)) = accepted else {
                    // It may pass, like having too many open files, and the running browser has
                    // no other way out.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let Ok(permit) = permits.clone().try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let mut closed = closed.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    tokio::select! {
                        biased;
                        _ = closed.changed() => {}
                        _ = handle_client(stream) => {}
                    }
                });
            }
        });

        Ok(Self { addr, _open: open })
    }

    #[cfg(test)]
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn proxy_url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

async fn handle_client(mut client: TcpStream) {
    let (buf, header_end) = match read_http_head(&mut client).await {
        Ok(Some(head)) => head,
        Ok(None) => return,
        Err(_) => {
            let _ = client.write_all(RESP_400).await;
            return;
        }
    };

    let Ok(head_str) = std::str::from_utf8(&buf[..header_end]) else {
        let _ = client.write_all(RESP_400).await;
        return;
    };

    let mut lines = head_str.split("\r\n");
    let Some(request_line) = lines.next() else {
        let _ = client.write_all(RESP_400).await;
        return;
    };
    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        let _ = client.write_all(RESP_400).await;
        return;
    };
    if !version.starts_with("HTTP/1.") {
        let _ = client.write_all(RESP_400).await;
        return;
    }

    let leftover = &buf[header_end..];
    if method.eq_ignore_ascii_case("CONNECT") {
        handle_connect(&mut client, target, leftover).await;
    } else {
        handle_http_forward(&mut client, method, target, version, lines, leftover).await;
    }
}

async fn handle_connect(client: &mut TcpStream, authority: &str, leftover: &[u8]) {
    let Some((host, port)) = parse_connect_authority(authority) else {
        let _ = client.write_all(RESP_403).await;
        return;
    };
    let Ok(addrs) = resolve_public_addrs(host, port).await else {
        let _ = client.write_all(RESP_403).await;
        return;
    };
    let Ok(mut upstream) = connect_pinned(&addrs).await else {
        let _ = client.write_all(RESP_502).await;
        return;
    };
    if client.write_all(RESP_200_TUNNEL).await.is_err() {
        return;
    }
    if !leftover.is_empty() && upstream.write_all(leftover).await.is_err() {
        return;
    }
    let _ = tokio::io::copy_bidirectional(client, &mut upstream).await;
}

async fn handle_http_forward<'a, I>(
    client: &mut TcpStream,
    method: &str,
    target: &str,
    version: &str,
    headers: I,
    leftover: &[u8],
) where
    I: Iterator<Item = &'a str>,
{
    let Ok(parsed) = reqwest::Url::parse(target) else {
        let _ = client.write_all(RESP_400).await;
        return;
    };
    if parsed.scheme() != "http" {
        let _ = client.write_all(RESP_403).await;
        return;
    }
    let Some(host) = parsed.host_str() else {
        let _ = client.write_all(RESP_403).await;
        return;
    };
    let port = parsed.port_or_known_default().unwrap_or(80);
    let Ok(addrs) = resolve_public_addrs(host, port).await else {
        let _ = client.write_all(RESP_403).await;
        return;
    };
    let Ok(mut upstream) = connect_pinned(&addrs).await else {
        let _ = client.write_all(RESP_502).await;
        return;
    };

    let mut origin_target = parsed.path().to_owned();
    if origin_target.is_empty() {
        origin_target.push('/');
    }
    if let Some(query) = parsed.query() {
        origin_target.push('?');
        origin_target.push_str(query);
    }

    let raw_headers: Vec<&str> = headers.take_while(|line| !line.is_empty()).collect();
    let is_upgrade = raw_headers.iter().any(|line| {
        line.split_once(':')
            .is_some_and(|(name, _)| name.trim().eq_ignore_ascii_case("upgrade"))
    });

    let mut out = String::with_capacity(512);
    out.push_str(method);
    out.push(' ');
    out.push_str(&origin_target);
    out.push(' ');
    out.push_str(version);
    out.push_str("\r\n");

    let mut saw_host = false;
    for line in raw_headers {
        let Some((name, _value)) = line.split_once(':') else {
            continue;
        };
        let trimmed_name = name.trim();
        if trimmed_name.eq_ignore_ascii_case("proxy-connection")
            || trimmed_name.eq_ignore_ascii_case("proxy-authorization")
        {
            continue;
        }
        if !is_upgrade && trimmed_name.eq_ignore_ascii_case("connection") {
            continue;
        }
        if trimmed_name.eq_ignore_ascii_case("host") {
            saw_host = true;
        }
        out.push_str(line);
        out.push_str("\r\n");
    }

    if !saw_host {
        if port == 80 {
            out.push_str(&format!("Host: {host}\r\n"));
        } else {
            out.push_str(&format!("Host: {host}:{port}\r\n"));
        }
    }
    if !is_upgrade {
        out.push_str("Connection: close\r\n");
    }
    out.push_str("\r\n");

    if upstream.write_all(out.as_bytes()).await.is_err() {
        return;
    }
    if !leftover.is_empty() && upstream.write_all(leftover).await.is_err() {
        return;
    }
    let _ = tokio::io::copy_bidirectional(client, &mut upstream).await;
}

async fn read_http_head(stream: &mut TcpStream) -> Result<Option<(Vec<u8>, usize)>, &'static str> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + HEADER_READ_TIMEOUT;
    loop {
        if let Some(end) = find_header_end(&buf) {
            if end > MAX_HEADER_BYTES {
                return Err("request headers too large");
            }
            return Ok(Some((buf, end)));
        }
        if buf.len() >= MAX_HEADER_BYTES {
            return Err("request headers too large");
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err("header read timeout");
        }
        let n = match tokio::time::timeout(remaining, stream.read(&mut chunk)).await {
            Ok(Ok(n)) => n,
            Ok(Err(_)) => return Err("client read error"),
            Err(_) => return Err("header read timeout"),
        };
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            return Err("unexpected EOF while reading headers");
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

/// The host and port of `host:port`. An IPv6 address has to be in brackets.
fn parse_connect_authority(authority: &str) -> Option<(&str, u16)> {
    let (host, port) = authority.rsplit_once(':')?;
    let valid = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(v6) => v6.parse::<Ipv6Addr>().is_ok(),
        None => !host.contains(['[', ']', ':', '@']),
    };
    valid.then_some((host, port.parse().ok()?))
}

async fn connect_pinned(addrs: &[SocketAddr]) -> Result<TcpStream, std::io::Error> {
    let mut last_err = None;
    for &addr in addrs {
        match tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(err)) => last_err = Some(err),
            Err(_) => {
                last_err = Some(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "upstream connect timed out",
                ));
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            "no upstream addresses",
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn send_proxy_request(proxy_addr: SocketAddr, raw_req: &str) -> String {
        let mut stream = TcpStream::connect(proxy_addr).await.unwrap();
        stream.write_all(raw_req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        let mut buf = [0u8; 1024];
        loop {
            let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
                .await
                .expect("proxy response timed out")
                .unwrap();
            if n == 0 {
                break;
            }
            resp.extend_from_slice(&buf[..n]);
            if resp.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        String::from_utf8_lossy(&resp).into_owned()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_proxy_outlives_a_moment_with_no_file_to_spare() {
        // The limit on open files is the whole process's, so a child runs into it.
        if std::env::var_os("GENMUBOT_TEST_FEW_FILES").is_none() {
            let status = tokio::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(
                    "ulimit -n 64 && exec \"$0\" the_proxy_outlives_a_moment_with_no_file_to_spare",
                )
                .arg(std::env::current_exe().unwrap())
                .env("GENMUBOT_TEST_FEW_FILES", "1")
                .status()
                .await
                .unwrap();
            assert!(status.success());
            return;
        }
        let proxy = EgressProxy::start().await.unwrap();
        // The proxy's own task first runs at the sleep, with this one waiting and no file left.
        let _waiting = std::net::TcpStream::connect(proxy.addr()).unwrap();
        let mut files = Vec::new();
        while let Ok(file) = std::fs::File::open("/dev/null") {
            files.push(file);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(files);

        let next = send_proxy_request(proxy.addr(), "CONNECT 127.0.0.1:80 HTTP/1.1\r\n\r\n").await;
        assert!(next.starts_with("HTTP/1.1 403 Forbidden"), "{next:?}");
    }

    #[tokio::test]
    async fn egress_proxy_rejects_loopback_metadata_and_ipv4_mapped_v6_with_403() {
        let proxy = EgressProxy::start().await.unwrap();
        let addr = proxy.addr();

        for target in [
            "127.0.0.1:4317",
            "169.254.169.254:80",
            "[::ffff:127.0.0.1]:4317",
            "[::ffff:169.254.169.254]:80",
            "[::1]:4317",
            "[::127.0.0.1]:80",
            "[64:ff9b::169.254.169.254]:80",
            "[::ffff:0:127.0.0.1]:80",
            "localhost:4317",
            "metadata.google.internal:80",
            "definitely-nonexistent.invalid:443",
            // Public addresses, but no host and port.
            "8.8.8.8",
            "8.8.8.8:",
            "8.8.8.8:0",
            "8.8.8.8:65536",
            "8.8.8.8:https",
            "user@8.8.8.8:443",
            ":443",
            "[]:443",
            "2001:4860:4860::8888:443",
            "[2001:4860:4860::8888]",
            "[2001:4860:4860::8888]443",
            "[2001:4860:4860::8888]x:443",
            "[2001:4860:4860::8888:443",
            "[8.8.8.8]]:443",
        ] {
            let req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n");
            let resp = send_proxy_request(addr, &req).await;
            assert!(
                resp.starts_with("HTTP/1.1 403 Forbidden"),
                "CONNECT {target} must be rejected with 403, got: {resp:?}"
            );
        }

        let spaced = send_proxy_request(addr, "CONNECT 8.8.8.8 :443 HTTP/1.1\r\n\r\n").await;
        assert!(spaced.starts_with("HTTP/1.1 400"), "{spaced:?}");
        for (target, host) in [
            ("example.com:443", "example.com"),
            ("[2001:4860:4860::8888]:443", "[2001:4860:4860::8888]"),
        ] {
            assert_eq!(parse_connect_authority(target), Some((host, 443)));
        }

        for url in [
            "http://127.0.0.1:4317/api/bots",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::ffff:127.0.0.1]:4317/api/bots",
            "http://[::ffff:169.254.169.254]/latest/meta-data/",
            "http://[::1]:4317/",
            "http://[64:ff9b::127.0.0.1]/",
            "http://[::ffff:0:127.0.0.1]/",
            "http://localhost:4317/api/bots",
            "http://definitely-nonexistent.invalid/",
            "file:///etc/passwd",
        ] {
            let req = format!("GET {url} HTTP/1.1\r\nHost: blocked.test\r\n\r\n");
            let resp = send_proxy_request(addr, &req).await;
            assert!(
                resp.starts_with("HTTP/1.1 403 Forbidden"),
                "GET {url} must be rejected with 403, got: {resp:?}"
            );
        }

        drop(proxy);
    }
}
