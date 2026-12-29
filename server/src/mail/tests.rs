pub use super::test_servers::*;
use super::*;

async fn sign_in(
    a: &crate::App,
    hub: &Hub,
    island: &str,
    fields: BTreeMap<String, String>,
) -> Result<String, String> {
    let address = check(a, hub, &fields).await?;
    keep(&hub.store, island, fields, &address)?;
    Ok(address)
}

#[test]
fn signing_in_again_at_the_same_address_replaces_the_mailbox_login_id() {
    let store = Store::memory();
    let login = || {
        keep(&store, "box", fields("imap", 993, 465), "me@example.test").unwrap();
        status(&store, "box")["login_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = login();
    assert!(!first.is_empty());
    assert_eq!(status(&store, "box")["login_id"], first);
    assert_ne!(login(), first);
}

#[test]
fn a_bot_keeps_a_mail_attachment_in_its_own_folder_and_the_owner_in_downloads() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory
        .path()
        .canonicalize()
        .unwrap()
        .join("bot-workspaces");
    let project = root.join("a");
    std::fs::create_dir_all(&project).unwrap();
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('a','a','claude',?1)",
        params![project.to_str().unwrap()],
    )
    .unwrap();
    let mut app = app(c);
    app.workspace_root = Arc::new(root);
    for name in ["請求書.pdf", "../../escape.pdf", ".hidden"] {
        let kept = keep_attachment(&app, Caller::Bot(&app, "a"), name, b"letter").unwrap();
        let path = std::path::PathBuf::from(kept["path"].as_str().unwrap());
        // Inside its folder, where its engine runs and `files` may send it from.
        assert!(
            path.starts_with(project.join(".genmubot/attachments")),
            "{path:?}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"letter");
    }
    // On a team, where `files` sends only what the Bot itself can read.
}

#[test]
fn a_kept_letter_goes_only_to_whoever_holds_the_same_secret() {
    let account = |password: &str| Account {
        pop: false,
        google: false,
        microsoft: false,
        address: "a@shop.test".into(),
        name: String::new(),
        signature: String::new(),
        user: "a@shop.test".into(),
        password: password.into(),
        incoming: ("imap.shop.test".into(), 993),
        outgoing: ("smtp.shop.test".into(), 465),
        allow_loopback_plain: true,
    };
    let key = idle_key(&account("right"));
    assert!(!key.contains("right"));
    assert!(!key.contains(&format!("{:x}", Sha256::digest(b"right"))));
    let mut read = Read::new();
    remember(
        &mut read,
        read_key(&account("right"), "INBOX", "7"),
        Arc::new(b"x".to_vec()),
    );
    assert!(read
        .iter()
        .any(|(k, _, _)| *k == read_key(&account("right"), "INBOX", "7")));
    assert!(!read
        .iter()
        .any(|(k, _, _)| *k == read_key(&account("wrong"), "INBOX", "7")));
}

#[test]
fn folder_names_in_japanese_and_chinese_get_their_roles() {
    for (label, role) in [
        ("INBOX.Sent", Some("sent")),
        ("INBOX.送信済み", Some("sent")),
        ("送信済みアイテム", Some("sent")),
        ("INBOX/ゴミ箱", Some("trash")),
        ("迷惑メール", Some("junk")),
        ("アーカイブ", Some("archive")),
        ("下書き", Some("drafts")),
        ("发件箱", Some("sent")),
        ("INBOX.Notes", None),
    ] {
        assert_eq!(named_role(label), role, "{label}");
    }
}
use tokio::io::AsyncReadExt;
use tower::ServiceExt;

#[test]
fn only_marking_read_or_starred_goes_without_approval() {
    let r = |method: &str, body: Value| Request {
        connector: CONNECTOR.into(),
        method: method.into(),
        path: "/i/messages/7,8".into(),
        query: BTreeMap::new(),
        body: Some(body),
    };
    assert!(marks_only(&r("PATCH", json!({"seen": false}))));
    assert!(marks_only(&r(
        "PATCH",
        json!({"seen": true, "flagged": true})
    )));
    assert!(!marks_only(&r(
        "PATCH",
        json!({"seen": true, "move_to": "Archive"})
    )));
    assert!(!marks_only(&r("PATCH", json!({}))));
    assert!(!marks_only(&r("DELETE", json!({"seen": true}))));
    let at = |path: &str, body: Value| Request {
        path: path.into(),
        ..r("POST", body)
    };
    assert!(marks_only(&at("/i/drafts", json!({"text": "x"}))));
    // Replacing one deletes the old draft, and sending sends.
    assert!(!marks_only(&at("/i/drafts", json!({"draft": "9"}))));
    // No draft to replace is a new one.
    assert!(marks_only(&at(
        "/i/drafts",
        json!({"text": "x", "draft": null})
    )));
    assert!(!marks_only(&at("/i/send", json!({"text": "x"}))));
}
#[test]
fn japanese_letters_and_their_pictures_come_through() {
    use base64::Engine;
    let page_of = |raw: &str| page(raw.as_bytes()).unwrap();
    let jis = b"\x1b$B%O%m!<!&%o!<%k%I\x1b(B";
    let subject = base64::engine::general_purpose::STANDARD.encode(jis);
    let mut raw = format!(
        "Subject: =?ISO-2022-JP?B?{subject}?=\r\nContent-Type: text/plain; charset=ISO-2022-JP\r\n\r\n"
    )
    .into_bytes();
    raw.extend_from_slice(jis);
    let read = whole("1", &raw, None).unwrap();
    assert_eq!(read["subject"], "ハロー・ワールド");
    assert_eq!(read["text"], "ハロー・ワールド");
    assert_eq!((read["html"].clone(), page(&raw)), (json!(false), None));

    let raw = "Content-Type: multipart/related; boundary=b\r\n\r\n--b\r\nContent-Type: text/html\r\n\r\n<p>hi <img src=\"cid:logo@x\"></p>\r\n--b\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\nContent-Transfer-Encoding: base64\r\n\r\naGk=\r\n--b--\r\n";
    assert_eq!(whole("2", raw.as_bytes(), None).unwrap()["html"], true);
    assert_eq!(
        whole("2", raw.as_bytes(), None).unwrap()["html_text"]
            .as_str()
            .map(str::trim),
        Some("hi")
    );

    // Spam pads its plain part with junk; the phone reads the letter's own words instead.
    let spam = "Content-Type: multipart/alternative; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\n092054R29u2804405F\r\n--b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<html><head><style>p{}</style></head><body><p>\u{30c9}\u{30e1}\u{30a4}\u{30f3}</p></body></html>\r\n--b--\r\n";
    let read = whole("3", spam.as_bytes(), None).unwrap();
    assert_eq!(
        read["text"].as_str().map(str::trim),
        Some("092054R29u2804405F")
    );
    assert_eq!(
        read["html_text"].as_str().map(str::trim),
        Some("\u{30c9}\u{30e1}\u{30a4}\u{30f3}")
    );
    assert_eq!(read["html_truncated"], false);
    // A short plain part beside a long letter: the shortened letter says so.
    let long = format!(
        "Content-Type: multipart/alternative; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nhi\r\n--b\r\nContent-Type: text/html\r\n\r\n<p>{}</p>\r\n--b--\r\n",
        "a".repeat(TEXT_LIMIT + 10)
    );
    let read = whole("4", long.as_bytes(), None).unwrap();
    assert_eq!(
        (read["truncated"].clone(), read["html_truncated"].clone()),
        (json!(false), json!(true))
    );
    // Bcc comes through, so a draft with one is not resumed and sent without it.
    let drafted = "From: me@example.test\r\nTo: a@example.test\r\nBcc: Boss <boss@example.test>\r\nSubject: x\r\n\r\nhi\r\n";
    let read = whole("3", drafted.as_bytes(), None).unwrap();
    assert_eq!(read["bcc"].as_array().map(Vec::len), Some(1), "{read}");
    let page = page(raw.as_bytes()).unwrap();
    assert!(page.starts_with(r#"<base target="_blank">"#), "{page}");
    let raw = "Content-Type: text/html\r\n\r\n<!DOCTYPE html><p>hi</p>";
    assert!(
        page_of(raw).starts_with(r#"<!DOCTYPE html><base target="_blank"><style>"#),
        "{}",
        page_of(raw)
    );
    assert!(
        page.contains(r#"src="data:image/png;base64,aGk=""#),
        "{page}"
    );
}

#[tokio::test]
async fn a_deleted_mail_assistant_is_replaced_by_a_fresh_one() {
    let a = crate::solo_app();
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/');INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1);").unwrap();
    let i = islands::add(&a, &c, "m", "邮箱", Some("mail")).unwrap();
    let d = tempfile::tempdir().unwrap();
    let mut a = app(c);
    a.workspace_root = Arc::new(d.path().join("bot-workspaces"));
    a.connectors
        .store
        .update(&key(&i), |e| e.fields = fields("imap", 1, 1))
        .unwrap();
    let make = || async {
        bot_route(State(a.clone()), Path(i.clone()))
            .await
            .unwrap()
            .0["id"]
            .clone()
    };
    let status = || async {
        owner_route(
            State(a.clone()),
            axum::http::Method::GET,
            Path((i.clone(), "status".into())),
            Query(BTreeMap::new()),
            None,
        )
        .await
        .unwrap()
        .0["bot"]
            .clone()
    };
    let first = make().await;
    assert_eq!(status().await, first);
    assert_eq!(make().await, first);
    a.connectors
        .store
        .update(&key(&i), |e| {
            e.fields.insert("watched".into(), "0:3".into());
        })
        .unwrap();
    let Json(gone) = bot_config::delete(State(a.clone()), Path(first.as_str().unwrap().into()))
        .await
        .unwrap();
    assert_eq!(gone["deleted"], true);
    // Deleted: the icon offers a new one, and the new one starts with nothing of the old.
    assert!(status().await.is_null());
    let second = make().await;
    assert_ne!(second, first);
    assert_eq!(status().await, second);
    // Its first look marks where the inbox stands: what came before it is not news.
    assert_eq!(
        a.connectors
            .store
            .get(&key(&i))
            .unwrap()
            .fields
            .get("watched"),
        None
    );
    let soul = |id: &Value| {
        std::fs::read_to_string(
            memory::file(&a.db.lock().unwrap(), id.as_str().unwrap(), "AGENTS.md").unwrap(),
        )
        .unwrap()
    };
    assert!(soul(&second).contains("me@example.test"));
    let old =
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT project FROM managed_bot_workspaces WHERE bot_id=?1",
                [first.as_str().unwrap()],
                |r| r.get::<_, String>(0),
            )
            .unwrap();
    let new =
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT project FROM managed_bot_workspaces WHERE bot_id=?1",
                [second.as_str().unwrap()],
                |r| r.get::<_, String>(0),
            )
            .unwrap();
    assert_ne!(old, new);
}
#[tokio::test]
async fn only_the_bots_let_in_reach_a_mailbox() {
    let a = crate::solo_app();
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/'),('w','w','codex','/'),('x','x','codex','/');INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1),('w',0),('x',0);").unwrap();
    let i = islands::add(&a, &c, "m", "邮箱", Some("mail")).unwrap();
    let a = app(c);
    let store = &a.connectors.store;
    store
        .update(&key(&i), |e| {
            e.fields = fields("imap", 1, 1);
            e.fields.insert("bot".into(), "w".into());
        })
        .unwrap();
    let gate = |bot: &str, path: &str| {
        let r = Request {
            connector: CONNECTOR.into(),
            method: "GET".into(),
            path: path.replace("{i}", &i),
            query: BTreeMap::new(),
            body: None,
        };
        gate(&a, &a.db.lock().unwrap(), store, bot, &r)
    };
    // The Main Bot and the mailbox's own assistant at first; nobody else.
    assert_eq!(gate("m", "/accounts").unwrap().unwrap()["data"][0]["id"], i);
    assert!(gate("w", "/{i}/messages").unwrap().is_none());
    assert!(gate("m", "/accounts").unwrap().unwrap()["note"].is_null());
    // A bot left out is told a mailbox is there, and nothing about whose.
    let left_out = gate("x", "/accounts").unwrap().unwrap();
    assert_eq!(left_out["data"], json!([]));
    let note = left_out["note"].as_str().unwrap();
    assert!(note.contains("1 个邮箱") && !left_out.to_string().contains('@'));
    assert!(gate("x", "/{i}/messages").is_err());
    assert!(gate("m", "/other/messages").is_err());
    // A Bot's letter is the words its approval card shows, never a page beside them.
    let formatted = Request {
        connector: CONNECTOR.into(),
        method: "POST".into(),
        path: format!("/{i}/drafts"),
        query: BTreeMap::new(),
        body: Some(json!({"text": "hi", "html": "<p>hi</p>"})),
    };
    assert!(super::gate(&a, &a.db.lock().unwrap(), store, "m", &formatted).is_err());
    // Nor files the owner never picked.
    let attached = Request {
        body: Some(json!({"text": "hi", "attachments": [{"name": "a.txt", "data": "aGk="}]})),
        ..formatted
    };
    assert!(super::gate(&a, &a.db.lock().unwrap(), store, "m", &attached).is_err());

    let set = |bot: &str, on: bool| {
        grant_route(
            State(a.clone()),
            Path((bot.into(), i.clone())),
            HeaderMap::new(),
            Json(Grant { on }),
        )
    };
    let Json(list) = set("x", true).await.unwrap();
    assert_eq!(
        list,
        json!([{"island": i, "address": "me@example.test", "on": true}])
    );
    let _ = set("m", false).await.unwrap();
    assert!(gate("x", "/{i}/messages").unwrap().is_none());
    assert!(gate("m", "/{i}/messages").is_err());
    assert!(gate("w", "/{i}/messages").unwrap().is_none());
}
#[tokio::test]
async fn a_widget_reads_mail_only_as_its_bot_may() {
    let a = crate::solo_app();
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/'),('w','w','codex','/'),('x','x','codex','/');INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1),('w',0),('x',0);").unwrap();
    let i = islands::add(&a, &c, "m", "邮箱", Some("mail")).unwrap();
    let code = format!("widget({{sources: {{boxes: {{connector: 'mail', get: '/accounts'}}, inbox: {{connector: 'mail', get: '/{i}/messages'}}}}, view: ({{data}}) => text(data.boxes?.length ?? 0)}})");
    let widget = |bot: &str| islands::save(&a, &c, bot, None, "信", &code).unwrap();
    let (outsider, main) = (widget("x"), widget("m"));
    let a = app(c);
    a.connectors
        .store
        .update(&key(&i), |e| {
            e.fields = fields("imap", 1, 1);
            e.fields.insert("bot".into(), "w".into());
        })
        .unwrap();
    let source = |made: &Value, name: &str| {
        islands::source_route(
            State(a.clone()),
            Path((made["id"].as_str().unwrap().into(), name.into())),
            HeaderMap::new(),
            Json(serde_json::from_value(json!({"version": made["version"]})).unwrap()),
        )
    };
    // A Bot the owner left out: no list of mailboxes, no letters, no sending.
    let Json(boxes) = source(&outsider, "boxes").await.unwrap();
    assert_eq!(boxes, json!({"data": []}));
    let send = islands::request(
        State(a.clone()),
        Path(outsider["id"].as_str().unwrap().into()),
        HeaderMap::new(),
        Json(Request {
            connector: CONNECTOR.into(),
            method: "POST".into(),
            path: format!("/{i}/send"),
            query: BTreeMap::new(),
            body: Some(json!({})),
        }),
    );
    for refused in [
        source(&outsider, "inbox").await.unwrap_err(),
        send.await.unwrap_err(),
    ] {
        assert_eq!(refused.0, StatusCode::FORBIDDEN);
        assert!(refused.1.contains("没让这个 Bot 用这个邮箱"));
    }
    // The Main Bot's widget still sees the mailbox.
    let Json(boxes) = source(&main, "boxes").await.unwrap();
    assert_eq!(boxes["data"][0]["id"], i);
}

#[tokio::test]
async fn desktop_mail_page_keeps_scripts_blocked_and_matches_the_native_contract() {
    let a = crate::solo_app();
    const HTML_MAIL: &str = concat!(
        "From: sender@example.test\r\nTo: me@example.test\r\n",
        "Subject: Native page\r\nContent-Type: text/html; charset=utf-8\r\n\r\n",
        "<!doctype html><p>NATIVE_MAIL_DOCUMENT</p>",
        "<script>window.postMessage({keep:'forged'});window.ipc.postMessage('forged')</script>",
        "<a href='https://example.test/letter'>报告</a>\r\n",
    );
    let pop = pop_server(Arc::new(Mutex::new(Vec::new())), HTML_MAIL).await;
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('m','mail','codex','/tmp')",
        [],
    )
    .unwrap();
    let island = islands::add(&a, &c, "m", "邮箱", Some("mail")).unwrap();
    let a = app(c);
    a.connectors
        .store
        .update(&key(&island), |entry| entry.fields = fields("pop", pop, 1))
        .unwrap();
    let read = |uri: &str| {
        axum::http::Request::builder()
            .uri(uri)
            .header("host", format!("localhost:{}", port()))
            .body(axum::body::Body::empty())
            .unwrap()
    };
    let route = format!("/api/mail/{island}/page/a1?folder=INBOX&desktop=1");
    let desktop = router(a.clone()).oneshot(read(&route)).await.unwrap();
    assert_eq!(desktop.status(), StatusCode::OK);
    let policy = desktop.headers()["content-security-policy"]
        .to_str()
        .unwrap();
    assert!(policy.contains("default-src 'none'") && policy.contains("img-src https: data:"));
    assert!(policy.contains("script-src 'none'") && policy.contains("object-src 'none'"));
    assert!(policy.contains("frame-src 'none'") && !policy.contains("allow-scripts"));
    assert_eq!(desktop.headers()["referrer-policy"], "no-referrer");
    assert_eq!(desktop.headers()["cache-control"], "no-store");
    // The primary's tunnel hands the same page to other desktops and to phones, and no
    // router of theirs adds what the page has to say for itself.
    let tunnelled = crate::business_router(&a, Router::new())
        .with_state(a.clone())
        .oneshot(read(&route))
        .await
        .unwrap();
    assert_eq!(tunnelled.status(), StatusCode::OK);
    assert_eq!(tunnelled.headers()["content-security-policy"], policy);
    assert_eq!(tunnelled.headers()["referrer-policy"], "no-referrer");
    // Asking without the desktop mark gets the same strict page.
    let other = router(a)
        .oneshot(read(&format!("/api/mail/{island}/page/a1?desktop=0")))
        .await
        .unwrap();
    assert_eq!(other.headers()["content-security-policy"], policy);
    let fixture = islands::document_fixture("backend-mail-document.json", desktop, &route).await;
    assert!(fixture["desktop"]["body"]
        .as_str()
        .unwrap()
        .contains("NATIVE_MAIL_DOCUMENT"));
}

#[tokio::test]
async fn a_pop_mailbox_signs_in_lists_reads_replies_and_deletes() {
    let a = crate::solo_app();
    islands::init(&a.db()).unwrap();
    let deleted = Arc::new(Mutex::new(Vec::new()));
    let sent = Arc::new(Mutex::new(String::new()));
    let (pop, out) = (
        pop_server(deleted.clone(), MAIL).await,
        smtp_server(sent.clone()).await,
    );
    let hub = Hub::new(Store::memory());
    let store = &hub.store;
    let mut wrong = fields("pop", pop, out);
    wrong.insert("password".into(), "wrong".into());
    assert_eq!(sign_in(&a, &hub, "i", wrong).await.unwrap_err(), REFUSED);
    assert!(accounts(store).is_empty());
    sign_in(&a, &hub, "i", fields("pop", pop, out))
        .await
        .unwrap();
    store
        .update(&key("i"), |e| {
            e.fields.insert("name".into(), "Ann Lee".into());
            e.fields.insert("signature".into(), "Ann, QA".into());
            e.fields
                .insert("pins".into(), json!(["INBOX.Notes"]).to_string());
        })
        .unwrap();
    sign_in(&a, &hub, "i", fields("pop", pop, out))
        .await
        .unwrap();
    assert_eq!(accounts(store)[0]["address"], "me@example.test");
    assert_eq!(status(store, "i")["signature"], "Ann, QA");
    assert_eq!(status(store, "i")["rich_text"], true);
    assert_eq!(status(store, "i")["attachments"], true);
    // The folders pinned as tabs are the owner's too, and outlive a new sign-in.
    assert_eq!(status(store, "i")["pins"], json!(["INBOX.Notes"]));
    let call = |method: &str, path: &str, body: Option<Value>| Request {
        connector: CONNECTOR.into(),
        method: method.into(),
        path: path.into(),
        query: BTreeMap::new(),
        body,
    };
    let listed = request(&a, &hub, &call("GET", "/i/messages", None))
        .await
        .unwrap();
    let first = &listed["data"]["messages"][0];
    assert_eq!(
        (first["id"].as_str(), first["subject"].as_str()),
        (Some("a1"), Some("周报"))
    );
    assert_eq!(first["from"], "张三 <zhang@example.test>");
    let read = request(&a, &hub, &call("GET", "/i/messages/a1", None))
        .await
        .unwrap();
    assert_eq!(read["data"]["text"].as_str().unwrap().trim(), "Hello there");
    assert_eq!(first["seen"], false);
    assert_eq!(read["data"]["seen"], true);
    let second = request(&a, &hub, &call("GET", "/i/messages", None))
        .await
        .unwrap();
    assert_eq!(second["data"]["messages"][0]["seen"], true);
    let unread = Request {
        query: [("unseen".to_owned(), json!("1"))].into_iter().collect(),
        ..call("GET", "/i/messages", None)
    };
    assert_eq!(
        request(&a, &hub, &unread).await.unwrap()["data"]["messages"],
        json!([])
    );
    // A second client of the same workbench sees the owner's mark, even through a second widget.
    sign_in(&a, &hub, "other-widget", fields("pop", pop, out))
        .await
        .unwrap();
    assert_eq!(
        request(&a, &hub, &call("GET", "/other-widget/messages", None))
            .await
            .unwrap()["data"]["messages"][0]["seen"],
        true
    );
    request(
        &a,
        &hub,
        &call(
            "PATCH",
            "/other-widget/messages/a1",
            Some(json!({"seen":false})),
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        request(&a, &hub, &unread).await.unwrap()["data"]["messages"][0]["seen"],
        false
    );
    let mut different = fields("pop", pop, out);
    different.insert("address".into(), "different@example.test".into());
    sign_in(&a, &hub, "other-widget", different).await.unwrap();
    request(&a, &hub, &call("GET", "/other-widget/messages/a1", None))
        .await
        .unwrap();
    assert_eq!(
        request(&a, &hub, &unread).await.unwrap()["data"]["messages"][0]["seen"],
        false
    );
    let body =
        json!({"to":"zhang@example.test","subject":"Re: 周报","text":"收到","reply_to":"a1"});
    request(&a, &hub, &call("POST", "/i/send", Some(body)))
        .await
        .unwrap();
    let mail = sent.lock().unwrap().clone();
    assert!(mail.contains("In-Reply-To: <one@example.test>"), "{mail}");
    let body = MessageParser::default()
        .parse(mail.trim_end_matches(".\r\n").as_bytes())
        .unwrap();
    let text = body.body_text(0).unwrap().replace("\r\n", "\n");
    assert!(mail.contains("\"Ann Lee\" <me@example.test>"), "{mail}");
    assert!(text.ends_with("收到\n\n-- \nAnn, QA"), "{text}");
    assert!(request(
        &a,
        &hub,
        &call("PATCH", "/i/messages/a1", Some(json!({"flagged":true})))
    )
    .await
    .is_err());
    request(&a, &hub, &call("DELETE", "/i/messages/a1", None))
        .await
        .unwrap();
    assert_eq!(*deleted.lock().unwrap(), vec!["a1".to_string()]);
    assert!(request(&a, &hub, &call("GET", "/nobody/messages", None))
        .await
        .is_err());
}

#[tokio::test]
async fn desktop_and_remote_mailboxes_share_read_flags_after_reconnecting() {
    async fn get(endpoint: axum::Router, path: &str) -> Value {
        let request = axum::http::Request::builder()
            .uri(path)
            .header("host", format!("localhost:{}", port()))
            .body(axum::body::Body::empty())
            .unwrap();
        let response = endpoint.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
    let scratch = tempfile::tempdir().unwrap();
    for (protocol, uid, port) in [
        ("pop", "a1", pop_server(Arc::default(), MAIL).await),
        ("imap", "7", imap_server(Arc::default()).await),
    ] {
        let path = scratch.path().join(protocol);
        let open = || {
            let db = Connection::open(&path).unwrap();
            init_db(&db).unwrap();
            app(db)
        };
        let server = open();
        let island = {
            let c = server.db();
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES('mail','Mail','codex','.')",
                [],
            )
            .unwrap();
            islands::add(&server, &c, "mail", "邮箱", Some("mail")).unwrap()
        };
        let bind_account = |app: &App| {
            // Change counters live for the process. A mock server can reuse a previous
            // test's port, so give each mailbox its own identity across both openings.
            let mut settings = fields(protocol, port, 1);
            settings.insert(
                "address".into(),
                format!("reconnect-{protocol}@example.test"),
            );
            app.connectors
                .store
                .update(&key(&island), |e| e.fields = settings)
                .unwrap();
        };
        bind_account(&server);
        let list = format!("/api/mail/{island}/messages");
        // The assistant can read the body without acknowledging it for the user.
        let preview = Request {
            connector: CONNECTOR.into(),
            method: "GET".into(),
            path: format!("/{island}/messages/{uid}"),
            query: BTreeMap::new(),
            body: None,
        };
        assert_eq!(
            request_for_bot(&server, "mail", &preview).await.unwrap()["data"]["seen"],
            false
        );
        assert_eq!(changes(&server.connectors.store, &island), 0);
        let desktop = router(server.clone());
        let remote = crate::business_router(&server, Router::new()).with_state(server.clone());
        assert_eq!(
            get(remote.clone(), &list).await["messages"][0]["seen"],
            false
        );
        assert_eq!(get(desktop, &format!("{list}/{uid}")).await["seen"], true);
        assert_eq!(
            get(remote.clone(), &list).await["messages"][0]["seen"],
            true
        );
        assert_eq!(
            get(remote, &format!("{list}?unseen=1")).await["messages"],
            json!([])
        );
        let reconnect = open();
        bind_account(&reconnect);
        assert_eq!(
            get(router(reconnect), &list).await["messages"][0]["seen"],
            true
        );
    }
}

#[tokio::test]
async fn reading_or_marking_a_letter_counts_as_a_change_and_listing_does_not() {
    let a = crate::solo_app();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let sent = Arc::new(Mutex::new(String::new()));
    let (port, out) = (imap_server(heard).await, smtp_server(sent).await);
    let hub = Hub::new(Store::memory());
    let mut settings = fields("imap", port, out);
    settings.insert("address".into(), "counted@example.test".into());
    sign_in(&a, &hub, "counted", settings).await.unwrap();
    let call = |method: &str, path: &str, body: Option<Value>| Request {
        connector: CONNECTOR.into(),
        method: method.into(),
        path: path.into(),
        query: BTreeMap::new(),
        body,
    };
    assert_eq!(changes(&hub.store, "counted"), 0);
    for path in ["/counted/messages", "/counted/folders", "/counted/status"] {
        request(&a, &hub, &call("GET", path, None)).await.unwrap();
    }
    assert_eq!(changes(&hub.store, "counted"), 0, "looking changes nothing");
    let announced = a.sync.islands_revision();
    // The letter is read, which marks it so.
    request(&a, &hub, &call("GET", "/counted/messages/7", None))
        .await
        .unwrap();
    let read = changes(&hub.store, "counted");
    assert!(read > 0);
    // The other devices are woken to read the count.
    assert!(a.sync.islands_revision() > announced);
    let mark = call("PATCH", "/counted/messages/7", Some(json!({"seen": false})));
    request(&a, &hub, &mark).await.unwrap();
    assert_eq!(changes(&hub.store, "counted"), read + 1);
    // What failed changed nothing.
    assert!(request(&a, &hub, &call("PATCH", "/counted/nothing", None))
        .await
        .is_err());
    assert_eq!(changes(&hub.store, "counted"), read + 1);
}
#[tokio::test]
async fn the_other_devices_hear_of_each_change_at_once() {
    let solo = crate::solo_app();
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/'),('w','w','codex','/'); INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1),('w',0);").unwrap();
    let island = islands::add(&solo, &c, "w", "邮箱", Some("mail")).unwrap();
    let a = app(c);
    let (port, out) = (
        imap_server(Arc::default()).await,
        smtp_server(Arc::default()).await,
    );
    let login = json!(fields("imap", port, out));
    let islands = |a: &App| a.sync.islands_revision();
    let boot = |a: &App| a.sync.boot_revision();
    let bots = |a: &App| a.sync.bots_revision();
    let grant = json!({"computer": "mac", "app": "shell"});
    type Revision<'a> = &'a dyn Fn(&App) -> u64;
    let cases: [(&str, String, Value, Revision); 5] = [
        ("POST", format!("/api/mail/{island}/login"), login, &islands),
        (
            "POST",
            format!("/api/mail/{island}/logout"),
            json!({}),
            &islands,
        ),
        (
            "POST",
            "/api/connectors/github/verify".into(),
            json!({}),
            &boot,
        ),
        ("DELETE", "/api/bots/w/computer-grants".into(), grant, &bots),
        // Its widget goes to the main Bot.
        ("DELETE", "/api/bots/w".into(), json!({}), &islands),
    ];
    for (method, path, body, revision) in cases {
        let before = revision(&a);
        let request = axum::http::Request::builder()
            .method(method)
            .uri(&path)
            .header("host", format!("localhost:{}", crate::port()))
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let router = crate::business_router(&a, Router::new()).with_state(a.clone());
        let response = router.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(revision(&a) > before, "{path}");
    }
}
#[tokio::test]
async fn an_imap_mailbox_lists_reads_marks_moves_and_deletes() {
    let a = crate::solo_app();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let sent = Arc::new(Mutex::new(String::new()));
    let (port, out) = (imap_server(heard.clone()).await, smtp_server(sent).await);
    let hub = Hub::new(Store::memory());
    let mut wrong = fields("imap", port, out);
    wrong.insert("password".into(), "wrong".into());
    assert_eq!(sign_in(&a, &hub, "i", wrong).await.unwrap_err(), REFUSED);
    sign_in(&a, &hub, "i", fields("imap", port, out))
        .await
        .unwrap();
    let call = |method: &str, path: &str, body: Option<Value>| Request {
        connector: CONNECTOR.into(),
        method: method.into(),
        path: path.into(),
        query: BTreeMap::new(),
        body,
    };
    let listed = request(&a, &hub, &call("GET", "/i/messages", None))
        .await
        .unwrap();
    let first = &listed["data"]["messages"][0];
    assert_eq!(
        (first["id"].as_str(), first["seen"].as_bool()),
        (Some("7"), Some(false))
    );
    assert_eq!(first["subject"], "周报");
    let read = request(&a, &hub, &call("GET", "/i/messages/7", None))
        .await
        .unwrap();
    assert_eq!(read["data"]["message_id"], "one@example.test");
    let folders = request(&a, &hub, &call("GET", "/i/folders", None))
        .await
        .unwrap();
    let roles: Vec<_> = folders["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["label"].as_str().unwrap(), f["role"].as_str()))
        .collect();
    assert_eq!(
        roles,
        [
            ("INBOX", Some("inbox")),
            ("Archive", Some("archive")),
            ("已删除", Some("trash")),
            ("Sent Messages", Some("sent")),
            ("Drafts", Some("drafts")),
        ]
    );
    let unread = Request {
        query: [("unseen".to_owned(), json!("1"))].into_iter().collect(),
        ..call("GET", "/i/messages", None)
    };
    let unread = request(&a, &hub, &unread).await.unwrap();
    assert_eq!(unread["data"]["messages"], json!([]));
    let read_only = Request {
        query: [("seen".to_owned(), json!("1"))].into_iter().collect(),
        ..call("GET", "/i/messages", None)
    };
    request(&a, &hub, &read_only).await.unwrap();
    // One letter in the box: nothing older past it.
    assert_eq!(listed["data"]["more"], false);
    let older = Request {
        query: [("skip".to_owned(), json!("1"))].into_iter().collect(),
        ..call("GET", "/i/messages", None)
    };
    let older = request(&a, &hub, &older).await.unwrap();
    assert_eq!(older["data"]["messages"], json!([]));
    // What an approval card names: just the letters it is about.
    let named = Request {
        query: [("ids".to_owned(), json!("7"))].into_iter().collect(),
        ..call("GET", "/i/messages", None)
    };
    let named = request(&a, &hub, &named).await.unwrap();
    assert_eq!(named["data"]["messages"][0]["id"], "7");
    request(
        &a,
        &hub,
        &call("PATCH", "/i/messages/7,8", Some(json!({"seen": true}))),
    )
    .await
    .unwrap();
    let body = json!({"seen": false, "move_to": "Archive"});
    request(&a, &hub, &call("PATCH", "/i/messages/7", Some(body)))
        .await
        .unwrap();
    // Out of the inbox it goes to the trash; in the trash it goes for good.
    request(&a, &hub, &call("DELETE", "/i/messages/7", None))
        .await
        .unwrap();
    let in_trash = Request {
        query: [("folder".to_owned(), json!("&XfJSIJZk-"))]
            .into_iter()
            .collect(),
        ..call("DELETE", "/i/messages/7", None)
    };
    request(&a, &hub, &in_trash).await.unwrap();
    request(
        &a,
        &hub,
        &call(
            "POST",
            "/i/send",
            Some(json!({"to": "zhang@example.test", "text": "hi"})),
        ),
    )
    .await
    .unwrap();
    // A draft needs no recipient yet, keeps what it answers, and goes to the trash once it is
    // sent or replaced. Only one draft at a time: a list is refused before anything happens.
    for path in ["/i/send", "/i/drafts"] {
        let e = request(
            &a,
            &hub,
            &call(
                "POST",
                path,
                Some(json!({"to": "zhang@example.test", "text": "x", "draft": "1,2"})),
            ),
        )
        .await
        .unwrap_err();
        assert!(e.contains("一封草稿"), "{e}");
    }
    request(
        &a,
        &hub,
        &call(
            "POST",
            "/i/drafts",
            Some(
                json!({"subject": "未完", "text": "写到一半", "in_reply_to": "<one@example.test>"}),
            ),
        ),
    )
    .await
    .unwrap();
    let replaced = request(
        &a,
        &hub,
        &call(
            "POST",
            "/i/drafts",
            Some(json!({"subject": "未完", "text": "再写一点", "draft": "4"})),
        ),
    )
    .await
    .unwrap();
    assert_eq!(replaced["data"]["saved"], true);
    assert!(replaced["data"]["warning"].is_null(), "{replaced}");
    request(
        &a,
        &hub,
        &call(
            "POST",
            "/i/send",
            Some(json!({"to": "zhang@example.test", "text": "写完了", "draft": "9"})),
        ),
    )
    .await
    .unwrap();
    let heard = heard.lock().unwrap().join("\n");
    let filed = heard
        .split("APPEND \"Drafts\" (\\Draft \\Seen)")
        .nth(1)
        .unwrap();
    assert!(filed.contains("In-Reply-To: <one@example.test>"), "{filed}");
    assert!(
        !filed.lines().take(12).any(|l| l.starts_with("To:")),
        "{filed}"
    );
    assert!(!heard.contains("1,2"), "{heard}");
    // Replaced, then sent: each old draft is moved to the trash, never expunged.
    for id in [4, 9] {
        let moved = format!(
            "SELECT \"Drafts\"\nUID SEARCH UID {id}\nCAPABILITY\nUID MOVE {id} \"&XfJSIJZk-\""
        );
        assert!(heard.contains(&moved), "{moved} in {heard}");
    }
    for said in [
        "UID SEARCH UNSEEN",
        "UID SEARCH SEEN",
        "UID FETCH 7 (UID FLAGS BODY.PEEK[HEADER.FIELDS",
        "UID STORE 7,8 +FLAGS (\\Seen)",
        "UID STORE 7 -FLAGS (\\Seen)",
        "UID MOVE 7 \"Archive\"",
        "UID MOVE 7 \"&XfJSIJZk-\"",
        "UID STORE 7 +FLAGS (\\Deleted)\nUID EXPUNGE 7",
        "APPEND \"Sent Messages\" (\\Seen)",
    ] {
        assert!(heard.contains(said), "{said} in {heard}");
    }
}
#[test]
fn a_missing_sent_folder_starts_beside_the_others() {
    let folder = |name: &str, role: Option<&str>| json!({"name": name, "role": role});
    let dovecot = [
        folder("INBOX", Some("inbox")),
        folder("INBOX.Projects/2026", None),
        folder("INBOX.Trash", Some("trash")),
    ];
    assert_eq!(new_sent(&dovecot), "INBOX.Sent");
    let flat = [
        folder("INBOX", Some("inbox")),
        folder("Drafts", Some("drafts")),
    ];
    assert_eq!(new_sent(&flat), "Sent");
    assert_eq!(new_sent(&[folder("INBOX", Some("inbox"))]), "Sent");
}
#[tokio::test]
async fn a_send_is_filed_when_another_send_creates_sent_first() {
    let a = crate::solo_app();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let sent = Arc::new(Mutex::new(String::new()));
    let port = imap_server_with(heard.clone(), "IMAP4rev1", Some("CREATE "), None, None).await;
    let out = smtp_server(sent.clone()).await;
    let hub = Hub::new(Store::memory());
    sign_in(&a, &hub, "i", fields("imap", port, out))
        .await
        .unwrap();
    let result = request(
        &a,
        &hub,
        &Request {
            connector: CONNECTOR.into(),
            method: "POST".into(),
            path: "/i/send".into(),
            query: BTreeMap::new(),
            body: Some(json!({"to":"recipient@example.test", "text":"Sent race test"})),
        },
    )
    .await
    .unwrap();
    assert_eq!(result["data"], json!({"sent":true}));
    assert!(sent.lock().unwrap().contains("Sent race test"));
    let heard = heard.lock().unwrap().join("\n");
    assert!(
        heard.contains("LIST \"\" *\nCREATE \"Sent\"\nLIST \"\" *\nAPPEND \"Sent\" (\\Seen)"),
        "{heard}"
    );
    assert!(heard.contains("Sent race test"), "{heard}");
}
#[tokio::test]
async fn a_send_that_cannot_be_filed_in_sent_says_so() {
    let a = crate::solo_app();
    let port = imap_server_with(
        Arc::new(Mutex::new(Vec::new())),
        "IMAP4rev1",
        Some("APPEND "),
        None,
        None,
    )
    .await;
    let sent = Arc::new(Mutex::new(String::new()));
    let out = smtp_server(sent.clone()).await;
    let hub = Hub::new(Store::memory());
    sign_in(&a, &hub, "i", fields("imap", port, out))
        .await
        .unwrap();
    let result = request(
        &a,
        &hub,
        &Request {
            connector: CONNECTOR.into(),
            method: "POST".into(),
            path: "/i/send".into(),
            query: BTreeMap::new(),
            body: Some(json!({"to":"recipient@example.test", "text":"unfiled"})),
        },
    )
    .await
    .unwrap();
    assert!(sent.lock().unwrap().contains("unfiled"));
    assert_eq!(
        result["data"],
        json!({"sent": true, "warning": "已发出，但没能存进「已发送」"})
    );
}
#[tokio::test]
async fn a_server_gone_quiet_fails_the_command_instead_of_holding_it() {
    let (mine, mut theirs) = tokio::io::duplex(64);
    let mut s = Quiet {
        inner: mine,
        limit: Duration::from_millis(200),
        deadline: None,
    };
    // Bytes that keep coming, however slowly, are waited for.
    let slow = tokio::spawn(async move {
        for _ in 0..3 {
            tokio::time::sleep(Duration::from_millis(120)).await;
            theirs.write_all(b"x").await.unwrap();
        }
        theirs
    });
    let mut got = [0; 3];
    s.read_exact(&mut got).await.unwrap();
    let _theirs = slow.await.unwrap();
    // Then nothing more: the read gives up rather than waiting on.
    s.write_all(b"a NOOP\r\n").await.unwrap();
    let error = s.read(&mut [0; 1]).await.unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
}
#[tokio::test]
async fn paging_through_a_folder_misses_no_letter() {
    let a = crate::solo_app();
    // Every letter alike in date: a page cut by date would drop the newest for good.
    let inbox = Arc::new(Mutex::new(ImapInbox {
        validity: 1,
        uids: (1..=60).collect(),
    }));
    let port = imap_server_with(
        Arc::new(Mutex::new(Vec::new())),
        "IMAP4rev1",
        None,
        None,
        Some(inbox),
    )
    .await;
    let out = smtp_server(Arc::new(Mutex::new(String::new()))).await;
    let hub = Hub::new(Store::memory());
    sign_in(&a, &hub, "paged", fields("imap", port, out))
        .await
        .unwrap();
    let mut got = Vec::new();
    loop {
        let page = request(
            &a,
            &hub,
            &Request {
                connector: CONNECTOR.into(),
                method: "GET".into(),
                path: "/paged/messages".into(),
                query: [
                    ("seen".to_owned(), json!("1")),
                    ("skip".to_owned(), json!(got.len())),
                ]
                .into_iter()
                .collect(),
                body: None,
            },
        )
        .await
        .unwrap();
        for m in page["data"]["messages"].as_array().unwrap() {
            got.push(m["id"].as_str().unwrap().parse::<u32>().unwrap());
        }
        if page["data"]["more"] != true {
            break;
        }
    }
    got.sort_unstable();
    assert_eq!(got, (1..=60).collect::<Vec<_>>());
}
#[test]
fn a_sender_with_a_comma_in_the_name_can_be_answered() {
    let raw = "From: \"Lee, Ann\" <ann@example.test>\r\nTo: a@example.test, \"B; C \\\"D\\\"\" <b@example.test>\r\n\r\nhi\r\n";
    let letter = whole("1", raw.as_bytes(), None).unwrap();
    let back = mailboxes(&letter["reply_to"]).unwrap();
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].email.to_string(), "ann@example.test");
    assert_eq!(back[0].name.as_deref(), Some("Lee, Ann"));
    let all = mailboxes(&letter["to"]).unwrap();
    assert_eq!(all[1].name.as_deref(), Some("B; C \"D\""));
    // Typed by hand, either mark still parts two people.
    assert_eq!(
        mailboxes(&json!("a@example.test; b@example.test,c@example.test"))
            .unwrap()
            .len(),
        3
    );
}
#[test]
fn a_sender_cannot_turn_its_address_around() {
    let raw = "From: \"Xserver \u{202E}moc.revresx\u{202C}\" <info@phish.test>\r\nTo: a@example.test\r\nSubject: \u{202E}tnegru\r\n\r\nhi\r\n";
    let letter = whole("1", raw.as_bytes(), None).unwrap();
    assert_eq!(letter["from"], "\"Xserver moc.revresx\" <info@phish.test>");
    assert_eq!(letter["subject"], "tnegru");
    let line = summary("1".into(), raw.as_bytes(), None, None);
    assert_eq!(line["from"], letter["from"]);
    assert_eq!(line["subject"], "tnegru");
}
#[tokio::test]
async fn a_server_without_move_still_deletes_and_moves() {
    let a = crate::solo_app();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let sent = Arc::new(Mutex::new(String::new()));
    let port = imap_server_with(heard.clone(), "IMAP4rev1 uidplus", None, None, None).await;
    let out = smtp_server(sent).await;
    let hub = Hub::new(Store::memory());
    sign_in(&a, &hub, "i", fields("imap", port, out))
        .await
        .unwrap();
    let call = |method: &str, path: &str, body: Option<Value>| Request {
        connector: CONNECTOR.into(),
        method: method.into(),
        path: path.into(),
        query: [("folder".to_owned(), json!("INBOX"))]
            .into_iter()
            .collect(),
        body,
    };
    let deleted = request(&a, &hub, &call("DELETE", "/i/messages/7", None))
        .await
        .unwrap();
    assert_eq!(deleted["data"]["deleted"], true, "{deleted}");
    let moved = request(
        &a,
        &hub,
        &call(
            "PATCH",
            "/i/messages/13,17",
            Some(json!({"move_to": "Archive"})),
        ),
    )
    .await
    .unwrap();
    assert_eq!(moved["data"]["changed"], true, "{moved}");
    assert_eq!(
        move_commands(&heard),
        [
            "UID COPY 7 \"&XfJSIJZk-\"",
            "UID STORE 7 +FLAGS.SILENT (\\Deleted)",
            "UID EXPUNGE 7",
            "UID COPY 13,17 \"Archive\"",
            "UID STORE 13,17 +FLAGS.SILENT (\\Deleted)",
            "UID EXPUNGE 13,17",
        ],
    );
}

fn move_commands(heard: &Mutex<Vec<String>>) -> Vec<String> {
    heard
        .lock()
        .unwrap()
        .iter()
        .filter(|command| command.starts_with("UID ") || *command == "EXPUNGE")
        // Each of these begins by looking whether the letters are there.
        .filter(|command| !command.starts_with("UID SEARCH UID "))
        .cloned()
        .collect()
}

#[tokio::test]
async fn a_move_stops_if_unsupported_or_a_command_fails() {
    let a = crate::solo_app();
    let copy = "UID COPY 7 \"Archive\"";
    let store = "UID STORE 7 +FLAGS.SILENT (\\Deleted)";
    let expunge = "UID EXPUNGE 7";
    let legacy = "IMAP4rev1 UIDPLUS";
    let denied = "邮件服务器拒绝了这个操作";
    let cases: [(_, _, &[_], _); 6] = [
        ("IMAP4rev1", None, &[], "不支持移动"),
        (legacy, Some("CAPABILITY"), &[], "不支持移动"),
        (
            "IMAP4rev1 IMAP4rev2 UIDPLUS",
            Some("UID MOVE "),
            &["UID MOVE 7 \"Archive\""],
            denied,
        ),
        (legacy, Some("UID COPY "), &[copy], denied),
        (legacy, Some("UID STORE "), &[copy, store], denied),
        (
            legacy,
            Some("UID EXPUNGE "),
            &[copy, store, expunge],
            denied,
        ),
    ];
    for (capabilities, refuse, expected, reason) in cases {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let port = imap_server_with(heard.clone(), capabilities, refuse, None, None).await;
        let out = smtp_server(Arc::new(Mutex::new(String::new()))).await;
        let hub = Hub::new(Store::memory());
        sign_in(&a, &hub, "i", fields("imap", port, out))
            .await
            .unwrap();
        let call = Request {
            connector: CONNECTOR.into(),
            method: "PATCH".into(),
            path: "/i/messages/7".into(),
            query: BTreeMap::new(),
            body: Some(json!({"move_to":"Archive"})),
        };
        let error = request(&a, &hub, &call).await.unwrap_err();
        assert!(error.contains(reason), "{error}");
        assert_eq!(move_commands(&heard), expected, "{capabilities} {refuse:?}");
    }
}
#[tokio::test]
async fn a_bot_forwards_a_letter_and_attaches_a_file_by_its_path() {
    let a = crate::solo_app();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let sent = Arc::new(Mutex::new(String::new()));
    let (port, out) = (imap_server(heard).await, smtp_server(sent.clone()).await);
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex','/');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','send mail','running','k');
         INSERT INTO task_access(task_id,access,connectors,computer_use) VALUES('t','workspace',NULL,0);",
    )
    .unwrap();
    let island = islands::add(&a, &c, "b", "邮箱", Some("mail")).unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut a = app(c);
    a.workspace_root = std::sync::Arc::new(data.path().join("bot-workspaces"));
    let hub = &a.connectors;
    sign_in(&a, hub, &island, fields("imap", port, out))
        .await
        .unwrap();
    hub.store
        .update(&key(&island), |e| {
            e.fields.insert("bots".into(), "b".into());
        })
        .unwrap();
    let run = crate::bot_tools::executor(
        a.clone(),
        "b".into(),
        "t".into(),
        crate::runner::Access::Workspace,
        None,
        true,
        None,
    );
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("notes.bin");
    std::fs::write(&file, [0xff, 0xfe, 0x00]).unwrap();
    // Sparse: refused by its length, never read in whole.
    let big = d.path().join("disk.img");
    std::fs::File::create(&big)
        .unwrap()
        .set_len(64 * FILES_LIMIT as u64)
        .unwrap();
    let send = |body: Value| Request {
        connector: CONNECTOR.into(),
        method: "POST".into(),
        path: format!("/{island}/send"),
        query: BTreeMap::new(),
        body: Some(body),
    };
    let letter = json!({"to": "boss@example.test", "text": "FYI", "forward": "7", "files": [file]});
    let pending = run(
        "connector_request".into(),
        serde_json::to_value(send(letter.clone())).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(pending["status"], "pending_approval");
    assert!(sent.lock().unwrap().is_empty());
    let actions = approvals::waiting_actions(&a, &a.db.lock().unwrap()).unwrap();
    let [action] = actions.as_slice() else {
        panic!("expected one approval");
    };
    assert_eq!(action["id"], pending["action_id"]);
    assert_eq!(action["request"]["body"], letter);
    let decision = serde_json::from_value(json!({"payload_hash": action["payload_hash"]})).unwrap();
    a.shutting_down.store(true, Ordering::SeqCst);
    let Json(done) = approvals::approve(
        State(a.clone()),
        Path(action["id"].as_str().unwrap().into()),
        Json(decision),
    )
    .await
    .unwrap();
    assert_eq!(done["status"], "executed", "{done}");
    assert_eq!(done["result"]["data"]["sent"], true, "{done}");
    let sent = sent.lock().unwrap().clone();
    for said in [
        "Forwarded message",
        "From: =E5=BC=A0=E4=B8=89 <zhang@example.test>",
        "Hello there",
        "filename=\"notes.bin\"",
        "//4A",
    ] {
        assert!(sent.contains(said), "{said} in {sent}");
    }
    assert!(
        sent.contains("Subject: Fwd: =?utf-8?b?5ZGo5oql?="),
        "{sent}"
    );
    for (body, error) in [
        (
            json!({"to": "b@example.test", "files": ["notes.bin"]}),
            "读不到这个文件",
        ),
        (
            json!({"to": "b@example.test", "files": [d.path()]}),
            "读不到这个文件",
        ),
        (json!({"to": "b@example.test", "files": [&big]}), "25 MB"),
    ] {
        let refused = request(&a, hub, &send(body)).await.unwrap_err();
        assert!(refused.contains(error), "{refused}");
    }
    #[cfg(unix)]
    {
        let pipe = d.path().join("pipe");
        assert!(std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success());
        let refused = request(
            &a,
            hub,
            &send(json!({"to": "b@example.test", "files": [&pipe]})),
        )
        .await
        .unwrap_err();
        assert!(refused.contains("读不到这个文件"), "{refused}");
    }
    // A draft with files from this computer waits for the owner, as sending does.
    let mut draft = send(json!({"files": [file]}));
    draft.path = format!("/{island}/drafts");
    assert!(!marks_only(&draft));
    draft.body = Some(json!({"text": "hi"}));
    assert!(marks_only(&draft));
    // The company has mail asked about every time: a new draft waits for the owner too.
}
#[tokio::test]
async fn new_letters_wake_the_mailboxs_assistant_once() {
    let a = crate::solo_app();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let sent = Arc::new(Mutex::new(String::new()));
    let (port, out) = (imap_server(heard.clone()).await, smtp_server(sent).await);
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/'),('w','w','codex','/');INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1);").unwrap();
    let i = islands::add(&a, &c, "m", "邮箱", Some("mail")).unwrap();
    let a = app(c);
    let mut box_fields = fields("imap", port, out);
    box_fields.insert("bot".into(), "w".into());
    a.connectors
        .store
        .update(&key(&i), |e| e.fields = box_fields)
        .unwrap();
    let woken = || {
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*),COALESCE(MAX(p.prompt),'') FROM bot_messages m JOIN task_execution_prompts p ON p.task_id=m.task_id WHERE m.bot_id='w' AND m.origin='quiet'",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .unwrap()
    };
    let watched = || {
        a.connectors
            .store
            .get(&key(&i))
            .unwrap()
            .fields
            .get("watched")
            .cloned()
    };
    let grant = |on| {
        grant_route(
            State(a.clone()),
            Path(("w".into(), i.clone())),
            HeaderMap::new(),
            Json(Grant { on }),
        )
    };
    let _ = grant(false).await.unwrap();
    watch(&a, &i).await.unwrap();
    assert!(heard.lock().unwrap().is_empty());
    assert_eq!(watched(), None);
    assert_eq!(woken().0, 0);
    let _ = grant(true).await.unwrap();
    // The first look marks where the inbox stands; what was there is not news.
    watch(&a, &i).await.unwrap();
    assert_eq!(woken().0, 0);
    assert_eq!(watched().as_deref(), Some("0:7"));
    a.connectors
        .store
        .update(&key(&i), |e| {
            e.fields.insert("watched".into(), "0:3".into());
        })
        .unwrap();
    watch(&a, &i).await.unwrap();
    let (count, content) = woken();
    assert_eq!(count, 1);
    assert!(
        content.contains("张三") && content.contains("id 7"),
        "{content}"
    );
    assert_eq!(watched().as_deref(), Some("0:7"));
    // Letter 7 again is not new; the server answers `8:*` with the last one there is.
    a.db.lock()
        .unwrap()
        .execute("UPDATE tasks SET status='completed'", [])
        .unwrap();
    watch(&a, &i).await.unwrap();
    assert_eq!(woken().0, 1);
}
#[tokio::test]
async fn new_letters_discard_observations_after_mailbox_changes() {
    let a = crate::solo_app();
    #[derive(Clone, Copy, Debug)]
    enum Change {
        Revoke,
        SwitchAccount,
        ReplaceAssistant,
        AdvanceCursor,
        SignOut,
    }
    for (change, command, expected) in [
        (Change::Revoke, "SELECT", Some("0:3")),
        (Change::Revoke, "UID FETCH", Some("0:3")),
        (Change::SwitchAccount, "UID FETCH", Some("0:3")),
        (Change::ReplaceAssistant, "UID FETCH", Some("0:3")),
        (Change::AdvanceCursor, "UID FETCH", Some("0:11")),
        (Change::SignOut, "UID SEARCH", None),
    ] {
        let pause = Arc::new(ImapPause {
            command,
            reached: Default::default(),
            resume: Default::default(),
        });
        let heard = Arc::new(Mutex::new(Vec::new()));
        let port = imap_server_with(
            heard.clone(),
            "IMAP4rev1 mOvE UIDPLUS",
            None,
            Some(pause.clone()),
            None,
        )
        .await;
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/'),('w','w','codex','/'),('r','r','codex','/'); INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1);").unwrap();
        let island = islands::add(&a, &c, "m", "邮箱", Some("mail")).unwrap();
        let a = app(c);
        let store = &a.connectors.store;
        let id = key(&island);
        store
            .update(&id, |e| {
                e.fields = fields("imap", port, 1);
                e.fields.insert("bot".into(), "w".into());
                if !matches!(change, Change::SignOut) {
                    e.fields.insert("watched".into(), "0:3".into());
                }
            })
            .unwrap();
        let update = async {
            pause.reached.notified().await;
            match change {
                Change::Revoke => {
                    let _ = grant_route(
                        State(a.clone()),
                        Path(("w".into(), island.clone())),
                        HeaderMap::new(),
                        Json(Grant { on: false }),
                    )
                    .await
                    .unwrap();
                }
                Change::SwitchAccount => {
                    let mut replacement = fields("imap", port, 1);
                    replacement.insert("address".into(), "other@example.test".into());
                    replacement.insert("watched".into(), "0:3".into());
                    keep(store, &island, replacement, "other@example.test").unwrap();
                }
                Change::ReplaceAssistant => store
                    .update(&id, |e| {
                        e.fields.insert("bot".into(), "r".into());
                    })
                    .unwrap(),
                Change::AdvanceCursor => store
                    .update(&id, |e| {
                        e.fields.insert("watched".into(), "0:11".into());
                    })
                    .unwrap(),
                Change::SignOut => store.remove(&[&id]).unwrap(),
            }
            pause.resume.notify_one();
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(watch(&a, &island), update)
        })
        .await
        .expect("the synthetic IMAP reply should be released");
        result.unwrap();
        if command == "SELECT" {
            assert!(!heard
                .lock()
                .unwrap()
                .iter()
                .any(|cmd| cmd.starts_with("UID")));
        }
        let queued: i64 =
            a.db.lock()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM bot_messages", [], |r| r.get(0))
                .unwrap();
        assert_eq!(queued, 0, "{change:?}");
        let current = store.get(&id);
        assert_eq!(current.is_some(), expected.is_some(), "{change:?}");
        assert_eq!(
            current
                .as_ref()
                .and_then(|e| e.fields.get("watched"))
                .map(String::as_str),
            expected,
            "{change:?}"
        );
    }
}
#[tokio::test]
async fn new_letters_run_even_when_saving_the_cursor_fails() {
    let a = crate::solo_app();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let inbox = Arc::new(Mutex::new(ImapInbox {
        validity: 11,
        uids: vec![7],
    }));
    let port = imap_server_with(
        heard.clone(),
        "IMAP4rev1 mOvE UIDPLUS",
        None,
        None,
        Some(inbox.clone()),
    )
    .await;
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/'),('w','w','codex','/'); INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1);").unwrap();
    let island = islands::add(&a, &c, "m", "邮箱", Some("mail")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    std::fs::create_dir(&vault).unwrap();
    let mut a = app(c);
    a.workspace_root = Arc::new(dir.path().join("workspaces"));
    a.connectors = Arc::new(Hub::new(
        Store::open(vault.join("credentials.json")).unwrap(),
    ));
    let store = &a.connectors.store;
    store
        .update(&key(&island), |e| {
            e.fields = fields("imap", port, 1);
            e.fields.insert("bot".into(), "w".into());
            e.fields.insert("watched".into(), "11:3".into());
        })
        .unwrap();
    let watched = || store.get(&key(&island)).unwrap().fields["watched"].clone();
    let finish_assistant = || async {
        let worker = a
            .worker_handles
            .lock()
            .unwrap()
            .pop()
            .expect("mail task started");
        worker.await.unwrap();
    };
    let prompts = || {
        let c = a.db.lock().unwrap();
        let mut q = c
            .prepare("SELECT p.prompt FROM bot_messages m JOIN task_execution_prompts p ON p.task_id=m.task_id WHERE m.bot_id='w' AND m.origin='quiet' ORDER BY m.rowid")
            .unwrap();
        q.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    let saved = dir.path().join("saved");
    std::fs::rename(&vault, &saved).unwrap();
    std::fs::write(&vault, "not a directory").unwrap();
    let error = watch(&a, &island).await.unwrap_err();
    assert_eq!(error, "Cannot create private credentials file");
    assert_eq!(watched(), "11:3");
    finish_assistant().await;
    let first = prompts();
    assert_eq!(first.len(), 1);
    assert!(first[0].contains("（id 7）"), "{first:?}");
    assert_eq!(watch(&a, &island).await, Err(error));
    assert_eq!(watched(), "11:3");
    assert_eq!(prompts(), first);

    inbox.lock().unwrap().uids.push(8);
    heard.lock().unwrap().clear();
    std::fs::remove_file(&vault).unwrap();
    std::fs::rename(&saved, &vault).unwrap();
    watch(&a, &island).await.unwrap();
    finish_assistant().await;
    assert_eq!(watched(), "11:8");
    assert!(heard
        .lock()
        .unwrap()
        .iter()
        .any(|command| command == "UID SEARCH UID 8:* UNSEEN"));
    let retried = prompts();
    assert_eq!(retried.len(), 2);
    assert!(retried[1].contains("（id 8）"), "{retried:?}");
    assert!(!retried[1].contains("（id 7）"), "{retried:?}");
    watch(&a, &island).await.unwrap();
    assert_eq!(prompts(), retried);

    for (validity, new_address, previous_count) in
        [(12, None, 2), (11, Some("other@example.test"), 3)]
    {
        if let Some(address) = new_address {
            let mut replacement = fields("imap", port, 1);
            replacement.insert("address".into(), address.into());
            keep(store, &island, replacement, address).unwrap();
        }
        *inbox.lock().unwrap() = ImapInbox {
            validity,
            uids: vec![3],
        };
        watch(&a, &island).await.unwrap();
        assert_eq!(watched(), format!("{validity}:3"));
        assert_eq!(prompts().len(), previous_count);

        inbox.lock().unwrap().uids.push(4);
        watch(&a, &island).await.unwrap();
        finish_assistant().await;
        assert_eq!(watched(), format!("{validity}:4"));
        let current = prompts();
        assert_eq!(current.len(), previous_count + 1);
        assert!(current[previous_count].contains("（id 4）"), "{current:?}");
    }
}
#[tokio::test]
async fn a_letter_the_server_refuses_is_never_taken_as_none() {
    let solo = crate::solo_app();
    let inbox = Arc::new(Mutex::new(ImapInbox {
        validity: 11,
        uids: vec![7, 8],
    }));
    let port = imap_server_with(
        Arc::default(),
        "IMAP4rev1",
        Some("damaged 8"),
        None,
        Some(inbox.clone()),
    )
    .await;
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/'),('w','w','codex','/'); INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1);").unwrap();
    let island = islands::add(&solo, &c, "m", "邮箱", Some("mail")).unwrap();
    let a = app(c);
    let store = &a.connectors.store;
    store
        .update(&key(&island), |e| {
            e.fields = fields("imap", port, 1);
            e.fields.insert("bot".into(), "w".into());
            e.fields.insert("watched".into(), "11:7".into());
        })
        .unwrap();
    let watched = || store.get(&key(&island)).unwrap().fields["watched"].clone();
    // Alone it could be a server too busy to answer: the letter stays new for the next look.
    let error = watch(&a, &island).await.unwrap_err();
    assert_eq!(error, "邮件服务器拒绝了这个操作");
    assert_eq!(watched(), "11:7");
    // Beside a letter that does come it holds up neither that one nor the ones after it, and it
    // is still named.
    inbox.lock().unwrap().uids.push(9);
    watch(&a, &island).await.unwrap();
    wait_workers(&a).await;
    assert_eq!(watched(), "11:9");
    let told: String =
        a.db()
            .query_row(
                "SELECT p.prompt FROM bot_messages m JOIN task_execution_prompts p ON p.task_id=m.task_id WHERE m.bot_id='w'",
                [],
                |r| r.get(0),
            )
            .unwrap();
    assert!(told.contains("周报（id 9）"), "{told}");
    assert!(told.contains("（id 8）"), "{told}");
    // A list shows it by its id among the others.
    let unread = Request {
        connector: CONNECTOR.into(),
        method: "GET".into(),
        path: format!("/{island}/messages"),
        query: [("unseen".to_owned(), json!("1"))].into_iter().collect(),
        body: None,
    };
    let listed = request(&a, &a.connectors, &unread).await.unwrap();
    let rows: Vec<_> = listed["data"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["id"].as_str().unwrap(), m["subject"].as_str()))
        .collect();
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert_eq!(rows[2], ("8", None));
}
#[tokio::test]
async fn a_refused_read_is_an_error_and_not_an_empty_folder() {
    let a = crate::solo_app();
    for (refuse, path, unseen) in [
        ("LIST", "/i/folders", false),
        ("UID SEARCH", "/i/messages", true),
        ("UID FETCH", "/i/messages", true),
        ("UID FETCH", "/i/messages/7", false),
    ] {
        let port = imap_server_with(Arc::default(), "IMAP4rev1", Some(refuse), None, None).await;
        let hub = Hub::new(Store::memory());
        let out = smtp_server(Arc::default()).await;
        sign_in(&a, &hub, "i", fields("imap", port, out))
            .await
            .unwrap();
        let mut call = Request {
            connector: CONNECTOR.into(),
            method: "GET".into(),
            path: path.into(),
            query: BTreeMap::new(),
            body: None,
        };
        if unseen {
            call.query.insert("unseen".into(), json!("1"));
        }
        let error = request(&a, &hub, &call).await.unwrap_err();
        assert_eq!(error, "邮件服务器拒绝了这个操作", "{refuse} {path}");
    }
    // A page asked for by position goes on by UID.
    let port = imap_server_with(Arc::default(), "IMAP4rev1", Some("FETCH"), None, None).await;
    let account = from_fields(&fields("imap", port, 1)).unwrap();
    let page = list(&a, &account, "INBOX", None, None, 0).await.unwrap();
    assert_eq!(page["messages"][0]["subject"], "周报");
}
#[tokio::test]
async fn a_letter_that_is_not_in_the_folder_is_not_marked_moved_or_deleted() {
    let a = crate::solo_app();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let inbox = Arc::new(Mutex::new(ImapInbox {
        validity: 1,
        uids: vec![7],
    }));
    let port = imap_server_with(heard.clone(), "IMAP4rev1 MOVE", None, None, Some(inbox)).await;
    let account = from_fields(&fields("imap", port, 1)).unwrap();
    for ids in ["8", "7,8"] {
        for body in [json!({"seen": true}), json!({"move_to": "Archive"})] {
            let answer = change(&a, &account, "INBOX", ids, &body).await;
            assert_eq!(answer, Err(GONE.into()), "{ids} {body}");
        }
        assert_eq!(remove(&account, "INBOX", ids).await, Err(GONE.into()));
    }
    assert_eq!(move_commands(&heard), [""; 0]);
    // A draft already deleted elsewhere is what replacing it wants.
    assert_eq!(compose::forget_draft(&account, "8").await, Ok(()));
}
#[tokio::test]
async fn a_letter_opened_from_its_list_is_fetched_once_with_nothing_selected() {
    let a = crate::solo_app();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let sent = Arc::new(Mutex::new(String::new()));
    let (port, out) = (imap_server(heard.clone()).await, smtp_server(sent).await);
    let hub = Hub::new(Store::memory());
    sign_in(&a, &hub, "i", fields("imap", port, out))
        .await
        .unwrap();
    let get = |path: &str, folder: Option<&str>| Request {
        connector: CONNECTOR.into(),
        method: "GET".into(),
        path: path.into(),
        query: folder
            .map(|f| ("folder".to_owned(), json!(f)))
            .into_iter()
            .collect(),
        body: None,
    };
    let since = |from: usize| heard.lock().unwrap()[from..].to_vec();
    const FETCH: &str = "UID FETCH 7 (UID BODY[] FLAGS)";
    // The list leaves a session in the inbox: asked whether it lives, then for the letter.
    request(&a, &hub, &get("/i/messages", None)).await.unwrap();
    let from = since(0).len();
    let read = request(&a, &hub, &get("/i/messages/7", None))
        .await
        .unwrap();
    assert_eq!(read["data"]["message_id"], "one@example.test");
    assert_eq!(since(from), ["NOOP", FETCH]);
    // Its page, pictures and attachments come from the letter just read.
    let acct = account(&a, &hub, "i").await.unwrap();
    assert_eq!(
        again(&acct, "INBOX", "7").await.unwrap().as_slice(),
        MAIL.as_bytes()
    );
    assert_eq!(
        attachment(&acct, "INBOX", "7", "0").await.unwrap_err(),
        "没有这个附件"
    );
    assert_eq!(since(from), ["NOOP", FETCH]);
    // Another folder is selected first: a session left in the inbox reads the inbox.
    let from = since(0).len();
    request(&a, &hub, &get("/i/messages/7", Some("Archive")))
        .await
        .unwrap();
    assert_eq!(since(from), ["NOOP", "SELECT \"Archive\"", FETCH]);
    // A letter the waiting session does not give is asked for again the way it always was:
    // one that is not there, and one the server hangs up over.
    for id in ["404", "500"] {
        let from = since(0).len();
        let gone = request(
            &a,
            &hub,
            &get(&format!("/i/messages/{id}"), Some("Archive")),
        )
        .await;
        // Hung up on, nobody has said that the letter is not there.
        assert!(gone.is_err_and(|e| (e == GONE) == (id == "404")));
        let fetch = format!("UID FETCH {id} (UID BODY[] FLAGS)");
        let said = since(from);
        assert_eq!(said[..2], ["NOOP".to_owned(), fetch.clone()], "{said:?}");
        assert_eq!(
            said[said.len() - 2..],
            ["SELECT \"Archive\"".to_owned(), fetch],
            "{said:?}"
        );
    }
}
#[test]
fn only_the_last_few_letters_read_are_kept_and_never_a_huge_one() {
    let mut read = Read::new();
    for n in 0..9 {
        remember(&mut read, n.to_string(), Arc::new(vec![0; 10]));
    }
    let kept: Vec<_> = read.iter().map(|(key, _, _)| key.as_str()).collect();
    assert_eq!(kept, ["1", "2", "3", "4", "5", "6", "7", "8"]);
    // Read again: the newest copy, once.
    remember(&mut read, "3".into(), Arc::new(vec![1; 10]));
    assert_eq!(read.len(), 8);
    assert_eq!(read.back().unwrap().1[0], 1);
    // One too big to keep pushes nothing out; enough smaller ones push out the oldest.
    remember(&mut read, "big".into(), Arc::new(vec![0; READ_BYTES + 1]));
    assert_eq!(read.len(), 8);
    remember(&mut read, "half".into(), Arc::new(vec![0; READ_BYTES / 2]));
    remember(&mut read, "more".into(), Arc::new(vec![0; READ_BYTES / 2]));
    let kept: Vec<_> = read.iter().map(|(key, _, _)| key.as_str()).collect();
    assert_eq!(kept, ["half", "more"]);
    // Entries older than READ_TTL are pruned cleanly.
    let future = Instant::now() + READ_TTL + Duration::from_secs(1);
    prune_read(&mut read, future);
    assert!(read.is_empty());
}
#[tokio::test]
async fn formatting_leaves_as_html_beside_the_words_and_both_are_signed() {
    let mut f = fields("imap", 1, 1);
    f.insert("signature".into(), "Ann <QA>".into());
    let acct = from_fields(&f).unwrap();
    let a = crate::solo_app();
    let body = json!({"to": "z@example.test", "text": "hi", "html": "<p><b>hi</b></p>"});
    let sent = letter(&acct, "INBOX", &body, true, Caller::Owner(&a))
        .await
        .unwrap()
        .formatted();
    let sent = String::from_utf8_lossy(&sent);
    assert!(sent.contains("multipart/alternative"));
    assert!(sent.contains("<p><b>hi</b></p><p>-- <br>Ann &lt;QA&gt;</p>"));
    assert!(sent.contains("hi\r\n\r\n-- \r\nAnn <QA>"));
    let from_bot = letter(&acct, "INBOX", &body, true, Caller::Bot(&a, "b"))
        .await
        .unwrap()
        .formatted();
    assert!(!String::from_utf8_lossy(&from_bot).contains("multipart/alternative"));
    // Plain words stay one plain part.
    let plain = letter(
        &acct,
        "INBOX",
        &json!({"to": "z@example.test", "text": "hi"}),
        false,
        Caller::Owner(&a),
    )
    .await
    .unwrap()
    .formatted();
    assert!(!String::from_utf8_lossy(&plain).contains("multipart"));
}
#[tokio::test]
async fn attached_files_ride_beside_the_words() {
    use base64::Engine;
    let acct = from_fields(&fields("imap", 1, 1)).unwrap();
    let a = crate::solo_app();
    let file = |name: &str, bytes: &[u8]| json!({"name": name, "data": base64::engine::general_purpose::STANDARD.encode(bytes)});
    let body = json!({"to": "z@example.test", "text": "hi", "html": "<p>hi</p>",
        "attachments": [file("报告.pdf", b"%PDF-1"), file("a.bin", b"\xff\xfe\x00")]});
    let sent = letter(&acct, "INBOX", &body, true, Caller::Owner(&a))
        .await
        .unwrap()
        .formatted();
    let sent = String::from_utf8_lossy(&sent);
    assert!(sent.contains("multipart/mixed") && sent.contains("multipart/alternative"));
    assert!(sent.contains("//4A") && sent.contains("a.bin"));
    // A draft keeps them too.
    let draft = json!({"text": "hi", "attachments": [file("a.bin", b"\xff\xfe\x00")]});
    let saved = letter(&acct, "INBOX", &draft, false, Caller::Owner(&a))
        .await
        .unwrap()
        .formatted();
    assert!(String::from_utf8_lossy(&saved).contains("//4A"));
    // Too many, too big, or not base64: refused, nothing half-built.
    let many: Vec<_> = (0..11).map(|n| file(&format!("{n}.txt"), b"x")).collect();
    let big = vec![0u8; FILES_LIMIT / 2 + 1];
    for attachments in [
        json!(many),
        json!([file("a.bin", &big), file("b.bin", &big)]),
        json!([{"name": "a.txt", "data": "not base64!"}]),
        json!([{"name": "", "data": "aGk="}]),
    ] {
        let body = json!({"to": "z@example.test", "text": "hi", "attachments": attachments});
        assert!(letter(&acct, "INBOX", &body, true, Caller::Owner(&a))
            .await
            .is_err());
    }
}

#[tokio::test]
async fn member_mail_keeps_the_requesting_bots_workspace() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory
        .path()
        .canonicalize()
        .unwrap()
        .join("bot-workspaces");
    let projects = [root.join("a"), root.join("b")];
    for project in &projects {
        std::fs::create_dir_all(project).unwrap();
    }
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    for (id, project) in ["a", "b"].into_iter().zip(&projects) {
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES(?1,?1,'codex',?2)",
            params![id, project.to_str().unwrap()],
        )
        .unwrap();
    }
    let mut app = app(c);
    app.workspace_root = Arc::new(root);
    let file = projects[0].join("notes.txt");
    std::fs::write(&file, "scoped attachment").unwrap();
    let account = from_fields(&fields("imap", 1, 1)).unwrap();
    let body = json!({"to": "z@example.test", "text": "hi", "files": [file]});
    // The personal workbench still accepts the same ordinary file without a Bot scope.
    assert!(letter(&account, "INBOX", &body, true, Caller::Owner(&app))
        .await
        .is_ok());
}
#[tokio::test]
async fn create_route_caps_mail_islands() {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('main','Main','claude','')",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO bot_metadata(bot_id,is_main) VALUES('main',1)",
        [],
    )
    .unwrap();
    let a = app(c);
    for _ in 0..MAX_MAIL_ISLANDS {
        let _ = create_route(State(a.clone())).await.unwrap();
    }
    let err = create_route(State(a.clone())).await.unwrap_err();
    assert_eq!(err.0, StatusCode::BAD_REQUEST);
}

