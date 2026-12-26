use super::*;
use tower::ServiceExt;

const COUNTER: &str = "widget({ view: ({ kept }) => card({ title: String(kept?.n ?? 0) }, button('加一', () => keep({ n: 1 }))) })";

fn fixture() -> App {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    for bot in ["a", "b"] {
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES(?1,'bot','claude','/tmp')",
            [bot],
        )
        .unwrap();
    }
    app(c)
}
#[test]
fn widgets_cannot_read_a_bot_limited_reporting_connection() {
    let a = fixture();
    let request = connector_get_request(
        crate::bot_resources::ADS,
        "/customers:listAccessibleCustomers",
    )
    .unwrap();
    assert!(permit(&a, "a", &request).is_ok());
    a.db()
        .execute(
            "INSERT INTO bot_resource_limits VALUES('a','google_ads','[]',1)",
            [],
        )
        .unwrap();
    assert_eq!(
        permit(&a, "a", &request).unwrap_err().0,
        StatusCode::FORBIDDEN
    );
    assert!(permit(&a, "b", &request).is_ok());
}

fn code_with(view: &str) -> String {
    format!("widget({{ view: () => {view} }})")
}
async fn call(a: &App, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let request = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("host", format!("localhost:{}", port()))
        .header("content-type", "application/json")
        .header("x-csrf-token", &a.csrf)
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    let response = router(a.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn deleting_a_mailbox_cannot_sign_out_a_newer_login() {
    let a = fixture();
    let id = add(&a, &a.db(), "a", "邮箱", Some("mail")).unwrap();
    let login = |address: &str, login_id: Option<&str>| {
        a.connectors
            .store
            .update(&mail::key(&id), |entry| {
                entry.fields.insert("password".into(), String::new());
                entry.fields.insert("address".into(), address.into());
                if let Some(value) = login_id {
                    entry.fields.insert("login_id".into(), value.into());
                }
            })
            .unwrap();
    };
    let logout = format!("/api/mail/{id}/logout");
    let delete = format!("/api/islands/{id}");
    let address = "first@example.invalid";
    login(address, None);
    let expected = json!({"expected":{"address":address, "login_id":""}});
    let (code, _) = call(&a, "POST", &logout, expected.clone()).await;
    assert_eq!(code, StatusCode::OK);
    for (replacement, login_id) in [("second@example.invalid", None), (address, Some("second"))] {
        login(replacement, login_id);
        let (code, _) = call(&a, "POST", &logout, expected.clone()).await;
        assert_eq!(code, StatusCode::CONFLICT);
        let (code, _) = call(&a, "DELETE", &delete, Value::Null).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        let (code, state) = call(&a, "GET", &format!("/api/mail/{id}/status"), Value::Null).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(state["address"], replacement);
        assert_eq!(state["login_id"], login_id.unwrap_or_default());
    }
    let (code, _) = call(&a, "POST", &logout, json!({})).await;
    assert_eq!(code, StatusCode::OK);
    let (code, reply) = call(&a, "DELETE", &delete, Value::Null).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(reply["deleted"], true);
}

#[test]
fn code_that_does_not_run_is_not_saved() {
    let a = fixture();
    let c = a.db.lock().unwrap();
    for (name, code) in [
        ("看板", "<p>HTML</p>"),
        ("看板", "widget({ view: () => card() });\nboom();"),
        ("看板", " "),
        ("", COUNTER),
        (&"字".repeat(NAME_LIMIT + 1), COUNTER),
        ("Bot", COUNTER),
        (
            "看板",
            "widget({ sources: { x: { connector: 'nope', get: '/' } }, view: () => empty('x') })",
        ),
    ] {
        assert!(
            save(&a, &c, "a", None, name, code).is_err(),
            "{name} {code}"
        );
    }
    let e = save(
        &a,
        &c,
        "a",
        None,
        "看板",
        "widget({ view: () => card() });\nboom();",
    )
    .unwrap_err();
    assert!(e.1.starts_with("widget.js:2 "), "{}", e.1);
    assert!(save(&a, &c, "a", None, &"字".repeat(NAME_LIMIT), COUNTER).is_ok());
}

#[tokio::test]
async fn a_bot_changes_only_its_own_islands() {
    let a = fixture();
    let id = {
        let c = a.db.lock().unwrap();
        let made = save(&a, &c, "a", None, " 看板 ", COUNTER).unwrap();
        let id = made["id"].as_str().unwrap().to_owned();
        assert!(save(&a, &c, "b", Some(&id), "别人的", COUNTER).is_err());
        assert!(read(&a, &c, "b", &id).is_err());
        assert_eq!(remove(&c, Some("b"), &id).unwrap()["deleted"], false);
        assert_eq!(list(&a, &c, Some("b")).unwrap()["islands"], json!([]));
        let other = code_with("empty('二')");
        let changed = save(&a, &c, "a", Some(&id), "看板", &other).unwrap();
        assert_ne!(changed["version"], made["version"]);
        let own_read = read(&a, &c, "a", &id).unwrap();
        assert_eq!(own_read["code"], other);
        assert_eq!(own_read["owner_bot_id"], "a");
        assert_eq!(own_read["owned_by_self"], true);
        let everyone = list(&a, &c, None).unwrap();
        assert_eq!(everyone["islands"][0]["name"], "看板");
        assert!(everyone["islands"][0].get("code").is_none());
        assert_eq!(everyone["islands"][0]["approval"]["needed"], false);
        id
    };
    let (status, body) = call(&a, "GET", &format!("/api/islands/{id}/code"), Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["code"], code_with("empty('二')"));
    let _ = delete_route(State(a.clone()), Path(id.clone()), HeaderMap::new())
        .await
        .unwrap();
    let (status, _) = call(&a, "GET", &format!("/api/islands/{id}/code"), Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_runaway_bot_stops_at_the_limit_but_can_still_change_what_it_has() {
    let a = fixture();
    let first_id = {
        let c = a.db.lock().unwrap();
        let first = save(&a, &c, "a", None, "一", COUNTER).unwrap();
        for _ in 1..ISLAND_SAFETY_LIMIT {
            save(&a, &c, "a", None, "多", COUNTER).unwrap();
        }
        // Custom widget creation at the safety limit fails with 400 BAD_REQUEST (never 402 paywall).
        let ApiError(status, msg) = add(&a, &c, "b", "再来", None).unwrap_err();
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_ne!(status, StatusCode::PAYMENT_REQUIRED);
        assert!(msg.contains("安全上限"), "unexpected error: {msg}");
        assert!(save(&a, &c, "b", None, "再来", COUNTER).is_err());

        // Existing custom widgets remain editable at the cap.
        let id = first["id"].as_str().unwrap().to_owned();
        save(&a, &c, "a", Some(&id), "改名", COUNTER).unwrap();

        // First-party widgets (`kind: Some(...)`) are exempt from the 64 custom-widget cap.
        let builtin = add(&a, &c, "a", "GitHub", Some("github")).unwrap();
        assert!(!builtin.is_empty());

        // Even when > 64 custom widgets already exist, reading and deleting still succeed.
        c.execute(
            "INSERT INTO islands(id,bot_id,name,code,version,kind) VALUES('over-cap','a','多出',?1,'v1',NULL)",
            [COUNTER],
        )
        .unwrap();
        id
    };

    let (status, body) = call(
        &a,
        "GET",
        &format!("/api/islands/{first_id}/code"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["code"], COUNTER);

    let (status, _) = call(&a, "GET", "/api/islands/over-cap/code", Value::Null).await;
    assert_eq!(status, StatusCode::OK);

    let _ = delete_route(State(a.clone()), Path("over-cap".into()), HeaderMap::new())
        .await
        .unwrap();
    let (status, _) = call(&a, "GET", "/api/islands/over-cap/code", Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_widget_finds_what_it_kept_even_after_the_bot_changes_it() {
    let a = fixture();
    let id = save(&a, &a.db.lock().unwrap(), "a", None, "待办", COUNTER).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let kept = json!({"todo":"</script><b>"});
    let (_, saved) = call(&a, "POST", &format!("/api/islands/{id}/data"), kept.clone()).await;
    assert_eq!(saved["saved"], true);
    save(
        &a,
        &a.db.lock().unwrap(),
        "a",
        Some(&id),
        "待办",
        &code_with("empty('二')"),
    )
    .unwrap();
    assert_eq!(
        read(&a, &a.db.lock().unwrap(), "a", &id).unwrap()["data"],
        kept
    );
    let (_, body) = call(&a, "GET", &format!("/api/islands/{id}/code"), Value::Null).await;
    assert_eq!(body["kept"], kept);
}

#[tokio::test]
async fn the_owner_renames_and_pins_from_the_bookmark() {
    let a = fixture();
    let [one, two] = ["一", "二"].map(|name| {
        save(&a, &a.db.lock().unwrap(), "a", None, name, COUNTER).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    });
    let edit = |change: Value| {
        let a = a.clone();
        let id = two.clone();
        async move { call(&a, "PATCH", &format!("/api/islands/{id}"), change).await }
    };
    let (_, moved) = edit(json!({"name":" 看板 ","emoji":"📌","pinned":true})).await;
    assert_eq!(moved["islands"][0]["id"], two);
    assert_eq!(moved["islands"][0]["name"], "看板");
    assert_eq!(moved["islands"][0]["emoji"], "📌");
    assert_eq!(moved["islands"][1]["id"], one);
    let (_, unpinned) = edit(json!({"pinned":false})).await;
    assert_eq!(unpinned["islands"][0]["id"], one);
    assert_eq!(unpinned["islands"][1]["emoji"], "📌");
    assert_eq!(
        edit(json!({"name":"交易"})).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        edit(json!({"emoji":"不是表情"})).await.0,
        StatusCode::BAD_REQUEST
    );
}

const SECRET: &str = r#"widget({
  needs: ["secret:kuro"],
  sources: { waves: { post: "https://127.0.0.1:9/waves", headers: { token: "Bearer {secret:kuro}" } } },
  view: ({ data }) => text(String(data.waves)),
});"#;

#[tokio::test]
async fn what_a_widget_needs_waits_for_the_owner_and_each_new_version_asks_again() {
    let a = fixture();
    let made = save(&a, &a.db.lock().unwrap(), "a", None, "鸣潮", SECRET).unwrap();
    let id = made["id"].as_str().unwrap().to_owned();
    let listed = list_route(State(a.clone()), HeaderMap::new())
        .await
        .unwrap()
        .0;
    let island = &listed["islands"][0];
    assert_eq!(island["approval"]["needed"], true);
    assert_eq!(island["approval"]["granted"], false);
    assert_eq!(
        island["approval"]["asks"],
        json!(["访问 127.0.0.1", "使用你填的「kuro」，只发给 127.0.0.1"])
    );
    assert_eq!(island["secrets"], json!({"kuro": false}));
    // A mailbox's row also says how often it has been changed; a widget's has no such count.
    let mailbox = add(&a, &a.db.lock().unwrap(), "a", "邮箱", Some("mail")).unwrap();
    let listed = list_route(State(a.clone()), HeaderMap::new())
        .await
        .unwrap()
        .0;
    for island in listed["islands"].as_array().unwrap() {
        assert_eq!(
            island["mail_changes"].is_u64(),
            island["id"] == mailbox.as_str(),
            "{island}"
        );
    }

    let source = format!("/api/islands/{id}/sources/waves");
    let (status, body) = call(&a, "POST", &source, json!({"version":made["version"]})).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::FORBIDDEN, Some("needs_approval"))
    );
    let approve = format!("/api/islands/{id}/approve");
    let (status, _) = call(&a, "POST", &approve, json!({"version": "stale"})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = call(&a, "POST", &approve, json!({"version": made["version"]})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(&a, "POST", &source, json!({"version":made["version"]})).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::FORBIDDEN, Some("needs_secret:kuro"))
    );

    let secret = format!("/api/islands/{id}/secrets/kuro");
    let (status, listed) = call(&a, "PUT", &secret, json!({"value": " token-1 "})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["islands"][0]["secrets"], json!({"kuro": true}));
    assert!(!listed.to_string().contains("token-1"));
    assert_eq!(
        a.connectors.store.get(&secret_key(&id)).unwrap().fields["kuro"],
        "token-1"
    );
    let (status, _) = call(
        &a,
        "PUT",
        &format!("/api/islands/{id}/secrets/other"),
        json!({"value": "x"}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // With the secret in hand the server goes out; nothing listens there.
    let (status, body) = call(&a, "POST", &source, json!({"version":made["version"]})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // UI-only edits keep owner approval because (needs, sources) did not change.
    let ui_only = save(
        &a,
        &a.db.lock().unwrap(),
        "a",
        Some(&id),
        "鸣潮",
        &SECRET.replace("String(data.waves)", "String(data.waves) + '!'"),
    )
    .unwrap();
    let (status, body) = call(&a, "POST", &source, json!({"version": ui_only["version"]})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Changing sources or needs revokes approval and requires re-grant.
    let cap_changed = save(
        &a,
        &a.db.lock().unwrap(),
        "a",
        Some(&id),
        "鸣潮",
        &SECRET.replace("/waves", "/waves-v2"),
    )
    .unwrap();
    let (status, body) = call(
        &a,
        "POST",
        &source,
        json!({"version": cap_changed["version"]}),
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::FORBIDDEN, Some("needs_approval"))
    );
    let (_, listed) = call(&a, "DELETE", &secret, Value::Null).await;
    assert_eq!(listed["islands"][0]["secrets"], json!({"kuro": false}));
    let _ = delete_route(State(a.clone()), Path(id.clone()), HeaderMap::new())
        .await
        .unwrap();
    assert!(a.connectors.store.get(&secret_key(&id)).is_none());
    let (status, _) = call(&a, "DELETE", &secret, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert!(a.connectors.store.get(&secret_key(&id)).is_none());
}

#[test]
fn only_private_reads_mixed_with_the_web_need_asking() {
    let manifest = |code: &str| check("看板", code).unwrap();
    let connector = "widget({ sources: { prs: { connector: 'github', get: '/user/issues' } }, view: () => empty('x') })";
    assert!(asks(&manifest(connector)).is_empty());
    let web =
        "widget({ sources: { w: { get: 'https://example.test/a' } }, view: () => empty('x') })";
    assert!(asks(&manifest(web)).is_empty());
    let both = "widget({ sources: { prs: { connector: 'github', get: '/user/issues' }, w: { get: 'https://example.test/a' } }, view: () => empty('x') })";
    assert_eq!(
        asks(&manifest(both)),
        ["读取你的 github", "访问 example.test"]
    );
    let timed = "widget({ needs: ['schedule'], schedule: { every: 1800, run() {} }, view: () => empty('x') })";
    assert_eq!(
        asks(&manifest(timed)),
        ["每 30 分钟在后台运行一次，可能给你发提醒"]
    );
    // A computed interval is rarely whole. The owner is told the rate it really runs at.
    let computed = manifest(&timed.replace("1800", "86400 / 7"));
    assert_eq!(schedule_seconds(&computed), 12_342);
    assert_eq!(
        asks(&computed),
        ["每 205 分钟在后台运行一次，可能给你发提醒"]
    );
}

#[test]
fn a_widget_schedule_counts_wall_clock_time() {
    let ago = |seconds| SystemTime::now() - Duration::from_secs(seconds);
    assert!(schedule_due(None, 300));
    assert!(!schedule_due(Some(&ago(60)), 300));
    assert!(schedule_due(Some(&ago(300)), 300));
    // The clock was set back: due at once, never silent until it catches up.
    let later = SystemTime::now() + Duration::from_secs(3600);
    assert!(schedule_due(Some(&later), 300));
}

#[test]
fn the_outline_shows_the_bot_what_it_drew() {
    let w = Widget::load(
        "widget({ view: () => card({ source: 'GitHub', title: '2 个 PR' }, rows(row({ title: '修复' })), draw({ width: 1, height: 1, shapes: [] })) })",
    )
    .unwrap();
    let mut lines = vec![];
    outline(&w.render().unwrap(), 0, &mut lines);
    assert_eq!(
        lines,
        [
            "card · GitHub · 2 个 PR",
            "  rows",
            "    row · 修复",
            "  draw · 0 shapes"
        ]
    );
}

#[tokio::test]
async fn an_allowed_schedule_runs_on_the_server_and_keeps_what_it_learns() {
    let a = fixture();
    let code = "widget({ needs: ['schedule'], schedule: { every: 300, run: ({ kept }) => { notify('满了', String(kept)); keep({ told: true }); } }, view: () => empty('x') })";
    let made = save(&a, &a.db.lock().unwrap(), "a", None, "提醒", code).unwrap();
    let id = made["id"].as_str().unwrap().to_owned();
    let s = stored(&a.db.lock().unwrap(), &id).unwrap();
    assert!(!s.may_run(), "a schedule waits for the owner");
    let (status, _) = call(
        &a,
        "POST",
        &format!("/api/islands/{id}/approve"),
        json!({"version": made["version"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let s = stored(&a.db.lock().unwrap(), &id).unwrap();
    assert!(s.may_run());
    run_schedule(&a, &id, s).await.unwrap();
    assert_eq!(
        read(&a, &a.db.lock().unwrap(), "a", &id).unwrap()["data"],
        json!({"told": true})
    );
    // What it had to say waits on that bot's row of the list, for a desktop client to show.
    let (_, listed) = call(&a, "GET", "/api/bots", json!({})).await;
    let told = |bot: &str| {
        let bots = listed["bots"].as_array().unwrap();
        bots.iter().find(|b| b["id"] == bot).unwrap()["reminders"].clone()
    };
    assert_eq!(told("a").as_array().unwrap().len(), 1);
    assert_eq!(told("a")[0]["title"], "满了");
    assert_eq!(told("a")[0]["body"], "null");
    assert!(told("a")[0]["seq"].as_i64().unwrap() > 0);
    assert_eq!(told("b"), Value::Null);
}

#[tokio::test]
async fn disabled_widget_access_stops_effects_but_keeps_the_widget_for_its_owner() {
    let a = fixture();
    let code = "widget({ needs: ['schedule'], sources: {settings: { connector: 'genmubot', get: '/settings' } }, schedule: { every: 300, run: () => keep({ran: true}) }, view: () => empty('x') })";
    let made = save(&a, &a.db.lock().unwrap(), "a", None, "提醒", code).unwrap();
    let id = made["id"].as_str().unwrap();
    let widget = format!("/api/islands/{id}");
    let version = json!({"version":made["version"]});
    assert_eq!(
        call(&a, "POST", &format!("{widget}/approve"), version.clone())
            .await
            .0,
        StatusCode::OK
    );
    let scheduled = stored(&a.db.lock().unwrap(), id).unwrap();
    assert!(scheduled.may_run());
    let (status, bot) = call(&a, "PATCH", "/api/bots/a", json!({"widgets_enabled":false})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bot["widgets_enabled"], false);

    assert!(matches!(
        run_schedule(&a, id, scheduled).await.unwrap(),
        ScheduleOutcome::Deferred
    ));
    for (path, request) in [
        ("sources/settings", version.clone()),
        (
            "image",
            json!({"version":made["version"],"url":"https://127.0.0.1:1/x"}),
        ),
        (
            "request",
            json!({"connector":"genmubot","method":"PATCH","path":"/desktop/preferences","body":{"fontSize":14}}),
        ),
    ] {
        let (status, reply) = call(&a, "POST", &format!("{widget}/{path}"), request).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
        assert_eq!(reply["error"], "这个 Bot 未获准使用挂件");
    }
    assert_eq!(
        save(&a, &a.db.lock().unwrap(), "a", Some(id), "提醒", COUNTER)
            .unwrap_err()
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, existing) = call(&a, "GET", &format!("{widget}/code"), Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(existing["code"], code);
    assert!(existing["kept"].is_null());
    assert!(save(&a, &a.db.lock().unwrap(), "b", None, "可用", COUNTER).is_ok());

    let (status, _) = call(&a, "PATCH", "/api/bots/a", json!({"widgets_enabled":true})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&a, "POST", &format!("{widget}/sources/settings"), version).await;
    assert_eq!(status, StatusCode::OK);
}

#[test]
fn a_reminder_waits_a_minute_and_one_run_cannot_flood() {
    let held = Reminders::default();
    let five =
        json!([{"title":"1","body":"x"},{"title":"2"},{"title":"3"},{"title":"4"},{"title":"5"}]);
    held.add("a", &five, 1000);
    let fresh = held.fresh(1000);
    assert_eq!(fresh.len(), 3);
    assert_eq!(
        (&fresh[0]["bot"], &fresh[1]["body"]),
        (&json!("a"), &json!(""))
    );
    // Numbered in order within one second, starting from the clock.
    let numbers: Vec<i64> = fresh.iter().map(|r| r["seq"].as_i64().unwrap()).collect();
    assert_eq!(numbers, [1_000_000, 1_000_001, 1_000_002]);
    // Text is cut to what the program's own rules allow, whatever the program handed over.
    held.add("b", &json!([{"title": "长".repeat(200), "body": 7}]), 1000);
    let fresh = held.fresh(1059);
    assert_eq!(fresh.len(), 4);
    assert_eq!(fresh[3]["title"].as_str().unwrap().chars().count(), 80);
    assert_eq!(fresh[3]["body"], "");
    assert_eq!(fresh[3]["seq"], 1_000_003);
    assert!(held.fresh(1060).is_empty());
    // A clock set back never hands out a number twice.
    held.add("a", &five, 900);
    assert_eq!(held.fresh(900)[0]["seq"], 1_000_004);
    for _ in 0..10 {
        held.add("a", &five, 2000);
    }
    assert_eq!(held.fresh(2000).len(), 20);
    held.add("a", &json!("not a list"), 2000);
    assert_eq!(held.fresh(2000).len(), 20);
}

#[tokio::test]
async fn a_source_request_cannot_read_a_same_name_private_source_from_a_new_version() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let a = fixture();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let public = format!(
        "widget({{sources: {{x: {{get: 'https://{address}/value'}}}}, view: () => empty('x')}})"
    );
    let made = save(&a, &a.db.lock().unwrap(), "a", None, "来源", &public).unwrap();
    let id = made["id"].as_str().unwrap().to_owned();
    let private = format!(
        "widget({{needs: ['secret:kuro'], sources: {{x: {{get: 'https://{address}/value', headers: {{token: 'Bearer {{secret:kuro}}'}}}}}}, view: () => empty('x')}})"
    );
    let changed = save(&a, &a.db.lock().unwrap(), "a", Some(&id), "来源", &private).unwrap();
    assert_ne!(made["version"], changed["version"]);
    // Like http_source below, replace only the test transport. Real code keeps HTTPS;
    // the routed handler, stored version, approval, secret expansion and fetch all run.
    {
        let c = a.db.lock().unwrap();
        let mut manifest = stored(&c, &id).unwrap().manifest;
        manifest["sources"]["x"]["get"] = json!(format!("http://{address}/value"));
        c.execute(
            "UPDATE islands SET manifest=?2 WHERE id=?1",
            params![id, manifest.to_string()],
        )
        .unwrap();
    }
    let (status, _) = call(
        &a,
        "POST",
        &format!("/api/islands/{id}/approve"),
        json!({"version":changed["version"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    a.connectors
        .store
        .update(&secret_key(&id), |entry| {
            entry
                .fields
                .insert("kuro".into(), "synthetic-private-source".into());
        })
        .unwrap();
    let route = format!("/api/islands/{id}/sources/x");
    let (status, body) = call(&a, "POST", &route, json!({})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!body.to_string().contains("synthetic-private-source"));
    let (status, body) = call(&a, "POST", &route, json!({"version":made["version"]})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(!body.to_string().contains("synthetic-private-source"));
    assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));

    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
    let seen = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = vec![];
        loop {
            let mut chunk = [0; 1024];
            let n = stream.read(&mut chunk).await.unwrap();
            assert!(n > 0, "the request ended before its headers");
            request.extend_from_slice(&chunk[..n]);
            if request.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let body = r#"{"private":"synthetic-value"}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
        String::from_utf8(request).unwrap()
    });
    let (status, body) = call(&a, "POST", &route, json!({"version":changed["version"]})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"data":{"private":"synthetic-value"}}));
    let request = seen.await.unwrap().to_ascii_lowercase();
    assert!(request.starts_with("get /value http/1.1"));
    assert!(request.contains("token: bearer synthetic-private-source"));
}

#[tokio::test]
async fn native_image_transport_fetches_and_encodes_bytes() {
    let a = fixture();
    // The online image transport really fetches bytes. Its HTTP fixture avoids TLS,
    // credentials and external DNS; the public route still accepts only HTTPS.
    let (online, seen) = http_source(
        "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\npixel".into(),
    )
    .await;
    assert_eq!(image_bytes(&a, &online).await.unwrap(), json!("cGl4ZWw="));
    assert!(seen.await.unwrap().starts_with("GET /value HTTP/1.1"));
}

#[tokio::test]
async fn native_images_reject_old_versions_and_non_https_before_connecting() {
    let a = fixture();
    let made = save(&a, &a.db.lock().unwrap(), "a", None, "图片", COUNTER).unwrap();
    let route = format!("/api/islands/{}/image", made["id"].as_str().unwrap());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("https://{}/pixel", listener.local_addr().unwrap());
    assert_eq!(
        call(&a, "POST", &route, json!({"url":url, "version":"old"}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(
            &a,
            "POST",
            &route,
            json!({"url":url.replacen("https:", "http:", 1), "version":made["version"]})
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
}

// Loopback HTTP tests the real fetch/client path without external DNS, TLS or credentials.
// Source declarations still require HTTPS; the unchecked value is only a transport fixture.
async fn http_source(response: String) -> (String, tokio::task::JoinHandle<String>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/value", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        loop {
            let mut buf = [0; 1024];
            let n = stream.read(&mut buf).await.unwrap();
            assert!(n > 0, "the request ended before its headers");
            request.extend_from_slice(&buf[..n]);
            if request.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        stream.write_all(response.as_bytes()).await.unwrap();
        String::from_utf8(request).unwrap()
    });
    (url, task)
}

#[tokio::test]
async fn custom_secret_headers_never_follow_a_redirect() {
    let a = fixture();
    a.connectors
        .store
        .update(&secret_key("fixture"), |e| {
            e.fields
                .insert("kuro".into(), "synthetic-widget-secret".into());
        })
        .unwrap();
    for (header, status, scheme) in [("token", 302, "http"), ("X-Api-Key", 307, "https")] {
        let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        let location = format!(
            "{scheme}://localhost:{}/collect",
            target.local_addr().unwrap().port()
        );
        let response = format!(
            "HTTP/1.1 {status} Redirect\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let (url, seen) = http_source(response).await;
        let source = json!({"get":url,"headers":{(header):"Bearer {secret:kuro}"}});
        let error = fetch(
            &a,
            "a",
            "fixture",
            &source,
            &json!({"needs": ["secret:kuro"]}),
        )
        .await
        .unwrap_err();
        assert_eq!(error.1, format!("HTTP {status}"));
        let request = seen.await.unwrap().to_ascii_lowercase();
        assert!(request.contains(&format!(
            "{}: bearer synthetic-widget-secret",
            header.to_ascii_lowercase()
        )));
        assert!(matches!(target.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    }
}

#[tokio::test]
async fn sources_without_secrets_still_follow_public_redirects() {
    let a = fixture();
    let (target, target_seen) = http_source(
        "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"value\":7}".into(),
    )
    .await;
    let (url, origin_seen) = http_source(format!(
        "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    ))
    .await;
    assert_eq!(
        fetch(&a, "a", "", &json!({"get":url}), &json!({"needs": []}))
            .await
            .unwrap(),
        json!({"value":7})
    );
    origin_seen.await.unwrap();
    target_seen.await.unwrap();
}

const BOTS: &str = "widget({ sources: { bots: { connector: 'genmubot', get: '/bots', every: 60 }, used: { connector: 'genmubot', get: '/usage/limits' } }, view: ({ data }) => rows(...(data.bots?.bots ?? []).map(b => row({ title: b.name }))) })";

#[tokio::test]
async fn an_unapproved_own_source_preview_does_not_depend_on_private_state() {
    let a = fixture();
    let workspace = tempfile::tempdir().unwrap();
    a.db.lock()
        .unwrap()
        .execute(
            "UPDATE bots SET project=?1 WHERE id='a'",
            [workspace.path().to_str().unwrap()],
        )
        .unwrap();
    let code = "widget({ sources: {
        overview: { connector: 'genmubot', get: '/bots/overview' },
        groups: { connector: 'genmubot', get: '/bot-groups' },
        islands: { connector: 'genmubot', get: '/islands' },
        settings: { connector: 'genmubot', get: '/settings' },
        bot: { connector: 'genmubot', get: '/bots/synthetic' },
        files: { connector: 'genmubot', get: '/bots/a/files' }
    }, view: () => empty('Waiting for permission') })";
    let empty = try_out(&a, "a", "预览", code).await.unwrap();
    {
        let c = a.db.lock().unwrap();
        c.execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES('synthetic','Synthetic Bot','claude','/synthetic');
             INSERT INTO bot_metadata(bot_id) VALUES('synthetic');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
             VALUES('synthetic-task','synthetic','Synthetic active prompt','running','synthetic-key');
             INSERT INTO bot_groups(id,name) VALUES('synthetic-group','Synthetic Group');",
        )
        .unwrap();
        settings::set(&c, "currency", "JPY").unwrap();
        settings::set(&c, "keep_awake", "true").unwrap();
        save(&a, &c, "b", None, "Synthetic Island", COUNTER).unwrap();
    }
    std::fs::write(workspace.path().join("synthetic.txt"), "Synthetic file").unwrap();
    let populated = try_out(&a, "a", "预览", code).await.unwrap();
    assert_eq!(
        empty, populated,
        "Unapproved previews must ignore private state"
    );
    for source in ["overview", "groups", "islands", "settings", "bot", "files"] {
        assert!(empty["data_shape"][source].is_object(), "{source}");
    }
}

#[tokio::test]
async fn a_widget_reads_genmubots_own_data_only_from_the_list_and_only_once_allowed() {
    let a = fixture();
    a.db.lock()
        .unwrap()
        .execute_batch(
            "UPDATE bots SET name='只有主人知道' WHERE id='b';
             INSERT INTO bot_metadata(bot_id,connectors) VALUES('a','[]');",
        )
        .unwrap();
    // The request token, sign-in, other accounts, another computer's controls: never.
    for closed in [
        "/state",
        "/oauth/callback",
        "/computers/local/control",
        "/bots/a/telegram",
        "/bots/a/slack",
        "/bots/a/files/download",
        "/mail/x/messages",
        "/bots//chat",
        "/bots/a/chat/more",
        "/",
    ] {
        let code = format!(
            "widget({{ sources: {{ x: {{ connector: 'genmubot', get: '{closed}' }} }}, view: () => empty('x') }})"
        );
        assert!(check("看板", &code).is_err(), "{closed}");
        let source = json!({"connector": "genmubot", "get": closed});
        assert_eq!(
            fetch(&a, "a", "", &source, &json!({"needs": []}))
                .await
                .unwrap_err()
                .0,
            StatusCode::BAD_REQUEST,
            "{closed}"
        );
    }

    // Before the owner says yes the Bot learns the fields, not what is in them.
    let report = try_out(&a, "a", "看板", BOTS).await.unwrap();
    assert_eq!(
        report["owner_will_be_asked"],
        json!([
            "读取 Genmubot 的用量",
            "读取 Genmubot 的 Bot 列表和最新消息"
        ])
    );
    assert_eq!(report["empty_in_try_out"], json!(["bots", "used"]));
    assert_eq!(report["data_shape"]["bots"]["bots"][0]["name"], "string");
    assert!(!report.to_string().contains("只有主人知道"), "{report}");
    let queried = "widget({ sources: { found: { connector: 'genmubot', get: '/search?q=synthetic' }, bots: { connector: 'genmubot', get: '/bots?offset=1' } }, view: () => empty('x') })";
    let report = try_out(&a, "a", "搜索", queried).await.unwrap();
    assert_eq!(report["data_shape"]["found"]["hits"][0]["text"], "string");
    assert_eq!(report["data_shape"]["bots"]["bots"][0]["name"], "string");

    let made = save(&a, &a.db.lock().unwrap(), "a", None, "看板", BOTS).unwrap();
    let id = made["id"].as_str().unwrap().to_owned();
    let source = format!("/api/islands/{id}/sources/bots");
    let version = json!({"version": made["version"]});
    let (status, body) = call(&a, "POST", &source, version.clone()).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::FORBIDDEN, Some("needs_approval"))
    );
    let approve = format!("/api/islands/{id}/approve");
    assert_eq!(
        call(&a, "POST", &approve, version.clone()).await.0,
        StatusCode::OK
    );
    // The owner's yes is the gate: this Bot's connector list is empty and that changes nothing.
    let (status, body) = call(&a, "POST", &source, version.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let names: Vec<&str> = body["data"]["bots"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|bot| bot["name"].as_str())
        .collect();
    assert!(names.contains(&"只有主人知道"), "{names:?}");

    // Creating Bots remains outside the widget write list.
    let write = request(
        State(a.clone()),
        Path(id.clone()),
        HeaderMap::new(),
        Json(connectors::Request {
            connector: "genmubot".into(),
            method: "POST".into(),
            path: "/bots".into(),
            query: Default::default(),
            body: Some(json!({"name": "x"})),
        }),
    )
    .await;
    assert!(write.is_err());
    assert_eq!(
        bot_workbench::all(&a, &a.db.lock().unwrap()).unwrap().len(),
        2
    );
}

#[tokio::test]
async fn every_listed_path_is_one_the_app_serves_with_that_method() {
    // Asked with a method no route takes: a real route says which ones it does, a typo or a
    // renamed route falls through to the unknown-address answer.
    let a = fixture();
    let reads = own::READS.map(|(pattern, _, _)| ("GET", pattern));
    let writes = genmubot_widget::CHANGES.map(|(method, pattern, _)| (method, pattern));
    for (method, pattern) in reads.into_iter().chain(writes) {
        let request = axum::http::Request::builder()
            .method("TRACE")
            .uri(format!("/api{}", pattern.replace('*', "a")))
            .body(axum::body::Body::empty())
            .unwrap();
        let response = business_router(&a, Router::new())
            .with_state(a.clone())
            .oneshot(request)
            .await
            .unwrap();
        let allowed = response.headers().get("allow").map(|v| v.to_str().unwrap());
        assert!(
            response.status() == StatusCode::METHOD_NOT_ALLOWED
                && allowed.is_some_and(|allowed| allowed.split(',').any(|m| m == method)),
            "{method} {pattern}: {} {allowed:?}",
            response.status()
        );
    }
}

#[test]
fn every_own_source_has_a_static_shape_independent_of_ids_and_queries() {
    for (pattern, _, _) in own::READS {
        let plain = pattern.replace('*', "missing");
        let queried = format!("{}?q=synthetic&offset=1", pattern.replace('*', "different"));
        let shape = own::shape(&plain).unwrap();
        assert!(shape.is_object() || shape.is_array(), "{pattern}");
        assert_eq!(Some(shape), own::shape(&queried), "{pattern}");
    }
    assert!(own::shape("/state").is_none());
}

#[test]
fn the_bot_is_told_every_path_a_widget_may_read() {
    let guide = own::guide();
    assert!(
        guide.starts_with("电脑列表 /computers；用量 /usage、/usage/limits；"),
        "{guide}"
    );
    assert!(
        guide.contains("聊天记录 /bots/{id}/chat、/search、/tasks/{id}/events"),
        "{guide}"
    );
    let changes = own::changes();
    assert!(
        changes.starts_with("外观 PATCH /desktop/preferences；设置 PATCH /settings；"),
        "{changes}"
    );
    let guide_text = crate::bot_tools::island_guide();
    assert!(guide_text.contains("/bots/{id}/chat") && !guide_text.contains("{genmubot"));
    assert!(
        guide_text.contains("停止任务 POST /tasks/{id}/stop"),
        "{guide_text}"
    );
    let tools = crate::bot_tools::definitions(false, true, false, true);
    let save_desc = tools
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "island_save")
        .unwrap()["description"]
        .as_str()
        .unwrap();
    assert!(
        save_desc.len() < 1024,
        "island_save description should be compact (< 1 KB), got {} bytes",
        save_desc.len()
    );
    assert!(save_desc.contains("island_guide"));
}

const SWITCH: &str = "widget({ view: () => button('深色', () => request({ connector: 'genmubot', method: 'PATCH', path: '/desktop/preferences', body: { themeMode: 'dark' } })) })";

#[tokio::test]
async fn a_widget_changes_in_genmubot_only_what_the_list_names() {
    let a = fixture();
    let made = save(&a, &a.db.lock().unwrap(), "a", None, "主题", SWITCH).unwrap();
    let ask_as = |a: &crate::App, method: &str, path: &str, body: Option<Value>| {
        request(
            State(a.clone()),
            Path(made["id"].as_str().unwrap().into()),
            HeaderMap::new(),
            Json(connectors::Request {
                connector: "genmubot".into(),
                method: method.into(),
                path: path.into(),
                query: Default::default(),
                body,
            }),
        )
    };
    let ask = |method: &str, path: &str, body: Option<Value>| ask_as(&a, method, path, body);
    // The look changes as the settings page changes it, and the app's own answer comes back.
    let Json(done) = ask(
        "PATCH",
        "/desktop/preferences",
        Some(json!({"themeMode": "dark", "fontSize": 15})),
    )
    .await
    .unwrap();
    assert_eq!(done["reply"]["preferences"]["themeMode"], "dark");
    let (_, read) = call(&a, "GET", "/api/desktop/preferences", json!({})).await;
    assert_eq!(read["preferences"]["fontSize"], 15);
    // A colour of the owner's own and the redeemed theme are the picker's.
    for body in [
        Some(json!({"glassColors": ["#ff0000"]})),
        Some(json!({"glassSolid": "#ff0000"})),
        Some(json!({"colourTheme": "wisteria"})),
        Some(json!({"colourTheme": "#ff0000"})),
        Some(json!({"themeMode": "light", "developerMode": "on"})),
        Some(json!(["themeMode"])),
        None,
    ] {
        let refused = ask("PATCH", "/desktop/preferences", body.clone())
            .await
            .unwrap_err();
        assert_eq!(
            (refused.0, refused.1.as_str()),
            (
                StatusCode::BAD_REQUEST,
                "挂件只能改深浅色、主题、质感、字号和界面大小"
            ),
            "{body:?}"
        );
    }
    let (_, read) = call(&a, "GET", "/api/desktop/preferences", json!({})).await;
    assert_eq!(read["preferences"]["themeMode"], "dark");
    assert_eq!(read["colourTheme"], "teal");

    // Another listed change goes through the app's own handler and its own checks.
    let Json(done) = ask("PATCH", "/settings", Some(json!({"currency": "JPY"})))
        .await
        .unwrap();
    assert_eq!(done["reply"]["currency"], "JPY");
    let refused = ask("PATCH", "/settings", Some(json!({"currency": "EUR"})))
        .await
        .unwrap_err();
    assert_eq!(refused.1, "货币只能是 USD、JPY 或 CNY");

    let routine = routines::create(
        &a.db.lock().unwrap(),
        "a",
        "synthetic routine",
        "0 9 * * *",
        "synthetic prompt",
        false,
    )
    .unwrap();
    let routine_path = format!("/routines/{}", routine["id"].as_str().unwrap());
    for enabled in [false, true] {
        let Json(done) = ask("PATCH", &routine_path, Some(json!({"enabled": enabled})))
            .await
            .unwrap();
        assert_eq!(done["reply"]["enabled"], enabled);
        assert_eq!(done["reply"]["quiet"], false);
    }
    let before = routines::list(&a.db.lock().unwrap(), "a").unwrap();
    for body in [
        Some(json!({"quiet": true})),
        Some(json!({"enabled": false, "quiet": true})),
        Some(json!({"enabled": false, "extra": 1})),
        Some(json!({"enabled": "false"})),
        Some(json!({"enabled": null})),
        Some(json!({})),
        Some(json!([])),
        Some(Value::Null),
        None,
    ] {
        let refused = ask("PATCH", &routine_path, body.clone()).await.unwrap_err();
        assert_eq!(refused.0, StatusCode::BAD_REQUEST, "{body:?}");
        assert_eq!(
            routines::list(&a.db.lock().unwrap(), "a").unwrap(),
            before,
            "{body:?}"
        );
    }

    // Approving what waits, a Bot's permissions, deleting, accounts, another computer: never.
    // Nor a listed address with another method, or a read dressed as a request.
    for (method, path) in [
        ("POST", "/actions/x/approve"),
        ("POST", "/actions/x/answer"),
        ("PATCH", "/bots/b"),
        ("DELETE", "/bots/b"),
        ("POST", "/bots"),
        ("POST", "/bots/b/soul"),
        ("DELETE", "/routines/x"),
        ("POST", "/connectors/github/credentials"),
        ("POST", "/computers/x/control"),
        ("POST", "/islands/x/approve"),
        ("DELETE", "/desktop/preferences"),
        ("GET", "/bots"),
        ("POST", "/tasks//stop"),
        ("POST", "/tasks/x/stop/more"),
    ] {
        let refused = ask(method, path, Some(json!({}))).await.unwrap_err();
        assert_eq!(
            (refused.0, refused.1),
            (
                StatusCode::BAD_REQUEST,
                format!("挂件不能更改 Genmubot 的 {path}")
            ),
            "{method} {path}"
        );
    }
    assert_eq!(
        bot_workbench::all(&a, &a.db.lock().unwrap()).unwrap().len(),
        2
    );
}

#[tokio::test]
async fn a_team_widget_cannot_be_created_on_a_personal_server() {
    let a = fixture();
    a.db.lock()
        .unwrap()
        .execute("INSERT INTO bot_metadata(bot_id,is_main) VALUES('a',1)", [])
        .unwrap();
    let (status, _) = call(
        &a,
        "POST",
        crate::connector_widgets::CREATE_TEAM,
        json!({"connector": "github"}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, islands) = call(&a, "GET", "/api/islands", Value::Null).await;
    assert_eq!(islands["islands"], json!([]));
}

#[tokio::test]
async fn an_apps_widget_deleted_by_the_owner_comes_back_once_asked_for_again() {
    let a = fixture();
    a.db.lock()
        .unwrap()
        .execute("INSERT INTO bot_metadata(bot_id,is_main) VALUES('a',1)", [])
        .unwrap();
    for kind in ["github", "notion", "calendar"] {
        let ask = json!({"connector": kind});
        let (status, made) = call(&a, "POST", "/api/islands/connector", ask.clone()).await;
        assert_eq!(status, StatusCode::OK, "{kind} {made}");
        let first = made["id"].as_str().unwrap().to_owned();
        let (_, again) = call(&a, "POST", "/api/islands/connector", ask.clone()).await;
        assert_eq!(again["id"], first, "{kind}: one each");
        let (_, gone) = call(&a, "DELETE", &format!("/api/islands/{first}"), Value::Null).await;
        assert_eq!(gone["deleted"], true);
        let (_, back) = call(&a, "POST", "/api/islands/connector", ask).await;
        let back = back["id"].as_str().unwrap().to_owned();
        assert_ne!(back, first);
        let c = a.db.lock().unwrap();
        let listed = list(&a, &c, None).unwrap();
        let kinds: Vec<_> = listed["islands"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["kind"] == kind)
            .map(|item| item["id"].clone())
            .collect();
        assert_eq!(kinds, [json!(back)]);
        remove(&c, None, &back).unwrap();
    }
}

#[tokio::test]
async fn a_widget_reaches_only_its_bot_s_chosen_github_repositories() {
    let a = fixture();
    let made = save(&a, &a.db.lock().unwrap(), "a", None, "计数", COUNTER).unwrap();
    a.db.lock()
        .unwrap()
        .execute(
            "INSERT INTO bot_github_repos(bot_id,repos) VALUES('a','[\"org/one\"]')",
            [],
        )
        .unwrap();
    let send = |path: &str| {
        request(
            State(a.clone()),
            Path(made["id"].as_str().unwrap().into()),
            HeaderMap::new(),
            Json(connectors::Request {
                connector: "github".into(),
                method: "GET".into(),
                path: path.into(),
                query: Default::default(),
                body: None,
            }),
        )
    };
    let refused = send("/repos/org/two/pulls").await.unwrap_err();
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
    assert_eq!(refused.1, "此仓库不在 GitHub 授权范围内。");
    // The chosen one goes on to the account (not signed in here).
    assert_ne!(
        send("/repos/org/one/pulls").await.unwrap_err().0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn capability_hash_preserves_approval_across_ui_edits_key_order_and_legacy_rows() {
    let a = fixture();
    let v1 = r#"widget({
      needs: ["schedule", "secret:kuro"],
      sources: {
        a: { get: "https://127.0.0.1:9/a", headers: { x: "1", token: "Bearer {secret:kuro}" } },
        b: { connector: "genmubot", get: "/settings" }
      },
      schedule: { every: 300, run: () => {} },
      view: () => empty("v1"),
    });"#;
    let made = save(&a, &a.db.lock().unwrap(), "a", None, "能力哈希", v1).unwrap();
    let id = made["id"].as_str().unwrap().to_owned();

    // Simulate a legacy DB row where `granted` stored `version` instead of `capability_hash`.
    {
        let c = a.db.lock().unwrap();
        c.execute("UPDATE islands SET granted=version WHERE id=?1", [&id])
            .unwrap();
        assert!(stored(&c, &id).unwrap().may_run());
    }

    // Reorder `needs`, `sources`, and `headers` keys and edit `view`: approval stays intact.
    let v2 = r#"widget({
      needs: ["secret:kuro", "schedule"],
      sources: {
        b: { get: "/settings", connector: "genmubot" },
        a: { headers: { token: "Bearer {secret:kuro}", x: "1" }, get: "https://127.0.0.1:9/a" }
      },
      schedule: { every: 300, run: () => {} },
      view: () => empty("v2"),
    });"#;
    let updated = save(&a, &a.db.lock().unwrap(), "a", Some(&id), "能力哈希", v2).unwrap();
    assert_ne!(updated["version"], made["version"]);
    {
        let c = a.db.lock().unwrap();
        let s = stored(&c, &id).unwrap();
        assert!(s.may_run(), "UI & key-order edits must preserve approval");
        let cap = capability_hash(&s.manifest);
        assert!(cap.starts_with(CAP_HASH_PREFIX), "{cap}");
        assert_eq!(s.granted.as_deref(), Some(cap.as_str()));
    }

    // Changing schedule.every MUST revoke approval so the owner re-approves frequency changes.
    let v_faster = v2.replace("every: 300", "every: 600");
    save(
        &a,
        &a.db.lock().unwrap(),
        "a",
        Some(&id),
        "能力哈希",
        &v_faster,
    )
    .unwrap();
    {
        let c = a.db.lock().unwrap();
        let s = stored(&c, &id).unwrap();
        assert!(
            !s.may_run(),
            "changing schedule.every must require re-approval"
        );
        assert_eq!(s.granted, None);
    }

    // Adding a schedule block to a widget that previously only declared needs: ["schedule"]
    // MUST also revoke approval.
    let dormant = r#"widget({
      needs: ["schedule"],
      view: () => empty("dormant"),
    });"#;
    let made_dormant = save(&a, &a.db.lock().unwrap(), "a", None, "休眠定时", dormant).unwrap();
    let dormant_id = made_dormant["id"].as_str().unwrap().to_owned();
    let (status, _) = call(
        &a,
        "POST",
        &format!("/api/islands/{dormant_id}/approve"),
        json!({"version": made_dormant["version"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(stored(&a.db.lock().unwrap(), &dormant_id)
        .unwrap()
        .may_run());
    let active = r#"widget({
      needs: ["schedule"],
      schedule: { every: 300, run: () => {} },
      view: () => empty("active"),
    });"#;
    save(
        &a,
        &a.db.lock().unwrap(),
        "a",
        Some(&dormant_id),
        "休眠定时",
        active,
    )
    .unwrap();
    {
        let c = a.db.lock().unwrap();
        let s = stored(&c, &dormant_id).unwrap();
        assert!(
            !s.may_run(),
            "adding schedule block must require re-approval"
        );
        assert_eq!(s.granted, None);
    }

    // Re-approve v_faster, then verify modifying a source MUST revoke approval.
    let v_faster_ver = stored(&a.db.lock().unwrap(), &id).unwrap().version;
    let (status, _) = call(
        &a,
        "POST",
        &format!("/api/islands/{id}/approve"),
        json!({"version": v_faster_ver}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let v3 = v_faster.replace("/settings", "/bots");
    save(&a, &a.db.lock().unwrap(), "a", Some(&id), "能力哈希", &v3).unwrap();
    {
        let c = a.db.lock().unwrap();
        let s = stored(&c, &id).unwrap();
        assert!(!s.may_run(), "changing a source must require re-approval");
        assert_eq!(s.granted, None);
    }
}

#[tokio::test]
async fn patch_data_merges_replaces_enforces_limit_and_preserves_version_and_grant() {
    let a = fixture();
    let made = save(&a, &a.db.lock().unwrap(), "a", None, "数据同步", SECRET).unwrap();
    let id = made["id"].as_str().unwrap().to_owned();
    let original_version = made["version"].as_str().unwrap().to_owned();
    let (status, _) = call(
        &a,
        "POST",
        &format!("/api/islands/{id}/approve"),
        json!({"version": original_version}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (_, listed0) = call(&a, "GET", "/api/islands", Value::Null).await;
    assert_eq!(listed0["islands"][0]["data_version"], "");

    // Initial merge writes keys without touching version or granted.
    let p1 = json!({"count": 1, "items": ["a"]});
    let r1 = patch_data(
        &a,
        &a.db.lock().unwrap(),
        "a",
        &id,
        p1.as_object().unwrap(),
        false,
    )
    .unwrap();
    assert_eq!(r1["ok"], true);
    assert_eq!(r1["id"], id);
    let dv1 = r1["data_version"].as_str().unwrap().to_owned();
    assert_eq!(dv1.len(), 16);

    let (_, listed1) = call(&a, "GET", "/api/islands", Value::Null).await;
    assert_eq!(listed1["islands"][0]["data_version"], dv1);
    assert_eq!(listed1["islands"][0]["version"], original_version);
    assert_eq!(listed1["islands"][0]["approval"]["granted"], true);

    let (status, data_resp) =
        call(&a, "GET", &format!("/api/islands/{id}/data"), Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(data_resp["kept"], p1);
    assert_eq!(data_resp["data_version"], dv1);

    // Second merge preserves untouched keys and updates merged keys.
    let p2 = json!({"count": 2, "note": "hi"});
    let r2 = patch_data(
        &a,
        &a.db.lock().unwrap(),
        "a",
        &id,
        p2.as_object().unwrap(),
        false,
    )
    .unwrap();
    let dv2 = r2["data_version"].as_str().unwrap().to_owned();
    assert_ne!(dv2, dv1);
    assert_eq!(
        read(&a, &a.db.lock().unwrap(), "a", &id).unwrap()["data"],
        json!({"count": 2, "items": ["a"], "note": "hi"})
    );

    // Replace wipes previous keys.
    let p3 = json!({"fresh": true});
    let r3 = patch_data(
        &a,
        &a.db.lock().unwrap(),
        "a",
        &id,
        p3.as_object().unwrap(),
        true,
    )
    .unwrap();
    let dv3 = r3["data_version"].as_str().unwrap().to_owned();
    assert_ne!(dv3, dv2);
    assert_eq!(
        read(&a, &a.db.lock().unwrap(), "a", &id).unwrap()["data"],
        json!({"fresh": true})
    );

    // Another bot cannot patch_data; oversized payload is rejected.
    assert!(patch_data(
        &a,
        &a.db.lock().unwrap(),
        "b",
        &id,
        p3.as_object().unwrap(),
        false,
    )
    .is_err());
    let huge = json!({"blob": "x".repeat(DATA_LIMIT + 1)});
    assert!(patch_data(
        &a,
        &a.db.lock().unwrap(),
        "a",
        &id,
        huge.as_object().unwrap(),
        true,
    )
    .is_err());

    // Non-object existing data (e.g. array from keep([...])) must NOT be silently wiped on merge.
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "UPDATE islands SET data=?2 WHERE id=?1",
            params![id, json!([1, 2, 3]).to_string()],
        )
        .unwrap();
        let err = patch_data(&a, &c, "a", &id, p3.as_object().unwrap(), false).unwrap_err();
        assert!(err.contains("replace: true"), "{err}");
        assert_eq!(read(&a, &c, "a", &id).unwrap()["data"], json!([1, 2, 3]));
        // Passing replace: true explicitly overwrites the non-object value.
        assert!(patch_data(&a, &c, "a", &id, p3.as_object().unwrap(), true).is_ok());
        assert_eq!(read(&a, &c, "a", &id).unwrap()["data"], p3);
    }

    // Version and approval stayed completely untouched.
    let s = stored(&a.db.lock().unwrap(), &id).unwrap();
    assert_eq!(s.version, original_version);
    assert!(s.may_run());
}

#[tokio::test]
async fn cross_bot_read_enforces_mention_scoping_and_special_isolation() {
    let a = fixture();
    let made = save(&a, &a.db.lock().unwrap(), "a", None, "共享读取", COUNTER).unwrap();
    let id = made["id"].as_str().unwrap().to_owned();

    {
        let c = a.db.lock().unwrap();
        c.execute_batch(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
             VALUES('t-unmentioned','b','p','running','k1'),
                   ('t-mentioned','b','p','running','k2');",
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin)
             VALUES('m1','b','r1','t-unmentioned','{}','new','first','user'),
                   ('m2','b','r2','t-mentioned',?1,'new','first','user')",
            [json!({"widget_context":[{"id":id}]}).to_string()],
        )
        .unwrap();

        // Direct read() without task mention and read_for_task() without mention are rejected.
        assert_eq!(read(&a, &c, "b", &id).unwrap_err().0, StatusCode::NOT_FOUND);
        assert_eq!(
            read_for_task(&a, &c, "b", "t-unmentioned", &id)
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND
        );

        // Personal bot B can read personal bot A's widget when @-mentioned in widget_context.
        let cross = read_for_task(&a, &c, "b", "t-mentioned", &id).unwrap();
        assert_eq!(cross["id"], id);
        assert_eq!(cross["owner_bot_id"], "a");
        assert_eq!(cross["owned_by_self"], false);
        assert_eq!(cross["code"], COUNTER);

        // Missing widget still returns 404.
        assert_eq!(
            read_for_task(&a, &c, "b", "t-mentioned", "missing-id")
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND
        );

        // Caller B is a special bot (cat): must NOT read personal bot A's widget.
        c.execute(
            "INSERT OR REPLACE INTO app_settings(key,value) VALUES('cat_bot','b')",
            [],
        )
        .unwrap();
        assert_eq!(
            read_for_task(&a, &c, "b", "t-mentioned", &id)
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND
        );

        // Target owner A is a special bot (cat): personal bot B must NOT read it.
        c.execute(
            "INSERT OR REPLACE INTO app_settings(key,value) VALUES('cat_bot','a')",
            [],
        )
        .unwrap();
        assert_eq!(
            read_for_task(&a, &c, "b", "t-mentioned", &id)
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND
        );
    }
}

#[tokio::test]
async fn schedule_error_surfaces_in_list_scrubs_secrets_and_clears_on_success_or_save() {
    let a = fixture();
    let broken_code = "widget({ needs: ['schedule'], schedule: { every: 300, run: () => { throw new Error('boom in schedule'); } }, view: () => empty('x') })";
    let made = save(&a, &a.db.lock().unwrap(), "a", None, "定时", broken_code).unwrap();
    let id = made["id"].as_str().unwrap().to_owned();
    let (status, _) = call(
        &a,
        "POST",
        &format!("/api/islands/{id}/approve"),
        json!({"version": made["version"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Before failure: schedule_error is absent.
    let (_, listed) = call(&a, "GET", "/api/islands", Value::Null).await;
    assert!(listed["islands"][0].get("schedule_error").is_none());

    // Failing run records schedule_error and exposes it in GET /api/islands.
    let s = stored(&a.db.lock().unwrap(), &id).unwrap();
    let mut last = HashMap::new();
    run_due(&a, &mut last, id.clone(), s).await;
    let (_, listed) = call(&a, "GET", "/api/islands", Value::Null).await;
    assert!(
        listed["islands"][0]["schedule_error"]
            .as_str()
            .is_some_and(|e| e.contains("boom in schedule")),
        "{listed}"
    );

    // Secrets in error text are scrubbed, and long errors are capped at 240 chars.
    let leaked_token = ["ghp_", "Ab5cdef0123456789abcd777"].concat();
    a.schedule_errors
        .record(&id, &format!("failed with {leaked_token}"));
    let (_, listed) = call(&a, "GET", "/api/islands", Value::Null).await;
    let err_str = listed["islands"][0]["schedule_error"].as_str().unwrap();
    assert!(!err_str.contains(&leaked_token), "{err_str}");

    // Re-saving clears schedule_error.
    let fixed_code = "widget({ needs: ['schedule'], schedule: { every: 300, run: () => keep({ ok: true }) }, view: () => empty('x') })";
    save(
        &a,
        &a.db.lock().unwrap(),
        "a",
        Some(&id),
        "定时",
        fixed_code,
    )
    .unwrap();
    let (_, listed) = call(&a, "GET", "/api/islands", Value::Null).await;
    assert!(listed["islands"][0].get("schedule_error").is_none());

    // Record again, then verify a successful scheduled run clears it.
    a.schedule_errors.record(&id, "transient error");
    let (_, listed) = call(&a, "GET", "/api/islands", Value::Null).await;
    assert_eq!(listed["islands"][0]["schedule_error"], "transient error");
    let s = stored(&a.db.lock().unwrap(), &id).unwrap();
    run_due(&a, &mut last, id.clone(), s).await;
    let (_, listed) = call(&a, "GET", "/api/islands", Value::Null).await;
    assert!(listed["islands"][0].get("schedule_error").is_none());
}

mod property_tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn widget_capability_hash_is_order_and_duplicate_invariant_and_detects_escalation(
            needs in prop::collection::vec(
                prop::sample::select(vec![
                    "schedule", "github", "gmail", "calendar", "notion", "space", "bot-read",
                ]),
                0..6,
            ),
            extra_cap in prop::sample::select(vec![
                "schedule", "github", "gmail", "calendar", "notion", "space", "bot-read", "shell-x",
            ]),
            ui_title in "[a-zA-Z0-9 _-]{1,20}",
            source_a in "[a-z0-9]{1,8}",
            source_b in "[a-z0-9]{1,8}",
            every in 60u64..86400,
        ) {
            let mut reversed = needs.clone();
            reversed.reverse();
            let mut duplicated = needs.clone();
            if let Some(&first) = needs.first() {
                duplicated.push(first);
            }

            let base = json!({
                "needs": needs,
                "sources": { "a": source_a, "b": source_b },
                "schedule": { "every": every },
            });
            let reordered = json!({
                "title": ui_title,
                "needs": reversed,
                "sources": { "b": source_b, "a": source_a },
                "schedule": { "every": every },
            });
            let duped = json!({
                "needs": duplicated,
                "sources": { "a": source_a, "b": source_b },
                "schedule": { "every": every },
            });

            let h_base = capability_hash(&base);
            prop_assert!(h_base.starts_with(CAP_HASH_PREFIX));
            prop_assert_eq!(&h_base, &capability_hash(&reordered));
            prop_assert_eq!(&h_base, &capability_hash(&duped));
            prop_assert!(is_granted(&reordered, "v1", Some(&h_base)));

            if !needs.contains(&extra_cap) {
                let mut escalated_needs = needs.clone();
                escalated_needs.push(extra_cap);
                let escalated = json!({
                    "needs": escalated_needs,
                    "sources": { "a": source_a, "b": source_b },
                    "schedule": { "every": every },
                });
                let h_escalated = capability_hash(&escalated);
                prop_assert_ne!(&h_base, &h_escalated);
                prop_assert!(!is_granted(&escalated, "v1", Some(&h_base)));
            }
        }
    }
}

#[tokio::test]
async fn manifest_validation_and_fetch_block_undeclared_secrets_and_malformed_sources() {
    // 1. `validate_manifest` rejects tampered or malformed manifests directly.
    let mut nine_sources = serde_json::Map::new();
    for i in 0..9 {
        nine_sources.insert(format!("s{i}"), json!({"get": "https://example.test/ok"}));
    }
    for bad_manifest in [
        json!({"needs": [], "sources": nine_sources}),
        json!({"needs": [], "sources": {"BadId": {"get": "https://example.test/ok"}}}),
        json!({"needs": [], "sources": {"a": {"get": "https://example.test/ok", "every": 30}}}),
        json!({"needs": [], "sources": {"a": {"get": "https://example.test/ok", "every": -5}}}),
        json!({"needs": [], "sources": {"a": {"get": "http://example.test/ok"}}}),
        json!({"needs": [], "sources": {"a": {"get": "https://example.test/ok", "post": "https://example.test/ok"}}}),
        json!({"needs": ["secret:kuro"], "sources": {"a": {"get": "https://example.test/{secret:kuro}"}}}),
        json!({"needs": ["secret:kuro"], "sources": {"a": {"post": "https://example.test/ok", "body": {"t": "{secret:kuro}"}}}}),
        json!({"needs": [], "sources": {"a": {"get": "https://example.test/ok", "headers": {"Authorization": "Bearer {secret:kuro}"}}}}),
        json!({"needs": [], "schedule": {"every": 300}, "sources": {}}),
        json!({"needs": ["schedule"], "schedule": {"every": 60}, "sources": {}}),
    ] {
        assert!(
            validate_manifest(&bad_manifest).is_err(),
            "expected validate_manifest to reject {bad_manifest}"
        );
    }

    // An address no client can use is refused when saved.
    for url in ["https://a.test:99999/", "https://a^b/x", "https://[::1/x"] {
        assert!(
            validate_manifest(&json!({"needs": [], "sources": {"a": {"get": url}}})).is_err(),
            "{url}"
        );
    }

    // Valid manifest passes.
    assert!(validate_manifest(&json!({
        "needs": ["secret:kuro", "schedule"],
        "schedule": {"every": 300},
        "sources": {
            "a": {
                "post": "https://example.test/ok",
                "headers": {"Authorization": "Bearer {secret:kuro}"},
                "every": 60
            }
        }
    }))
    .is_ok());

    // 2. `fetch()` refuses `{secret:name}` when `manifest["needs"]` omits `"secret:name"`,
    //    even if a secret value with that name exists in the connector store.
    let a = fixture();
    a.connectors
        .store
        .update(&secret_key("island-1"), |entry| {
            entry
                .fields
                .insert("kuro".into(), "stored-secret-val".into());
        })
        .unwrap();
    let source = json!({
        "get": "https://127.0.0.1:9/waves",
        "headers": { "Authorization": "Bearer {secret:kuro}" }
    });
    let err = fetch(&a, "a", "island-1", &source, &json!({"needs": []}))
        .await
        .unwrap_err();
    assert_eq!(err.0, StatusCode::FORBIDDEN);
    assert_eq!(err.1, "找不到这个密钥");
}

#[tokio::test]
async fn shared_mode_own_read_and_write_isolate_host_paths_private_threads_and_cross_bot_resources()
{
    struct SharedHooks;
    impl crate::hooks::PolicyHooks for SharedHooks {
        fn shared(&self, _a: &App) -> bool {
            true
        }
    }
    impl crate::hooks::ServerHooks for SharedHooks {
        fn lifecycle(&self) -> &dyn crate::hooks::LifecycleHooks {
            &crate::hooks::NoopServerHooks
        }
        fn enrichment(&self) -> &dyn crate::hooks::EnrichmentHooks {
            &crate::hooks::NoopServerHooks
        }
        fn policy(&self) -> &dyn crate::hooks::PolicyHooks {
            self
        }
        fn execution(&self) -> &dyn crate::hooks::ExecutionHooks {
            &crate::hooks::NoopServerHooks
        }
        fn vault(&self) -> &dyn crate::hooks::VaultHooks {
            &crate::hooks::NoopServerHooks
        }
        fn fork_fresh(&self) -> std::sync::Arc<dyn crate::hooks::ServerHooks> {
            std::sync::Arc::new(SharedHooks)
        }
    }

    let mut a = fixture();
    a.hooks = std::sync::Arc::new(SharedHooks);
    {
        let c = a.db.lock().unwrap();
        c.execute_batch(
            "INSERT INTO bot_threads(id,bot_id) VALUES
                ('main','a'),
                ('u-alice-a','a'),
                ('u-bob-a','a');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES
                ('t-a-pub','a','pub','completed','k1'),
                ('t-a-priv','a','priv','completed','k2'),
                ('t-b','b','other','completed','k3');
             INSERT INTO thread_tasks(task_id,thread_id) VALUES
                ('t-a-pub','main'),
                ('t-a-priv','u-alice-a');
             INSERT INTO routines(id,bot_id,name,schedule,prompt,enabled,next_run_at) VALUES
                ('r-a','a','r-a','0 * * * *','ping',1,9999999999),
                ('r-b','b','r-b','0 * * * *','ping',1,9999999999);",
        )
        .unwrap();
    }

    // 1. All host-wide READS, cross-bot paths, private u-* threads, and u-* task events are denied.
    for blocked in [
        "/islands",
        "/settings",
        "/computers",
        "/usage",
        "/usage/limits",
        "/providers",
        "/readiness",
        "/bots",
        "/bots/overview",
        "/bot-groups",
        "/memory",
        "/actions/waiting",
        "/search?q=secret",
        "/bots/b",
        "/bots/b/chat",
        "/bots/a/chat?thread=u-alice-a",
        "/bots/a/chat?thread=%75-alice-a",
        "/bots/a/chat?thread=main&thread=u-alice-a",
        "/tasks/t-b/events",
        "/tasks/t-a-priv/events",
        "/routines/r-b/runs",
    ] {
        let err = own::read(&a, "a", blocked).await.unwrap_err();
        assert_eq!(
            err.0,
            StatusCode::FORBIDDEN,
            "expected 403 for {blocked}: {err:?}"
        );
    }

    // 2. Allowed shared bot reads succeed and strip all `u-*` private threads from `threads`.
    for allowed_chat in ["/bots/a/chat", "/bots/a/chat?thread=main"] {
        let chat = own::read(&a, "a", allowed_chat).await.unwrap();
        let ids: Vec<&str> = chat["threads"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["id"].as_str())
            .collect();
        assert_eq!(
            ids,
            vec!["main"],
            "{allowed_chat} leaked private tabs: {chat}"
        );
        assert!(chat["threads"][0].get("owner").is_none());
    }
    assert!(own::read(&a, "a", "/tasks/t-a-pub/events").await.is_ok());
    assert!(own::read(&a, "a", "/routines/r-a/runs").await.is_ok());

    // 3. `own::write` enforces user header, blocks PATCH /settings, u-* message threads,
    //    and cross-bot tasks/routines.
    let mut member_headers = HeaderMap::new();
    member_headers.insert("x-genmubot-team-user", "alice".parse().unwrap());

    let missing_user = own::write(
        &a,
        "a",
        &HeaderMap::new(),
        &connectors::Request {
            connector: own::CONNECTOR.into(),
            method: "POST".into(),
            path: "/bots/a/messages".into(),
            query: Default::default(),
            body: Some(json!({"content":"hi","request_id":"req-1"})),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(missing_user.0, StatusCode::FORBIDDEN);

    for (method, path, body) in [
        ("PATCH", "/settings", Some(json!({"currency": "USD"}))),
        (
            "POST",
            "/bots/a/messages",
            Some(json!({"content":"hi","request_id":"req-2","thread":"u-bob-a"})),
        ),
        (
            "POST",
            "/bots/b/messages",
            Some(json!({"content":"hi","request_id":"req-3"})),
        ),
        ("POST", "/tasks/t-b/stop", Some(json!({}))),
        ("POST", "/tasks/t-a-priv/stop", Some(json!({}))),
        ("PATCH", "/routines/r-b", Some(json!({"enabled": false}))),
        ("POST", "/routines/r-b/run", Some(json!({}))),
    ] {
        let err = own::write(
            &a,
            "a",
            &member_headers,
            &connectors::Request {
                connector: own::CONNECTOR.into(),
                method: method.into(),
                path: path.into(),
                query: Default::default(),
                body,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.0,
            StatusCode::FORBIDDEN,
            "expected 403 for {method} {path}: {err:?}"
        );
    }

    // Own-bot non-private write actions remain permitted.
    assert!(own::write(
        &a,
        "a",
        &member_headers,
        &connectors::Request {
            connector: own::CONNECTOR.into(),
            method: "PATCH".into(),
            path: "/routines/r-a".into(),
            query: Default::default(),
            body: Some(json!({"enabled": false})),
        },
    )
    .await
    .is_ok());
    assert!(own::write(
        &a,
        "a",
        &member_headers,
        &connectors::Request {
            connector: own::CONNECTOR.into(),
            method: "POST".into(),
            path: "/tasks/t-a-pub/stop".into(),
            query: Default::default(),
            body: Some(json!({})),
        },
    )
    .await
    .is_ok());
}

#[tokio::test]
async fn shared_mode_own_read_must_not_leak_private_thread_grants_or_attachments() {
    struct SharedHooks;
    impl crate::hooks::PolicyHooks for SharedHooks {
        fn shared(&self, _a: &App) -> bool {
            true
        }
    }
    impl crate::hooks::ServerHooks for SharedHooks {
        fn lifecycle(&self) -> &dyn crate::hooks::LifecycleHooks {
            &crate::hooks::NoopServerHooks
        }
        fn enrichment(&self) -> &dyn crate::hooks::EnrichmentHooks {
            &crate::hooks::NoopServerHooks
        }
        fn policy(&self) -> &dyn crate::hooks::PolicyHooks {
            self
        }
        fn execution(&self) -> &dyn crate::hooks::ExecutionHooks {
            &crate::hooks::NoopServerHooks
        }
        fn vault(&self) -> &dyn crate::hooks::VaultHooks {
            &crate::hooks::NoopServerHooks
        }
        fn fork_fresh(&self) -> std::sync::Arc<dyn crate::hooks::ServerHooks> {
            std::sync::Arc::new(SharedHooks)
        }
    }

    let mut a = fixture();
    a.hooks = std::sync::Arc::new(SharedHooks);
    {
        let c = a.db.lock().unwrap();
        c.execute_batch(
            "INSERT INTO bot_threads(id,bot_id) VALUES('main','a'),('u-alice-a','a');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES
                ('t-a-priv','a','priv','completed','k2');
             INSERT INTO thread_tasks(task_id,thread_id) VALUES('t-a-priv','u-alice-a');
             INSERT INTO connector_grants(bot_id,connector,tool,mark) VALUES
                ('a','github@u-alice-a','create_issue','always');
             INSERT INTO attachments(id,bot_id,filename,content,size_bytes,sha256,status,stored_path) VALUES
                ('att-priv','a','alice-secret.pdf',X'25504446',4,'00','sent','/tmp/alice-secret.pdf');
             INSERT INTO task_attachments(task_id,attachment_id,position) VALUES ('t-a-priv','att-priv',0);",
        )
        .unwrap();
    }

    // 1. `/bots/a` must strip private `thread_grants` (and member `computer_grants`) in shared widget mode.
    let detail = own::read(&a, "a", "/bots/a").await.unwrap();
    assert_eq!(
        detail["bot"]["thread_grants"],
        json!([]),
        "/bots/a leaked private u-* thread_grants: {detail}"
    );

    // 2. `/bots/a/attachments` must not expose attachments from members' private `u-*` threads.
    let attachments = own::read(&a, "a", "/bots/a/attachments").await;
    if let Ok(reply) = &attachments {
        assert_eq!(
            reply["attachments"],
            json!([]),
            "/bots/a/attachments leaked private u-* attachments: {reply}"
        );
    }
}

#[tokio::test]
async fn cached_own_router_reuses_routes_reflects_mutations_and_rebuilds_when_hooks_change() {
    struct SharedHooks;
    impl crate::hooks::PolicyHooks for SharedHooks {
        fn shared(&self, _a: &App) -> bool {
            true
        }
    }
    impl crate::hooks::ServerHooks for SharedHooks {
        fn lifecycle(&self) -> &dyn crate::hooks::LifecycleHooks {
            &crate::hooks::NoopServerHooks
        }
        fn enrichment(&self) -> &dyn crate::hooks::EnrichmentHooks {
            &crate::hooks::NoopServerHooks
        }
        fn policy(&self) -> &dyn crate::hooks::PolicyHooks {
            self
        }
        fn execution(&self) -> &dyn crate::hooks::ExecutionHooks {
            &crate::hooks::NoopServerHooks
        }
        fn vault(&self) -> &dyn crate::hooks::VaultHooks {
            &crate::hooks::NoopServerHooks
        }
        fn fork_fresh(&self) -> std::sync::Arc<dyn crate::hooks::ServerHooks> {
            std::sync::Arc::new(SharedHooks)
        }
    }

    let mut a = fixture();
    // Repeated reads and writes hit the cached router and still observe live DB mutations.
    for currency in ["JPY", "USD", "CNY", "JPY"] {
        let updated = own::write(
            &a,
            "a",
            &HeaderMap::new(),
            &connectors::Request {
                connector: own::CONNECTOR.into(),
                method: "PATCH".into(),
                path: "/settings".into(),
                query: Default::default(),
                body: Some(json!({"currency": currency})),
            },
        )
        .await
        .unwrap();
        assert_eq!(updated["currency"], currency);
        let read = own::read(&a, "a", "/settings").await.unwrap();
        assert_eq!(read["currency"], currency);
    }

    // Replacing hooks invalidates the router cache and enforces shared-mode isolation immediately.
    a.hooks = std::sync::Arc::new(SharedHooks);
    let err = own::read(&a, "a", "/settings").await.unwrap_err();
    assert_eq!(err.0, StatusCode::FORBIDDEN);
    assert!(own::read(&a, "a", "/bots/a").await.is_ok());
    assert_eq!(
        own::read(&a, "a", "/bots/b").await.unwrap_err().0,
        StatusCode::FORBIDDEN
    );

    // Zero-source try_out succeeds via single-load path and produces the expected outline.
    let report = try_out(&a, "a", "快速", COUNTER).await.unwrap();
    assert!(
        report["preview"].as_str().unwrap().contains("card · 0"),
        "{report}"
    );
}

#[tokio::test]
async fn a_schedule_never_overwrites_what_changed_while_it_ran() {
    let a = fixture();
    let code = "widget({ needs: ['schedule'], schedule: { every: 300, run: ({ kept }) => keep({ seen: kept }) }, view: () => empty('x') })";
    let made = save(&a, &a.db.lock().unwrap(), "a", None, "清单", code).unwrap();
    let id = made["id"].as_str().unwrap().to_owned();
    let kept = || read(&a, &a.db.lock().unwrap(), "a", &id).unwrap()["data"].clone();
    // The owner ticks something after the run read the widget and before it writes.
    let s = stored(&a.db.lock().unwrap(), &id).unwrap();
    update_kept(&a, &a.db.lock().unwrap(), &id, None, r#"{"done":true}"#).unwrap();
    assert!(matches!(
        run_schedule(&a, &id, s).await,
        Ok(ScheduleOutcome::Deferred)
    ));
    assert_eq!(kept(), json!({"done": true}));
    // A new program's data is not for the old one to write either.
    let s = stored(&a.db.lock().unwrap(), &id).unwrap();
    let newer = code.replace("empty('x')", "empty('y')");
    save(&a, &a.db.lock().unwrap(), "a", Some(&id), "清单", &newer).unwrap();
    assert!(matches!(
        run_schedule(&a, &id, s).await,
        Ok(ScheduleOutcome::Deferred)
    ));
    assert_eq!(kept(), json!({"done": true}));
    // Its next run starts from what was saved.
    let s = stored(&a.db.lock().unwrap(), &id).unwrap();
    run_schedule(&a, &id, s).await.unwrap();
    assert_eq!(kept(), json!({"seen": {"done": true}}));
}

#[tokio::test]
async fn a_secret_that_reads_like_a_placeholder_is_sent_as_it_is() {
    let a = fixture();
    a.connectors
        .store
        .update(&secret_key("fixture"), |e| {
            e.fields.insert("kuro".into(), "{secret:kuro}".into());
        })
        .unwrap();
    let (url, seen) =
        http_source("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".into())
            .await;
    let source = json!({"get": url, "headers": {"token": "{secret:kuro} {secret:kuro}"}});
    let manifest = json!({"needs": ["secret:kuro"]});
    // On a thread of its own: without the fix it never comes back.
    let (done, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let fetched = runtime.block_on(fetch(&a, "a", "fixture", &source, &manifest));
        done.send(fetched.is_ok()).unwrap();
    });
    let answer = tokio::task::spawn_blocking(move || {
        answer.recv_timeout(std::time::Duration::from_secs(10))
    });
    assert_eq!(answer.await.unwrap(), Ok(true));
    assert!(seen
        .await
        .unwrap()
        .contains("token: {secret:kuro} {secret:kuro}"));
}
