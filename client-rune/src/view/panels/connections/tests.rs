use super::*;
use crate::view::market::tests::tap;
use rune::{Env, Runtime};

const SECRET: &str = "SYNTHETIC-CREDENTIAL";
const STATE: &str = "0123456789abcdef0123456789abcdef";

fn github_reply() -> Value {
    json!({"github":{"state":STATE,"url":format!(
        "https://github.com/login/oauth/authorize?state={STATE}.{}", "0".repeat(64)
    )}})
}

fn state(id: &str) -> State {
    let mut s = State {
        ready: true,
        backend_session: Some(7),
        boot: json!({"connectors":[
            {"id":"github","name":"GitHub","category":"代码","auth":"github","status":"disconnected","fields":[]},
            {"id":"notion","name":"Notion","category":"效率","auth":"mcp","status":"disconnected","fields":[]},
            {"id":"google_play","name":"Google Play","category":"效率","auth":"google","vault":"google_play","status":"connected","fields":[]},
            {"id":"apple","name":"App Store Connect","category":"效率","auth":"apple","status":"configured_unverified",
                "fields":[{"key":"issuer_id","label":"Issuer ID","filled":true,"optional":true},{"key":"private_key","label":".p8","multiline":true},{"key":"key_id","label":"密钥 ID","filled":true}]},
        ]}),
        ..State::default()
    };
    crate::view::market::sheet::open(&mut s, crate::view::market::sheet::APPS);
    select(&mut s, Some(id.into()));
    s
}

struct Admin;
impl crate::hooks::SessionHooks for Admin {
    fn is_team_admin(&self, _: &State) -> bool {
        true
    }
}
impl crate::hooks::ClientHooks for Admin {
    fn session(&self) -> &dyn crate::hooks::SessionHooks {
        self
    }
}

#[test]
fn team_catalog_refresh_and_late_replies_drop_only_the_replaced_accounts_draft() {
    use crate::view::connector_widget::notion;
    fn title(s: &State) -> &str {
        &s.connector_widgets.notion.title.as_ref().unwrap().text
    }
    for (callback, same_label) in [(false, false), (true, false), (false, true)] {
        let catalog = |account, status| {
            let mut item = json!({"id":"notion","account":account,"status":status});
            if same_label {
                item["grant_id"] = json!(account);
                item["account"] = json!("2 tools");
            }
            json!({"connectors":[item]})
        };
        let mut s = state("notion");
        s.hooks = std::sync::Arc::new(Admin);
        s.connections.team = true;
        s.panel_cache
            .insert(TEAM.into(), catalog("first", "connected"));
        notion::create(&mut s, "notion");
        s.connector_widgets.notion.title = Some(TextEdit::new("private draft"));
        notion::create(&mut s, "team-notion");
        s.connector_widgets.notion.title = Some(TextEdit::new("shared draft"));
        notion::close(&mut s);

        crate::controller::apply_panel(&mut s, TEAM.into(), Ok(catalog("first", "connected")));
        notion::create(&mut s, "team-notion");
        assert_eq!(title(&s), "shared draft");
        notion::close(&mut s);

        if callback {
            let scope = Scope {
                session: 7,
                id: "notion".into(),
                serial: 1,
                kind: Kind::Disconnect,
                team: true,
            };
            s.connections.pending = Some(scope.clone());
            select(&mut s, None);
            let reply = catalog("first", "disconnected")["connectors"][0].clone();
            assert!(finish(
                &mut s,
                &scope,
                Ok(Answer::Connector(reply)),
                Instant::now()
            ));
        } else {
            crate::controller::apply_panel(&mut s, TEAM.into(), Ok(catalog("second", "connected")));
        }
        notion::create(&mut s, "team-notion");
        assert_eq!(title(&s), "", "callback={callback}");
        notion::create(&mut s, "notion");
        assert_eq!(title(&s), "private draft");
    }
}

#[test]
fn reconnect_stays_in_the_original_scope_and_preserves_an_open_editor() {
    let mut s = State {
        ready: true,
        boot: json!({"team":{"admin":false},"connectors":[{"id":"github","name":"personal"}]}),
        ..State::default()
    };
    reconnect(&mut s, true, Some("github"));
    assert!(s.stage.open.is_none() && s.actions.is_empty());
    s.hooks = std::sync::Arc::new(Admin);
    s.panel_cache.insert(
        TEAM.into(),
        json!({"connectors":[{"id":"github","name":"shared"}]}),
    );
    reconnect(&mut s, true, Some("github"));
    assert!(s.connections.team);
    assert_eq!(item(&s).unwrap()["name"], "shared");
    assert!(
        s.actions
            .iter()
            .any(|a| matches!(a, Action::ReadPanel(path) if path == TEAM))
    );
    assert!(s.actions.iter().all(|a| !a.is_mutation()));
    reconnect(&mut s, false, Some("github"));
    assert_eq!(item(&s).unwrap()["name"], "shared");
}

#[test]
fn a_service_a_bot_asks_for_opens_over_another_page_but_not_over_typed_words() {
    let mut s = State {
        ready: true,
        boot: json!({"connectors":[{"id":"notion","name":"Notion"},{"id":"linear","name":"Linear"}]}),
        ..State::default()
    };
    open_asked(&mut s, "notion");
    assert_eq!(item(&s).unwrap()["id"], "notion");
    open_asked(&mut s, "linear");
    assert_eq!(item(&s).unwrap()["id"], "linear");
    s.connections.edits.entry("token".into()).or_default().text = "typed".into();
    open_asked(&mut s, "notion");
    assert_eq!(item(&s).unwrap()["id"], "linear");
}

fn take_write(s: &mut State) -> Request {
    let Some(Action::Scoped { session: 7, action }) = s.actions.pop() else {
        panic!("expected scope");
    };
    let Action::Connector(request) = *action else {
        panic!("expected connector operation");
    };
    request
}

fn take_wait(s: &mut State) -> Request {
    assert_eq!(s.actions.len(), 1, "exactly one wait must be dispatched");
    let Some(Action::Scoped { session: 7, action }) = s.actions.pop() else {
        panic!("expected the owned session to scope the wait");
    };
    let Action::ConnectorWait(request) = *action else {
        panic!("expected GitHub wait");
    };
    assert_eq!(request.scope.session, 7);
    assert_eq!(request.scope.id, "github");
    assert_eq!(request.scope.kind, Kind::Wait);
    request
}

fn take_repository_read(s: &mut State, path: &str) -> RepositoryRead {
    let Some(Action::Scoped { session: 7, action }) = s.actions.pop() else {
        panic!("expected a read scoped to the backend session");
    };
    let Action::ReadConnectorRepositories(read) = *action else {
        panic!("expected a repository read");
    };
    assert_eq!(read.path, path);
    read
}

fn fill(rt: &mut Runtime<State>, key: &str, value: &str) {
    tap(rt, key);
    rt.key(rune::KeyEvent {
        key: rune::Key::Command('a'),
        mods: rune::Mods {
            cmd: true,
            ..Default::default()
        },
    });
    rt.paste(value);
    rt.frame(0.0);
}

const ADDED: &str = "custom-0123456789ab";

fn refreshed(s: &State) -> bool {
    s.actions.iter().any(|action| {
        matches!(action, Action::Scoped { action, .. } if matches!(**action, Action::Refresh))
    })
}

fn added(status: &str) -> Value {
    json!({"id":ADDED,"name":"My server","category":"自定义","auth":"mcp","status":status,
        "custom":"mcp.example.test",
        "fields":[{"key":"api_token","label":"API Key","optional":true}]})
}

fn key_pem(der: &[u8]) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----",
        STANDARD.encode(der)
    )
}

fn apple_key() -> String {
    let document = ring::signature::EcdsaKeyPair::generate_pkcs8(
        &ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING,
        &ring::rand::SystemRandom::new(),
    )
    .unwrap();
    key_pem(document.as_ref())
}

fn apple_form<const ON_PHONE: bool>(s: &State, _: &mut rune::Cx<State>) -> El {
    credential_form(s, &crate::theme::kit(false), item(s).unwrap(), ON_PHONE).w(360.0)
}

fn whole(s: &State, _: &mut rune::Cx<State>) -> El {
    crate::view::market::sheet::page(s, &crate::theme::kit(false), false)
}

fn bot_settings() -> State {
    let mut s = state("notion");
    crate::view::stage::close(&mut s);
    s.selected = Some("chat".into());
    s.bots = vec![
        json!({"id":"target", "name":"Reports", "connectors":[]}),
        json!({"id":"chat", "name":"Support", "connectors":null}),
    ];
    s.bot_details.bot = Some("target".into());
    s
}

fn assert_grant(s: &State, ids: &[&str]) {
    let changes: Vec<_> = s
        .actions
        .iter()
        .filter_map(|action| {
            let Action::Scoped { session: 7, action } = action else {
                return None;
            };
            if let Action::BotOperation(crate::bot_operations::BotAction::SetConnectors {
                bot,
                connectors,
            }) = action.as_ref()
            {
                assert_eq!(bot, "target");
                return Some(json!(connectors));
            }
            None
        })
        .collect();
    assert_eq!(changes, vec![json!(ids)]);
}