/// Greets, then answers every line with `reply`, or hangs up when there is none.
async fn curt_server(greeting: &'static str, reply: &'static str) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (r, mut w) = listener.accept().await.unwrap().0.into_split();
        let mut r = BufReader::new(r);
        w.write_all(greeting.as_bytes()).await.unwrap();
        let mut line = String::new();
        while r.read_line(&mut line).await.is_ok_and(|n| n > 0) && !reply.is_empty() {
            let _ = w.write_all(reply.as_bytes()).await;
            line.clear();
        }
    });
    port
}
#[tokio::test]
async fn a_lost_connection_is_not_told_as_a_refusal() {
    let imap_port = curt_server("* OK hi\r\n", "").await;
    let account = from_fields(&fields("imap", imap_port, 1)).unwrap();
    assert_eq!(imap(&account).await.unwrap_err(), UNREACHABLE);
    let pop_port = curt_server("+OK hi\r\n", "").await;
    let account = from_fields(&fields("pop", pop_port, 1)).unwrap();
    assert_eq!(Pop::open(&account).await.err().unwrap(), UNREACHABLE);
    for (reply, told) in [
        ("", "没收到发信服务器的回应，这封信可能已经发出去了。"),
        ("535 5.7.8 no\r\n", OUTGOING),
        ("552 5.7.0 blocked\r\n", "发信服务器没有接受这封信"),
        ("552 5.3.4 too big\r\n", "附件太大，发信服务器没有接受"),
        ("550 5.1.1 no such user\r\n", "发信服务器没有接受这封信"),
        ("450 4.7.1 later\r\n", "发送失败，请稍后再试"),
    ] {
        let port = curt_server("220 hi\r\n", reply).await;
        let account = from_fields(&fields("imap", 1, port)).unwrap();
        let error = smtp(&account).unwrap().test_connection().await.unwrap_err();
        assert_eq!(compose::unsent(&account, &error), told, "{reply}");
    }
    // Nothing listens there, so nothing was sent.
    let closed = from_fields(&fields("imap", 1, 1)).unwrap();
    let error = smtp(&closed).unwrap().test_connection().await.unwrap_err();
    assert_eq!(compose::unsent(&closed, &error), UNREACHABLE);
}

