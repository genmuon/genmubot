//! Shared HTTP connection pools for outbound server requests.
//!
//! Each accessor returns a process-wide pooled `reqwest::Client` so outbound calls reuse TCP/TLS
//! connections and share a single root certificate store instead of rebuilding a client per call.
//! Callers set per-request timeouts (and any custom `User-Agent`) on the `RequestBuilder`.

use std::sync::LazyLock;
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const TCP_KEEPALIVE: Duration = Duration::from_secs(60);

fn base_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT)
        .tcp_keepalive(TCP_KEEPALIVE)
}

/// Standard pooled client with default redirect handling.
pub fn shared() -> &'static reqwest::Client {
    static CLIENT: LazyLock<reqwest::Client> =
        LazyLock::new(|| base_builder().build().expect("shared HTTP client builds"));
    &CLIENT
}

/// Pooled client that refuses HTTP redirects (for OAuth, secret-bearing, or pinned-host calls).
pub fn no_redirect() -> &'static reqwest::Client {
    static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
        base_builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("no-redirect HTTP client builds")
    });
    &CLIENT
}

/// Pooled HTTPS-only client with default redirect handling (for official installer downloads).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn https() -> &'static reqwest::Client {
    static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
        base_builder()
            .https_only(true)
            .build()
            .expect("HTTPS HTTP client builds")
    });
    &CLIENT
}

/// Pooled HTTPS-only client that refuses HTTP redirects (for signed release feeds, connectors, avatars).
pub fn https_no_redirect() -> &'static reqwest::Client {
    static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
        base_builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("HTTPS no-redirect HTTP client builds")
    });
    &CLIENT
}

/// Pooled loopback client bypassing system proxies and refusing redirects.
pub fn no_proxy_no_redirect() -> &'static reqwest::Client {
    static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
        base_builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("no-proxy no-redirect HTTP client builds")
    });
    &CLIENT
}