#[test]
fn bot_connection_uses_the_original_bot_and_current_permissions() {
    for width in [390.0, 1040.0] {
        let mut s = bot_settings();
        open_for_bot(&mut s, "target", false, None);
        select(&mut s, Some("apple".into()));
        *editor(&mut s, "private_key") = TextEdit::new(apple_key()).secure();
        request(&mut s, Kind::Save);
        let write = take_write(&mut s);
        let mut reply = item(&s).unwrap().clone();
        reply["status"] = "connected".into();
        assert!(finish(
            &mut s,
            &write.scope,
            write.decode(Ok(reply)),
            Instant::now()
        ));
        assert!(s.connections.edits.is_empty());
        assert!(!bot_details::operations_locked(&s));
        s.bot_details.bot = Some("chat".into());
        s.bots[0]["connectors"] = json!(["notion"]);
        let mut rt = Runtime::new(s, whole, (width, 880.0), Env::new(false, 1.0));
        tap(&mut rt, "connection-bot-grant");
        assert_grant(&rt.state, &["notion", "apple"]);
        assert!(rt.state.bots[1]["connectors"].is_null());
        rt.update(|s, _| {
            s.actions.clear();
            s.bots[0]["connectors"] = Value::Null;
        });
        tap(&mut rt, "connection-bot-grant");
        assert_grant(&rt.state, &["github", "notion", "google_play"]);
    }
}

#[test]
fn team_connection_requires_both_admin_rights_and_keeps_grants_explicit() {
    let mut s = bot_settings();
    s.bots[0]["team"] = json!({"role":"admin"});
    open_for_bot(&mut s, "target", true, None);
    assert!(s.stage.open.is_none());
    s.hooks = std::sync::Arc::new(Admin);
    s.bots[0]["team"]["role"] = "member".into();
    open_for_bot(&mut s, "target", true, None);
    assert!(s.stage.open.is_none());
    s.bots[0]["team"]["role"] = "admin".into();
    let path = crate::model::team_connectors_for(&s.bots[0]).unwrap();
    let catalog = json!({"connectors":[added("configured_unverified")]});
    s.panel_cache.insert(TEAM.into(), catalog);
    open_for_bot(&mut s, "target", true, Some(ADDED));
    request(&mut s, Kind::Verify);
    let write = take_write(&mut s);
    assert!(write.scope.team);
    assert!(finish(
        &mut s,
        &write.scope,
        Ok(Answer::Connector(added("connected"))),
        Instant::now()
    ));
    assert!(s.actions.iter().any(|a| matches!(a, Action::Scoped {action, ..} if matches!(action.as_ref(), Action::ReadPanel(p) if p == &path))));
    assert!(!bot_details::operations_locked(&s));
    assert!(bot_permission(&s, &crate::theme::kit(false), item(&s).unwrap()).is_none());
    s.panel_cache
        .insert(path, json!({"connectors":[added("connected")]}));
    let mut rt = Runtime::new(s, whole, (840.0, 840.0), Env::new(false, 1.0));
    tap(&mut rt, "connection-bot-grant");
    assert_grant(&rt.state, &[ADDED]);
    rt.update(|s, _| {
        s.actions.clear();
        s.bots[0]["team"]["role"] = "member".into();
    });
    rt.frame(0.0);
    assert!(rt.find("connection-bot-grant").is_none());
    assert!(!available(&rt.state));
    let mut tx = Tx::default();
    assert!(poll(&mut rt.state, Instant::now(), &mut tx));
    assert!(rt.state.connections.source_bot.is_none());
    assert!(rt.state.actions.is_empty());
}

#[test]
fn closing_or_switching_ownership_discards_the_bot_and_its_credential_edits() {
    let mut s = bot_settings();
    s.hooks = std::sync::Arc::new(Admin);
    for leave in [0, 1, 2] {
        open_for_bot(&mut s, "target", false, Some("apple"));
        *editor(&mut s, "private_key") = TextEdit::new(SECRET).secure();
        assert!(source_bot(&s).is_some());
        match leave {
            0 => crate::view::stage::close(&mut s),
            1 => show_team(&mut s, true),
            _ => {
                s.backend_session = Some(8);
                assert!(!available(&s));
                assert!(poll(&mut s, Instant::now(), &mut Tx::default()));
            }
        }
        assert!(s.connections.source_bot.is_none());
        assert!(s.connections.edits.is_empty());
        assert!(!bot_details::operations_locked(&s));
    }
}

#[test]
fn github_connector_shows_its_own_grants() {
    let mut s = state("github");
    s.developer = true;
    let personal_url = "https://github.com/apps/genmubot/installations/new";
    let personal = &mut s.boot["connectors"][0];
    personal["status"] = "connected".into();
    personal["account"] = "same-account".into();
    personal["repositories"] = personal_url.into();
    assert!(read_repositories(&mut s));
    assert!(!read_repositories(&mut s), "do not queue a duplicate read");
    let personal_read = take_repository_read(&mut s, REPOSITORIES);
    assert!(repositories_read(
        &mut s,
        personal_read,
        Ok(json!([{"name":"same-account/personal"}])),
    ));
    let mut rt = Runtime::new(s, whole, (720.0, 800.0), Env::new(false, 1.0));
    tap(&mut rt, "connection-repositories");
    assert!(
        rt.find("connection-repository-same-account/personal")
            .is_some()
    );
    assert!(
        matches!(rt.state.actions.pop(), Some(Action::Scoped { action, .. })
        if matches!(action.as_ref(), Action::OpenUrl(url) if url == personal_url))
    );
}

#[test]
fn github_repository_reads_from_before_reopening_are_discarded() {
    let mut s = state("github");
    s.developer = true;
    s.boot["connectors"][0]["status"] = "connected".into();
    read_repositories(&mut s);
    let old = take_repository_read(&mut s, REPOSITORIES);
    close(&mut s);
    crate::view::market::sheet::open(&mut s, crate::view::market::sheet::APPS);
    select(&mut s, Some("github".into()));
    let new = take_repository_read(&mut s, REPOSITORIES);
    assert!(!repositories_read(&mut s, old, Ok(json!([]))));
    assert!(repositories_read(&mut s, new, Ok(json!([]))));
}

#[test]
fn a_key_file_fills_the_form_unseen_and_any_other_file_is_refused() {
    let mut s = state("apple");
    s.fixture = true;
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("AuthKey.p8");
    let pem = apple_key().replace('\n', "\r\n");
    std::fs::write(&key, format!(" \r\n{pem}\r\n ")).unwrap();
    let mut rt = Runtime::new(s, apple_form::<false>, (420.0, 800.0), Env::new(false, 1.0));
    tap(&mut rt, "connection-file-private_key");
    assert!(rt.file_dialog().is_some());
    rt.resolve_file_dialog(Some(key)).unwrap();
    rt.frame(0.0);
    assert!(rt.state.connections.error.is_none());
    assert!(rt.state.connections.edits["private_key"].is_secure());
    assert!(!rt.elements().iter().any(|element| {
        element
            .text
            .as_ref()
            .is_some_and(|text| text.contains("BEGIN PRIVATE KEY"))
    }));
    rt.state.fixture = false;
    request(&mut rt.state, Kind::Save);
    assert!(take_write(&mut rt.state).credentials["private_key"] == pem);
}

#[test]
fn invalid_key_files_preserve_saved_and_selected_credentials() {
    let pem = apple_key();
    let other_key =
        ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    let cases = [
        ("ordinary text", SECRET.to_owned()),
        (
            "key instructions",
            "The PRIVATE KEY is in the file downloaded from Apple.".into(),
        ),
        (
            "leading instructions",
            format!("Upload this PRIVATE KEY:\n{pem}"),
        ),
        (
            "trailing instructions",
            format!("{pem}\nKeep this PRIVATE KEY safe."),
        ),
        ("two keys", format!("{pem}\n{pem}")),
        (
            "missing header",
            pem.lines().skip(1).collect::<Vec<_>>().join("\n"),
        ),
        (
            "missing footer",
            pem.replace("-----END PRIVATE KEY-----", ""),
        ),
        (
            "invalid base64",
            format!("-----BEGIN PRIVATE KEY-----\n{SECRET}\n-----END PRIVATE KEY-----"),
        ),
        ("truncated DER", key_pem(&[0x30, 0x81, 0x87, 0x02, 0x01])),
        ("wrong algorithm", key_pem(other_key.as_ref())),
        ("wrong label", pem.replace("PRIVATE KEY", "EC PRIVATE KEY")),
        ("oversized", format!("{pem}{}", " ".repeat(16 * 1024))),
    ];
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("selected.p8");
    for (case, contents) in cases {
        std::fs::write(&file, contents).unwrap();
        for selected in [false, true] {
            let mut s = state("apple");
            s.boot["connectors"][3]["fields"][1]["filled"] = json!(true);
            if selected {
                *editor(&mut s, "private_key") = TextEdit::new(&pem).secure();
            }
            take_key(&mut s, "private_key", &file);
            assert!(s.connections.error.is_some(), "{case}");
            if selected {
                assert!(s.connections.edits["private_key"].text == pem, "{case}");
            } else {
                assert!(!s.connections.edits.contains_key("private_key"), "{case}");
            }
            *editor(&mut s, "issuer_id") = TextEdit::new("updated-issuer").secure();
            request(&mut s, Kind::Save);
            let credentials = take_write(&mut s).credentials;
            assert_eq!(credentials.contains_key("private_key"), selected, "{case}");
            if selected {
                assert!(credentials["private_key"] == pem, "{case}");
            }
        }
    }
}

#[test]
fn cancelling_the_key_picker_preserves_saved_and_selected_credentials() {
    let pem = apple_key();
    for selected in [false, true] {
        let mut s = state("apple");
        s.fixture = true;
        s.boot["connectors"][3]["fields"][1]["filled"] = json!(true);
        if selected {
            *editor(&mut s, "private_key") = TextEdit::new(&pem).secure();
        }
        let mut rt = Runtime::new(s, apple_form::<false>, (420.0, 800.0), Env::new(false, 1.0));
        tap(&mut rt, "connection-file-private_key");
        assert!(rt.file_dialog().is_some());
        rt.resolve_file_dialog(None).unwrap();
        rt.frame(0.0);
        assert!(rt.state.connections.error.is_none());
        assert_eq!(
            rt.state.connections.edits.contains_key("private_key"),
            selected
        );
        rt.state.fixture = false;
        *editor(&mut rt.state, "issuer_id") = TextEdit::new("updated-issuer").secure();
        request(&mut rt.state, Kind::Save);
        let credentials = take_write(&mut rt.state).credentials;
        assert_eq!(credentials.contains_key("private_key"), selected);
        if selected {
            assert!(credentials["private_key"] == pem);
        }
    }
}

