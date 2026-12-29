#![cfg(unix)]
//! Local protocol stand-ins only. Each test owns its temporary home, child and loopback port.

use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    sync::{mpsc, Arc},
    thread,
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use genmubot_client_core::{collab, i18n, live::Link, Api, Server, State};
use serde_json::{json, Value};
use std::sync::Mutex;

// The language header test changes the process locale. Keep it stable across error comparisons.
static LANGUAGE: Mutex<()> = Mutex::new(());

struct Owner {
    server: Arc<Server>,
    home: tempfile::TempDir,
}

impl Owner {
    fn new(port: u16) -> Self {
        let home = tempfile::tempdir().unwrap();
        let script = home.path().join("backend-fixture");
        fs::write(
            &script,
            concat!(
                "#!/bin/sh\n",
                "printf '%s\\n%s\\n' \"$HOME\" \"$USERPROFILE\" > \"$HOME/observed-home\"\n",
                "printf 'GENMUBOT_DESKTOP_READY\\n'\n",
                "cat >/dev/null\n",
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        // Long enough for a machine busy with other builds: 3 seconds failed the release check
        // two times in three.
        let deadline = Instant::now() + Duration::from_secs(30);
        let server = loop {
            let server = Arc::new(Server::start(
                script.clone(),
                port,
                home.path().to_owned(),
                home.path().join("backend.log"),
                "Fixture failed".into(),
            ));
            while !matches!(server.state(), State::Ready(_) | State::Failed(_)) {
                assert!(Instant::now() < deadline, "fixture: {:?}", server.state());
                thread::sleep(Duration::from_millis(10));
            }
            match server.state() {
                // A process another test is just starting can still hold the script open for writing
                // ("Text file busy" on Linux). The state only has the words for the person.
                State::Failed(why) => {
                    assert!(Instant::now() < deadline, "fixture: {why}");
                    thread::sleep(Duration::from_millis(10));
                }
                _ => break server,
            }
        };
        Self { server, home }
    }

    fn api(&self, port: u16) -> Api {
        let State::Ready(session) = self.server.state() else {
            panic!("fixture not ready")
        };
        Api::new(port, self.server.clone(), Some(session))
    }
}

fn listener() -> TcpListener {
    TcpListener::bind(("127.0.0.1", 0)).unwrap()
}

fn request(stream: &mut TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut bytes = Vec::new();
    loop {
        let mut part = [0; 4096];
        let n = stream.read(&mut part).unwrap();
        assert_ne!(n, 0, "request ended before its headers");
        bytes.extend_from_slice(&part[..n]);
        let Some(end) = bytes.windows(4).position(|s| s == b"\r\n\r\n") else {
            continue;
        };
        let header = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
        let len = header
            .lines()
            .find_map(|s| s.strip_prefix("content-length: "))
            .map_or(0, |s| s.parse().unwrap());
        if bytes.len() >= end + 4 + len {
            break;
        }
    }
    String::from_utf8(bytes).unwrap()
}

fn serve_once(listener: TcpListener, reply: String) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let request = request(&mut stream);
        stream.write_all(reply.as_bytes()).unwrap();
        tx.send(request).unwrap();
    });
    rx
}

fn response(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
        body.len()
    )
}

#[test]
fn explicit_home_is_passed_to_the_owned_backend_on_unix() {
    let listener = listener();
    let owner = Owner::new(listener.local_addr().unwrap().port());
    let observed = fs::read_to_string(owner.home.path().join("observed-home")).unwrap();
    let home = owner.home.path().display().to_string();
    assert_eq!(observed, format!("{home}\n{home}\n"));
}

#[test]
fn a_preview_body_is_bounded_and_the_exact_boundary_is_not_truncated() {
    for (body, accepted) in [("abcd", true), ("abcde", false)] {
        let listener = listener();
        let port = listener.local_addr().unwrap().port();
        let owner = Owner::new(port);
        let request = serve_once(listener, response("200 OK", "", body));
        let reply = owner.api(port).bytes_limited("/preview", 4);
        if accepted {
            assert_eq!(reply.unwrap(), b"abcd");
        } else {
            assert!(reply.is_err());
        }
        assert!(request
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .starts_with("GET /api/preview "));
    }
}