/// Real servers, a wrong password: TLS and both protocols reach the point of being refused.
#[tokio::test]
#[ignore]
async fn real_servers_refuse_a_wrong_password() {
    let mut f = fields("imap", 993, 465);
    f.insert("in_host".into(), "imap.gmail.com".into());
    f.insert("out_host".into(), "smtp.gmail.com".into());
    f.insert("password".into(), "wrong".into());
    let a = from_fields(&f).unwrap();
    assert_eq!(imap(&a).await.unwrap_err(), REFUSED);
    for port in [465, 587] {
        let mut f = f.clone();
        f.insert("out_port".into(), port.to_string());
        let e = smtp(&from_fields(&f).unwrap())
            .unwrap()
            .test_connection()
            .await;
        println!("smtp {port}: {e:?}");
    }
    f.insert("protocol".into(), "pop".into());
    f.insert("in_host".into(), "pop.gmail.com".into());
    f.insert("in_port".into(), "995".into());
    assert!(Pop::open(&from_fields(&f).unwrap()).await.is_err());
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(128))]

    /// `window(len, from, take)` partitions `0..len` cleanly with no overlaps or gaps,
    /// and `more` is true iff older items (`start > 0`) remain.
    #[test]
    fn mail_window_pagination_partitions_exactly(
        len in 0usize..200usize,
        take in 1usize..50usize,
    ) {
        let mut seen = Vec::new();
        let mut from = 0usize;
        loop {
            let (range, more) = window(len, from, take);
            proptest::prop_assert_eq!(more, range.start > 0);
            proptest::prop_assert!(range.end <= len);
            proptest::prop_assert!(range.len() <= take);
            seen.extend(range.clone());
            if !more {
                proptest::prop_assert_eq!(range.start, 0);
                break;
            }
            from += range.len();
        }
        seen.sort_unstable();
        let expected: Vec<usize> = (0..len).collect();
        proptest::prop_assert_eq!(seen, expected);
    }

    /// Formatting display names containing RFC 5322 specials (commas, semicolons,
    /// quotes, angle/square brackets, parentheses, colons, backslashes, dots, `@`) with
    /// `names()` always round-trips through `mailboxes()` to the exact email address.
    #[test]
    fn mail_names_with_special_chars_round_trip_through_mailboxes(
        raw_name in "[A-Za-z0-9 ,;\"<>():\\\\.@\\[\\]_-]{1,24}",
        local in "[a-z][a-z0-9_-]{0,10}",
    ) {
        proptest::prop_assume!(!raw_name.trim().is_empty());
        let addr = format!("{local}@example.com");
        let parsed = mail_parser::Address::List(vec![mail_parser::Addr::new(
            Some(raw_name.as_str()),
            addr.as_str(),
        )]);
        let formatted = names(Some(&parsed)).join(", ");
        let reparsed = mailboxes(&json!(formatted));
        proptest::prop_assert!(
            reparsed.is_ok(),
            "mailboxes() failed to parse formatted sender {formatted:?}: {reparsed:?}"
        );
        let list = reparsed.unwrap();
        proptest::prop_assert_eq!(list.len(), 1);
        proptest::prop_assert_eq!(list[0].email.to_string(), addr);
    }

    /// `page()` always places `<base target="_blank">` after `<!DOCTYPE ...>`
    /// regardless of leading whitespace, UTF-8 BOM, or doctype casing.
    #[test]
    fn mail_page_keeps_doctype_before_injected_base_even_with_bom(
        bom in proptest::prelude::any::<bool>(),
        spaces in "[ \t\n]{0,4}",
        upper in proptest::prelude::any::<bool>(),
        body in "[A-Za-z0-9 _-]{1,32}",
    ) {
        let dt = if upper { "<!DOCTYPE html>" } else { "<!doctype html>" };
        let prefix = if bom { "\u{feff}" } else { "" };
        let html_doc = format!("{prefix}{spaces}{dt}<html><body><p>{body}</p></body></html>");
        let raw = format!(
            "From: a@example.com\r\nTo: b@example.com\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html_doc}"
        );
        let out = page(raw.as_bytes()).expect("valid HTML mail must render");
        let dt_pos = out.to_ascii_lowercase().find("<!doctype").expect("doctype present");
        let base_pos = out.find("<base target=\"_blank\">").expect("base tag injected");
        proptest::prop_assert!(
            dt_pos < base_pos,
            "base tag injected before DOCTYPE: {out:?}"
        );
    }

    /// `whole()` never slices UTF-8 mid-codepoint and sets `truncated`/`html_truncated`
    /// accurately when text/HTML bodies exceed `TEXT_LIMIT`.
    #[test]
    fn mail_whole_truncates_utf8_cleanly_at_text_limit(
        repeat in 1usize..6usize,
        cjk in proptest::prelude::any::<bool>(),
    ) {
        let unit = if cjk { "测试邮件内容" } else { "hello-world-" };
        let chunk_count = (TEXT_LIMIT / unit.len()) + repeat * 10;
        let body = unit.repeat(chunk_count);
        let raw = format!(
            "From: a@example.com\r\nTo: b@example.com\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>{body}</p>"
        );
        let out = whole("1", raw.as_bytes(), Some(true)).expect("valid HTML mail");
        let html_text = out["html_text"].as_str().expect("html_text present");
        proptest::prop_assert!(html_text.len() <= TEXT_LIMIT);
        proptest::prop_assert_eq!(out["html_truncated"].as_bool(), Some(true));
    }
}

