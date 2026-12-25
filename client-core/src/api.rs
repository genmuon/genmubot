//! The local server's HTTP API, blocking: run it on a background worker.
//! One deadline per call, mutations never replayed, and the words
//! the server wrote itself (under SERVER_WORDS keys) come back in the app's language.
use std::{
    io::Read,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use serde_json::Value;

use crate::{
    i18n::{self, t},
    server::{Server, State},
    transport::{Failure, Raw, RawStream},
};

const SERVER_WORDS: [&str; 9] = [
    "category",
    "description",
    "empty",
    "error",
    "label",
    "message",
    "reset",
    "tip",
    "title",
];

/// A server said this client is too old for it (426): the desktop checks for its update now
/// instead of at the next scheduled check.
pub static OUTDATED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Clone)]
pub struct Api {
    base: String,
    pub port: u16,
    pub csrf: String,
    native_csrf: String,
    server: Arc<Server>,
    session: Option<u32>,
    http: Option<reqwest::blocking::Client>,
    poll: bool,
}

pub type Reply = Result<Value, String>;
pub type Coded = Result<Value, Refusal>;

/// Result of a conditional `GET` with `If-None-Match`.
#[derive(Debug, Clone, PartialEq)]
pub enum ConditionalGet {
    Modified { value: Value, etag: Option<String> },
    NotModified,
}

/// A refusal in the app's language, and the name the server gave it (`code`) if it named one:
/// act on the name, never on the words.
#[derive(Debug)]
pub struct Refusal {
    pub said: String,
    pub code: Option<String>,
    /// The HTTP status of the refusal; 0 when no reply came back.
    pub status: u16,
}

impl From<String> for Refusal {
    fn from(said: String) -> Self {
        Self {
            said,
            code: None,
            status: 0,
        }
    }
}

/// A streaming HTTP response (such as a remote screen video feed) with its transport metadata.
pub struct StreamResponse {
    pub reader: Box<dyn Read + Send>,
    pub transport: Option<String>,
}

/// An untrusted HTML resource, accepted only with the backend's sandbox policy. The
/// platform host must preserve these headers and must never give this document a native bridge.
pub struct SandboxedPage {
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Translates the server's own words in place.
fn translate(value: &mut Value) {
    i18n::translate_server_value(value, &SERVER_WORDS);
}

impl Api {
    pub fn new(port: u16, server: Arc<Server>, session: Option<u32>) -> Self {
        let http = session.map(|session| {
            let server = server.clone();
            reqwest::blocking::Client::builder()
                // Only this process's loopback listener. Never replay a request or follow a redirect.
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                // Check after TCP connect, before HTTP writes any headers or body. If the
                // child died between the preflight and connect, this socket could be foreign.
                .connector_layer(tower::ServiceBuilder::new().map_result(move |connection| {
                    if server.state() == State::Ready(session) {
                        connection
                    } else {
                        Err(std::io::Error::other("Managed backend session ended").into())
                    }
                }))
                .build()
                .expect("http client")
        });
        Self {
            base: format!("http://127.0.0.1:{port}"),
            port,
            csrf: String::new(),
            native_csrf: String::new(),
            server,
            session,
            http,
            poll: false,
        }
    }

    /// A copy for scheduled workbench reads that can be abandoned on phone foregrounding.
    pub fn for_poll(&self) -> Self {
        Self {
            poll: true,
            ..self.clone()
        }
    }

    pub fn session(&self) -> Option<u32> {
        self.session
    }

    pub fn is_current(&self) -> bool {
        self.session
            .is_some_and(|session| self.server.state() == State::Ready(session))
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}/api{path}", self.base)
    }

    pub fn set_native_csrf(&mut self, token: String) {
        self.native_csrf = token;
    }