#[test]
fn a_refused_file_read_says_the_server_s_reason() {
    let listener = listener();
    let port = listener.local_addr().unwrap().port();
    let owner = Owner::new(port);
    let body = r#"{"error":"没有译文的一句原因"}"#;
    let _request = serve_once(listener, response("400 Bad Request", "", body));
    assert_eq!(
        owner.api(port).bytes("/space/file").unwrap_err(),
        "没有译文的一句原因"
    );
}

#[test]
fn http_errors_skip_blank_fields_and_keep_a_status_when_both_are_blank() {
    for (body, expected) in [
        (
            json!({"error":"", "message":"Readable fixture error"}),
            Some("Readable fixture error"),
        ),
        (
            json!({"error":" \t\n", "message":"Readable fixture error"}),
            Some("Readable fixture error"),
        ),
        (
            json!({"error":"Preferred fixture error", "message":"Other fixture error"}),
            Some("Preferred fixture error"),
        ),
        (json!({"error":"", "message":""}), None),
        (json!({"error":" \t\n", "message":" \r\n"}), None),
    ] {
        let listener = listener();
        let port = listener.local_addr().unwrap().port();
        let owner = Owner::new(port);
        let captured = serve_once(
            listener,
            response(
                "400 Bad Request",
                "Content-Type: application/json\r\n",
                &body.to_string(),
            ),
        );
        let error = owner.api(port).get("/genmu/status").unwrap_err();
        if let Some(expected) = expected {
            assert_eq!(error, expected);
        } else {
            assert!(!error.trim().is_empty());
            assert!(!error.contains("400"), "a bare status is shown: {error}");
        }
        assert!(captured
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .starts_with("GET /api/genmu/status HTTP/1.1"));
    }
}

#[test]
fn unknown_listener_never_receives_credentials() {
    let listener = listener();
    listener.set_nonblocking(true).unwrap();
    let owner = Arc::new(Server::failed("not our child".into()));
    let mut api = Api::new(listener.local_addr().unwrap().port(), owner, None);
    api.csrf = "fixture-token".into();
    assert!(api.post("/bots", json!({"name": "fixture"})).is_err());
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn retired_session_cannot_send_to_a_replacement_listener() {
    let listener = listener();
    let port = listener.local_addr().unwrap().port();
    let owner = Owner::new(port);
    let mut api = owner.api(port);
    api.csrf = "fixture-token".into();
    owner.server.quit();
    listener.set_nonblocking(true).unwrap();
    assert!(!api.is_current());
    assert!(api.post("/bots", json!({})).is_err());
    assert!(api.get_slow("/providers", 30).is_err());
    assert!(api
        .patch_slow("/vendors/fixture", json!({"api_key":"synthetic-key"}), 60)
        .is_err());
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn extended_deadline_reads_and_patches_use_the_same_owned_csrf_transport() {
    let listener = listener();
    let port = listener.local_addr().unwrap().port();
    let owner = Owner::new(port);
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let captured = request(&mut stream);
            stream
                .write_all(
                    response(
                        "200 OK",
                        "Content-Type: application/json\r\n",
                        r#"{"ok":true}"#,
                    )
                    .as_bytes(),
                )
                .unwrap();
            tx.send(captured).unwrap();
        }
    });
    let mut api = owner.api(port);
    api.csrf = "fixture-token".into();
    api.get_slow("/providers", 30).unwrap();
    api.patch_slow("/vendors/fixture", json!({"api_key":"synthetic-key"}), 60)
        .unwrap();
    let read = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(read.starts_with("GET /api/providers HTTP/1.1"));
    assert!(read
        .to_lowercase()
        .contains("x-csrf-token: fixture-token\r\n"));
    let write = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(write.starts_with("PATCH /api/vendors/fixture HTTP/1.1"));
    assert!(write
        .to_lowercase()
        .contains("x-csrf-token: fixture-token\r\n"));
    let body: serde_json::Value =
        serde_json::from_str(write.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(body["api_key"], "synthetic-key");
}

