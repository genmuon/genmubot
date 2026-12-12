//! Only this computer reaches the HTTP API directly. Other devices come through the GenmuID relay,
//! which serves the workbench on its own router. Local processes are trusted; these headers are
//! not cryptographic credentials.
use axum::http::HeaderMap;
fn local_host(host: &str) -> bool {
    let port = crate::port();
    host == format!("localhost:{port}") || host == format!("127.0.0.1:{port}")
}
/// `local_origin` is captured from the already-bound desktop listener, never a request
/// header or forwarded origin. It may name only that exact IPv4 loopback listener.
pub fn permits(host: &str, headers: &HeaderMap, local_origin: Option<&str>) -> bool {
    let owned_listener = local_origin.is_some_and(|origin| {
        origin
            .strip_prefix("http://127.0.0.1:")
            .and_then(|port| port.parse::<u16>().ok())
            .is_some_and(|port| port != 0)
            && origin == format!("http://{host}")
    });
    // Never let an HTTP proxy pass a remote request off as local by supplying a local Host.
    (local_host(host) || owned_listener)
        && !headers.keys().any(|k| {
            let n = k.as_str();
            n.starts_with("x-forwarded-") || n == "forwarded" || n == "x-real-ip"
        })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_unchanged_but_proxy_host_downgrade_blocked() {
        assert!(permits("localhost:4317", &HeaderMap::new(), None));
        for name in ["x-forwarded-for", "forwarded", "x-real-ip"] {
            let mut h = HeaderMap::new();
            h.insert(name, "spoof".parse().unwrap());
            assert!(!permits("localhost:4317", &h, None));
        }
    }
    #[test]
    fn no_remote_host_is_admitted_directly() {
        // A proxy forwarding another machine's HTTPS request.
        let mut h = HeaderMap::new();
        for (k, v) in [
            ("x-forwarded-proto", "https"),
            ("x-forwarded-host", "mac.example.test"),
            ("x-forwarded-for", "192.0.2.9"),
        ] {
            h.insert(k, v.parse().unwrap());
        }
        assert!(!permits("mac.example.test", &h, None));
        assert!(!permits("mac.example.test", &HeaderMap::new(), None));
    }
    #[test]
    fn the_actual_owned_listener_is_local_but_other_ports_and_proxy_headers_are_not() {
        let actual = if crate::port() == 48761 { 48763 } else { 48761 };
        let origin = format!("http://127.0.0.1:{actual}");
        let host = format!("127.0.0.1:{actual}");
        assert!(!permits(&host, &HeaderMap::new(), None));
        assert!(permits(&host, &HeaderMap::new(), Some(&origin)));
        for wrong in [
            format!("127.0.0.1:{}", actual + 1),
            format!("localhost:{actual}"),
            format!("evil.invalid:{actual}"),
        ] {
            assert!(!permits(&wrong, &HeaderMap::new(), Some(&origin)));
        }
        for name in ["x-forwarded-for", "forwarded", "x-real-ip"] {
            let mut headers = HeaderMap::new();
            headers.insert(name, "spoof".parse().unwrap());
            assert!(!permits(&host, &headers, Some(&origin)));
        }
        for untrusted in [
            "http://evil.invalid:48761",
            "https://127.0.0.1:48761",
            "http://127.0.0.1:0",
        ] {
            let host = untrusted.split_once("://").unwrap().1;
            assert!(!permits(host, &HeaderMap::new(), Some(untrusted)));
        }
    }
}