    /// Only a phone crosses a network to reach its backend; a desktop's runs beside it.
    fn disconnected(&self) -> String {
        if self.server.transport().is_some() {
            t("连不上 Genmubot，请检查网络。", &[])
        } else {
            t("Genmubot 后台没有回应。", &[])
        }
    }

    /// A mutation whose answer never came or cannot be read: it may have gone through.
    fn unconfirmed() -> String {
        t(
            "没收到结果，可能已经生效。先看看有没有变化，再决定要不要重试。",
            &[],
        )
    }

    /// A failure without words of the server's own. Its status means nothing to most people.
    fn unexplained(status: u16) -> String {
        eprintln!("Genmubot API: no readable answer, HTTP {status}");
        t("没有成功，请稍后再试。", &[])
    }

    /// One request through this session's transport: the owned loopback server, or a phone's
    /// in-process gateway. `limit` bounds the body; one byte more marks it too large.
    fn exchange(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<(&str, Vec<u8>)>,
        timeout: u64,
        limit: Option<usize>,
    ) -> Result<Raw, Failure> {
        if !self.is_current() {
            return Err(Failure::Connect);
        }
        let timeout = Duration::from_secs(timeout);
        if let Some(transport) = self.server.transport() {
            return transport.exchange(
                method,
                &format!("/api{path}"),
                headers,
                body,
                timeout,
                limit,
                self.poll,
            );
        }
        let http = self.http.as_ref().ok_or(Failure::Connect)?;
        let method = reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| Failure::Other)?;
        let mut request = http
            .request(method, self.url(path))
            .header("X-Genmubot-Launch", &self.server.launch)
            .timeout(timeout);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        if let Some((kind, bytes)) = body {
            request = request.header("Content-Type", kind).body(bytes);
        }
        let response = request.send().map_err(|e| {
            if e.is_connect() {
                Failure::Connect
            } else if e.is_timeout() {
                Failure::Timeout
            } else {
                Failure::Other
            }
        })?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
            .collect();
        let mut bytes = Vec::new();
        let read = match limit {
            Some(maximum) => response
                .take(maximum.saturating_add(1) as u64)
                .read_to_end(&mut bytes),
            None => { response }.read_to_end(&mut bytes),
        };
        read.map_err(|_| Failure::Other)?;
        Ok(Raw {
            status,
            headers,
            body: bytes,
        })
    }

    /// A reply read as it comes, a screen's video: the caller reads until it ends or drops it.
    /// The server's refusal comes back as its reason.
    pub fn stream(&self, path: &str, body: Value) -> Result<StreamResponse, String> {
        if !self.is_current() || self.csrf.is_empty() {
            return Err(self.disconnected());
        }
        if let Some(transport) = self.server.transport() {
            let bytes = serde_json::to_vec(&body).unwrap_or_default();
            let reply = transport
                .stream_exchange(
                    &format!("/api{path}"),
                    &[
                        ("X-CSRF-Token", self.csrf.as_str()),
                        ("X-Genmubot-Language", i18n::current()),
                    ],
                    ("application/json", bytes),
                    Duration::from_secs(30),
                )
                .map_err(|_| self.disconnected())?;
            return match reply {
                RawStream::Stream { reader, transport } => Ok(StreamResponse { reader, transport }),
                RawStream::Error { status, body } => {
                    if status == 426 {
                        OUTDATED.store(true, Ordering::Relaxed);
                    }
                    let said: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    Err(said["error"]
                        .as_str()
                        .map(i18n::t_server)
                        .unwrap_or_else(|| self.disconnected()))
                }
            };
        }
        let http = self.http.as_ref().ok_or_else(|| self.disconnected())?;
        let response = http
            .post(self.url(path))
            .header("X-Genmubot-Launch", &self.server.launch)
            .header("X-CSRF-Token", &self.csrf)
            .header("X-Genmubot-Language", i18n::current())
            .header("Content-Type", "application/json")
            .body(serde_json::to_vec(&body).unwrap_or_default())
            // Watched for as long as the page is open; the page asks again after a day.
            .timeout(Duration::from_secs(24 * 3600))
            .send()
            .map_err(|_| self.disconnected())?;
        if !response.status().is_success() {
            let said: Value = response.json().unwrap_or(Value::Null);
            return Err(said["error"]
                .as_str()
                .map(i18n::t_server)
                .unwrap_or_else(|| self.disconnected()));
        }
        let transport = response
            .headers()
            .get("x-genmubot-transport")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        Ok(StreamResponse {
            reader: Box::new(response),
            transport,
        })
    }

    /// The embedded views get their document through the same owned connection as other reads.
    /// Refuse a response without the server's HTML and sandbox headers. The error is what the
    /// owner sees under the view, so it carries the server's own reason when it gave one.
    pub fn page(&self, path: &str) -> Result<SandboxedPage, String> {
        let response = self
            .exchange("GET", path, &[("X-CSRF-Token", &self.csrf)], None, 60, None)
            .map_err(|e| match e {
                Failure::Timeout => t("读取超时。", &[]),
                _ => self.disconnected(),
            })?;
        if !self.is_current() {
            return Err(self.disconnected());
        }
        if !(200..300).contains(&response.status) {
            let said = serde_json::from_slice::<Value>(&response.body)
                .ok()
                .and_then(|body| body["error"].as_str().map(i18n::t_server))
                .filter(|text| !text.trim().is_empty());
            return Err(said.unwrap_or_else(|| Self::unexplained(response.status)));
        }
        let invalid = || Self::unexplained(response.status);
        let kind = response.header("content-type").ok_or_else(invalid)?;
        let policy = response
            .header("content-security-policy")
            .ok_or_else(invalid)?;
        let referrer = response.header("referrer-policy").ok_or_else(invalid)?;
        if kind != "text/html; charset=utf-8"
            || !policy.starts_with("sandbox ")
            || !policy
                .split(';')
                .any(|rule| rule.trim() == "frame-src 'none'")
            || referrer != "no-referrer"
        {
            return Err(invalid());
        }
        let headers = vec![
            ("Content-Type".into(), kind.into()),
            ("Content-Security-Policy".into(), policy.into()),
            ("Referrer-Policy".into(), referrer.into()),
            ("Cache-Control".into(), "no-store".into()),
        ];
        Ok(SandboxedPage {
            headers,
            body: response.body,
        })
    }

    fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<(&str, Vec<u8>)>,
        mutation: bool,
        timeout: u64,
    ) -> Reply {
        self.send_coded(method, path, body, mutation, timeout)
            .map_err(|refusal| refusal.said)
    }

    fn send_raw(
        &self,
        method: &str,
        path: &str,
        extra_headers: &[(&str, &str)],
        body: Option<(&str, Vec<u8>)>,
        mutation: bool,
        timeout: u64,
    ) -> Result<Raw, Refusal> {
        let native = path.starts_with("/desktop-setup/") || path.starts_with("/genmu/");
        let csrf = if native && !self.native_csrf.is_empty() {
            &self.native_csrf
        } else {
            &self.csrf
        };
        if !self.is_current() || (mutation && csrf.is_empty()) {
            return Err(self.disconnected().into());
        }
        let mut headers = Vec::with_capacity(3 + extra_headers.len());
        headers.push(("Accept", "application/json"));
        headers.push(("X-Genmubot-Language", i18n::current()));
        headers.push(("X-CSRF-Token", csrf.as_str()));
        headers.extend_from_slice(extra_headers);
        let response = self.exchange(method, path, &headers, body, timeout, None);
        let signed_out = self.server.transport().is_some()
            && method == "POST"
            && path == "/genmu/signout"
            && response
                .as_ref()
                .is_ok_and(|reply| (200..300).contains(&reply.status));
        if !self.is_current() && !signed_out {
            return Err(if mutation {
                Self::unconfirmed()
            } else {
                self.disconnected()
            }
            .into());
        }
        let response = response.map_err(|e| {
            if mutation && !matches!(e, Failure::Connect) {
                Self::unconfirmed()
            } else if matches!(e, Failure::Timeout) {
                t("读取超时。", &[])
            } else {
                self.disconnected()
            }
        })?;
        if response.status == 426 {
            OUTDATED.store(true, Ordering::Relaxed);
        }
        Ok(response)
    }

    fn decode_json_response(response: Raw, mutation: bool) -> Coded {
        let status = response.status;
        let success = (200..300).contains(&status);
        let refusal = |said| Refusal {
            said,
            code: None,
            status,
        };
        // A gateway that lost the server's answer (502, 504, a relay's 52x) says nothing about
        // the change itself.
        let unsaid = || {
            if mutation && (success || matches!(status, 502 | 504 | 520..=524)) {
                Self::unconfirmed()
            } else {
                Self::unexplained(status)
            }
        };
        let unreadable = || refusal(unsaid());
        let text = String::from_utf8(response.body).map_err(|_| unreadable())?;
        let mut body: Value = match serde_json::from_str(&text) {
            Ok(body) => body,
            Err(_) if status == 413 => {
                return Err(refusal(t("内容太大，减少一些再试。", &[])));
            }
            Err(_) if success && text.trim().is_empty() => Value::Null,
            // The server's own refusals are JSON: other text comes from the framework or a relay.
            Err(_) => return Err(unreadable()),
        };
        translate(&mut body);
        if !success {
            let said = body["error"]
                .as_str()
                .filter(|text| !text.trim().is_empty())
                .or_else(|| {
                    body["message"]
                        .as_str()
                        .filter(|text| !text.trim().is_empty())
                })
                .map(str::to_string);
            return Err(Refusal {
                said: said.unwrap_or_else(unsaid),
                code: body["code"].as_str().map(str::to_owned),
                status,
            });
        }
        Ok(body)
    }

    /// The refusal's words and, when the server named it (`code`), that name.
    fn send_coded(
        &self,
        method: &str,
        path: &str,
        body: Option<(&str, Vec<u8>)>,
        mutation: bool,
        timeout: u64,
    ) -> Coded {
        let response = self.send_raw(method, path, &[], body, mutation, timeout)?;
        Self::decode_json_response(response, mutation)
    }

    /// Conditional `GET` sending `If-None-Match` when `etag` is non-empty.
    /// A `304 Not Modified` returns immediately without UTF-8 decoding, JSON parsing, or translation.
    pub fn get_if_none_match(
        &self,
        path: &str,
        etag: Option<&str>,
    ) -> Result<ConditionalGet, Refusal> {
        let mut extra = Vec::new();
        if let Some(tag) = etag.map(str::trim).filter(|tag| !tag.is_empty()) {
            extra.push(("If-None-Match", tag));
        }
        let response = self.send_raw("GET", path, &extra, None, false, 25)?;
        if response.status == 304 {
            return Ok(ConditionalGet::NotModified);
        }
        let etag = response.header("etag").map(str::to_owned);
        let value = Self::decode_json_response(response, false)?;
        Ok(ConditionalGet::Modified { value, etag })
    }

    fn json(body: Value) -> Option<(&'static str, Vec<u8>)> {
        Some((
            "application/json",
            serde_json::to_vec(&body).unwrap_or_default(),
        ))
    }

    pub fn get(&self, path: &str) -> Reply {
        self.get_slow(path, 25)
    }

    pub fn get_coded(&self, path: &str) -> Coded {
        self.send_coded("GET", path, None, false, 25)
    }

    /// An explicit deadline for catalogue reads that may ask several installed CLIs.
    /// This is still one request through the owned-session transport, with no retries.
    pub fn get_slow(&self, path: &str, seconds: u64) -> Reply {
        self.send("GET", path, None, false, seconds)
    }

    pub fn get_slow_coded(&self, path: &str, seconds: u64) -> Coded {
        self.send_coded("GET", path, None, false, seconds)
    }

    /// A long-poll GET through the poll transport so foreground resume or shutdown cancels it.
    pub fn get_slow_poll(&self, path: &str, seconds: u64) -> Coded {
        self.for_poll().get_slow_coded(path, seconds)
    }

    pub fn post(&self, path: &str, body: Value) -> Reply {
        self.send("POST", path, Self::json(body), true, 15)
    }

    /// For calls that take long on purpose (installs, sign-ins): their own deadline.
    pub fn post_slow(&self, path: &str, body: Value, seconds: u64) -> Reply {
        self.send("POST", path, Self::json(body), true, seconds)
    }

    pub fn post_slow_coded(&self, path: &str, body: Value, seconds: u64) -> Coded {
        self.send_coded("POST", path, Self::json(body), true, seconds)
    }

    pub fn patch(&self, path: &str, body: Value) -> Reply {
        self.patch_slow(path, body, 15)
    }

    /// Vendor probes may visit several configured regions. A longer deadline never
    /// changes mutation replay or session/CSRF checks.
    pub fn patch_slow(&self, path: &str, body: Value, seconds: u64) -> Reply {
        self.send("PATCH", path, Self::json(body), true, seconds)
    }

    pub fn patch_slow_coded(&self, path: &str, body: Value, seconds: u64) -> Coded {
        self.send_coded("PATCH", path, Self::json(body), true, seconds)
    }

    pub fn put(&self, path: &str, body: Value) -> Reply {
        self.put_slow(path, body, 15)
    }

    /// Activating a team checks that its pinned entry and owner workbench are ready.
    pub fn put_slow(&self, path: &str, body: Value, seconds: u64) -> Reply {
        self.send("PUT", path, Self::json(body), true, seconds)
    }

    pub fn delete(&self, path: &str, body: Option<Value>) -> Reply {
        self.delete_slow(path, body, 15)
    }

    /// A delete that takes long on purpose (erasing a team's server): its own deadline.
    pub fn delete_slow(&self, path: &str, body: Option<Value>, seconds: u64) -> Reply {
        self.send("DELETE", path, body.and_then(Self::json), true, seconds)
    }

    /// A raw file body: a slow link can take far longer than a JSON call.
    pub fn upload(&self, path: &str, bytes: Vec<u8>) -> Reply {
        self.upload_coded(path, bytes)
            .map_err(|refusal| refusal.said)
    }

    pub(crate) fn upload_coded(&self, path: &str, bytes: Vec<u8>) -> Coded {
        self.send_coded(
            "POST",
            path,
            Some(("application/octet-stream", bytes)),
            true,
            300,
        )
    }

    /// Bytes as they are (pictures, files), for the image cache and file previews.
    pub fn bytes(&self, path: &str) -> Result<Vec<u8>, String> {
        self.read_bytes(path, None, 60)
    }

    /// Bound a preview's allocation even if the backend returns a larger body than expected.
    pub fn bytes_limited(&self, path: &str, maximum: usize) -> Result<Vec<u8>, String> {
        self.read_bytes(path, Some(maximum), 60)
    }

    /// Bound a large archive download with an explicit timeout in seconds.
    pub fn bytes_limited_slow(
        &self,
        path: &str,
        maximum: usize,
        seconds: u64,
    ) -> Result<Vec<u8>, String> {
        self.read_bytes(path, Some(maximum), seconds)
    }

    fn read_bytes(
        &self,
        path: &str,
        maximum: Option<usize>,
        timeout: u64,
    ) -> Result<Vec<u8>, String> {
        let response = self.exchange(
            "GET",
            path,
            &[("X-CSRF-Token", &self.csrf)],
            None,
            timeout,
            maximum,
        );
        if !self.is_current() {
            return Err(self.disconnected());
        }
        let response = response.map_err(|e| match e {
            Failure::Timeout => t("读取超时，请重试。", &[]),
            _ => self.disconnected(),
        })?;
        if !(200..300).contains(&response.status) {
            // The server's own reason, as every JSON call shows it.
            let said = serde_json::from_slice::<Value>(&response.body)
                .ok()
                .and_then(|body| body["error"].as_str().map(i18n::t_server))
                .filter(|text| !text.trim().is_empty());
            return Err(said.unwrap_or_else(|| Self::unexplained(response.status)));
        }
        if let Some(maximum) = maximum {
            if response.body.len() > maximum {
                return Err(t("下载的文件超过大小限制。", &[]));
            }
        }
        Ok(response.body)
    }

    /// The CSRF token is global and comes with the bootstrap. A failed read keeps the old one:
    /// cleared, every later request of this Api would be refused as a stale session.
    pub fn connect(&mut self) -> Reply {
        self.connect_slow(25)
    }

    pub fn connect_slow(&mut self, seconds: u64) -> Reply {
        let path = if self.native_csrf.is_empty() {
            "/bootstrap"
        } else {
            "/desktop-setup/bootstrap"
        };
        let boot = self.get_slow(path, seconds)?;
        self.csrf = boot["csrf_token"]
            .as_str()
            .filter(|token| !token.is_empty())
            .ok_or_else(|| self.disconnected())?
            .into();
        Ok(boot)
    }

    /// Preserve the authenticated target token while renewing the owned generation/connector.
    pub fn renew_session(&self) -> Result<Self, String> {
        let session = self
            .server
            .advance_session_from(self.session)
            .ok_or_else(|| self.disconnected())?;
        let mut api = Self::new(self.port, self.server.clone(), Some(session));
        api.csrf = self.csrf.clone();
        api.native_csrf = self.native_csrf.clone();
        Ok(api)
    }

    pub fn request_id() -> String {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        format!("desktop-{:x}-{id:x}-{next:x}", std::process::id())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        fs,
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        os::unix::fs::PermissionsExt,
        sync::Mutex,
        thread,
        time::Instant,
    };

    fn ready_dummy_server(port: u16) -> (tempfile::TempDir, Arc<Server>, u32) {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("genmubot");
        fs::write(
            &script,
            "#!/bin/sh\nprintf 'GENMUBOT_DESKTOP_READY\\n'\ncat >/dev/null\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let server = Arc::new(Server::start_with_local_chat_home(
            script,
            port,
            dir.path().to_path_buf(),
            dir.path().join("log"),
            "fixture".into(),
            None,
            None,
        ));
        let deadline = Instant::now() + Duration::from_secs(5);
        let session = loop {
            if let State::Ready(session) = server.state() {
                break session;
            }
            assert!(Instant::now() < deadline, "{:?}", server.state());
            thread::sleep(Duration::from_millis(5));
        };
        (dir, server, session)
    }

    #[test]
    fn malformed_refusals_keep_their_http_status() {
        for (status, body) in [(403, vec![0xff]), (413, b"<html>".to_vec())] {
            let response = Raw {
                status,
                headers: Vec::new(),
                body,
            };
            let error = Api::decode_json_response(response, false).unwrap_err();
            assert_eq!(error.status, status);
        }
    }

    #[test]
    fn a_reply_without_the_server_s_own_words_gets_a_plain_sentence() {
        let said = |status, body: &str, mutation| {
            let response = Raw {
                status,
                headers: Vec::new(),
                body: body.into(),
            };
            Api::decode_json_response(response, mutation)
                .unwrap_err()
                .said
        };
        let refused = said(422, "Failed to deserialize the JSON body", true);
        assert!(!refused.contains("deserialize") && !refused.contains("422"));
        assert_ne!(said(413, "length limit exceeded", true), refused);
        // A save whose answer cannot be read may have landed: it is not called a failure.
        assert_ne!(said(200, "<html>", true), said(200, "<html>", false));
    }

    #[test]
    fn get_if_none_match_handles_200_304_update_and_errors() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new((
            r#"W/"v1""#.to_owned(),
            json!({"bots": [{"id": "b1"}]}).to_string(),
            false,
        )));
        let server_state = state.clone();
        let seen_if_none_match = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let seen_clone = seen_if_none_match.clone();

        let handle = thread::spawn(move || {
            for _ in 0..5 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                reader.read_line(&mut req_line).unwrap();
                let mut inm = None;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some((name, val)) = trimmed.split_once(':') {
                        if name.eq_ignore_ascii_case("if-none-match") {
                            inm = Some(val.trim().to_owned());
                        }
                    }
                }
                seen_clone.lock().unwrap().push(inm.clone());
                let (etag, body, fail) = server_state.lock().unwrap().clone();
                if fail {
                    let err_body = r#"{"error":"boom","code":"test_err"}"#;
                    let resp = format!(
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        err_body.len(),
                        err_body
                    );
                    stream.write_all(resp.as_bytes()).unwrap();
                } else if inm.as_deref() == Some(etag.as_str()) {
                    let resp = format!(
                        "HTTP/1.1 304 Not Modified\r\nETag: {etag}\r\nConnection: close\r\n\r\n"
                    );
                    stream.write_all(resp.as_bytes()).unwrap();
                } else {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: {etag}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    stream.write_all(resp.as_bytes()).unwrap();
                }
            }
        });

        let (_dir, server, session) = ready_dummy_server(port);
        let api = Api::new(port, server.clone(), Some(session));

        // 1. Initial GET without ETag -> 200 Modified with ETag
        let first = api.get_if_none_match("/bots", None).unwrap();
        assert_eq!(
            first,
            ConditionalGet::Modified {
                value: json!({"bots": [{"id": "b1"}]}),
                etag: Some(r#"W/"v1""#.into()),
            }
        );

        // 2. Empty ETag omits If-None-Match header -> 200 Modified
        let empty_tag = api.get_if_none_match("/bots", Some("")).unwrap();
        assert_eq!(
            empty_tag,
            ConditionalGet::Modified {
                value: json!({"bots": [{"id": "b1"}]}),
                etag: Some(r#"W/"v1""#.into()),
            }
        );

        // 3. Matching ETag -> 304 NotModified
        let second = api.get_if_none_match("/bots", Some(r#"W/"v1""#)).unwrap();
        assert_eq!(second, ConditionalGet::NotModified);

        // 4. Server state updates -> 200 Modified with updated ETag
        {
            let mut guard = state.lock().unwrap();
            guard.0 = r#"W/"v2""#.into();
            guard.1 = json!({"bots": [{"id": "b1"}, {"id": "b2"}]}).to_string();
        }
        let third = api.get_if_none_match("/bots", Some(r#"W/"v1""#)).unwrap();
        assert_eq!(
            third,
            ConditionalGet::Modified {
                value: json!({"bots": [{"id": "b1"}, {"id": "b2"}]}),
                etag: Some(r#"W/"v2""#.into()),
            }
        );

        // 5. Server returns 503 error -> Refusal with status + code
        state.lock().unwrap().2 = true;
        let err = api
            .get_if_none_match("/bots", Some(r#"W/"v2""#))
            .unwrap_err();
        assert_eq!(err.status, 503);
        assert_eq!(err.code.as_deref(), Some("test_err"));
        assert_eq!(err.said, "boom");

        handle.join().unwrap();
        server.quit();

        let recorded = seen_if_none_match.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec![
                None,
                None,
                Some(r#"W/"v1""#.into()),
                Some(r#"W/"v1""#.into()),
                Some(r#"W/"v2""#.into()),
            ]
        );
    }
}