#[tokio::test]
async fn personal_mail_watch_runs_in_dedicated_tab_and_forgets_silent_checks() {
    let solo = crate::solo_app();
    let inbox = Arc::new(Mutex::new(ImapInbox {
        validity: 9,
        uids: vec![5],
    }));
    let port = imap_server_with(
        Arc::new(Mutex::new(Vec::new())),
        "IMAP4rev1 UIDPLUS",
        None,
        None,
        Some(inbox.clone()),
    )
    .await;
    let out = smtp_server(Arc::new(Mutex::new(String::new()))).await;
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/'),('w','w','codex','/');
         INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1),('w',0);",
    )
    .unwrap();
    let island = islands::add(&solo, &c, "m", "Mailbox", Some("mail")).unwrap();
    let a = app(c);
    let mut box_fields = fields("imap", port, out);
    box_fields.insert("bot".into(), "w".into());
    box_fields.insert("watched".into(), "9:1".into());
    a.connectors
        .store
        .update(&key(&island), |e| e.fields = box_fields)
        .unwrap();

    // Seed an active user conversation session in the bot's main thread ("").
    let main_user_task = {
        let mut c = a.db.lock().unwrap();
        let msg =
            bot_workbench::enqueue(&a, &mut c, "w", "u-1", "coding work", "coding work", "user")
                .unwrap();
        let tid: String = c
            .query_row("SELECT task_id FROM bot_messages WHERE id=?1", [msg], |r| {
                r.get(0)
            })
            .unwrap();
        event(
            &c,
            &tid,
            "output",
            json!({"type":"thread.started","thread_id":"main-user-session"}),
        )
        .unwrap();
        c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&tid])
            .unwrap();
        tid
    };
    assert_eq!(
        bot_workbench::thread_of(&a.db(), &main_user_task).unwrap(),
        ""
    );

    // Prevent background workers from racing our manual completion/settle assertions.
    a.shutting_down.store(true, Ordering::SeqCst);
    a.shutting_down.store(false, Ordering::SeqCst);
    watch(&a, &island).await.unwrap();
    wait_workers(&a).await;

    let watch_task_1: String = a
        .db()
        .query_row(
            "SELECT task_id FROM bot_messages WHERE bot_id='w' AND origin='quiet' ORDER BY rowid DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let watch_tab = bot_workbench::thread_of(&a.db(), &watch_task_1).unwrap();
    assert!(
        watch_tab.starts_with("a-"),
        "expected dedicated automation tab for mail::watch, got {watch_tab:?}"
    );

    // Silent mail check settles into forgotten_turns without disturbing the main chat session.
    {
        let c = a.db.lock().unwrap();
        event(
            &c,
            &watch_task_1,
            "output",
            json!({"type":"thread.started","thread_id":"mail-silent-session-1"}),
        )
        .unwrap();
        event(
            &c,
            &watch_task_1,
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","text":routines::SILENT}}),
        )
        .unwrap();
        c.execute(
            "UPDATE tasks SET status='completed' WHERE id=?1",
            [&watch_task_1],
        )
        .unwrap();
        assert!(routines::settle(&c, &watch_task_1, "codex").unwrap());
    }

    // Main chat user session still resumes natively without interruption!
    let next_user_task: String = {
        let mut c = a.db.lock().unwrap();
        let msg = bot_workbench::enqueue(&a, &mut c, "w", "u-2", "next step", "next step", "user")
            .unwrap();
        c.query_row("SELECT task_id FROM bot_messages WHERE id=?1", [msg], |r| {
            r.get(0)
        })
        .unwrap()
    };
    let main_plan =
        bot_workbench::plan_start(&a.db(), "w", &next_user_task, None, None, None).unwrap();
    assert_eq!(
        main_plan.resume_id.as_deref(),
        Some("main-user-session"),
        "silent mail watch must not break or pollute the user's main session"
    );
    a.db()
        .execute(
            "UPDATE tasks SET status='completed' WHERE id=?1",
            [&next_user_task],
        )
        .unwrap();

    // Next mail batch reuses the same dedicated tab and starts clean without resuming silent session.
    inbox.lock().unwrap().uids.push(6);
    watch(&a, &island).await.unwrap();
    wait_workers(&a).await;
    let watch_task_2: String = a
        .db()
        .query_row(
            "SELECT task_id FROM bot_messages WHERE bot_id='w' AND origin='quiet' ORDER BY rowid DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_ne!(watch_task_1, watch_task_2);
    assert_eq!(
        bot_workbench::thread_of(&a.db(), &watch_task_2).unwrap(),
        watch_tab
    );
    let mail_plan =
        bot_workbench::plan_start(&a.db(), "w", &watch_task_2, None, None, None).unwrap();
    assert!(mail_plan.resume_id.is_none());
    assert!(mail_plan.handoff.is_none());
}

#[tokio::test]
async fn plain_words_leave_with_their_charset_and_an_id_of_the_senders_domain() {
    let acct = from_fields(&fields("imap", 1, 1)).unwrap();
    let a = crate::solo_app();
    let body = json!({"to": "z@example.test", "text": "你好，周报见附件"});
    let sent = letter(&acct, "INBOX", &body, true, Caller::Bot(&a, "b"))
        .await
        .unwrap()
        .formatted();
    let raw = String::from_utf8_lossy(&sent);
    assert!(
        raw.contains("Content-Type: text/plain; charset=utf-8\r\n"),
        "{raw}"
    );
    assert!(raw.contains("MIME-Version: 1.0\r\n"), "{raw}");
    let read = MessageParser::default().parse(sent.as_slice()).unwrap();
    assert_eq!(read.body_text(0).unwrap(), "你好，周报见附件");
    assert!(
        read.message_id().unwrap().ends_with("@example.test"),
        "{raw}"
    );
}
#[tokio::test]
async fn a_forward_takes_files_along_whatever_their_sender_called_them() {
    let acct = from_fields(&fields("imap", 1, 1)).unwrap();
    let a = crate::solo_app();
    let part = |name: &str| {
        format!("--b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n\r\nx\r\n")
    };
    let original = format!(
        "Subject: Files\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\r\nHello\r\n{}{}--b--\r\n",
        part(&format!("{}.pdf", "报价".repeat(60))),
        part(" "),
    );
    remember(
        &mut READ.lock().unwrap(),
        read_key(&acct, "INBOX", "9"),
        Arc::new(original.into_bytes()),
    );
    let body = json!({"to": "z@example.test", "forward": "9"});
    let sent = letter(&acct, "INBOX", &body, true, Caller::Owner(&a))
        .await
        .unwrap()
        .formatted();
    let read = MessageParser::default().parse(sent.as_slice()).unwrap();
    let names: Vec<_> = read.attachments().map(|p| p.attachment_name()).collect();
    let end = format!("价{}.pdf", "报价".repeat(41));
    assert_eq!(names, [Some(end.as_str()), Some("附件")]);
}
#[tokio::test]
async fn a_refused_mark_or_deletion_is_an_error_and_spares_other_letters() {
    let a = crate::solo_app();
    let search = "UID SEARCH DELETED";
    let (spare, mark, restore) = (
        "UID STORE 5 -FLAGS (\\Deleted)",
        "UID STORE 7 +FLAGS (\\Deleted)",
        "UID STORE 5 +FLAGS (\\Deleted)",
    );
    let read = "UID STORE 7 +FLAGS (\\Seen)";
    let trash = "&XfJSIJZk-";
    let (old, new) = ("IMAP4rev1", "IMAP4rev1 UIDPLUS");
    let cases: [(_, _, _, &[_]); 10] = [
        // Without its folders there is no telling a trash from none.
        ("DELETE", new, Some("LIST"), &[]),
        ("DELETE", new, Some("UID SEARCH UID "), &[]),
        // Nor, unasked, which other letters EXPUNGE would take along.
        ("DELETE", old, Some(search), &[search]),
        ("PATCH", old, Some("UID STORE "), &[read]),
        (
            "DELETE",
            old,
            None,
            &[search, spare, mark, "EXPUNGE", restore],
        ),
        // Letter 5 could not be spared, so nothing is expunged.
        ("DELETE", old, Some("UID STORE 5 -"), &[search, spare]),
        (
            "DELETE",
            old,
            Some("UID STORE 7 "),
            &[search, spare, mark, restore],
        ),
        (
            "DELETE",
            old,
            Some("EXPUNGE"),
            &[search, spare, mark, "EXPUNGE", restore],
        ),
        ("DELETE", new, None, &[mark, "UID EXPUNGE 7"]),
        (
            "DELETE",
            new,
            Some("UID EXPUNGE "),
            &[mark, "UID EXPUNGE 7"],
        ),
    ];
    for (method, capabilities, refuse, expected) in cases {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let port = imap_server_with(heard.clone(), capabilities, refuse, None, None).await;
        let out = smtp_server(Arc::new(Mutex::new(String::new()))).await;
        let hub = Hub::new(Store::memory());
        sign_in(&a, &hub, "i", fields("imap", port, out))
            .await
            .unwrap();
        let call = Request {
            connector: CONNECTOR.into(),
            method: method.into(),
            path: "/i/messages/7".into(),
            query: [("folder".to_owned(), json!(trash))].into_iter().collect(),
            body: (method == "PATCH").then(|| json!({"seen": true})),
        };
        let answer = request(&a, &hub, &call).await;
        assert_eq!(answer.is_err(), refuse.is_some(), "{refuse:?}: {answer:?}");
        assert_eq!(move_commands(&heard), expected, "{capabilities} {refuse:?}");
    }
}
#[test]
fn a_picture_whose_id_begins_like_another_ones_still_shows() {
    let raw = "Content-Type: multipart/related; boundary=b\r\n\r\n--b\r\nContent-Type: text/html\r\n\r\n<img src=\"cid:img1\"><img src=\"cid:img10\">\r\n--b\r\nContent-Type: image/png\r\nContent-ID: <img1>\r\nContent-Transfer-Encoding: base64\r\n\r\nQUFB\r\n--b\r\nContent-Type: image/png\r\nContent-ID: <img10>\r\nContent-Transfer-Encoding: base64\r\n\r\nQkJC\r\n--b--\r\n";
    let page = page(raw.as_bytes()).unwrap();
    for data in ["QUFB", "QkJC"] {
        assert!(
            page.contains(&format!("src=\"data:image/png;base64,{data}\"")),
            "{page}"
        );
    }
}
#[test]
fn a_letter_repeating_a_picture_cannot_fill_the_memory() {
    let letter = |shown: usize| {
        let html = "<img src=\"cid:a\">".repeat(shown) + "<img src=\"cid:b\">";
        let big = "QUFB".repeat(64 << 10);
        format!("Content-Type: multipart/related; boundary=b\r\n\r\n--b\r\nContent-Type: text/html\r\n\r\n{html}\r\n--b\r\nContent-Type: image/png\r\nContent-ID: <a>\r\nContent-Transfer-Encoding: base64\r\n\r\n{big}\r\n--b\r\nContent-Type: image/png\r\nContent-ID: <b>\r\nContent-Transfer-Encoding: base64\r\n\r\nQkJC\r\n--b--\r\n")
    };
    let shown = |raw: &str| {
        let page = page(raw.as_bytes()).unwrap();
        assert!(page.len() <= 2 * (raw.len() + mime::PICTURES));
        assert!(page.contains("data:image/png;base64,QkJC"));
        page.matches("data:image/png;base64,QUFB").count()
    };
    assert_eq!(shown(&letter(3)), 3);
    assert_eq!(shown(&letter(1000)), 0);
}
#[test]
fn the_trash_is_known_by_its_name_in_every_language_of_the_app() {
    for name in [
        "Trash",
        "已删除",
        "垃圾桶",
        "ゴミ箱",
        "Papierkorb",
        "INBOX.Papelera",
        "Corbeille",
        "Sampah",
        "Cestino",
        "휴지통",
        "Prullenbak",
        "Kosz",
        "Lixeira",
        "Корзина",
        "Çöp Kutusu",
    ] {
        assert_eq!(named_role(name), Some("trash"), "{name}");
    }
}
#[test]
fn the_owners_attachments_go_to_the_computer_accounts_downloads() {
    let mut a = crate::solo_app();
    let mut profile = (*a.profile).clone();
    profile.home = "/profile/of/the/app".into();
    profile.history = Some("/home/ann".into());
    a.profile = Arc::new(profile.clone());
    assert_eq!(
        mailbox::download_dir(&a),
        std::path::Path::new("/home/ann").join("Downloads")
    );
    // A trial with a home of its own stays in it.
    profile.history = None;
    a.profile = Arc::new(profile);
    assert_eq!(
        mailbox::download_dir(&a),
        std::path::Path::new("/profile/of/the/app").join("Downloads")
    );
}
