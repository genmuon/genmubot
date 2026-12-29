//! Protocol fixtures for the React model-settings contract. No installed CLI or account is used.

use super::{Method, apply_saved, code_saved, plan};
use crate::model::State;
use rune::TextEdit;
use serde_json::{Value, json};

fn method_name(method: &Method) -> &'static str {
    match method {
        Method::Post => "POST",
        Method::Patch => "PATCH",
        Method::Delete => "DELETE",
    }
}

fn waiting_for_code() -> State {
    let mut state = State {
        ready: true,
        backend_session: Some(7),
        ..State::default()
    };
    state.boot = json!({"cli_jobs":[{"provider":"claude","id":"job-a","stage":"signing_in","takes_code":true,"output":"Before code\n"}]});
    state.edits.insert(
        "provider-code-claude".into(),
        TextEdit::new("synthetic-one-time-code").secure(),
    );
    state
}

#[test]
fn code_acknowledgement_is_not_authentication_and_later_cli_output_is_visible() {
    let mut state = waiting_for_code();
    assert!(state.provider_code_submitted("claude", "job-a"));
    assert!(state.provider_code_feedback("claude", "job-a").is_none());
    let metadata = &state.edits["provider-submission-claude"].text;
    assert!(!metadata.contains("synthetic-one-time-code"));
    code_saved(&mut state, "claude", "job-a");
    assert!(!state.edits.contains_key("provider-code-claude"));
    assert!(state.provider_code_feedback("claude", "job-a").is_some());
    state.boot["cli_jobs"][0]["output"] = json!("Before code\nCode rejected; try again");
    assert_eq!(
        state.provider_code_feedback("claude", "job-a").as_deref(),
        Some("Code rejected; try again")
    );
    assert_eq!(state.boot["cli_jobs"][0]["stage"], "signing_in");
}

#[test]
fn only_the_current_unconfirmed_login_can_accept_a_code() {
    let mut state = waiting_for_code();
    assert!(state.provider_code_submitted("claude", "job-a"));
    code_saved(&mut state, "claude", "job-a");
    assert!(!state.provider_code_submitted("claude", "job-a"));
    state.boot["cli_jobs"][0]["id"] = json!("job-b");
    state.boot["cli_jobs"][0]["confirming"] = json!(true);
    assert!(!state.provider_code_submitted("claude", "job-b"));
    state.boot["cli_jobs"][0]["confirming"] = json!(false);
    assert!(state.provider_code_submitted("claude", "job-b"));
}

#[test]
fn code_acknowledgement_from_an_old_job_or_session_cannot_clear_new_input() {
    let mut state = waiting_for_code();
    assert!(state.provider_code_submitted("claude", "job-a"));
    state.boot["cli_jobs"][0]["id"] = json!("job-b");
    state.edits.insert(
        "provider-code-claude".into(),
        TextEdit::new("new-code").secure(),
    );
    state.provider_code_edited("claude");
    assert!(state.provider_code_submitted("claude", "job-b"));
    code_saved(&mut state, "claude", "job-a");
    assert_eq!(state.edits["provider-code-claude"].text, "new-code");
    assert!(state.provider_code_feedback("claude", "job-b").is_none());
    state.backend_session = Some(8);
    code_saved(&mut state, "claude", "job-b");
    assert_eq!(state.edits["provider-code-claude"].text, "new-code");
    assert!(state.provider_code_feedback("claude", "job-b").is_none());
}

#[test]
fn code_acknowledgement_preserves_text_edited_after_submission_for_the_same_job() {
    let mut state = waiting_for_code();
    assert!(state.provider_code_submitted("claude", "job-a"));
    state.provider_code_edited("claude");
    state.edits.insert(
        "provider-code-claude".into(),
        TextEdit::new("replacement-code").secure(),
    );
    code_saved(&mut state, "claude", "job-a");
    assert_eq!(state.edits["provider-code-claude"].text, "replacement-code");
}