#[test]
fn phones_paste_hidden_keys_and_desktops_choose_files() {
    let mut desktop = Runtime::new(
        state("apple"),
        apple_form::<false>,
        (420.0, 800.0),
        Env::new(false, 1.0),
    );
    desktop.frame(0.0);
    assert!(desktop.find("connection-file-private_key").is_some());
    assert!(
        desktop
            .find("connection-field-private_key/#0/scroll/input")
            .is_none()
    );
    assert!(
        step_list(item(&desktop.state).unwrap())
            .contains(&tr("团队密钥填 Issuer ID，个人密钥留空"))
    );

    let mut phone = Runtime::new(
        state("apple"),
        apple_form::<true>,
        (420.0, 800.0),
        Env::new(false, 1.0),
    );
    phone.frame(0.0);
    assert!(phone.find("connection-file-private_key").is_none());
    assert!(
        phone
            .find("connection-field-private_key/#0/scroll/input")
            .is_some()
    );
    fill(
        &mut phone,
        "connection-field-private_key/#0/scroll/input",
        "PRIVATE KEY instructions",
    );
    assert!(phone.state.connections.edits["private_key"].is_secure());
    request(&mut phone.state, Kind::Save);
    assert!(phone.state.actions.is_empty());
    assert!(phone.state.connections.error.is_some());
    let pem = apple_key();
    fill(
        &mut phone,
        "connection-field-private_key/#0/scroll/input",
        &pem,
    );
    assert!(!phone.elements().iter().any(|element| {
        element
            .text
            .as_ref()
            .is_some_and(|text| text.contains("PRIVATE KEY"))
    }));
    request(&mut phone.state, Kind::Save);
    assert!(take_write(&mut phone.state).credentials["private_key"] == pem);
}

#[test]
fn a_server_of_the_owners_own_is_added_by_name_and_https_address() {
    let mut s = state("notion");
    s.developer = true;
    select(&mut s, None);
    let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
    tap(&mut rt, "connection-add");
    assert!(rt.find("connection-add-form").is_some());
    assert!(rt.find("connection-add").is_none());
    let titled = |rt: &Runtime<State>, words: &str| {
        let words = tr(words);
        rt.elements()
            .iter()
            .any(|element| element.text.as_deref() == Some(words.as_str()))
    };
    assert!(
        titled(&rt, "连接应用") && titled(&rt, "添加 MCP") && rt.find("market-crumb").is_some()
    );
    fill(&mut rt, "connection-add-name", "My server");
    // Anything but https is turned away here, before a request leaves.
    fill(&mut rt, "connection-add-url", "http://mcp.example.test/mcp");
    tap(&mut rt, "connection-add-submit");
    assert!(rt.state.actions.is_empty());
    assert_eq!(
        rt.state.connections.error,
        Some(tr("地址要以 https:// 开头"))
    );
    let address = format!("https://mcp.example.test/mcp?key={SECRET}");
    fill(&mut rt, "connection-add-url", &address);
    fill(&mut rt, "connection-add-api_token", SECRET);
    assert!(rt.state.connections.edits["api_token"].is_secure());
    tap(&mut rt, "connection-add-submit");
    let write = take_write(&mut rt.state);
    assert_eq!(write.scope.kind, Kind::Add);
    assert_eq!(
        Value::Object(write.credentials.clone()),
        json!({"name":"My server","url":address,"key":SECRET})
    );
    assert!(!format!("{write:?}").contains(SECRET));
    // A second press while the first is in flight sends nothing.
    add(&mut rt.state);
    assert!(rt.state.actions.is_empty());
    // The name may come back in an error; the address and the key may not.
    assert_eq!(
        write
            .decode(Err(format!("My server refused {address} with {SECRET}")))
            .unwrap_err(),
        "My server refused [REDACTED] with [REDACTED]"
    );
    // Only an entry the server marked as added is taken, never one of the built-in ones.
    assert!(
        write
            .decode(Ok(
                json!({"id":"notion","name":"Notion","status":"connected"})
            ))
            .is_err()
    );
    let answer = write.decode(Ok(added("connected"))).unwrap();
    assert!(finish(
        &mut rt.state,
        &write.scope,
        Ok(answer),
        Instant::now()
    ));
    assert_eq!(rt.state.connections.selected.as_deref(), Some(ADDED));
    assert!(!rt.state.connections.adding);
    assert!(rt.state.connections.edits.is_empty());
    assert!(catalog(&rt.state).iter().any(|row| row["id"] == ADDED));
    assert!(refreshed(&rt.state));
    // The form, with the address typed into it, is gone once its way out has played.
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("connection-add-form").is_none());
    assert!(rt.find("connection-primary").is_none());
    assert!(rt.find("connection-more-trigger").is_some());
    tap(&mut rt, "connection-more-trigger");
    assert!(rt.find("connection-disconnect").is_some());
    tap(&mut rt, "connection-more-trigger");
    assert!(rt.find("connection-advanced").is_none());
    assert!(!rt.elements().iter().any(|element| {
        element
            .text
            .as_ref()
            .is_some_and(|text| text.contains(SECRET))
    }));
}

#[test]
fn a_server_added_after_the_form_was_left_still_lands_in_the_list() {
    let mut s = state("notion");
    s.developer = true;
    select(&mut s, None);
    s.connections.adding = true;
    *editor(&mut s, "name") = TextEdit::new("My server");
    *editor(&mut s, "url") = TextEdit::new("https://mcp.example.test/mcp");
    add(&mut s);
    let write = take_write(&mut s);
    assert!(!write.credentials.contains_key("key"));
    select(&mut s, Some("notion".into()));
    let answer = write.decode(Ok(added("disconnected"))).unwrap();
    assert!(finish(&mut s, &write.scope, Ok(answer), Instant::now()));
    assert_eq!(s.connections.selected.as_deref(), Some("notion"));
    assert!(catalog(&s).iter().any(|row| row["id"] == ADDED));
    assert!(refreshed(&s));
}

#[test]
fn an_added_server_is_removed_even_if_it_never_connected() {
    // A built-in app that is not connected has nothing to take away.
    let mut s = state("notion");
    s.connections.confirm = true;
    request(&mut s, Kind::Disconnect);
    assert!(s.actions.is_empty());
    s.boot["connectors"]
        .as_array_mut()
        .unwrap()
        .push(added("disconnected"));
    select(&mut s, Some(ADDED.into()));
    let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
    for _ in 0..4 {
        rt.frame(0.0);
    }
    // One that has not answered yet can still be signed in to.
    assert!(rt.find("connection-primary").is_some());
    // Only the host is shown; the full address never comes back from the server.
    assert!(rt.elements().iter().any(|element| {
        element
            .text
            .as_deref()
            .is_some_and(|text| text == "mcp.example.test")
    }));
    tap(&mut rt, "connection-more-trigger");
    tap(&mut rt, "connection-disconnect");
    assert!(rt.state.actions.is_empty(), "removal waits for a yes");
    let title = t("移除 {0}？", &["My server"]);
    assert!(rt.elements().iter().any(|element| {
        element
            .text
            .as_deref()
            .is_some_and(|text| text.contains(title.as_str()))
    }));
    tap(&mut rt, "connection-disconnect-confirm");
    let write = take_write(&mut rt.state);
    assert_eq!(write.scope.kind, Kind::Disconnect);
    assert_eq!(write.scope.id, ADDED);
    let answer = write
        .decode(Ok(json!({"id":ADDED,"removed":true})))
        .unwrap();
    assert!(matches!(answer, Answer::Removed));
    assert!(finish(
        &mut rt.state,
        &write.scope,
        Ok(answer),
        Instant::now()
    ));
    assert!(catalog(&rt.state).iter().all(|row| row["id"] != ADDED));
    assert_eq!(rt.state.connections.selected, None);
    assert!(refreshed(&rt.state));
}

#[test]
fn disconnect_confirmation_names_the_primary_authorization_without_issuing_a_write() {
    for (id, body) in [
        (
            "gmail",
            "Gmail、云端硬盘和日历会一起断开，主服务器上的授权会删除。",
        ),
        ("google_play", "主服务器上的授权会删除，Bot 不能再用它。"),
        ("apple", "主服务器上的授权会删除，Bot 不能再用它。"),
    ] {
        let mut s = state(id);
        if id == "gmail" {
            s.boot["connectors"].as_array_mut().unwrap().push(json!({
                "id": "gmail", "name": "Gmail", "auth": "google", "vault": "google",
                "status": "connected", "account": "work@example.test"
            }));
        }
        s.connections.confirm = true;
        let mut runtime = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        for _ in 0..4 {
            runtime.frame(0.0);
        }
        if id == "gmail" {
            assert!(
                runtime
                    .elements()
                    .iter()
                    .any(|element| { element.text.as_deref() == Some("work@example.test") })
            );
        }
        let expected = tr(body);
        assert!(runtime.elements().iter().any(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.contains(expected.as_str()))
        }));
        assert!(
            runtime.state.actions.is_empty(),
            "Rendering confirmation must not delete authorization"
        );
        assert!(runtime.find("connection-disconnect-confirm").is_some());
    }
}