#[test]
fn csrf_language_and_manual_retry_id_share_the_single_transport() {
    let _language = LANGUAGE.lock().unwrap();
    i18n::set_language("ja");
    let listener = listener();
    let port = listener.local_addr().unwrap().port();
    let owner = Owner::new(port);
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for body in [r#"{"csrf_token":"fixture-token"}"#, r#"{"ok":true}"#] {
            let (mut stream, _) = listener.accept().unwrap();
            let captured = request(&mut stream);
            stream
                .write_all(
                    response("200 OK", "Content-Type: application/json\r\n", body).as_bytes(),
                )
                .unwrap();
            tx.send(captured).unwrap();
        }
    });
    let mut api = owner.api(port);
    api.connect().unwrap();
    api.post(
        "/bots/fixture-bot/messages",
        json!({"content":"中文草稿","attachment_ids":[],"request_id":"fixture-stable-id"}),
    )
    .unwrap();
    let bootstrap = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(bootstrap.starts_with("GET /api/bootstrap HTTP/1.1"));
    let sent = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let lower = sent.to_lowercase();
    assert!(lower.contains("x-csrf-token: fixture-token\r\n"));
    assert!(lower.contains("x-genmubot-language: ja\r\n"));
    let body: serde_json::Value =
        serde_json::from_str(sent.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(body["request_id"], "fixture-stable-id");
    assert_eq!(body["content"], "中文草稿");
}

#[test]
fn redirects_are_not_followed() {
    let listener = listener();
    let destination = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    destination.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let owner = Owner::new(port);
    let reply = response(
        "302 Found",
        &format!(
            "Location: http://127.0.0.1:{}/stolen\r\n",
            destination.local_addr().unwrap().port()
        ),
        "",
    );
    let captured = serve_once(listener, reply);
    assert!(owner.api(port).get("/bootstrap").is_err());
    captured.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(
        destination.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn a_dropped_mutation_response_is_not_replayed() {
    let listener = listener();
    let port = listener.local_addr().unwrap().port();
    let owner = Owner::new(port);
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let captured = request(&mut stream);
        drop(stream);
        listener.set_nonblocking(true).unwrap();
        thread::sleep(Duration::from_millis(150));
        tx.send((captured, listener.accept().is_err())).unwrap();
    });
    let mut api = owner.api(port);
    // A local refusal has no server-side effect. Losing a response after
    // submission is uncertain and must have a different user-visible outcome.
    api.csrf.clear();
    let never_sent = api.post("/bots", json!({"name":"blocked"})).unwrap_err();
    api.csrf = "fixture-token".into();
    let unconfirmed = api.post("/bots", json!({"name": "fixture"})).unwrap_err();
    assert_ne!(never_sent, unconfirmed);
    let (captured, no_repeat) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(captured.starts_with("POST /api/bots HTTP/1.1"));
    assert!(no_repeat);
}

#[test]
fn a_change_whose_answer_a_gateway_lost_may_have_been_made() {
    let _language = LANGUAGE.lock().unwrap();
    let told = |status: &str, change: bool| {
        let listener = listener();
        let port = listener.local_addr().unwrap().port();
        let owner = Owner::new(port);
        let captured = serve_once(listener, response(status, "", "<html>relay</html>"));
        let mut api = owner.api(port);
        api.csrf = "fixture-token".into();
        let error = if change {
            api.post("/bots", json!({"name": "fixture"})).unwrap_err()
        } else {
            api.get("/bots").unwrap_err()
        };
        captured.recv_timeout(Duration::from_secs(3)).unwrap();
        error
    };
    assert_ne!(
        told("504 Gateway Timeout", true),
        told("400 Bad Request", true)
    );
    assert_eq!(
        told("504 Gateway Timeout", false),
        told("400 Bad Request", true)
    );
}

#[test]
fn html_without_the_backend_sandbox_is_rejected() {
    for headers in [
        "Content-Type: text/html; charset=utf-8\r\n",
        "Content-Type: text/html; charset=utf-8\r\nContent-Security-Policy: sandbox allow-scripts; frame-src 'none'\r\n",
    ] {
        let listener = listener();
        let port = listener.local_addr().unwrap().port();
        let owner = Owner::new(port);
        let captured = serve_once(listener, response("200 OK", headers, "<html></html>"));
        assert!(owner.api(port).page("/islands/fixture/content").is_err());
        captured.recv_timeout(Duration::from_secs(3)).unwrap();
    }
}