#[test]
fn successful_vendor_creation_opens_the_saved_vendor_and_forgets_the_key() {
    let mut state = State::default();
    state
        .edits
        .insert("providers-open".into(), TextEdit::new("new"));
    state
        .edits
        .insert("vendor-name-new".into(), TextEdit::new("Fixture"));
    state.edits.insert(
        "vendor-key-new".into(),
        TextEdit::new("synthetic-key").secure(),
    );

    state.edits.insert(
        "vendor-attempt-new".into(),
        TextEdit::new("https://relay.example"),
    );
    state
        .edits
        .insert("vendor-engine-new".into(), TextEdit::new("claude"));
    apply_saved(&mut state, "saved-vendor", "vendor-save", true);

    assert_eq!(state.edits["providers-open"].text, "saved-vendor");
    assert!(!state.edits.contains_key("vendor-name-new"));
    assert!(!state.edits.contains_key("vendor-key-new"));
    assert!(!state.edits.contains_key("vendor-attempt-new"));
    assert!(!state.edits.contains_key("vendor-engine-new"));
    apply_saved(&mut state, "saved-vendor", "vendor-delete", false);
    assert!(!state.edits.contains_key("providers-open"));
}

#[test]
fn cli_actions_keep_the_react_route_and_verb_for_every_supported_cli() {
    for id in [
        "claude",
        "codex",
        "cursor",
        "antigravity",
        "opencode",
        "gemini",
    ] {
        for (operation, verb, suffix, body) in [
            ("install", "POST", "/install", json!({})),
            ("login", "POST", "/login", json!({})),
            ("logout", "POST", "/logout", json!({})),
            ("uninstall", "POST", "/uninstall", json!({})),
            ("cancel", "DELETE", "/job", json!({})),
            (
                "code",
                "POST",
                "/login/code",
                json!({"code":"fixture-code","job":"fixture-job"}),
            ),
            (
                "choices",
                "PATCH",
                "",
                json!({"preferred":null,"hidden":[],"added":[],"efforts":[],"fast":false}),
            ),
        ] {
            let request = plan(id, operation, body.clone()).unwrap();
            assert_eq!(method_name(&request.method), verb);
            assert_eq!(request.path, format!("/providers/{id}{suffix}"));
            assert_eq!(request.body, body);
            let expected_seconds = match operation {
                // Covers the server's worst case: sign-out, `npm uninstall` and file removal.
                "uninstall" => 150,
                "logout" => 60,
                _ => 15,
            };
            assert_eq!(request.seconds, expected_seconds);
        }
    }
}

#[test]
fn choices_allow_vendor_ids_and_keep_the_whole_selection_snapshot() {
    let body = json!({
        "preferred":"model-added",
        "hidden":["model-hidden"],
        "added":["model-added"],
        "efforts":["high"],
        "fast":true,
    });
    let request = plan("vendor-custom_123", "choices", body.clone()).unwrap();
    assert_eq!(method_name(&request.method), "PATCH");
    assert_eq!(request.path, "/providers/vendor-custom_123");
    assert_eq!(request.body, body);
}

#[test]
fn cli_updates_are_a_global_action_with_no_provider_path_interpolation() {
    let request = plan("../../untrusted-provider", "cli-updates", json!({})).unwrap();
    assert_eq!(method_name(&request.method), "POST");
    assert_eq!(request.path, "/cli-updates");
    assert_eq!(request.body, json!({}));
    assert!(plan("codex", "cli-updates", json!({"command":"fixture"})).is_err());
}