#[test]
fn apple_saves_its_key_in_the_personal_workbench() {
    let pem = apple_key();
    let mut s = state("apple");
    s.boot["connectors"][3]["fields"][2]["filled"] = json!(false);
    *editor(&mut s, "private_key") = TextEdit::new(&pem).secure();
    request(&mut s, Kind::Save);
    assert!(s.actions.is_empty());
    assert_eq!(
        s.connections.error.as_deref(),
        Some(tr("请一起填写密钥 ID 和 .p8 密钥").as_str())
    );
    *editor(&mut s, "key_id") = TextEdit::new("KEY123").secure();
    request(&mut s, Kind::Save);
    let written = take_write(&mut s);
    assert!(!written.scope.team);
    assert_eq!(written.credentials.get("issuer_id"), None);
    assert_eq!(written.credentials["key_id"], "KEY123");
    assert_eq!(written.credentials["private_key"], pem);
}

#[test]
fn developer_oauth_setup_shows_each_providers_fields_and_trusted_login() {
    for (id, auth, provider_step, accepted) in [
        (
            "google_play",
            "google",
            "启用 Android Publisher 接口",
            "https://accounts.google.com/o/oauth2/v2/auth",
        ),
        (
            "google_ads",
            "google",
            "启用 Google Ads API",
            "https://accounts.google.com/o/oauth2/v2/auth",
        ),
        (
            "x_ads",
            "mcp",
            "打开 X Ads 设置指南",
            "https://x.com/i/oauth2/authorize",
        ),
    ] {
        let mut s = state("apple");
        let mut fields = vec![
            json!({"key":"client_id","label":"OAuth 客户端 ID","public":true}),
            json!({"key":"client_secret","label":"OAuth 客户端密钥"}),
        ];
        if id == "google_play" {
            fields.push(json!({"key":"package_name","label":"Android 应用包名","public":true}));
        }
        let row = json!({
            "id":id, "auth":auth, "vault":id, "needs_setup":true, "status":"disconnected",
            "fields":fields, "steps":[provider_step]
        });
        let rows = s.boot["connectors"].as_array_mut().unwrap();
        rows.retain(|item| item["id"] != id);
        rows.push(row);
        select(&mut s, Some(id.into()));
        let row = item(&s).unwrap();
        assert!(oauth_client(row));
        let steps = step_list(row);
        assert!(steps.contains(&tr(provider_step)));
        assert!(!steps.iter().any(|step| step.contains("Gmail")));
        assert!(!editor(&mut s, "client_id").is_secure());
        assert!(editor(&mut s, "client_secret").is_secure());
        if id == "google_play" {
            assert!(!editor(&mut s, "package_name").is_secure());
        }
        let read = Request {
            scope: Scope {
                session: 7,
                id: id.into(),
                serial: 1,
                kind: Kind::Connect,
                team: false,
            },
            credentials: Map::new(),
            wait_state: None,
        };
        assert!(matches!(
            read.decode(Ok(json!({"url":accepted}))),
            Ok(Answer::Authorization { .. })
        ));
        assert!(
            read.decode(Ok(json!({"url":"https://example.invalid/fake-login"})))
                .is_err()
        );
    }
}

#[test]
fn a_retired_app_can_be_found_and_disconnected_but_not_reconnected() {
    let mut s = state("github");
    select(&mut s, None);
    s.boot["connectors"].as_array_mut().unwrap().push(json!({
        "id":"hostinger", "name":"Hostinger", "status":"retired", "policy":"closed"
    }));
    s.edits.insert(SEARCH.into(), TextEdit::new("hosting"));
    let mut rt = Runtime::new(s, crate::view::view, (390.0, 780.0), Env::new(false, 1.0));
    for _ in 0..4 {
        rt.frame(0.0);
    }
    tap(&mut rt, "connection-hostinger");
    tap(&mut rt, "connection-more-trigger");
    assert!(rt.find("connection-primary").is_none());
    assert!(rt.find("connection-verify").is_none());
    tap(&mut rt, "connection-disconnect");
    tap(&mut rt, "connection-disconnect-confirm");
    let write = take_write(&mut rt.state);
    assert_eq!(write.scope.kind, Kind::Disconnect);
    assert_eq!(write.scope.id, "hostinger");
}

#[test]
fn an_app_the_company_has_not_opened_only_disconnects() {
    let mut s = state("apple");
    s.boot["connectors"][3]["policy"] = json!("closed");
    request(&mut s, Kind::Verify);
    *editor(&mut s, "private_key") = TextEdit::new(apple_key()).secure();
    request(&mut s, Kind::Save);
    assert!(s.actions.is_empty());
    let mut s = state("github");
    s.boot["connectors"][0]["policy"] = json!("closed");
    request(&mut s, Kind::Connect);
    assert!(s.actions.is_empty());
    let mut s = state("apple");
    s.boot["connectors"][3]["policy"] = json!("closed");
    s.connections.confirm = true;
    request(&mut s, Kind::Disconnect);
    assert_eq!(take_write(&mut s).scope.kind, Kind::Disconnect);
}

#[test]
fn a_connected_app_keeps_its_keys_out_of_sight_and_disconnect_in_its_card() {
    let mut s = state("apple");
    for row in s.boot["connectors"].as_array_mut().unwrap() {
        if row["id"] == "apple" {
            row["status"] = "connected".into();
        }
    }
    let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
    for _ in 0..4 {
        rt.frame(0.0);
    }
    for gone in [
        "connection-field-private_key",
        "connection-help",
        "connection-primary",
        "connection-advanced",
    ] {
        assert!(rt.find(gone).is_none(), "{gone}");
    }
    let card = rt.presented("connection-card").unwrap().0;
    let (x, y) = rt.find("connection-more-trigger").unwrap();
    assert!(x >= card[0] && x <= card[0] + card[2] && y >= card[1] && y <= card[1] + card[3]);
    tap(&mut rt, "connection-more-trigger");
    assert!(rt.find("connection-disconnect").is_some());
}

#[test]
fn saving_with_a_box_left_empty_stops_at_that_box() {
    let mut s = state("apple");
    // The issuer may stay empty; the key id may not.
    s.boot["connectors"][3]["fields"][2]["filled"] = false.into();
    *editor(&mut s, "private_key") = TextEdit::new(SECRET);
    let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    tap(&mut rt, "connection-form-save");
    assert!(rt.state.connections.pending.is_none(), "nothing is sent");
    assert!(!editor(&mut rt.state, "issuer_id").focused);
    assert!(editor(&mut rt.state, "key_id").focused);
    let edit = &rt.state.connections.edits["key_id"];
    let field = crate::view::field::state(&rt.state, "connection-key_id", edit);
    assert!(field.invalid, "the box is marked");
}

#[test]
fn an_open_credential_form_holds_the_only_save_button() {
    let settle = |rt: &mut Runtime<State>| {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    };
    let mut rt = Runtime::new(
        state("apple"),
        crate::view::view,
        (1180.0, 800.0),
        Env::new(false, 1.0),
    );
    settle(&mut rt);
    assert!(rt.find("connection-form-save").is_some());
    assert!(rt.find("connection-primary").is_none());
    // A server that takes a key: once one is typed the open form holds the only save, and
    // with the form folded away the card's button saves it.
    let mut s = state("notion");
    s.boot["connectors"]
        .as_array_mut()
        .unwrap()
        .push(added("disconnected"));
    select(&mut s, Some(ADDED.into()));
    let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
    settle(&mut rt);
    tap(&mut rt, "connection-advanced");
    tap(&mut rt, "connection-form-save");
    assert!(rt.state.connections.pending.is_none());
    let edit = &rt.state.connections.edits["api_token"];
    assert!(crate::view::field::marked(
        &rt.state,
        "connection-api_token",
        edit
    ));
    *editor(&mut rt.state, "api_token") = TextEdit::new(SECRET);
    settle(&mut rt);
    assert!(rt.find("connection-form-save").is_some());
    assert!(rt.find("connection-primary").is_none());
    tap(&mut rt, "connection-advanced");
    settle(&mut rt);
    assert!(rt.find("connection-primary").is_some());
}