#[test]
fn sandboxed_html_keeps_policy_headers_for_the_native_host() {
    let listener = listener();
    let port = listener.local_addr().unwrap().port();
    let owner = Owner::new(port);
    let headers = "Content-Type: text/html; charset=utf-8\r\nContent-Security-Policy: sandbox allow-scripts; frame-src 'none'\r\nReferrer-Policy: no-referrer\r\n";
    let captured = serve_once(
        listener,
        response("200 OK", headers, "<html>fixture</html>"),
    );
    let page = owner.api(port).page("/islands/fixture/content").unwrap();
    assert!(
        page.headers
            .iter()
            .any(|(key, value)| key == "Content-Security-Policy"
                && value.contains("frame-src 'none'"))
    );
    assert!(page
        .headers
        .iter()
        .any(|(key, value)| key == "Referrer-Policy" && value == "no-referrer"));
    assert_eq!(page.body, b"<html>fixture</html>");
    captured.recv_timeout(Duration::from_secs(3)).unwrap();
}

struct Page {
    doc: collab::yrs::Doc,
    /// Empty once deleted.
    path: &'static str,
    writable: bool,
    generation: u32,
    b_client: Option<String>,
    b_closed: Option<mpsc::Receiver<()>>,
    /// Each line with who sent it; a line's seq is its place plus one.
    log: Vec<(String, Value)>,
}

impl Page {
    /// A page open to everyone and saying nothing yet, on a server of its own.
    fn serve() -> (Arc<Mutex<Page>>, Owner, Api) {
        let listener = listener();
        let port = listener.local_addr().unwrap().port();
        let owner = Owner::new(port);
        let page = Arc::new(Mutex::new(Page {
            doc: collab::load(collab::Kind::Page, "").unwrap(),
            path: "mine/笔记.md",
            writable: true,
            generation: 1,
            b_client: None,
            b_closed: None,
            log: Vec::new(),
        }));
        serve_page(listener, page.clone());
        let mut api = owner.api(port);
        api.csrf = "fixture-token".into();
        (page, owner, api)
    }

    fn text(&self) -> String {
        collab::text(&self.doc, collab::Kind::Page)
    }

    /// Started again: the same text in a new document, so everyone joins again.
    fn restart(&mut self) {
        self.doc = collab::load(collab::Kind::Page, &self.text()).unwrap();
        self.generation += 1;
        self.log.clear();
    }