#[test]
fn only_fixed_actions_safe_identifiers_and_expected_fields_can_be_planned() {
    for id in [
        "",
        "..",
        "../settings",
        "codex/login",
        "codex?x=1",
        "%2fsettings",
        "模型",
    ] {
        assert!(plan(id, "choices", json!({})).is_err());
    }
    assert!(plan(&"a".repeat(201), "choices", json!({})).is_err());
    for operation in ["upgrade", "shell", "login/code", "../settings", ""] {
        assert!(plan("codex", operation, json!({})).is_err());
    }
    assert!(plan("vendor-custom", "login", json!({})).is_err());
    assert!(plan("codex", "login", json!({"api_key":"fixture-rejected-key"})).is_err());
    assert!(plan("codex", "install", Value::Null).is_err());
    assert!(plan("codex", "choices", json!({"command":"fixture"})).is_err());
    assert!(plan("codex", "choices", json!({"hidden":[]})).is_err());
    assert!(
        plan(
            "codex",
            "choices",
            json!({"preferred":null,"hidden":[17],"added":[]})
        )
        .is_err()
    );
    for code in [
        "".to_owned(),
        " \t ".to_owned(),
        "fixture\ncode".to_owned(),
        "a".repeat(2049),
    ] {
        assert!(plan("codex", "code", json!({"code":code,"job":"fixture-job"})).is_err());
    }
    assert!(plan("codex", "code", json!({"code":"fixture-code"})).is_err());
    assert!(
        plan(
            "codex",
            "code",
            json!({"code":"fixture-code","job":"../untrusted"})
        )
        .is_err()
    );
    assert!(plan("codex", "color", json!({"color":"#12aBcF"})).is_err());
}