#[test]
fn connection_errors_are_shown_once() {
    for latest in ["Probe failed", "Save failed"] {
        let mut s = state("apple");
        s.boot["connectors"][3]["error"] = json!("Probe failed");
        s.connections.error = Some(latest.into());
        let mut rt = Runtime::new(s, whole, (480.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        for message in ["Probe failed", latest] {
            assert_eq!(
                rt.elements()
                    .iter()
                    .filter(|element| element.text.as_deref() == Some(message))
                    .count(),
                1,
                "{message}"
            );
        }
    }
}

#[test]
fn connections_scopes_credentials_and_requires_disconnect_confirmation() {
    let mut s = state("apple");
    request(&mut s, Kind::Disconnect);
    assert!(s.actions.is_empty());
    request(&mut s, Kind::Verify);
    let verify = take_write(&mut s);
    assert!(verify.credentials.is_empty());
    assert!(finish(
        &mut s,
        &verify.scope,
        Err("unavailable".into()),
        Instant::now()
    ));
    let pem = apple_key();
    *editor(&mut s, "private_key") = TextEdit::new(&pem).secure();
    request(&mut s, Kind::Save);
    let write = take_write(&mut s);
    assert!(write.credentials["private_key"] == pem);
    assert!(!format!("{write:?}").contains(&pem));
    let failure = write.decode(Err(format!("Refused {pem}"))).unwrap_err();
    assert_eq!(failure, "Refused [REDACTED]");
    assert!(finish(&mut s, &write.scope, Err(failure), Instant::now()));
    assert!(s.connections.edits["private_key"].is_secure());
    let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
    for _ in 0..4 {
        rt.frame(0.0);
    }
    assert!(rt.find("connection-field-private_key").is_some());
    assert!(!rt.elements().iter().any(|element| {
        element
            .text
            .as_ref()
            .is_some_and(|text| text.contains("BEGIN PRIVATE KEY"))
    }));
    reset_session(&mut rt.state);
    assert!(rt.state.connections.edits.is_empty());
    assert!(!finish(
        &mut rt.state,
        &write.scope,
        Ok(Answer::Pending),
        Instant::now()
    ));
}

#[test]
fn escape_keeps_the_disconnect_question_while_its_answer_is_on_the_way() {
    let mut s = state("apple");
    s.connections.confirm = true;
    request(&mut s, Kind::Verify);
    assert!(s.connections.pending.is_some());
    assert!(put_away_questions(&mut s));
    assert!(s.connections.confirm);
    s.connections.pending = None;
    assert!(put_away_questions(&mut s));
    assert!(!s.connections.confirm);
    assert!(!put_away_questions(&mut s));
}

#[test]
fn a_form_with_something_typed_in_it_is_held_after_the_question_over_it() {
    let mut s = state("apple");
    assert!(!holds_form(&mut s));
    *editor(&mut s, "key_id") = TextEdit::new("KEY123");
    s.connections.confirm = true;
    assert!(holds_form(&mut s));
    assert!(!s.connections.confirm && s.connections.error.is_none());
    assert!(holds_form(&mut s));
    assert!(s.connections.error.is_some());
    assert_eq!(s.connections.edits["key_id"].text, "KEY123");
    s.connections.edits.clear();
    assert!(!holds_form(&mut s));
}

#[test]
fn escape_leaves_a_form_with_something_typed_in_it_where_it_is() {
    let escape = |s: &mut State| {
        let key = rune::KeyEvent::from(rune::Key::Escape);
        assert!(crate::view::window_key(s, &key, &mut rune::Tx::default()));
    };
    let mut s = state("apple");
    *editor(&mut s, "key_id") = TextEdit::new("KEY123");
    escape(&mut s);
    assert_eq!(s.connections.edits["key_id"].text, "KEY123");
    assert!(s.connections.error.is_some());
    // The arrow over the form still leads out of it, and Escape does with nothing typed.
    assert!(crate::view::market::sheet::step_back(&mut s));
    assert!(!has_detail(&s) && s.connections.edits.is_empty());
    select(&mut s, Some("apple".into()));
    escape(&mut s);
    assert!(!has_detail(&s));
}

#[test]
fn connections_keeps_a_pending_write_when_leaving_the_detail() {
    let mut s = state("apple");
    request(&mut s, Kind::Verify);
    let verify = take_write(&mut s);
    close(&mut s);
    crate::view::market::sheet::open(&mut s, crate::view::market::sheet::APPS);
    select(&mut s, Some("notion".into()));
    request(&mut s, Kind::Connect);
    assert!(
        s.actions.is_empty(),
        "the previous verification is in flight"
    );
    assert!(finish(
        &mut s,
        &verify.scope,
        Err("previous connector".into()),
        Instant::now(),
    ));
    assert!(s.connections.error.is_none());
    request(&mut s, Kind::Connect);
    assert_eq!(take_write(&mut s).scope.id, "notion");
}

#[test]
fn connections_github_wait_is_serial_scoped_and_explicitly_cancelled() {
    let mut s = state("github");
    let start = Instant::now();
    request(&mut s, Kind::Connect);
    let connect = take_write(&mut s);
    assert!(connect.decode(Ok(json!({"github":{"state":STATE,"url":"https://github.com.example/login/oauth/authorize"}}))).is_err());
    assert!(connect.decode(Ok(json!({"github":{"state":STATE,"url":"https://github.com/login/oauth/authorize?state=wrong"}}))).is_err());
    let auth = connect.decode(Ok(github_reply())).unwrap();
    assert!(!format!("{auth:?}").contains(STATE));
    assert!(finish(&mut s, &connect.scope, Ok(auth), start));
    let mut tx = Tx::default();
    assert!(!poll(&mut s, start, &mut tx));
    assert!(poll(&mut s, start + WAIT_TIME, &mut tx));
    assert!(!poll(&mut s, start + WAIT_TIME, &mut tx));
    let wait = take_wait(&mut s);
    assert_eq!(wait.wait_state.as_deref(), Some(STATE));
    assert!(finish(
        &mut s,
        &wait.scope,
        wait.decode(Ok(json!({"pending":true}))),
        start + WAIT_TIME
    ));
    assert!(poll(&mut s, start + WAIT_TIME * 2, &mut tx));
    let wait = take_wait(&mut s);
    cancel_wait(&mut s);
    request(&mut s, Kind::Connect);
    assert!(s.actions.is_empty());
    let success = json!({"connector":{"id":"github","status":"connected"}});
    assert!(finish(
        &mut s,
        &wait.scope,
        wait.decode(Ok(success.clone())),
        start + WAIT_TIME * 2
    ));
    assert!(!s.connections.invite);
    assert!(refreshed(&s));
    assert_eq!(item(&s).unwrap()["status"], "connected");
    s.actions.clear();
    request(&mut s, Kind::Connect);
    let reconnect = take_write(&mut s);
    let auth = reconnect.decode(Ok(github_reply())).unwrap();
    assert!(finish(&mut s, &reconnect.scope, Ok(auth), start));
    assert!(poll(&mut s, start + WAIT_TIME, &mut tx));
    let wait = take_wait(&mut s);
    assert!(finish(
        &mut s,
        &wait.scope,
        wait.decode(Ok(success)),
        start + WAIT_TIME
    ));
    assert!(s.connections.invite && !s.developer);
}

#[test]
fn github_oauth_startup_accepts_only_its_scopes_authorization_address() {
    let mut s = state("github");
    request(&mut s, Kind::Connect);
    let personal = take_write(&mut s);
    let reply = |url: &str| json!({"github":{"state":STATE,"url":url}});
    assert!(personal.decode(Ok(github_reply())).is_ok());
    // A local callback is the team build's address, never a personal sign-in's.
    let local = format!("http://127.0.0.1:4317/api/oauth/github/team/{STATE}");
    for destination in [
        local.clone(),
        format!("https://github.genmubot.com/team/authorize?state={STATE}"),
        format!("{local}?proof=extra"),
    ] {
        assert!(personal.decode(Ok(reply(&destination))).is_err());
    }
}

#[test]
fn connections_generic_oauth_uses_catalog_readback_and_search_is_local() {
    let mut s = state("notion");
    let start = Instant::now();
    request(&mut s, Kind::Connect);
    let connect = take_write(&mut s);
    let auth = connect
        .decode(Ok(
            json!({"url":"https://example.test/oauth/authorize?state=synthetic"}),
        ))
        .unwrap();
    assert!(finish(&mut s, &connect.scope, Ok(auth), start));
    let mut tx = Tx::default();
    assert!(!poll(&mut s, start + WAIT_TIME, &mut tx));
    s.boot["connectors"][1]["status"] = "connected".into();
    s.boot["connectors"][1]["verified_at"] = "2026-11-06T00:00:00Z".into();
    assert!(poll(&mut s, start + WAIT_TIME, &mut tx));
    assert!(s.connections.authorization.is_none());
    select(&mut s, None);
    s.edits.insert(SEARCH.into(), TextEdit::new("git"));
    let mut rt = Runtime::new(s, crate::view::view, (390.0, 780.0), Env::new(false, 1.0));
    for _ in 0..4 {
        rt.frame(0.0);
    }
    assert!(rt.find("connection-github").is_some());
    assert!(rt.find("connection-notion").is_none());
}

/// A failed reply offers to try again on this.
#[test]
fn an_app_counts_as_reconnected_on_its_own_page_with_nothing_under_way() {
    let mut s = state("github");
    // An admin's own apps are not the team's.
    s.hooks = std::sync::Arc::new(Admin);
    assert!(!reconnected(&s, false, "github"));
    s.boot["connectors"][0]["status"] = "connected".into();
    assert!(reconnected(&s, false, "github"));
    assert!(!reconnected(&s, true, "github"));
    assert!(!reconnected(&s, false, "notion"));
    s.connections
        .edits
        .insert("api_token".into(), TextEdit::new(SECRET));
    assert!(!reconnected(&s, false, "github"));
    s.connections.edits.clear();
    s.connections.confirm = true;
    request(&mut s, Kind::Disconnect);
    assert!(s.connections.pending.is_some());
    assert!(!reconnected(&s, false, "github"));
}

#[test]
fn app_cards_fill_the_width_four_to_a_line_at_most() {
    assert_eq!(per_line(1300.0), 4);
    assert_eq!(per_line(760.0), 3);
    assert_eq!(per_line(560.0), 2);
    assert_eq!(per_line(340.0), 1);
}

#[test]
fn a_search_that_finds_nothing_and_then_something_keeps_running() {
    // Typed, as on Windows, where a search that emptied the list closed the app.
    for (width, scale) in [(390.0, 1.0), (1280.0, 1.25)] {
        let mut s = state("notion");
        select(&mut s, None);
        let list = s.boot["connectors"].as_array_mut().unwrap();
        for n in 0..190 {
            list.push(json!({"id": format!("app{n}"), "name": format!("App {n}"),
                "category": "效率", "auth": "mcp", "status": "disconnected", "fields": []}));
        }
        let mut rt = Runtime::new(s, crate::view::view, (width, 800.0), Env::new(false, scale));
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find("field-connection-search").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        for typed in ["z", "z", "z", "g"] {
            rt.ime(rune::Ime::Commit(typed.into()));
            for _ in 0..3 {
                rt.frame(1.0 / 60.0);
            }
        }
        assert_eq!(rt.state.edits[SEARCH].text, "zzzg");
    }
}

#[test]
fn a_refused_oauth_ends_the_wait_with_the_web_notice() {
    let mut s = state("notion");
    // Left over from an earlier refusal: starting again must not read it as this one.
    s.boot["connectors"][1]["authorization_failed"] = json!(["earlier-attempt"]);
    let start = Instant::now();
    request(&mut s, Kind::Connect);
    let connect = take_write(&mut s);
    let auth = connect
        .decode(Ok(
            json!({"url":"https://example.test/oauth/authorize?state=synthetic"}),
        ))
        .unwrap();
    assert!(finish(&mut s, &connect.scope, Ok(auth), start));
    let mut tx = Tx::default();
    assert!(!poll(&mut s, start + WAIT_TIME, &mut tx));
    assert!(s.connections.authorization.is_some());
    s.boot["connectors"][1]["authorization_failed"] = json!(["earlier-attempt", "synthetic"]);
    assert!(poll(&mut s, start + WAIT_TIME, &mut tx));
    assert!(s.connections.authorization.is_none());
    assert_eq!(
        s.connections.error.as_deref(),
        Some(tr("授权没有完成，请再试一次。").as_str())
    );
}

#[test]
fn a_page_left_or_a_failed_sign_in_brings_no_widget_later() {
    type Leave = fn(&mut Runtime<State>);
    let ways: [(&str, Leave); 13] = [
        ("signed in", |_| {}),
        ("signed in, though no browser opened", |rt| {
            rt.state.connections.error = Some("synthetic".into())
        }),
        ("signed in, then closed", |rt| {
            rt.state.boot["connectors"][1]["status"] = "connected".into();
            rt.state.ready = false;
            crate::view::stage::close(&mut rt.state);
        }),
        ("card closed", |rt| crate::view::stage::close(&mut rt.state)),
        ("back to the list", |rt| assert!(back(&mut rt.state))),
        ("another app", |rt| {
            select(&mut rt.state, Some("github".into()))
        }),
        ("another page", |rt| {
            rt.state.stage.market = crate::view::market::sheet::SKILLS
        }),
        ("cancelled", |rt| tap(rt, "connection-auth-cancel")),
        ("refused", |rt| {
            rt.state.boot["connectors"][1]["authorization_failed"] = json!(["synthetic"])
        }),
        ("timed out", |rt| {
            let late = Instant::now() + AUTH_TIME;
            assert!(poll(&mut rt.state, late, &mut Tx::default()));
        }),
        ("not started", |rt| {
            cancel_wait(&mut rt.state);
            request(&mut rt.state, Kind::Connect);
            let scope = take_write(&mut rt.state).scope;
            let failed = Err("offline".into());
            assert!(finish(&mut rt.state, &scope, failed, Instant::now()));
        }),
        ("another account", |rt| {
            reset_session(&mut rt.state);
            rt.state.boot["connectors"][1]["status"] = "connected".into();
        }),
        ("added elsewhere", |rt| {
            rt.state.islands = vec![json!({"id":"pages","kind":"notion"})];
            rt.state.boot["connectors"][1]["status"] = "connected".into();
        }),
    ];
    for (way, leave) in ways {
        let mut s = state("github");
        // The card may still be open on the team's apps; the widget is the owner's own.
        s.connections.team = true;
        connect_widget(&mut s, "notion");
        request(&mut s, Kind::Connect);
        let connect = take_write(&mut s);
        let url = json!({"url":"https://example.test/oauth/authorize?state=synthetic"});
        let auth = connect.decode(Ok(url)).unwrap();
        assert!(finish(&mut s, &connect.scope, Ok(auth), Instant::now()));
        let mut rt = Runtime::new(s, whole, (720.0, 800.0), Env::new(false, 1.0));
        leave(&mut rt);
        let s = &mut rt.state;
        let mut added = 0;
        for _ in 0..2 {
            poll(s, Instant::now(), &mut Tx::default());
            add_widget(s);
            added += std::mem::take(&mut s.actions)
                .iter()
                .filter(|action| {
                    matches!(action, Action::Scoped { action, .. }
                        if matches!(**action, Action::CreateConnectorIsland(_)))
                })
                .count();
            s.ready = true;
            // Much later the app is connected after all, and has no widget.
            s.boot["connectors"][1]["status"] = "connected".into();
            s.islands.clear();
        }
        assert_eq!(added, usize::from(way.starts_with("signed in")), "{way}");
    }
}

/// An edition whose next change of a chain is ready as soon as the last one is through.
struct Chain;
impl crate::hooks::RuntimeHooks for Chain {
    fn poll(&self, s: &mut State, _now: Instant, _tx: &mut Tx) -> bool {
        if !s.busy && s.edits.remove("next-save").is_some() {
            s.dispatch(Action::Team {
                path: "/team/next-save".into(),
                change: crate::model::TeamChange::Post(json!({})),
                reply: crate::model::TeamReply::Page("/team/saved"),
            });
        }
        false
    }
}
impl crate::hooks::ClientHooks for Chain {
    fn session(&self) -> &dyn crate::hooks::SessionHooks {
        &crate::hooks::NoopClientHooks
    }
    fn navigation(&self) -> &dyn crate::hooks::NavigationHooks {
        &crate::hooks::NoopClientHooks
    }
    fn decorators(&self) -> &dyn crate::hooks::DecoratorHooks {
        &crate::hooks::NoopClientHooks
    }
    fn runtime(&self) -> &dyn crate::hooks::RuntimeHooks {
        self
    }
}

/// One change runs at a time and the window drops a second one, so neither may be sent over the
/// other: the widget waits until the change queued with it is through.
#[test]
fn a_waiting_widget_is_added_after_a_change_queued_in_the_same_pass() {
    use crate::controller::{poll, test_support::connected};

    let mut s = state("github");
    let (mut connected, worker) = connected();
    s.bridge = connected.bridge.take();
    s.backend_session = Some(0);
    s.hooks = std::sync::Arc::new(Chain);
    connect_widget(&mut s, "notion");
    s.boot["connectors"][1]["status"] = "connected".into();
    s.edits.insert("next-save".into(), TextEdit::new(""));

    poll(&mut s, 0.0, &mut Tx::default());
    let Some((operation, _, Action::Team { path, .. })) = worker.next_mutation() else {
        panic!("the queued change goes first");
    };
    assert_eq!(path, "/team/next-save");
    assert!(worker.next_mutation().is_none());

    worker.send_hook(crate::hooks::HookEvent::Finished {
        operation,
        reply: Ok(()),
    });
    poll(&mut s, 0.0, &mut Tx::default());
    assert!(matches!(
        worker.next_mutation(),
        Some((_, _, Action::CreateConnectorIsland(kind))) if kind == "notion"
    ));
}

#[test]
fn cancelled_or_other_desktop_oauth_results_do_not_end_the_new_wait() {
    let mut s = state("notion");
    let start = Instant::now();
    let mut tx = Tx::default();
    for attempt in ["attempt-a", "attempt-b"] {
        request(&mut s, Kind::Connect);
        let connect = take_write(&mut s);
        let auth = connect
            .decode(Ok(
                json!({"url":format!("https://example.test/oauth/authorize?state={attempt}")}),
            ))
            .unwrap();
        assert!(finish(&mut s, &connect.scope, Ok(auth), start));
        if attempt == "attempt-a" {
            cancel_wait(&mut s);
        }
    }
    // Both late A and another scope can fail while B keeps waiting.
    for failed in [json!(["attempt-a"]), json!(["other-scope", "attempt-a"])] {
        s.boot["connectors"][1]["authorization_failed"] = failed;
        assert!(!poll(&mut s, start + WAIT_TIME, &mut tx));
        assert!(s.connections.authorization.is_some());
        assert!(s.connections.error.is_none());
    }
    s.boot["connectors"][1]["status"] = "connected".into();
    s.boot["connectors"][1]["verified_at"] = "synthetic-b-proof".into();
    assert!(poll(&mut s, start + WAIT_TIME, &mut tx));
    assert!(s.connections.authorization.is_none());
    assert!(s.connections.error.is_none());
}

#[test]
fn parse_cli_args_and_env_lines_handle_quotes_comments_and_redacted_errors() {
    for windows in [false, true] {
        let parse = |raw: &str| parse_cli_args(raw, windows);
        assert_eq!(parse("").unwrap(), Vec::<String>::new());
        assert_eq!(parse("   \t\n  ").unwrap(), Vec::<String>::new());
        assert_eq!(
            parse("-y @playwright/mcp@latest").unwrap(),
            vec!["-y", "@playwright/mcp@latest"]
        );
        assert_eq!(
            parse(r#"--dir "/Users/me/My Docs" --tag 'hello world' --path="/a b/c""#).unwrap(),
            vec![
                "--dir",
                "/Users/me/My Docs",
                "--tag",
                "hello world",
                "--path=/a b/c"
            ]
        );
        assert_eq!(
            parse(r#"--config "{\"key\":\"a b\"}" {\"n\":1}"#).unwrap(),
            vec!["--config", r#"{"key":"a b"}"#, r#"{"n":1}"#]
        );
        assert!(parse(r#"--dir "/unclosed"#).is_err());
        assert!(parse("--tag 'unclosed").is_err());
        assert_eq!(
            format_cli_args(&["-y", "/Users/me/My Docs"], windows),
            r#"-y "/Users/me/My Docs""#
        );
    }
    assert_eq!(
        parse_cli_args(r#"/My\ Docs "a\\b" \\nas"#, false).unwrap(),
        vec!["/My Docs", r"a\b", r"\nas"]
    );
    // A Windows path keeps every backslash, the one before a closing quote or a space too.
    for (raw, args) in [
        (r"-y C:\work\ D:\docs", vec!["-y", r"C:\work\", r"D:\docs"]),
        (r"\\nas\docs", vec![r"\\nas\docs"]),
        (
            r#""C:\Program Files\" --dir="D:\My Docs\""#,
            vec![r"C:\Program Files\", r"--dir=D:\My Docs\"],
        ),
    ] {
        assert_eq!(parse_cli_args(raw, true).unwrap(), args);
    }
    let shown = r#"-y "C:\Program Files\" \\nas\docs"#;
    let args = parse_cli_args(shown, true).unwrap();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    assert_eq!(format_cli_args(&args, true), shown);

    let parsed = parse_env_lines(
        "\n# comment line\n  # indented comment\nAPI_KEY = value=with=equals\n_LOCAL_FLAG=1\n",
    )
    .unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed["API_KEY"], "value=with=equals");
    assert_eq!(parsed["_LOCAL_FLAG"], "1");
    assert!(parse_env_lines("").unwrap().is_empty());

    let missing_eq = parse_env_lines(&format!("OK=1\n{SECRET}")).unwrap_err();
    assert!(!missing_eq.contains(SECRET));
    assert_eq!(missing_eq, t("环境变量第 {0} 行格式应为 KEY=VALUE", &["2"]));

    for invalid in [
        format!("123BAD={SECRET}"),
        format!("BAD-KEY={SECRET}"),
        format!("={SECRET}"),
    ] {
        let err = parse_env_lines(&invalid).unwrap_err();
        assert!(!err.contains(SECRET), "secret leaked in {err}");
        assert_eq!(err, t("环境变量第 {0} 行的变量名无效", &["1"]));
    }
}

#[test]
fn local_stdio_mcp_submits_wire_payload_redacts_env_secrets_and_renders_detail() {
    let mut s = state("notion");
    s.developer = true;
    select(&mut s, None);
    let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
    tap(&mut rt, "connection-add");
    assert!(rt.find("connection-add-mode").is_some());
    assert!(rt.find("connection-add-mode-https").is_some());
    assert!(rt.find("connection-add-mode-stdio").is_some());
    assert!(rt.find("connection-add-mode-json").is_some());

    tap(&mut rt, "connection-add-mode-stdio");
    assert_eq!(rt.state.connections.add_mode, AddMode::Stdio);
    assert!(rt.find("connection-add-command").is_some());
    assert!(rt.find("connection-add-args").is_some());
    assert!(rt.find("connection-add-env").is_some());
    assert!(rt.find("connection-add-url").is_none());

    fill(&mut rt, "connection-add-name", "Playwright");
    fill(&mut rt, "connection-add-command", "npx");
    fill(
        &mut rt,
        "connection-add-args",
        r#"-y "@playwright/mcp@latest" --dir "/tmp/my dir""#,
    );
    // Invalid env line is rejected client-side without leaking the secret value.
    fill(
        &mut rt,
        "connection-add-env/#0/scroll/input",
        &format!("BAD-KEY={SECRET}"),
    );
    tap(&mut rt, "connection-add-submit");
    assert!(rt.state.actions.is_empty());
    let err = rt.state.connections.error.as_deref().unwrap();
    assert!(!err.contains(SECRET));
    assert_eq!(err, t("环境变量第 {0} 行的变量名无效", &["1"]));

    // Valid env lines submit the exact stdio wire payload.
    fill(
        &mut rt,
        "connection-add-env/#0/scroll/input",
        &format!("# local token\nPLAYWRIGHT_TOKEN={SECRET}\nHEADLESS=true"),
    );
    tap(&mut rt, "connection-add-submit");
    let write = take_write(&mut rt.state);
    assert_eq!(write.scope.kind, Kind::Add);
    assert!(!write.scope.team);
    assert_eq!(
        Value::Object(write.credentials.clone()),
        json!({
            "transport": "stdio",
            "name": "Playwright",
            "command": "npx",
            "args": ["-y", "@playwright/mcp@latest", "--dir", "/tmp/my dir"],
            "env": {"HEADLESS": "true", "PLAYWRIGHT_TOKEN": SECRET}
        })
    );
    assert!(!format!("{write:?}").contains(SECRET));

    // Env secrets are redacted in server errors while command/name remain readable.
    assert_eq!(
        write
            .decode(Err(format!("Playwright npx failed with {SECRET}")))
            .unwrap_err(),
        "Playwright npx failed with [REDACTED]"
    );

    let stdio_row = json!({
        "id": "mcp-playwright",
        "name": "Playwright",
        "category": "自定义",
        "auth": "mcp",
        "status": "connected",
        "custom": {
            "transport": "stdio",
            "command": "npx",
            "args": ["-y", "@playwright/mcp@latest", "--dir", "/tmp/my dir"],
            "env_keys": ["HEADLESS", "PLAYWRIGHT_TOKEN"]
        }
    });
    let answer = write.decode(Ok(stdio_row)).unwrap();
    assert!(finish(
        &mut rt.state,
        &write.scope,
        Ok(answer),
        Instant::now()
    ));
    assert_eq!(
        rt.state.connections.selected.as_deref(),
        Some("mcp-playwright")
    );
    assert!(!rt.state.connections.adding);
    assert_eq!(rt.state.connections.add_mode, AddMode::Https);
    assert!(refreshed(&rt.state));

    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    // Connected stdio detail displays command, args, and env_keys and offers removal, never URL/OAuth.
    assert!(rt.find("connection-primary").is_none());
    assert!(rt.find("connection-steps").is_none());
    assert!(rt.find("connection-advanced").is_none());
    assert!(rt.find("connection-more-trigger").is_some());
    tap(&mut rt, "connection-more-trigger");
    assert!(rt.find("connection-disconnect").is_some());
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref() == Some("npx"))
    );
    assert!(rt.elements().iter().any(|el| {
        el.text.as_deref() == Some(r#"-y @playwright/mcp@latest --dir "/tmp/my dir""#)
    }));
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref() == Some("HEADLESS, PLAYWRIGHT_TOKEN"))
    );
}

#[test]
fn short_env_values_under_four_bytes_are_not_redacted() {
    let stdio_req = Request {
        scope: Scope {
            session: 1,
            id: "new".into(),
            serial: 1,
            kind: Kind::Add,
            team: false,
        },
        credentials: json!({
            "transport": "stdio",
            "name": "Local",
            "command": "npx",
            "args": [],
            "env": {"DEBUG": "1", "FLAG": "on", "TOKEN": SECRET}
        })
        .as_object()
        .unwrap()
        .clone(),
        wait_state: None,
    };
    assert_eq!(
        stdio_req.redact(format!("1 个工具 (on) leaked {SECRET}")),
        "1 个工具 (on) leaked [REDACTED]"
    );

    let import_json = json!({
        "mcpServers": {
            "local": {
                "command": "npx",
                "env": {"DEBUG": "1", "PORT": "80", "API_TOKEN": SECRET}
            }
        }
    })
    .to_string();
    let import_req = Request {
        scope: Scope {
            session: 1,
            id: "import".into(),
            serial: 2,
            kind: Kind::Import,
            team: false,
        },
        credentials: json!({"json": import_json}).as_object().unwrap().clone(),
        wait_state: None,
    };
    let Answer::Imported { added, skipped } = import_req
        .decode(Ok(json!({
            "added": [{
                "id": "mcp-local",
                "name": "Local",
                "account": "1 个工具",
                "custom": {"transport": "stdio", "command": "npx", "args": [], "env_keys": ["DEBUG"]}
            }],
            "skipped": [{"name": "srv-1", "reason": format!("port 80 failed with {SECRET}")}]
        })))
        .unwrap()
    else {
        panic!("expected Answer::Imported");
    };
    assert_eq!(added[0]["account"], "1 个工具");
    assert_eq!(skipped[0].name, "srv-1");
    assert_eq!(skipped[0].reason, "port 80 failed with [REDACTED]");
}

#[test]
fn json_import_validates_client_side_dispatches_import_and_handles_added_and_skipped() {
    let mut s = state("notion");
    s.developer = true;
    select(&mut s, None);
    let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
    tap(&mut rt, "connection-add");
    tap(&mut rt, "connection-add-mode-json");
    assert_eq!(rt.state.connections.add_mode, AddMode::Json);
    assert!(rt.find("connection-add-json").is_some());
    assert!(rt.accessibility_tree().nodes.iter().any(|(_, node)| {
        node.placeholder()
            .is_some_and(|hint| hint.lines().next() == Some("粘贴包含 mcpServers 的 JSON"))
    }));

    // Invalid JSON is rejected client-side before any request leaves.
    fill(
        &mut rt,
        "connection-add-json/#0/scroll/input",
        "{not valid json",
    );
    tap(&mut rt, "connection-add-submit");
    assert!(rt.state.actions.is_empty());
    assert_eq!(
        rt.state.connections.error,
        Some(tr("请输入有效的 JSON 配置"))
    );

    let raw_json = json!({
        "mcpServers": {
            "playwright": {
                "command": "npx",
                "args": ["-y", "@playwright/mcp@latest"],
                "env": {"API_TOKEN": SECRET}
            },
            "broken": {"command": ""}
        }
    })
    .to_string();
    fill(&mut rt, "connection-add-json/#0/scroll/input", &raw_json);
    tap(&mut rt, "connection-add-submit");
    let write = take_write(&mut rt.state);
    assert_eq!(write.scope.kind, Kind::Import);
    assert!(!write.scope.team);
    assert_eq!(
        Value::Object(write.credentials.clone()),
        json!({"json": raw_json})
    );
    // Secrets embedded inside the imported JSON are redacted from error messages.
    assert_eq!(
        write
            .decode(Err(format!("bad config near {SECRET}")))
            .unwrap_err(),
        "bad config near [REDACTED]"
    );

    // Case 1: Nothing added -> keep add form open and show skip reason (redacted).
    let empty_answer = write
        .decode(Ok(json!({
            "added": [],
            "skipped": [{"name": "broken", "reason": format!("missing command for {SECRET}")}]
        })))
        .unwrap();
    assert!(finish(
        &mut rt.state,
        &write.scope,
        Ok(empty_answer),
        Instant::now()
    ));
    assert!(rt.state.connections.adding);
    let skip_err = rt.state.connections.error.as_deref().unwrap();
    assert!(skip_err.contains("broken"));
    assert!(!skip_err.contains(SECRET));
    assert!(skip_err.contains("[REDACTED]"));

    // Case 2: Added + skipped -> select first added, close form, show concise status notice.
    tap(&mut rt, "connection-add-submit");
    let write = take_write(&mut rt.state);
    assert_eq!(write.scope.kind, Kind::Import);
    let partial_answer = write
        .decode(Ok(json!({
            "added": [{
                "id": "mcp-playwright",
                "name": "Playwright",
                "category": "自定义",
                "auth": "mcp",
                "status": "connected",
                "custom": {"transport": "stdio", "command": "npx", "args": ["-y", "@playwright/mcp@latest"]}
            }],
            "skipped": [{"name": "broken", "reason": "missing command"}]
        })))
        .unwrap();
    assert!(finish(
        &mut rt.state,
        &write.scope,
        Ok(partial_answer),
        Instant::now()
    ));
    assert!(!rt.state.connections.adding);
    assert_eq!(
        rt.state.connections.selected.as_deref(),
        Some("mcp-playwright")
    );
    assert_eq!(
        rt.state.connections.notice.as_deref(),
        Some(t("已导入 {0} 个，跳过 {1} 个", &["1", "1"]).as_str())
    );
    assert!(
        catalog(&rt.state)
            .iter()
            .any(|row| row["id"] == "mcp-playwright")
    );
    assert!(refreshed(&rt.state));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("connection-notice").is_some());

    // Case 3: Added with zero skipped -> concise imported-only notice.
    rt.state.actions.clear();
    select(&mut rt.state, None);
    rt.state.connections.adding = true;
    set_add_mode(&mut rt.state, AddMode::Json);
    rt.state
        .connections
        .edits
        .insert("json".into(), TextEdit::new(&raw_json));
    add(&mut rt.state);
    let write = take_write(&mut rt.state);
    let clean_answer = write
        .decode(Ok(json!({
            "added": [added("connected")],
            "skipped": []
        })))
        .unwrap();
    assert!(finish(
        &mut rt.state,
        &write.scope,
        Ok(clean_answer),
        Instant::now()
    ));
    assert_eq!(rt.state.connections.selected.as_deref(), Some(ADDED));
    assert_eq!(
        rt.state.connections.notice.as_deref(),
        Some(t("已导入 {0} 个 MCP", &["1"]).as_str())
    );
}

#[test]
fn late_connector_and_removed_replies_update_catalog_after_closing_detail() {
    let mut s = state("notion");
    s.boot["connectors"][1]["status"] = "configured_unverified".into();
    s.boot["connectors"]
        .as_array_mut()
        .unwrap()
        .push(added("connected"));
    select(&mut s, Some("notion".into()));
    request(&mut s, Kind::Verify);
    let verify = take_write(&mut s);
    // Navigate away before the reply arrives.
    select(&mut s, None);
    crate::view::stage::close(&mut s);
    let updated = json!({"id":"notion","name":"Notion","category":"效率","auth":"mcp","status":"connected","fields":[]});
    assert!(finish(
        &mut s,
        &verify.scope,
        Ok(Answer::Connector(updated)),
        Instant::now()
    ));
    assert_eq!(s.boot["connectors"][1]["status"], "connected");
    assert!(refreshed(&s));

    // Removing a custom connector after closing the detail view still removes it from catalog.
    s.actions.clear();
    crate::view::market::sheet::open(&mut s, crate::view::market::sheet::APPS);
    select(&mut s, Some(ADDED.into()));
    s.connections.confirm = true;
    request(&mut s, Kind::Disconnect);
    let remove = take_write(&mut s);
    select(&mut s, None);
    assert!(finish(
        &mut s,
        &remove.scope,
        Ok(Answer::Removed),
        Instant::now()
    ));
    assert!(
        !s.boot["connectors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == ADDED)
    );
    assert!(refreshed(&s));
}

#[test]
fn team_redirect_uris_and_https_stdio_validation_match_server_limits() {
    let mut s = state("notion");
    s.hooks = std::sync::Arc::new(Admin);
    s.boot["redirect_uris"] = json!(["https://personal.example/callback"]);
    s.panel_cache.insert(
        TEAM.into(),
        json!({
            "redirect_uris": ["https://team.example/callback"],
            "connectors": [{
                "id": "notion",
                "name": "Notion",
                "auth": "google",
                "needs_setup": true,
                "status": "disconnected",
                "fields": []
            }]
        }),
    );
    s.connections.team = true;
    select(&mut s, Some("notion".into()));
    let mut rt = Runtime::new(s, whole, (840.0, 800.0), Env::new(false, 1.0));
    rt.frame(0.0);
    let elements = rt.elements();
    let texts: Vec<&str> = elements
        .iter()
        .filter_map(|el| el.text.as_deref())
        .collect();
    assert!(texts.contains(&"https://team.example/callback"));
    assert!(!texts.contains(&"https://personal.example/callback"));
    // A team's answer without one leaves this computer's own address on show.
    rt.update(|s, _| {
        s.panel_cache.get_mut(TEAM).unwrap()["redirect_uris"] = Value::Null;
    });
    rt.frame(0.0);
    let personal = Some("https://personal.example/callback");
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref() == personal)
    );

    // Validation limits: fragment, >2000B URL, >40-char HTTPS name, >128B env key, unclosed quotes.
    assert!(https("https://mcp.example.com/sse#frag").is_none());
    let mut s = state("notion");
    s.developer = true;
    select(&mut s, None);
    s.connections.adding = true;
    s.connections.add_mode = AddMode::Https;
    s.connections
        .edits
        .insert("name".into(), TextEdit::new("a".repeat(41)));
    s.connections
        .edits
        .insert("url".into(), TextEdit::new("https://mcp.example.com"));
    add(&mut s);
    assert!(s.actions.is_empty() && s.connections.error.is_some());

    s.connections.error = None;
    s.connections
        .edits
        .insert("name".into(), TextEdit::new("OK"));
    s.connections.edits.insert(
        "url".into(),
        TextEdit::new(format!("https://mcp.example.com/{}", "x".repeat(2000))),
    );
    add(&mut s);
    assert!(s.actions.is_empty() && s.connections.error.is_some());

    assert!(!valid_env_key(&"A".repeat(129)));
    assert!(valid_env_key(&"A".repeat(128)));
    assert!(parse_env_lines(&format!("{}=1", "A".repeat(129))).is_err());

    s.connections.error = None;
    s.connections.add_mode = AddMode::Stdio;
    s.connections.edits.clear();
    s.connections
        .edits
        .insert("name".into(), TextEdit::new("Local"));
    s.connections
        .edits
        .insert("command".into(), TextEdit::new("npx"));
    s.connections
        .edits
        .insert("args".into(), TextEdit::new(r#"--dir "/unclosed"#));
    add(&mut s);
    assert!(s.actions.is_empty() && s.connections.error.is_some());
}

#[test]
fn connections_banner_shows_live_featured_icons_and_opens_detail_on_press() {
    let mut s = state("github");
    select(&mut s, None);
    let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("connection-banner").is_some());
    assert!(rt.find("connection-banner-app-github").is_some());
    assert!(rt.find("connection-banner-app-notion").is_some());
    // Apps not present in the catalog never appear in the banner.
    assert!(rt.find("connection-banner-app-slack").is_none());

    // Clicking a banner icon opens that connector's detail view.
    tap(&mut rt, "connection-banner-app-notion");
    assert_eq!(rt.state.connections.selected.as_deref(), Some("notion"));
    assert!(rt.find("connection-banner").is_none());

    // Going back restores the banner; drilling into a category or searching hides it.
    select(&mut rt.state, None);
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("connection-banner").is_some());
    rt.state.connections.category = Some("代码".into());
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("connection-banner").is_none());
    rt.state.connections.category = None;
    rt.state
        .edits
        .insert(SEARCH.into(), TextEdit::new("github"));
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("connection-banner").is_none());

    // Compact phone width also renders clickable banner icons.
    let mut phone = state("github");
    select(&mut phone, None);
    let mut phone_rt = Runtime::new(
        phone,
        crate::view::view,
        (390.0, 844.0),
        Env::new(false, 1.0),
    );
    phone_rt.settle_all();
    phone_rt.frame(0.0);
    assert!(phone_rt.find("connection-banner").is_some());
    tap(&mut phone_rt, "connection-banner-app-github");
    assert_eq!(
        phone_rt.state.connections.selected.as_deref(),
        Some("github")
    );
}

#[test]
fn connections_banner_skips_closed_apps_but_keeps_disconnect_available() {
    let mut s = state("github");
    select(&mut s, None);
    for app in s.boot["connectors"].as_array_mut().unwrap() {
        if app["id"] != "notion" {
            app["policy"] = json!("closed");
        }
    }
    let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("connection-banner-app-notion").is_some());
    assert!(rt.find("connection-banner-app-github").is_none());
    assert!(rt.find("connection-banner-app-google_play").is_none());

    for app in rt.state.boot["connectors"].as_array_mut().unwrap() {
        app["policy"] = json!("closed");
    }
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("connection-banner").is_none());
    tap(&mut rt, "connection-on-google_play");
    tap(&mut rt, "connection-more-trigger");
    assert!(rt.find("connection-disconnect").is_some());
}