    fn reply(
        &mut self,
        method: &str,
        target: &str,
        body: &str,
        wait_for_close: &mut Option<mpsc::Receiver<()>>,
    ) -> Value {
        let url = reqwest::Url::parse(&format!("http://local{target}")).unwrap();
        let ask = |key: &str| {
            url.query_pairs()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.into_owned())
        };
        let body: Value = serde_json::from_str(body).unwrap_or_default();
        let client = ask("client")
            .or_else(|| body["client"].as_str().map(str::to_owned))
            .unwrap();
        let generation = self.generation.to_string();
        let peer =
            |cursor: &Value| json!({"peer": {"client": client, "name": client, "cursor": cursor}});
        match (method, url.path()) {
            // By the place it had when this client joined last, or else by its path.
            ("POST", "/api/space/live/join")
                if self.path.is_empty() || body["at"].is_null() && body["path"] != self.path =>
            {
                json!({"gone": true})
            }
            ("POST", "/api/space/live/join") => {
                if body["name"] == "B" {
                    self.b_client = Some(client.clone());
                }
                self.log.push((client.clone(), peer(&Value::Null)));
                json!({"generation": generation, "kind": "page", "writable": self.writable,
                    "at": {"path": self.path}, "state": B64.encode(collab::state(&self.doc)), "peers": [], "seq": self.log.len()})
            }
            ("GET", "/api/space/live/poll")
                if ask("generation").as_deref() != Some(&generation) =>
            {
                if self.b_client.as_ref() == Some(&client) {
                    // B has not learned about the restart from polling when it closes.
                    json!({"lines": [], "seq": ask("after").unwrap().parse::<usize>().unwrap()})
                } else {
                    json!({"reset": true})
                }
            }
            ("GET", "/api/space/live/poll") => {
                let after: usize = ask("after").unwrap().parse().unwrap();
                let lines: Vec<&Value> = self.log[after..]
                    .iter()
                    .filter(|(from, _)| *from != client)
                    .map(|(_, line)| line)
                    .collect();
                json!({"lines": lines, "seq": self.log.len()})
            }
            ("POST", "/api/space/live")
                if body["generation"] != generation
                    || ask("path").as_deref() != Some(self.path) =>
            {
                if self.b_client.as_ref() == Some(&client) {
                    *wait_for_close = self.b_closed.take();
                }
                json!({"reset": true})
            }
            ("POST", "/api/space/live") => {
                if let Some(update) = body["update"].as_str() {
                    collab::apply(&self.doc, &B64.decode(update).unwrap()).unwrap();
                    self.log.push((client.clone(), json!({"update": update})));
                }
                if !body["cursor"].is_null() {
                    self.log.push((client.clone(), peer(&body["cursor"])));
                }
                json!({"ok": true})
            }
            ("POST", "/api/space/live/leave") => {
                if self.b_client.as_ref() == Some(&client) && body["generation"] != generation {
                    return json!({"reset": true});
                }
                self.log.push((client.clone(), json!({"left": client})));
                json!({"ok": true})
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}

fn serve_page(listener: TcpListener, page: Arc<Mutex<Page>>) {
    thread::spawn(move || {
        for stream in listener.incoming() {
            let (Ok(mut stream), page) = (stream, page.clone()) else {
                return;
            };
            thread::spawn(move || {
                let raw = request(&mut stream);
                let (head, body) = raw.split_once("\r\n\r\n").unwrap();
                let mut words = head.split(' ');
                let (method, target) = (words.next().unwrap(), words.next().unwrap());
                let mut wait_for_close = None;
                let reply = page
                    .lock()
                    .unwrap()
                    .reply(method, target, body, &mut wait_for_close);
                if let Some(closed) = wait_for_close {
                    closed.recv_timeout(Duration::from_secs(3)).unwrap();
                }
                if reply["lines"] == json!([]) {
                    // A quiet long poll, shortened.
                    thread::sleep(Duration::from_millis(200));
                }
                let json = "Content-Type: application/json\r\n";
                let _ = stream.write_all(response("200 OK", json, &reply.to_string()).as_bytes());
            });
        }
    });
}

fn eventually(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn quiet() -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(|| ())
}

/// What `link` shows, once it has joined.
fn text(link: &Link) -> Option<String> {
    let s = link.shared.lock().unwrap();
    s.replica.as_ref().map(|r| r.text())
}

/// Types `words` at the end of the page.
fn type_in(link: &Link, words: &str) {
    let mut s = link.shared.lock().unwrap();
    let replica = s.replica.as_mut().unwrap();
    let typed = replica.text() + words;
    replica.set(&typed).unwrap();
    let caret = replica.caret(typed.len(), typed.len());
    drop(s);
    link.changed(Some(caret));
}

#[test]
fn what_was_typed_while_away_is_sent_where_the_page_is_now_or_kept() {
    let (page, _owner, api) = Page::serve();
    let open = |path: &str, before: Option<&Link>| {
        Link::open_with_wake(api.clone(), path, "A", quiet(), before)
    };
    let change = |f: fn(&mut Page)| {
        let mut page = page.lock().unwrap();
        page.restart();
        f(&mut page);
    };
    let link = open("mine/笔记.md", None);
    eventually("joined", || text(&link).is_some());

    // Renamed before this client noticed that its document was opened again.
    change(|page| page.path = "mine/改名.md");
    type_in(&link, "一\n");
    eventually("sent to the page by its new name", || {
        page.lock().unwrap().text() == "一\n" && !link.unsent()
    });
    assert_eq!(link.shared.lock().unwrap().path, "mine/改名.md");

    // Read-only: they stay here, closed or not, and go once it may be written again.
    change(|page| page.writable = false);
    type_in(&link, "二\n");
    link.close();
    eventually("given up on", || link.stuck());
    assert_eq!(text(&link).unwrap(), "一\n二\n");
    change(|page| page.writable = true);
    let link = open("mine/改名.md", Some(&link));
    eventually("sent after all", || {
        page.lock().unwrap().text() == "一\n二\n" && !link.unsent()
    });

    // Deleted, then put back.
    change(|page| page.path = "");
    type_in(&link, "三\n");
    eventually("told it is gone", || link.stuck());
    assert!(link.shared.lock().unwrap().gone);
    assert_eq!(text(&link).unwrap(), "一\n二\n三\n");
    change(|page| page.path = "mine/改名.md");
    let link = open("mine/改名.md", Some(&link));
    eventually("sent to the page put back", || {
        page.lock().unwrap().text() == "一\n二\n三\n" && !link.unsent()
    });
}

#[test]
fn what_was_typed_before_the_app_quit_is_sent_once_when_it_starts_again() {
    let (page, _owner, api) = Page::serve();
    let open = |before: Option<&Link>| {
        Link::open_with_wake(api.clone(), "mine/笔记.md", "A", quiet(), before)
    };
    let link = open(None);
    eventually("joined", || text(&link).is_some());
    page.lock().unwrap().writable = false;
    page.lock().unwrap().restart();
    type_in(&link, "一\n");
    link.close();
    eventually("given up on", || link.stuck());
    let kept = link.keep(None).unwrap();

    let left = Link::restored("mine/笔记.md", &kept).unwrap();
    assert!(!left.is_current() && left.unsent() && !left.stuck());
    page.lock().unwrap().writable = true;
    // The next link gets lost with its session, or the app quits before it is there.
    drop(open(Some(&left)));
    assert!(left.keep(None).is_some() && left.unsent_mark() != 0);
    let link = open(Some(&left));
    eventually("sent after all", || {
        text(&link).is_some() && link.keep(None).is_none() && link.unsent_mark() == 0
    });
    assert_eq!(page.lock().unwrap().text(), "一\n");
}

#[test]
fn two_links_type_at_once_and_nothing_typed_is_lost() {
    let (page, _owner, api) = Page::serve();
    let (b_closed, wait_for_close) = mpsc::channel();
    page.lock().unwrap().b_closed = Some(wait_for_close);
    let (a, b) = (
        Link::open_with_wake(api.clone(), "mine/笔记.md", "A", quiet(), None),
        Link::open_with_wake(api.clone(), "mine/笔记.md", "B", quiet(), None),
    );
    let server_has = |words: &str| page.lock().unwrap().text().contains(words);
    eventually("both joined", || text(&a).is_some() && text(&b).is_some());

    type_in(&a, "你好\n");
    type_in(&b, "world\n");
    eventually("both see both", || {
        let all = page.lock().unwrap().text();
        all.contains("你好")
            && all.contains("world")
            && [&a, &b].iter().all(|l| text(l) == Some(all.clone()))
    });
    eventually("B sees A's caret", || {
        let s = b.shared.lock().unwrap();
        let replica = s.replica.as_ref().unwrap();
        replica
            .peers
            .values()
            .any(|peer| replica.place(&peer.cursor).is_some())
    });

    // Typed before this client noticed the server started again: sent once it joins again.
    page.lock().unwrap().restart();
    type_in(&a, "again\n");
    eventually("typing kept across a restart", || server_has("again"));

    // Typed and closed at once: it still arrives, and B leaves after it.
    type_in(&b, "bye\n");
    drop(b);
    // Only now can B get the reset reply to its old-generation post.
    b_closed.send(()).unwrap();
    eventually("the last words, then the leave", || {
        let page = page.lock().unwrap();
        let b_client = page.b_client.as_ref().unwrap();
        let leave = page
            .log
            .iter()
            .position(|(from, line)| from == b_client && line["left"] == b_client.as_str());
        page.text().contains("bye")
            && leave.is_some_and(|i| {
                page.log[..i]
                    .iter()
                    .any(|(from, line)| from == b_client && line.get("update").is_some())
            })
    });
    eventually("A sees them", || {
        text(&a).is_some_and(|t| t.contains("bye"))
    });

    // Typed as the session ended: the link of the next one sends it, closed at once or not.
    let next = api.renew_session().unwrap();
    assert!(!a.is_current());
    type_in(&a, "later\n");
    let again = Link::open_with_wake(next, "mine/笔记.md", "A", quiet(), Some(&a));
    drop(a);
    assert!(again.is_current());
    drop(again);
    eventually("typing kept across sessions", || server_has("later"));
}