#[cfg(unix)]
mod transport {
    use super::super::{Api, delete_vendor, provider, save_vendor};
    use super::*;
    use genmubot_client_core::{Server, State};
    use std::{
        fs,
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        os::unix::fs::DirBuilderExt,
        path::{Path, PathBuf},
        sync::{
            Arc,
            atomic::{AtomicU64, Ordering},
            mpsc,
        },
        thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    struct TempHome(PathBuf);

    impl TempHome {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "genmubot-provider-fixture-{}-{unique}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct Owner {
        server: Arc<Server>,
        _home: TempHome,
    }

    impl Owner {
        fn new(port: u16) -> Self {
            let home = TempHome::new();
            let (server, _) = crate::controller::tests::ready_backend(port, home.path());
            Self {
                server,
                _home: home,
            }
        }

        fn api(&self, port: u16) -> Api {
            let State::Ready(session) = self.server.state() else {
                panic!("fixture is not ready")
            };
            let mut api = Api::new(port, self.server.clone(), Some(session));
            api.csrf = "fixture-csrf-token".into();
            api
        }
    }

    impl Drop for Owner {
        fn drop(&mut self) {
            self.server.quit();
        }
    }

    struct Captured {
        line: String,
        headers: String,
        body: Vec<u8>,
    }

    fn read_request(stream: &mut TcpStream) -> Captured {
        // Darwin inherits the listener's O_NONBLOCK flag on accepted sockets.
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut bytes = Vec::new();
        loop {
            let mut chunk = [0; 4096];
            let count = stream.read(&mut chunk).unwrap();
            assert_ne!(count, 0, "request ended early");
            bytes.extend_from_slice(&chunk[..count]);
            let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") else {
                continue;
            };
            let headers = String::from_utf8(bytes[..end].to_vec()).unwrap();
            let length: usize = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(str::trim)
                        .map(str::to_owned)
                })
                .map_or(0, |length| length.parse().unwrap());
            if bytes.len() >= end + 4 + length {
                return Captured {
                    line: headers.lines().next().unwrap().to_owned(),
                    headers,
                    body: bytes[end + 4..end + 4 + length].to_vec(),
                };
            }
        }
    }

    fn listener() -> TcpListener {
        TcpListener::bind(("127.0.0.1", 0)).unwrap()
    }

    fn serve(listener: TcpListener, count: usize) -> mpsc::Receiver<Captured> {
        listener.set_nonblocking(true).unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for _ in 0..count {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(Instant::now() < deadline, "fixture received no request");
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("fixture accept: {error}"),
                    }
                };
                let captured = read_request(&mut stream);
                let body = r#"{"ok":true,"id":"fixture-vendor"}"#;
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len(),
                )
                .unwrap();
                tx.send(captured).unwrap();
            }
        });
        rx
    }

    fn expect_request(
        rx: &mpsc::Receiver<Captured>,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) {
        let captured = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(captured.line, format!("{method} /api{path} HTTP/1.1"));
        assert!(
            captured
                .headers
                .lines()
                .any(|line| { line.eq_ignore_ascii_case("x-csrf-token: fixture-csrf-token") })
        );
        match body {
            Some(body) => assert_eq!(
                serde_json::from_slice::<Value>(&captured.body).unwrap(),
                body
            ),
            None => assert!(captured.body.is_empty()),
        }
    }

    fn expect_no_connection(listener: &TcpListener) {
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn cli_requests_use_only_the_expected_http_routes_and_payloads() {
        let listener = listener();
        let port = listener.local_addr().unwrap().port();
        let owner = Owner::new(port);
        let api = owner.api(port);
        let captured = serve(listener, 11);
        for (operation, verb, suffix, body) in [
            ("install", "POST", "/install", json!({})),
            ("login", "POST", "/login", json!({})),
            ("logout", "POST", "/logout", json!({})),
            ("uninstall", "POST", "/uninstall", json!({})),
            ("cancel", "DELETE", "/job", json!({})),
            (
                "code",
                "POST",
                "/login/code",
                json!({"code":"fixture-one-time-code","job":"fixture-job"}),
            ),
            (
                "choices",
                "PATCH",
                "",
                json!({"preferred":null,"hidden":["hidden-model"],"added":["added-model"],"efforts":["high"],"fast":true}),
            ),
        ] {
            assert_eq!(
                provider(&api, "codex", operation, body.clone(), None).unwrap()["ok"],
                true
            );
            expect_request(
                &captured,
                verb,
                &format!("/providers/codex{suffix}"),
                (verb != "DELETE").then_some(body),
            );
        }
        let choices = json!({"preferred":"vendor-model","hidden":[],"added":["vendor-model"]});
        provider(&api, "fixture-vendor", "choices", choices.clone(), None).unwrap();
        expect_request(
            &captured,
            "PATCH",
            "/providers/fixture-vendor",
            Some(choices),
        );
        provider(&api, "ignored-provider", "cli-updates", json!({}), None).unwrap();
        expect_request(&captured, "POST", "/cli-updates", Some(json!({})));
        let there = Some("mac-0123456789ab");
        provider(&api, "codex", "install", json!({}), there).unwrap();
        expect_request(
            &captured,
            "POST",
            "/providers/codex/install?computer=mac-0123456789ab",
            Some(json!({})),
        );
        assert!(provider(&api, "codex", "install", json!({}), Some("mac/../x")).is_err());

        let credentials = json!({"key":"synthetic-console-key"});
        provider(&api, "opencode", "login-key", credentials.clone(), None).unwrap();
        expect_request(
            &captured,
            "POST",
            "/providers/opencode/login/key",
            Some(credentials),
        );
    }

    #[test]
    fn vendors_create_update_enable_presets_and_delete_on_the_react_routes() {
        let listener = listener();
        let port = listener.local_addr().unwrap().port();
        let owner = Owner::new(port);
        let api = owner.api(port);
        let captured = serve(listener, 4);
        let vendor = json!({"name":"Fixture vendor","engine":"claude","base_url":"https://fixture.invalid/v1","api_key":"fixture-api-key"});
        assert_eq!(
            save_vendor(&api, None, vendor.clone(), None).unwrap()["id"],
            "fixture-vendor"
        );
        expect_request(&captured, "POST", "/vendors", Some(vendor));
        let changed = json!({"name":"Renamed fixture","engine":"codex","base_url":"https://fixture.invalid/v2","api_key":""});
        save_vendor(&api, Some("fixture-vendor"), changed.clone(), None).unwrap();
        expect_request(&captured, "PATCH", "/vendors/fixture-vendor", Some(changed));
        let preset = json!({"api_key":"fixture-preset-key"});
        save_vendor(&api, Some("preset-not-yet-saved"), preset.clone(), None).unwrap();
        expect_request(
            &captured,
            "PATCH",
            "/vendors/preset-not-yet-saved",
            Some(preset),
        );
        delete_vendor(&api, "fixture-vendor", None).unwrap();
        expect_request(&captured, "DELETE", "/vendors/fixture-vendor", None);
    }

    #[test]
    fn node_vendor_writes_and_primary_sync_use_the_exact_target() {
        let listener = listener();
        let port = listener.local_addr().unwrap().port();
        let owner = Owner::new(port);
        let api = owner.api(port);
        let captured = serve(listener, 4);
        let key = json!({"api_key":"synthetic-node-key"});
        save_vendor(&api, Some("openrouter"), key.clone(), Some("studio")).unwrap();
        expect_request(
            &captured,
            "PATCH",
            "/vendors/openrouter?computer=studio",
            Some(key),
        );
        delete_vendor(&api, "openrouter", Some("studio")).unwrap();
        expect_request(
            &captured,
            "DELETE",
            "/vendors/openrouter?computer=studio",
            None,
        );
        provider(&api, "openrouter", "sync-key", json!({}), Some("studio")).unwrap();
        expect_request(
            &captured,
            "POST",
            "/providers/sync-keys",
            Some(json!({"computer":"studio","vendors":["openrouter"]})),
        );
        provider(
            &api,
            "openrouter",
            "sync-key",
            json!({"api_key":" fixture-member-key "}),
            Some("member-node"),
        )
        .unwrap();
        expect_request(
            &captured,
            "POST",
            "/providers/sync-keys",
            Some(
                json!({"computer":"member-node","vendors":["openrouter"],"api_key":"fixture-member-key"}),
            ),
        );
    }

    #[test]
    fn rejected_operations_and_path_escapes_never_reach_tcp() {
        let listener = listener();
        let port = listener.local_addr().unwrap().port();
        let owner = Owner::new(port);
        let api = owner.api(port);
        assert!(provider(&api, "codex", "shell", json!({}), None).is_err());
        assert!(provider(&api, "../settings", "choices", json!({}), None).is_err());
        assert!(
            provider(
                &api,
                "codex",
                "login",
                json!({"api_key":"fixture-rejected-key"}),
                None,
            )
            .is_err()
        );
        assert!(
            save_vendor(
                &api,
                Some("../settings"),
                json!({"api_key":"fixture-rejected-key"}),
                None,
            )
            .is_err()
        );
        assert!(save_vendor(&api, None, json!({"command":"fixture"}), None).is_err());
        assert!(delete_vendor(&api, "fixture-vendor/../../settings", None).is_err());
        expect_no_connection(&listener);
    }

    #[test]
    fn provider_credentials_require_a_current_owned_ready_session() {
        let listener = listener();
        let port = listener.local_addr().unwrap().port();
        let owner = Owner::new(port);
        let mut unknown = Api::new(port, owner.server.clone(), None);
        unknown.csrf = "fixture-csrf-token".into();
        assert!(
            provider(
                &unknown,
                "codex",
                "code",
                json!({"code":"fixture-code","job":"fixture-job"}),
                None,
            )
            .is_err()
        );
        let mut unready = Api::new(
            port,
            Arc::new(Server::failed("fixture-not-ready".into())),
            Some(1),
        );
        unready.csrf = "fixture-csrf-token".into();
        assert!(save_vendor(&unready, None, json!({"api_key":"fixture-key"}), None).is_err());
        let retired = owner.api(port);
        owner.server.quit();
        assert!(!retired.is_current());
        assert!(
            save_vendor(
                &retired,
                Some("fixture-vendor"),
                json!({"api_key":"fixture-key"}),
                None,
            )
            .is_err()
        );
        assert!(delete_vendor(&retired, "fixture-vendor", None).is_err());
        expect_no_connection(&listener);
    }
}
