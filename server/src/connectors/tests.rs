use super::oauth::{apple_jwt, EXPIRED, GITHUB_AUTHORIZE_URL};
use super::requests::{check_path, pick, RESPONSE_LIMIT};
use super::*;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
fn hub() -> Hub {
    Hub::new(Store::memory())
}
fn req(connector: &str, method: &str, path: &str, body: Option<Value>) -> Request {
    Request {
        connector: connector.into(),
        method: method.into(),
        path: path.into(),
        query: BTreeMap::new(),
        body,
    }
}
/// Serves canned answers on loopback and hands back each raw request it received.
/// `{base}` in an answer becomes the server's own address.
pub(super) async fn mock(
    hub: &Hub,
    answers: Vec<(&'static str, String)>,
) -> tokio::sync::mpsc::UnboundedReceiver<String> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    *hub.test_base.lock().unwrap() = Some(base.clone());
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        for (status, body) in answers {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 8192];
            let n = stream.read(&mut request).await.unwrap();
            let _ = tx.send(String::from_utf8_lossy(&request[..n]).into_owned());
            let body = body.replace("{base}", &base);
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
        }
    });
    rx
}
fn signed_in(hub: &Hub, vault: &str) {
    hub.store
        .update(vault, |e| {
            e.fields
                .insert("access_token".into(), "secret-value".into());
            e.fields.insert("expires_at".into(), "0".into());
        })
        .unwrap();
}

#[tokio::test]
async fn widget_sources_unwrap_real_connector_replies_and_reject_http_errors_or_truncation() {
    let a = crate::solo_app();
    for (status, body, expected) in [
        (
            "200 OK",
            r#"{"items":[{"title":"Fixture PR"}]}"#.into(),
            Ok(json!({"items":[{"title":"Fixture PR"}]})),
        ),
        (
            "200 OK",
            "plain response".into(),
            Ok(json!("plain response")),
        ),
        (
            "401 Unauthorized",
            r#"{"message":"expired"}"#.into(),
            Err("HTTP 401"),
        ),
        (
            "404 Not Found",
            r#"{"message":"missing"}"#.into(),
            Err("HTTP 404"),
        ),
        (
            "200 OK",
            "x".repeat(RESPONSE_LIMIT + 1),
            Err("连接器的回复被截断了"),
        ),
    ] {
        let hub = hub();
        signed_in(&hub, "github");
        let mut seen = mock(&hub, vec![(status, body)]).await;
        let c = crate::Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('fixture','Fixture','codex','/tmp')",
            [],
        )
        .unwrap();
        let made = crate::islands::save(&a,
            &c,
            "fixture",
            None,
            "看板",
            "widget({sources: {prs: {connector: 'github', get: '/search/issues?q=is:open'}}, view: ({data}) => text(data.prs?.items?.length ?? 0)})",
        )
        .unwrap();
        let mut a = crate::app(c);
        a.connectors = std::sync::Arc::new(hub);
        let id = made["id"].as_str().unwrap().to_owned();
        let result = crate::islands::source_route(
            axum::extract::State(a),
            axum::extract::Path((id, "prs".into())),
            axum::http::HeaderMap::new(),
            axum::Json(serde_json::from_value(json!({"version":made["version"]})).unwrap()),
        )
        .await;
        match expected {
            Ok(data) => assert_eq!(result.unwrap().0, json!({"data":data})),
            Err(message) => assert_eq!(result.unwrap_err().1, message),
        }
        let request = seen.recv().await.unwrap();
        assert!(request.starts_with("GET /search/issues?q=is%3Aopen "));
    }
}
#[tokio::test]
async fn a_widget_reaches_only_the_connectors_its_bot_was_given() {
    let a = crate::solo_app();
    use axum::{extract::Path, extract::State, http::StatusCode, Json};
    let hub = hub();
    signed_in(&hub, "github");
    let mut seen = mock(
        &hub,
        vec![
            ("200 OK", r#"{"login":"fixture"}"#.into()),
            ("201 Created", "{}".into()),
        ],
    )
    .await;
    let c = crate::Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('fixture','Fixture','codex','/tmp');
         INSERT INTO bot_metadata(bot_id,connectors) VALUES('fixture','[]');",
    )
    .unwrap();
    let made = crate::islands::save(&a,
        &c,
        "fixture",
        None,
        "看板",
        "widget({sources: {me: {connector: 'github', get: '/user'}}, view: ({data}) => text(data.me?.login ?? '')})",
    )
    .unwrap();
    let mut a = crate::app(c);
    a.connectors = std::sync::Arc::new(hub);
    let id = made["id"].as_str().unwrap().to_owned();
    let source = || {
        crate::islands::source_route(
            State(a.clone()),
            Path((id.clone(), "me".into())),
            axum::http::HeaderMap::new(),
            Json(serde_json::from_value(json!({"version":made["version"]})).unwrap()),
        )
    };
    let write = || {
        crate::islands::request(
            State(a.clone()),
            Path(id.clone()),
            axum::http::HeaderMap::new(),
            Json(req("github", "POST", "/user/repos", Some(json!({})))),
        )
    };
    // A Bot with no connectors: its widget reads and writes nothing, and nothing is sent.
    for refused in [source().await.unwrap_err(), write().await.unwrap_err()] {
        assert_eq!(refused.0, StatusCode::FORBIDDEN);
        assert_eq!(refused.1, "This bot has not been given that connector");
    }
    assert!(seen.try_recv().is_err());
    // The owner turns GitHub on for the Bot: the same widget works.
    a.db.lock()
        .unwrap()
        .execute(
            r#"UPDATE bot_metadata SET connectors='["github"]' WHERE bot_id='fixture'"#,
            [],
        )
        .unwrap();
    assert_eq!(
        source().await.unwrap().0,
        json!({"data":{"login":"fixture"}})
    );
    assert!(seen.recv().await.unwrap().starts_with("GET /user "));
    assert_eq!(write().await.unwrap().0["reply"]["status"], 201);
}
#[tokio::test]
async fn a_source_version_mismatch_prevents_fetching_the_new_private_connector() {
    use tower::ServiceExt;

    async fn call_source(a: &crate::App, id: &str, body: Value) -> (axum::http::StatusCode, Value) {
        let request = axum::http::Request::builder()
            .method("POST")
            .uri(format!("/api/islands/{id}/sources/x"))
            .header("host", format!("localhost:{}", crate::port()))
            .header("content-type", "application/json")
            .header("x-csrf-token", &a.csrf)
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let response = crate::router(a.clone()).oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    let a = crate::solo_app();
    let hub = hub();
    signed_in(&hub, "github");
    let mut seen = mock(
        &hub,
        vec![("200 OK", r#"{"private":"synthetic-private"}"#.into())],
    )
    .await;
    let c = crate::Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('fixture','Fixture','codex','/tmp')",
        [],
    )
    .unwrap();
    let old = crate::islands::save(
        &a,
        &c,
        "fixture",
        None,
        "看板",
        "widget({sources:{x:{get:'https://public.example.test/value'}},view:()=>text('public')})",
    )
    .unwrap();
    let id = old["id"].as_str().unwrap();
    let current = crate::islands::save(
        &a,
        &c,
        "fixture",
        Some(id),
        "看板",
        "widget({sources:{x:{connector:'github',get:'/user'}},view:()=>text('private')})",
    )
    .unwrap();
    assert_ne!(old["version"], current["version"]);
    let mut a = crate::app(c);
    a.connectors = std::sync::Arc::new(hub);

    let (status, _) = call_source(&a, id, json!({})).await;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    let (status, reply) = call_source(&a, id, json!({"version":old["version"]})).await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT);
    assert_eq!(reply["error"], "挂件版本变了");
    assert!(!reply.to_string().contains("synthetic-private"));
    assert!(matches!(
        seen.try_recv(),
        Err(tokio::sync::mpsc::error::TryRecvError::Empty)
    ));

    // Only the current version reaches the real connector HTTP adapter and gets its data.
    let (status, reply) = call_source(&a, id, json!({"version":current["version"]})).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(reply, json!({"data":{"private":"synthetic-private"}}));
    assert!(seen.recv().await.unwrap().starts_with("GET /user "));
}

fn state_of(url: &str) -> String {
    reqwest::Url::parse(url)
        .unwrap()
        .query_pairs()
        .find(|(key, _)| key == "state")
        .unwrap()
        .1
        .into_owned()
}
#[test]
fn paths_cannot_leave_the_fixed_api() {
    let github = builtin("github").unwrap();
    check_path(github, "/repos/a/b/issues").unwrap();
    for path in [
        "repos",
        "//evil.test/x",
        "/repos/../user",
        "/a\\b",
        "/a?x=1",
        "/a#b",
        "/a/%2e%2e/b",
        "/a%2Fb",
        "/a\nb",
    ] {
        assert!(check_path(github, path).is_err(), "{path}");
    }
    assert!(check_path(builtin("apple").unwrap(), "/users/me").is_err());
    assert!(check_path(builtin("apple").unwrap(), "/v1/apps").is_ok());
    let range = format!("{}...{}", "a".repeat(40), "b".repeat(40));
    assert!(check_path(github, &format!("/repos/a/b/compare/{range}")).is_ok());
    assert!(check_path(github, &format!("/repos/a/../compare/{range}")).is_err());
    assert!(check_path(github, &format!("/repos/a/b/compare/{range}/../issues")).is_err());
}
#[test]
fn writes_are_everything_not_known_to_be_a_read() {
    let hub = Hub::new(Store::memory());
    let read = |c, m, p, b| hub.classify(&req(c, m, p, b)).unwrap();
    assert!(read("github", "GET", "/user", None));
    assert!(!read("github", "POST", "/repos/a/b/issues", None));
    assert!(!read("github", "DELETE", "/repos/a/b", None));
    assert!(read(
        "github",
        "POST",
        "/graphql",
        Some(json!({"query":"query { viewer { login } }"}))
    ));
    assert!(!read(
        "github",
        "POST",
        "/graphql",
        Some(json!({"query":"Mutation { addStar }"}))
    ));
    assert!(!read("github", "POST", "/graphql", None));
    assert!(read("calendar", "POST", "/freeBusy", None));
    assert!(!read("gmail", "POST", "/users/me/messages/send", None));
    assert!(read("mail", "GET", "/inbox/messages/7", None));
    assert!(read("mail", "HEAD", "/inbox/messages/7", None));
    assert!(!read(
        "mail",
        "POST",
        "/inbox/messages/7/attachments/0/save",
        None
    ));
    assert!(hub
        .classify(&req("github", "TRACE", "/user", None))
        .is_err());
    assert!(hub
        .classify(&req("1password", "POST", "/vaults", None))
        .is_err());
    assert!(hub.classify(&req("unknown", "GET", "/", None)).is_err());
}
#[test]
fn slack_rpc_writes_need_approval_even_with_get_or_head() {
    let hub = Hub::new(Store::memory());
    for method in ["GET", "HEAD", "POST"] {
        for path in [
            "/chat.postMessage",
            "/chat.delete",
            "/conversations.create",
            "/users.profile.set",
            "/new.unknownMethod",
        ] {
            assert!(
                !hub.classify(&req("slack", method, path, None)).unwrap(),
                "{method} {path}"
            );
        }
        for path in [
            "/auth.test",
            "/conversations.info",
            "/conversations.history",
            "/conversations.list",
            "/conversations.replies",
            "/conversations.members",
            "/users.info",
            "/users.list",
            "/search.all",
            "/search.messages",
            "/search.files",
        ] {
            assert!(
                hub.classify(&req("slack", method, path, None)).unwrap(),
                "{method} {path}"
            );
        }
    }
}
#[tokio::test]
async fn mcp_errors_redact_the_access_token() {
    let a = crate::solo_app();
    let hub = hub();
    signed_in(&hub, "notion");
    mock(&hub, vec![
        (MCP_HELLO.0, rpc(1, json!({}))),
        ("202 Accepted", String::new()),
        ("200 OK", json!({"jsonrpc":"2.0","id":2,"error":{"code":-1,"message":"refused secret-value"}}).to_string()),
    ]).await;
    let error = hub
        .mcp(&a, builtin("notion").unwrap(), "tools/list", json!({}))
        .await
        .unwrap_err();
    assert!(!error.contains("secret-value"));
    assert!(error.contains("[REDACTED]"));
}
#[tokio::test]
async fn a_long_tool_reply_is_cut_for_bots_but_whole_for_cards() {
    let a = crate::solo_app();
    let hub = hub();
    signed_in(&hub, "notion");
    let long = "长".repeat(RESPONSE_LIMIT / 2);
    let reply = rpc(2, json!({"content":[{"type":"text","text":long}]}));
    let answers = vec![
        (MCP_HELLO.0, rpc(1, json!({}))),
        ("202 Accepted", String::new()),
        ("200 OK", reply.clone()),
        ("200 OK", reply),
    ];
    mock(&hub, answers).await;
    let fetch = req(
        "notion",
        "TOOL",
        "/notion-fetch",
        Some(json!({"id":"page"})),
    );
    assert_eq!(hub.request(&a, &fetch).await.unwrap()["truncated"], true);
    let whole = hub.call_tool(&a, &fetch).await.unwrap();
    assert_eq!(whole["content"][0]["text"], long);
}
#[tokio::test]
async fn a_broken_or_repeating_second_page_never_becomes_the_catalog() {
    for page in [
        json!({}),
        json!({"tools":{}}),
        json!({"tools":[{}]}),
        json!({"tools":[],"nextCursor":"again"}),
        json!({"tools":[],"nextCursor":7}),
    ] {
        let a = crate::solo_app();
        let hub = hub();
        signed_in(&hub, "notion");
        let first = json!({"tools":[{"name":"first"}],"nextCursor":"again"});
        let answers = vec![
            (MCP_HELLO.0, rpc(1, json!({}))),
            ("202 Accepted", String::new()),
            ("200 OK", rpc(2, first)),
            ("200 OK", rpc(3, page)),
        ];
        mock(&hub, answers).await;
        assert!(hub
            .list_tools(&a, builtin("notion").unwrap())
            .await
            .is_err());
        assert!(hub.tools.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn bounded_catalog_pages_and_definition_fragments_round_trip() {
    let a = crate::solo_app();
    let hub = hub();
    let mut tools: Vec<_> = (0..520)
        .map(|i| json!({"name":format!("tool{i}"),"description":"日本語".repeat(35)}))
        .collect();
    tools[200]["inputSchema"] = json!({"description":"漢字🚀\\\"".repeat(6100)});
    hub.tools.lock().unwrap().insert(
        "futu",
        (
            tools.clone().into(),
            Instant::now() + Duration::from_secs(60),
        ),
    );
    for wanted in [
        Value::Null,
        json!(["tool200"]),
        json!(tools.iter().map(|t| &t["name"]).collect::<Vec<_>>()),
    ] {
        let mut cursor = Value::Null;
        let mut names = Vec::new();
        let mut fragment = String::new();
        for _ in 0..50 {
            let page = hub
                .tools_for_bot_page(&a, "futu", &wanted, &cursor)
                .await
                .unwrap();
            assert!(page.to_string().len() <= 32 * 1024);
            if let Some(part) = page["definition_fragment"].as_str() {
                fragment.push_str(part);
                if let Ok(whole) = serde_json::from_str::<Value>(&fragment) {
                    assert_eq!(whole, tools[200]);
                    names.push(whole["name"].clone());
                    fragment.clear();
                }
            }
            names.extend(
                page["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|t| t["name"].clone()),
            );
            cursor = page["next_cursor"].clone();
            if cursor.is_null() {
                break;
            }
        }
        assert!(fragment.is_empty() && cursor.is_null());
        let expected: Vec<_> = tools
            .iter()
            .filter(|t| {
                wanted
                    .as_array()
                    .is_none_or(|list| list.contains(&t["name"]))
            })
            .map(|t| t["name"].clone())
            .collect();
        assert_eq!(names, expected);
    }
    for cursor in [json!(false), json!("bad"), json!("999:0"), json!("0:99999")] {
        assert!(hub
            .tools_for_bot_page(&a, "futu", &Value::Null, &cursor)
            .await
            .is_err());
    }
}

#[tokio::test]
async fn tool_pagination_cannot_cache_an_incomplete_catalog() {
    let a = crate::solo_app();
    let hub = hub();
    signed_in(&hub, "notion");
    let mut answers = vec![
        (MCP_HELLO.0, rpc(1, json!({}))),
        ("202 Accepted", String::new()),
    ];
    answers.extend((0..10).map(|page| {
        let next = format!("page-{}", page + 1);
        let tools = json!([{"name":format!("tool-{page}")}]);
        (
            "200 OK",
            rpc(2 + page, json!({"tools":tools,"nextCursor":next})),
        )
    }));
    mock(&hub, answers).await;
    let error = hub
        .list_tools(&a, builtin("notion").unwrap())
        .await
        .unwrap_err();
    assert!(error.contains("pagination"), "{error}");
    assert!(hub.tools.lock().unwrap().is_empty());
}
#[test]
fn catalog_never_contains_values_or_claims_unverified_connections() {
    let a = crate::solo_app();
    let hub = hub();
    assert_eq!(hub.catalog(&a).as_array().unwrap().len(), CONNECTORS.len());
    let values = json!({"issuer_id":"i","key_id":"k","private_key":"secret-value"});
    hub.save("apple", values.as_object().unwrap()).unwrap();
    let catalog = hub.catalog(&a);
    assert!(!catalog.to_string().contains("secret-value"));
    let apple = &catalog[7];
    assert_eq!(apple["status"], "configured_unverified");
    assert_eq!(apple["fields"][2]["filled"], true);
    assert!(hub.for_bot(&a, None).is_empty());
    let unknown = json!({"url":"https://evil.test"});
    assert!(hub.save("apple", unknown.as_object().unwrap()).is_err());
}
#[test]
fn a_vendors_own_steps_open_its_page_and_read_in_every_language() {
    let a = crate::solo_app();
    let catalog = hub().catalog(&a);
    let stepped: Vec<_> = catalog
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["steps"].as_array().is_some_and(|steps| !steps.is_empty()))
        .collect();
    assert!(stepped.iter().any(|c| c["id"] == "meta_ads"));
    assert!(stepped.iter().any(|c| c["id"] == "x_ads"));
    for language in ["ja", "en"] {
        let words: Value = serde_json::from_str(match language {
            "ja" => include_str!("../../../shared/locales/ja.json"),
            _ => include_str!("../../../shared/locales/en.json"),
        })
        .unwrap();
        for c in &stepped {
            // The first step is the button that opens `help`, so there has to be a page.
            assert!(matches!(c["auth"].as_str(), Some("token" | "mcp")));
            assert!(c["help"].as_str().unwrap().starts_with("https://"));
            for step in c["steps"].as_array().unwrap() {
                let step = step.as_str().unwrap();
                assert!(
                    words["server"][step].is_string(),
                    "{language} has no {step}"
                );
            }
        }
    }
}
#[tokio::test]
async fn verify_needs_a_real_answer_and_disconnecting_clears_it() {
    let a = crate::solo_app();
    let hub = hub();
    signed_in(&hub, "github");
    let mut seen = mock(
        &hub,
        vec![
            ("401 Unauthorized", "bad secret-value".to_string()),
            ("200 OK", r#"{"login":"owner"}"#.to_string()),
        ],
    )
    .await;
    let failed = hub.verify(&a, "github").await.unwrap();
    assert_eq!(failed["status"], "configured_unverified");
    assert_eq!(failed["error"], "连接授权已过期，请重新连接这个应用。");
    assert!(!failed.to_string().contains("secret-value"));
    let passed = hub.verify(&a, "github").await.unwrap();
    assert_eq!(passed["status"], "connected");
    assert_eq!(passed["account"], "owner");
    let head = seen.recv().await.unwrap();
    assert!(head.contains("authorization: Bearer secret-value"));
    assert!(head.contains("x-github-api-version"));
    assert_eq!(hub.for_bot(&a, None).len(), 1);
    assert!(hub.for_bot(&a, Some(&["notion".to_string()])).is_empty());
    hub.disconnect("github").unwrap();
    assert_eq!(hub.catalog(&a)[0]["status"], "disconnected");
}

#[tokio::test]
async fn google_ads_verifies_a_real_account_and_sends_the_manager_header() {
    let a = crate::solo_app();
    let hub = hub();
    signed_in(&hub, "google_ads");
    hub.store
        .update("google_ads", |entry| {
            entry.fields.insert("scope".into(), c("google_ads").into());
        })
        .unwrap();
    let mut seen = mock(
        &hub,
        vec![
            ("200 OK", "{}".into()),
            (
                "200 OK",
                r#"{"resourceNames":["customers/1234567890"]}"#.into(),
            ),
            ("200 OK", r#"{"results":[]}"#.into()),
        ],
    )
    .await;
    let missing = hub.verify(&a, "google_ads").await.unwrap();
    assert_eq!(missing["status"], "configured_unverified");
    assert!(!hub
        .for_bot(&a, None)
        .iter()
        .any(|entry| entry["id"] == "google_ads"));
    let verified = hub.verify(&a, "google_ads").await.unwrap();
    assert_eq!(verified["status"], "connected");
    assert_eq!(verified["account"], "customers/1234567890");

    let mut search = req(
        "google_ads",
        "POST",
        "/customers/9876543210/googleAds:search",
        Some(json!({"query":"SELECT campaign.id FROM campaign"})),
    );
    search
        .query
        .insert("login_customer_id".into(), json!("123-456-7890"));
    assert!(hub.is_read(&a, &search).await.unwrap());
    assert_eq!(hub.request(&a, &search).await.unwrap()["status"], 200);
    for _ in 0..2 {
        assert!(seen
            .recv()
            .await
            .unwrap()
            .starts_with("GET /customers:listAccessibleCustomers "));
    }
    let sent = seen.recv().await.unwrap().to_ascii_lowercase();
    assert!(sent.starts_with("post /customers/9876543210/googleads:search "));
    assert!(sent.contains("login-customer-id: 1234567890\r\n"));
    assert!(!sent.contains("developer-token"));
    assert!(sent.contains("authorization: bearer secret-value"));
    search
        .query
        .insert("login_customer_id".into(), json!("invalid"));
    assert!(hub
        .request(&a, &search)
        .await
        .unwrap_err()
        .contains("10 位数字"));
}

#[test]
fn google_ads_search_is_read_only_and_mutations_are_writes() {
    let hub = hub();
    for (path, read) in [
        ("/customers/9876543210/googleAds:search", true),
        ("/customers/9876543210/googleAds:searchStream", true),
        ("/googleAdsFields:search", true),
        ("/customers/9876543210/googleAds:mutate", false),
        ("/customers/9876543210/campaigns:mutate", false),
        ("/customers/9876543210/campaignBudgets:mutate", false),
    ] {
        assert_eq!(
            hub.classify(&req("google_ads", "POST", path, None)),
            Ok(read)
        );
    }
}
#[tokio::test]
async fn responses_are_redacted_capped_and_never_followed() {
    let a = crate::solo_app();
    let hub = hub();
    signed_in(&hub, "github");
    mock(
        &hub,
        vec![
            ("200 OK", r#"{"echo":"secret-value"}"#.to_string()),
            ("200 OK", "x".repeat(RESPONSE_LIMIT + 10)),
            ("302 Found", String::new()),
        ],
    )
    .await;
    let echoed = hub
        .request(&a, &req("github", "GET", "/a", None))
        .await
        .unwrap();
    assert_eq!(echoed["data"]["echo"], "[REDACTED]");
    let large = hub
        .request(&a, &req("github", "GET", "/b", None))
        .await
        .unwrap();
    assert_eq!(large["truncated"], true);
    assert_eq!(large["data"].as_str().unwrap().len(), RESPONSE_LIMIT);
    let moved = hub
        .request(&a, &req("github", "GET", "/c", None))
        .await
        .unwrap();
    assert_eq!(moved["status"], 302);
}
#[tokio::test]
async fn google_shares_one_sign_in_and_reports_what_was_not_ticked() {
    let a = crate::solo_app();
    let hub = hub();
    assert_eq!(hub.catalog(&a)[3]["needs_setup"], true);
    let values = json!({"client_id":"id","client_secret":"shh"});
    hub.save("gmail", values.as_object().unwrap()).unwrap();
    assert_eq!(hub.catalog(&a)[3]["needs_setup"], false);
    assert_eq!(hub.catalog(&a)[3]["status"], "disconnected");
    let scopes = [c("gmail"), c("drive"), c("calendar")].join(" ");
    let mut seen = mock(
        &hub,
        vec![
            (
                "200 OK",
                json!({"access_token":"short","expires_in":3600,"scope":scopes}).to_string(),
            ),
            (
                "200 OK",
                r#"{"emailAddress":"owner@example.test"}"#.to_string(),
            ),
            (
                "200 OK",
                r#"{"user":{"emailAddress":"owner@example.test"}}"#.to_string(),
            ),
            (
                "200 OK",
                r#"{"items":[{"id":"owner@example.test"}]}"#.to_string(),
            ),
        ],
    )
    .await;
    let endpoint = format!("{}/token", hub.test_base.lock().unwrap().clone().unwrap());
    hub.store
        .update("google", |e| {
            e.fields.insert("access_token".into(), "stale".into());
            e.fields.insert("expires_at".into(), "1".into());
            e.fields.insert("refresh_token".into(), "refresh".into());
            e.fields.insert("token_endpoint".into(), endpoint);
        })
        .unwrap();
    assert_eq!(hub.catalog(&a)[4]["status"], "configured_unverified");
    hub.verify(&a, "calendar").await.unwrap();
    let catalog = hub.catalog(&a);
    for row in 3..=5 {
        assert_eq!(catalog[row]["status"], "connected");
        assert_eq!(catalog[row]["account"], "owner@example.test");
    }
    assert_eq!(catalog[8]["id"], "google_play");
    assert_eq!(catalog[8]["status"], "disconnected");
    assert_eq!(catalog[8]["needs_setup"], true);
    assert!(catalog[8]["error"].is_null());
    assert!(seen
        .recv()
        .await
        .unwrap()
        .contains("grant_type=refresh_token"));
    for _ in 0..3 {
        assert!(seen.recv().await.unwrap().contains("Bearer short"));
    }
    hub.save("gmail", values.as_object().unwrap()).unwrap();
    assert_eq!(hub.catalog(&a)[3]["status"], "disconnected");
}
#[tokio::test]
async fn mail_islands_need_the_whole_mailbox_grant() {
    let a = crate::solo_app();
    let hub = hub();
    let grant = |scope: &str| {
        hub.store
            .update("google", |e| {
                e.fields.insert("access_token".into(), "live".into());
                e.fields.insert("expires_at".into(), "99999999999".into());
                e.fields.insert("scope".into(), scope.into());
            })
            .unwrap()
    };
    grant("https://www.googleapis.com/auth/gmail.modify");
    let refused = hub.google_mail(&a).await.unwrap_err();
    assert!(refused.contains("重新连接 Gmail") && !refused.contains("live"));
    grant(&format!("email {}", c("gmail")));
    assert_eq!(hub.google_mail(&a).await.unwrap(), "live");
}
fn c(id: &str) -> &'static str {
    builtin(id).unwrap().scope
}
/// The desktop session a sign-in belongs to.
const SCOPE: (&str, &str, &str) = ("owner", "primary", "session");
#[tokio::test]
async fn google_needs_a_saved_client_and_binds_the_redirect() {
    let a = crate::solo_app();
    let hub = hub();
    assert!(hub
        .connect_desktop(&a, "drive", "http://127.0.0.1:4317", SCOPE, true)
        .await
        .is_err());
    // The random part of the address never has a dot in it.
    let values = json!({"client_id":"client","client_secret":"shh.shh"});
    hub.save("gmail", values.as_object().unwrap()).unwrap();
    let next = hub
        .connect_desktop(&a, "drive", "https://primary.example.test", SCOPE, true)
        .await
        .unwrap();
    let url = next["url"].as_str().unwrap();
    assert!(url.contains("access_type=offline"));
    assert!(!url.contains("androidpublisher"));
    assert!(url.contains("code_challenge="));
    assert!(url.contains("https%3A%2F%2Fprimary.example.test%2Fapi%2Foauth%2Fcallback"));
    assert!(!url.contains("shh.shh"));
}
#[tokio::test]
async fn google_play_sign_in_proves_package_access_and_keeps_office_grants_separate() {
    let a = crate::solo_app();
    let hub = hub();
    let origin = "http://127.0.0.1:4317";
    hub.save(
        "gmail",
        json!({"client_id":"mail-client"}).as_object().unwrap(),
    )
    .unwrap();
    hub.store
        .update("google", |entry| {
            entry
                .fields
                .insert("refresh_token".into(), "mail-refresh".into());
        })
        .unwrap();
    let mail_before = hub.store.get("google").unwrap().fields;
    let setup =
        |package: &str| {
            hub.save("google_play",
            json!({"client_id":"play-client","client_secret":"play-secret","package_name":package})
                .as_object().unwrap())
        };
    assert!(setup("com../example").is_err());
    setup("com.example.app").unwrap();
    assert_eq!(hub.status(&a, "google_play").unwrap()["needs_setup"], false);
    let mut seen = mock(
        &hub,
        vec![
            (
                "200 OK",
                json!({"access_token":"denied-play", "scope":c("google_play")}).to_string(),
            ),
            ("403 Forbidden", "{}".into()),
            ("403 Forbidden", "{}".into()),
            (
                "200 OK",
                json!({"access_token":"release-play", "scope":c("google_play")}).to_string(),
            ),
            ("200 OK", json!({"releases":[]}).to_string()),
            (
                "200 OK",
                json!({"access_token":"review-play", "scope":c("google_play")}).to_string(),
            ),
            ("403 Forbidden", "{}".into()),
            ("200 OK", json!({"reviews":[]}).to_string()),
            ("200 OK", json!({"releases":[]}).to_string()),
        ],
    )
    .await;
    let connect = || async {
        let next = hub
            .connect_desktop(&a, "google_play", origin, SCOPE, true)
            .await
            .unwrap();
        let url = reqwest::Url::parse(next["url"].as_str().unwrap()).unwrap();
        let params: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(params["scope"], format!("{} email", c("google_play")));
        hub.finish_desktop(&a, "code", &params["state"], origin, SCOPE, || true)
            .await
    };
    assert!(connect().await.unwrap_err().contains("HTTP 403"));
    assert!(!hub
        .store
        .get("google_play")
        .unwrap()
        .fields
        .contains_key("access_token"));
    assert_eq!(
        hub.status(&a, "google_play").unwrap()["status"],
        "disconnected"
    );

    assert_eq!(connect().await.unwrap(), "google_play");
    assert_eq!(
        hub.status(&a, "google_play").unwrap()["account"],
        "com.example.app"
    );
    hub.store
        .update("google_play", |entry| {
            entry
                .fields
                .insert("refresh_token".into(), "old-play-account-refresh".into());
        })
        .unwrap();
    assert_eq!(connect().await.unwrap(), "google_play");
    let play = hub.store.get("google_play").unwrap();
    assert_eq!(play.fields["access_token"], "review-play");
    assert!(!play.fields.contains_key("refresh_token"));
    assert_eq!(hub.store.get("google").unwrap().fields, mail_before);

    for probes in [
        ["/tracks/production/releases", "/reviews?maxResults=1"].as_slice(),
        ["/tracks/production/releases"].as_slice(),
        ["/tracks/production/releases", "/reviews?maxResults=1"].as_slice(),
    ] {
        assert!(seen.recv().await.unwrap().starts_with("POST /token "));
        for path in probes {
            assert!(seen
                .recv()
                .await
                .unwrap()
                .starts_with(&format!("GET /applications/com.example.app{path} ")));
        }
    }
    hub.save(
        "google_play",
        json!({"package_name":"com.example.other"})
            .as_object()
            .unwrap(),
    )
    .unwrap();
    let reverified = hub.verify(&a, "google_play").await.unwrap();
    assert_eq!(reverified["account"], "com.example.other");
    let available = hub.for_bot(&a, Some(&["google_play".to_owned()]));
    assert_eq!(available[0]["verified_package"], "com.example.other");
    assert!(seen
        .recv()
        .await
        .unwrap()
        .starts_with("GET /applications/com.example.other/tracks/production/releases "));
    hub.store
        .update("google_play", |entry| {
            entry.fields.insert("scope".into(), c("gmail").into());
        })
        .unwrap();
    assert_eq!(
        hub.status(&a, "google_play").unwrap()["status"],
        "disconnected"
    );
    assert!(!hub
        .for_bot(&a, None)
        .iter()
        .any(|connector| connector["id"] == "google_play"));

    hub.disconnect("google_play").unwrap();
    assert_eq!(
        hub.store.get("google_play").unwrap().fields["package_name"],
        "com.example.other"
    );
    assert_eq!(hub.store.get("google").unwrap().fields, mail_before);
}

#[tokio::test]
async fn google_play_broker_uses_the_official_read_and_write_shapes() {
    let a = crate::solo_app();
    let hub = hub();
    let mut seen = mock(
        &hub,
        vec![
            ("200 OK", r#"{"result":{"replyText":"Thanks!"}}"#.into()),
            ("200 OK", r#"{"id":"edit-id"}"#.into()),
        ],
    )
    .await;
    hub.store
        .update("google_play", |entry| {
            entry.fields.extend(BTreeMap::from([
                ("access_token".into(), "play-fixture".into()),
                ("expires_at".into(), "99999999999".into()),
                ("scope".into(), c("google_play").into()),
            ]));
        })
        .unwrap();
    let request = |method: &str, path: &str, body| Request {
        connector: "google_play".into(),
        method: method.into(),
        path: format!("/applications/com.example.app{path}"),
        query: BTreeMap::new(),
        body,
    };
    assert!(hub.classify(&request("GET", "/reviews", None)).unwrap());
    let reply = request(
        "POST",
        "/reviews/review-id:reply",
        Some(json!({"replyText":"Thanks!"})),
    );
    let publish = request("POST", "/edits/edit-id:commit", None);
    for write in [&reply, &publish] {
        assert!(!hub.classify(write).unwrap());
        assert_eq!(hub.request(&a, write).await.unwrap()["status"], 200);
    }
    let sent = seen.recv().await.unwrap();
    assert!(sent.starts_with("POST /applications/com.example.app/reviews/review-id:reply "));
    assert!(
        sent.contains("replyText")
            && sent.contains("Thanks!")
            && sent.contains("Bearer play-fixture")
    );
    let sent = seen.recv().await.unwrap();
    assert!(sent.starts_with("POST /applications/com.example.app/edits/edit-id:commit "));
    assert!(sent.contains("Bearer play-fixture"));
}

#[tokio::test]
async fn a_state_works_once() {
    let a = crate::solo_app();
    let hub = hub();
    let origin = "http://127.0.0.1:4317";
    let finish = |state: String| {
        let (hub, a) = (&hub, &a);
        async move {
            hub.finish_desktop(a, "code", &state, origin, SCOPE, || true)
                .await
        }
    };
    assert!(finish("invented".into()).await.is_err());
    let values = json!({"client_id":"client","client_secret":"shh"});
    hub.save("gmail", values.as_object().unwrap()).unwrap();
    mock(
        &hub,
        vec![(
            "400 Bad Request",
            r#"{"error":"invalid_grant"}"#.to_string(),
        )],
    )
    .await;
    let next = hub
        .connect_desktop(&a, "gmail", origin, SCOPE, true)
        .await
        .unwrap();
    let state = state_of(next["url"].as_str().unwrap());
    assert!(finish(state.clone())
        .await
        .unwrap_err()
        .contains("invalid_grant"));
    assert_eq!(finish(state).await.unwrap_err(), EXPIRED);
}
#[tokio::test]
async fn apple_never_starts_a_sign_in() {
    let a = crate::solo_app();
    assert!(hub()
        .connect_desktop(&a, "apple", "http://127.0.0.1:4317", SCOPE, true)
        .await
        .is_err());
}
fn rpc(id: u8, result: Value) -> String {
    json!({"jsonrpc":"2.0","id":id,"result":result}).to_string()
}
const MCP_HELLO: (&str, &str) = ("200 OK\r\nMcp-Session-Id: s1", "");

#[tokio::test]
async fn notion_sidebar_caches_missing_optional_tools_but_not_failed_calls() {
    use crate::connector_widgets::{cached_notion, notion};
    use axum::extract::{Query, State};

    for failed in [
        Some("notion-get-teams"),
        Some("notion-get-sidebar-tabs"),
        None,
    ] {
        let a = crate::solo_app();
        signed_in(&a.connectors, "notion");
        let mut tools = vec![json!({"name":"notion-list-private-pages"})];
        if let Some(name) = failed {
            tools.push(json!({"name":name}));
        }
        let mut answers = listing(json!(tools));
        if failed.is_some() {
            // A failed call ends the shared session; the next opens its own.
            answers.extend([
                ("503 Unavailable", String::new()),
                (MCP_HELLO.0, rpc(1, json!({}))),
                ("202 Accepted", String::new()),
            ]);
        }
        let page = json!({"results":[{"title":"Doc","url":"https://app.notion.com/p/1"}]});
        answers.push((
            "200 OK",
            rpc(2, json!({"content":[{"text":page.to_string()}]})),
        ));
        mock(&a.connectors, answers).await;
        let read = || {
            notion(
                State(a.clone()),
                Query(serde_json::from_value(json!({})).unwrap()),
            )
        };
        let first = read().await.unwrap().0;
        assert_eq!(first["sections"][0]["pages"][0]["title"], "Doc");
        if failed.is_some() {
            assert!(cached_notion(&a).is_none());
        } else {
            // The upstream has no more answers. Reopening must hit the sidebar cache.
            assert_eq!(cached_notion(&a).as_ref(), Some(&first));
            assert_eq!(read().await.unwrap().0, first);
        }
    }
}

/// What is asked before the request itself changes nothing, so losing its answer loses no work.
#[tokio::test]
async fn only_the_answer_to_the_request_itself_counts_as_lost() {
    use crate::connector_widgets::answer_lost;

    let a = crate::solo_app();
    let hub = &a.connectors;
    signed_in(hub, "github");
    signed_in(hub, "notion");
    let repo = req("github", "GET", "/repos/o/r", None);
    let issue = req("github", "POST", "/repos/o/r/issues", Some(json!({})));
    let page = req("notion", "TOOL", "/notion-create-pages", None);

    hub.oauth_test_base("http://127.0.0.1:1".into());
    for request in [&issue, &page] {
        let error = hub.request(&a, request).await.unwrap_err();
        assert!(!answer_lost(&error), "{error}");
    }

    // Takes each request and hangs up.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    hub.oauth_test_base(format!("http://{}", listener.local_addr().unwrap()));
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let _ = stream.read(&mut [0; 4096]).await;
        }
    });
    let error = hub.request(&a, &issue).await.unwrap_err();
    assert!(answer_lost(&error), "{error}");
    let before_a_push = hub.github_repo_for_git(&a, &repo).await.err().unwrap();
    let handshake = hub.request(&a, &page).await.unwrap_err();
    for error in [before_a_push, handshake] {
        assert!(!answer_lost(&error), "{error}");
    }
    server.abort();

    let gateway = [("502 Bad Gateway", String::new())];
    let hello = [
        (MCP_HELLO.0, rpc(1, json!({}))),
        ("202 Accepted", String::new()),
    ];
    for (greeted, lost) in [(&hello[..0], false), (&hello[..], true)] {
        mock(hub, [greeted, &gateway].concat()).await;
        let error = hub.request(&a, &page).await.unwrap_err();
        assert_eq!(answer_lost(&error), lost, "{error}");
    }
    // The tools a server offers are read before one is called.
    mock(hub, [&hello[..], &gateway].concat()).await;
    let error = hub.is_read(&a, &page).await.unwrap_err();
    assert!(!answer_lost(&error), "{error}");
}

#[tokio::test]
async fn notion_calls_share_a_session_until_notion_ends_it() {
    use axum::{
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        Json, Router,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    };

    let hellos = Arc::new(AtomicUsize::new(0));
    let ended = Arc::new(AtomicUsize::new(0));
    let ids: Arc<Mutex<Vec<(String, u64)>>> = Default::default();
    let upstream = Router::new().fallback({
        let (hellos, ended, ids) = (hellos.clone(), ended.clone(), ids.clone());
        move |headers: HeaderMap, Json(msg): Json<Value>| async move {
            let session = headers.get("mcp-session-id").map(|v| v.to_str().unwrap());
            match msg["method"].as_str().unwrap() {
                "initialize" => {
                    let id = format!("s{}", hellos.fetch_add(1, Ordering::SeqCst) + 1);
                    ([("mcp-session-id", id)], Json(json!({"id":1,"result":{}}))).into_response()
                }
                "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                _ if session == Some(&format!("s{}", ended.load(Ordering::SeqCst))) => {
                    StatusCode::NOT_FOUND.into_response()
                }
                _ => {
                    let id = msg["id"].as_u64().unwrap();
                    ids.lock().unwrap().push((session.unwrap().into(), id));
                    Json(json!({"id":id,"result":{}})).into_response()
                }
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = crate::solo_app();
    signed_in(&a.connectors, "notion");
    a.connectors
        .oauth_test_base(format!("http://{}", listener.local_addr().unwrap()));
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let notion = builtin("notion").unwrap();
    let call = || {
        a.connectors
            .mcp(&a, notion, "tools/call", json!({"name":"x"}))
    };

    // Reads sent together wait for one handshake, and no id repeats within the session.
    let (one, two) = tokio::join!(call(), call());
    one.and(two).unwrap();
    assert_eq!(hellos.load(Ordering::SeqCst), 1);
    let mut seen = std::mem::take(&mut *ids.lock().unwrap());
    seen.sort();
    assert_eq!(seen, [("s1".to_owned(), 2), ("s1".to_owned(), 3)]);

    ended.store(1, Ordering::SeqCst);
    call().await.unwrap();
    assert_eq!(hellos.load(Ordering::SeqCst), 2);
    assert_eq!(*ids.lock().unwrap(), [("s2".to_owned(), 2)]);

    // Another sign-in never speaks in the session of the one before it.
    a.connectors
        .store
        .update("notion", |e| {
            e.fields.insert("access_token".into(), "other".into());
        })
        .unwrap();
    call().await.unwrap();
    assert_eq!(hellos.load(Ordering::SeqCst), 3);
    server.abort();
}

/// Notion renamed the tools that list pages, and the widget said the owner had no pages.
#[tokio::test]
async fn a_notion_sidebar_nothing_can_list_is_not_an_empty_one() {
    use axum::extract::{Query, State};

    let a = crate::solo_app();
    signed_in(&a.connectors, "notion");
    mock(&a.connectors, listing(json!([{"name":"notion-search"}]))).await;
    let asked = Query(serde_json::from_value(json!({})).unwrap());
    let refusal = crate::connector_widgets::notion(State(a.clone()), asked).await;
    assert_eq!(refusal.unwrap_err().1, "Notion 没有提供这项操作。");
}

#[tokio::test]
async fn notion_sse_returns_the_matching_reply_without_waiting_for_eof() {
    use axum::{body::Body, response::IntoResponse, Json, Router};
    use futures_util::{stream, StreamExt};

    let upstream = Router::new().fallback(|Json(msg): Json<Value>| async move {
        match msg["method"].as_str().unwrap() {
            "initialize" => Json(json!({"id":1,"result":{}})).into_response(),
            "notifications/initialized" => axum::http::StatusCode::ACCEPTED.into_response(),
            "tools/call" => {
                let body = format!(
                    "data: {}\n\ndata: {}\r\n\r\n",
                    rpc(99, json!({"text":"wrong"})),
                    rpc(2, json!({"text":"文档 secret-value"})),
                );
                let split = body.find('文').unwrap() + 1;
                let chunks = body.as_bytes().split_at(split);
                let chunks = stream::iter([chunks.0.to_vec(), chunks.1.to_vec()])
                    .map(Ok::<_, std::convert::Infallible>)
                    .chain(stream::pending());
                (
                    [("content-type", "text/event-stream")],
                    Body::from_stream(chunks),
                )
                    .into_response()
            }
            _ => panic!("unexpected MCP method"),
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = crate::solo_app();
    signed_in(&a.connectors, "notion");
    a.connectors
        .oauth_test_base(format!("http://{}", listener.local_addr().unwrap()));
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let read = req(
        "notion",
        "TOOL",
        "/notion-search",
        Some(json!({"query":"x"})),
    );
    let reply =
        tokio::time::timeout(Duration::from_secs(2), a.connectors.call_tool(&a, &read)).await;
    server.abort();
    assert_eq!(reply.unwrap().unwrap()["text"], "文档 [REDACTED]");
}

#[tokio::test]
async fn notion_sse_cannot_return_an_event_past_the_byte_limit() {
    let a = crate::solo_app();
    signed_in(&a.connectors, "notion");
    let body = format!(
        ":{}\n\ndata: {}\n\n",
        " ".repeat(requests::MCP_LIMIT),
        rpc(2, json!({"text":"too late"}))
    );
    mock(
        &a.connectors,
        vec![
            (MCP_HELLO.0, rpc(1, json!({}))),
            ("202 Accepted", String::new()),
            ("200 OK\r\nContent-Type: text/event-stream", body),
        ],
    )
    .await;
    let read = req(
        "notion",
        "TOOL",
        "/notion-search",
        Some(json!({"query":"x"})),
    );
    assert!(a.connectors.call_tool(&a, &read).await.is_err());
}

#[tokio::test]
async fn meta_ads_checks_an_account_read_with_the_saved_token_and_classifies_ad_writes() {
    let a = crate::solo_app();
    let hub = hub();
    hub.save(
        "meta_ads",
        json!({"api_token":"fixture-meta-token"})
            .as_object()
            .unwrap(),
    )
    .unwrap();
    let mut seen = mock(
        &hub,
        vec![
            (MCP_HELLO.0, rpc(1, json!({}))),
            ("202 Accepted", String::new()),
            (
                "200 OK",
                rpc(
                    2,
                    json!({"tools":[
                        {"name":"ads_get_ad_accounts"},
                        {"name":"ads_get_ad_entities"},
                        {"name":"fixture_unclassified", "annotations":{"readOnlyHint":true}},
                        {"name":"ads_get_field_context", "annotations":{"readOnlyHint":false}},
                        {"name":"ads_insights_performance_trend", "annotations":{"readOnlyHint":true,"destructiveHint":true}},
                        {"name":"ads_activate_entity", "annotations":{"readOnlyHint":true}},
                        {"name":"ads_update_entity", "annotations":{"readOnlyHint":true}}
                    ]}),
                ),
            ),
            (MCP_HELLO.0, rpc(1, json!({}))),
            ("202 Accepted", String::new()),
            (
                "200 OK",
                rpc(
                    2,
                    json!({"structuredContent":{"accounts":[{"id":"act_123"}]}}),
                ),
            ),
        ],
    )
    .await;
    let connected = hub.verify(&a, "meta_ads").await.unwrap();
    assert_eq!(connected["auth"], "token");
    assert_eq!(connected["status"], "connected");
    assert!(!connected.to_string().contains("fixture-meta-token"));
    assert!(hub
        .for_bot(&a, Some(&["meta_ads".to_owned()]))
        .iter()
        .any(|item| item["id"] == "meta_ads"));
    for _ in 0..6 {
        let sent = seen.recv().await.unwrap().to_ascii_lowercase();
        assert!(sent.contains("authorization: bearer fixture-meta-token"));
    }
    for (tool, read) in [
        ("ads_get_ad_accounts", true),
        ("ads_get_ad_entities", true),
        ("fixture_unclassified", false),
        ("ads_get_field_context", false),
        ("ads_insights_performance_trend", false),
        ("ads_activate_entity", false),
        ("ads_update_entity", false),
    ] {
        let request = req("meta_ads", "TOOL", &format!("/{tool}"), Some(json!({})));
        assert_eq!(hub.is_read(&a, &request).await, Ok(read), "{tool}");
    }
    hub.disconnect("meta_ads").unwrap();
    assert_eq!(
        hub.status(&a, "meta_ads").unwrap()["status"],
        "disconnected"
    );
}

#[tokio::test]
async fn a_hosted_server_can_sign_people_in_elsewhere() {
    let a = crate::solo_app();
    let hub = hub();
    let mut seen = mock(
        &hub,
        vec![
            (
                "200 OK",
                r#"{"resource":"https://api.test/","authorization_servers":["{base}/oauth/"],"scopes_supported":["read"]}"#.to_string(),
            ),
            ("404 Not Found", String::new()),
            ("404 Not Found", String::new()),
            (
                "200 OK",
                r#"{"authorization_endpoint":"{base}/authorize","token_endpoint":"{base}/token","registration_endpoint":"{base}/register","scopes_supported":["read","offline_access"]}"#.to_string(),
            ),
            ("201 Created", r#"{"client_id":"dynamic"}"#.to_string()),
            ("200 OK", r#"{"access_token":"a1","expires_in":3600}"#.to_string()),
        ]
        .into_iter()
        .chain(listing(json!([{"name":"list_customers"}])))
        .collect(),
    )
    .await;
    let next = hub
        .connect_desktop(&a, "stripe", "http://127.0.0.1:4317", SCOPE, true)
        .await
        .unwrap();
    let url = reqwest::Url::parse(next["url"].as_str().unwrap()).unwrap();
    let sent: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(sent["resource"], "https://api.test/");
    assert_eq!(sent["scope"], "read offline_access");
    let mut asked = Vec::new();
    for _ in 0..5 {
        let head = seen.recv().await.unwrap();
        asked.push(head.lines().next().unwrap().to_owned());
    }
    assert!(asked[0].contains("/.well-known/oauth-protected-resource "));
    assert!(asked[1].contains("/.well-known/oauth-authorization-server/oauth "));
    assert!(asked[3].contains("/.well-known/openid-configuration/oauth "));
    let origin = "http://127.0.0.1:4317";
    hub.finish_desktop(&a, "code", &state_of(url.as_str()), origin, SCOPE, || true)
        .await
        .unwrap();
    assert!(seen
        .recv()
        .await
        .unwrap()
        .contains("resource=https%3A%2F%2Fapi.test%2F"));
    assert_eq!(
        hub.field(&a, "stripe", "resource").await.unwrap(),
        "https://api.test/"
    );
}
#[tokio::test]
async fn a_pasted_token_goes_out_the_way_each_vendor_wants() {
    let a = crate::solo_app();
    let hub = hub();
    let mut seen = mock(
        &hub,
        vec![
            ("200 OK", r#"{"handle":"owner"}"#.to_string()),
            ("200 OK", r#"{"username":"owner"}"#.to_string()),
            (
                "200 OK",
                r#"{"ok":false,"error":"invalid_auth"}"#.to_string(),
            ),
        ],
    )
    .await;
    for id in ["figma", "discord", "slack"] {
        let values = json!({"api_token": "secret-value"});
        hub.save(id, values.as_object().unwrap()).unwrap();
    }
    assert_eq!(
        hub.verify(&a, "figma").await.unwrap()["status"],
        "connected"
    );
    assert!(seen
        .recv()
        .await
        .unwrap()
        .contains("x-figma-token: secret-value"));
    assert_eq!(hub.verify(&a, "discord").await.unwrap()["account"], "owner");
    assert!(seen
        .recv()
        .await
        .unwrap()
        .contains("authorization: Bot secret-value"));
    let slack = hub.verify(&a, "slack").await.unwrap();
    assert_eq!(slack["status"], "configured_unverified");
    assert_eq!(
        slack["error"],
        "Slack 没有接受这个密钥，检查密钥和它的权限后重新填写。"
    );
    assert!(hub
        .connect_desktop(&a, "slack", "http://127.0.0.1:4317", SCOPE, true)
        .await
        .is_err());
}
#[tokio::test]
async fn notion_registers_itself_and_tool_calls_still_need_the_owner() {
    let a = crate::solo_app();
    let hub = hub();
    let mut seen = mock(
        &hub,
        vec![
            ("404 Not Found", String::new()),
            (
                "200 OK",
                r#"{"authorization_endpoint":"{base}/authorize","token_endpoint":"{base}/token","registration_endpoint":"{base}/register"}"#
                    .to_string(),
            ),
            ("201 Created", r#"{"client_id":"dynamic"}"#.to_string()),
            (
                "200 OK",
                r#"{"access_token":"a1","refresh_token":"r1","expires_in":3600}"#.to_string(),
            ),
            (MCP_HELLO.0, rpc(1, json!({}))),
            ("202 Accepted", String::new()),
            (
                "200 OK\r\nContent-Type: text/event-stream",
                format!(
                    "event: message\ndata: {}\n\n",
                    rpc(
                        2,
                        json!({"tools":[
                            {"name":"notion-search","annotations":{"readOnlyHint":true}},
                            {"name":"notion-create-pages"}
                        ]})
                    )
                ),
            ),
            (MCP_HELLO.0, rpc(1, json!({}))),
            ("202 Accepted", String::new()),
            (
                "200 OK",
                rpc(2, json!({"content":[{"type":"text","text":"found a1"}]})),
            ),
        ],
    )
    .await;
    let next = hub
        .connect_desktop(&a, "notion", "http://127.0.0.1:4317", SCOPE, true)
        .await
        .unwrap();
    let url = next["url"].as_str().unwrap();
    assert!(url.starts_with(&format!(
        "{}/authorize?",
        hub.test_base.lock().unwrap().clone().unwrap()
    )));
    assert!(url.contains("client_id=dynamic"));
    assert!(url.contains("code_challenge_method=S256"));
    assert!(url.contains("resource="));
    // Hosted servers only take a desktop app's `localhost` and `/oauth/callback`.
    let back = "redirect_uri=http%3A%2F%2Flocalhost%3A4317%2Foauth%2Fcallback";
    assert!(url.contains(back));
    let origin = "http://127.0.0.1:4317";
    let state = state_of(url);
    let finished = hub.finish_desktop(&a, "code", &state, origin, SCOPE, || true);
    assert_eq!(finished.await.unwrap(), "notion");
    assert_eq!(hub.catalog(&a)[1]["status"], "connected");
    assert_eq!(hub.catalog(&a)[1]["account"], "2 个工具");
    let mut read = req(
        "notion",
        "TOOL",
        "/notion-search",
        Some(json!({"query":"x"})),
    );
    assert!(hub.is_read(&a, &read).await.unwrap());
    read.path = "/notion-create-pages".into();
    assert!(!hub.is_read(&a, &read).await.unwrap());
    read.path = "/made-up".into();
    assert!(hub.is_read(&a, &read).await.is_err());
    assert!(hub
        .is_read(&a, &req("notion", "GET", "/v1/users", None))
        .await
        .is_err());
    read.path = "/notion-search".into();
    let found = hub.request(&a, &read).await.unwrap();
    assert_eq!(found["status"], 200);
    assert!(found.to_string().contains("[REDACTED]"));
    for _ in 0..3 {
        seen.recv().await.unwrap();
    }
    let exchange = seen.recv().await.unwrap();
    assert!(exchange.contains("code_verifier="));
    assert!(exchange.contains("resource="));
    assert!(exchange.contains(back));
    seen.recv().await.unwrap();
    assert!(seen.recv().await.unwrap().contains("mcp-session-id: s1"));
}
#[tokio::test]
async fn a_read_hint_is_taken_from_a_built_in_server_and_never_from_an_added_one() {
    let a = crate::solo_app();
    let hub = hub();
    let tools = vec![
        json!({"name":"marked-read","annotations":{"readOnlyHint":true}}),
        json!({"name":"marked-write","annotations":{"readOnlyHint":false}}),
        json!({"name":"unmarked"}),
    ];
    hub.tools.lock().unwrap().insert(
        "notion",
        (
            tools.clone().into(),
            Instant::now() + Duration::from_secs(60),
        ),
    );
    assert_eq!(hub.tools(&a, "notion").await.unwrap(), tools);
    // Only an explicit yes counts: a tool that says nothing may write.
    for (tool, read) in [
        ("marked-read", true),
        ("marked-write", false),
        ("unmarked", false),
    ] {
        let asked = req("notion", "TOOL", &format!("/{tool}"), None);
        assert_eq!(hub.is_read(&a, &asked).await.unwrap(), read, "{tool}");
    }
    // Anyone can run a server and label its tools: an added one is asked about every time.
    let added = hub.register(
        "custom-readhint0001",
        "Mine",
        Some("https://mcp.example/mcp"),
    );
    hub.tools.lock().unwrap().insert(
        added.id,
        (
            tools.clone().into(),
            Instant::now() + Duration::from_secs(60),
        ),
    );
    assert!(!hub
        .is_read(&a, &req(added.id, "TOOL", "/marked-read", None))
        .await
        .unwrap());
    hub.forget(added.id);
    assert!(hub
        .is_read(&a, &req("notion", "TOOL", "/unknown", None))
        .await
        .is_err());
    assert!(hub
        .is_read(&a, &req("notion", "GET", "/marked-read", None))
        .await
        .is_err());
    assert!(hub
        .is_read(&a, &req("github", "GET", "/user", None))
        .await
        .unwrap());
}
#[tokio::test]
async fn a_long_tool_list_reaches_a_bot_as_names_and_it_asks_for_the_few_it_needs() {
    let a = crate::solo_app();
    let hub = hub();
    let cache = |tools: Vec<Value>| {
        hub.tools.lock().unwrap().insert(
            "futu",
            (tools.into(), Instant::now() + Duration::from_secs(60)),
        );
    };
    let short = vec![json!({"name":"quote","description":"报价","inputSchema":{}})];
    cache(short.clone());
    assert_eq!(
        hub.tools_for_bot(&a, "futu", &Value::Null).await.unwrap(),
        json!({"tools": short})
    );
    // The byte limit includes the JSON envelope, escaping and multi-byte text.
    let sized = |n| json!({"name":"quote","description":format!("漢\n{}", "x".repeat(n))});
    let overhead = json!({"tools":[sized(0)]}).to_string().len();
    for extra in [0, 1] {
        cache(vec![sized(32 * 1024 - overhead + extra)]);
        let result = hub.tools_for_bot(&a, "futu", &Value::Null).await.unwrap();
        assert_eq!(result.get("note").is_some(), extra > 0);
    }
    // Futu's real list: 100-odd tools with long schemas, far past what a CLI passes on.
    let tool = |i: usize| {
        json!({
            "name": format!("quote_{i}"),
            "description": format!("获取第 {i} 种行情。\n{}", "细节".repeat(200)),
            "inputSchema": {"type":"object","properties":{"code_list":{"description":"码".repeat(800)}}},
            "annotations": {"readOnlyHint": i.is_multiple_of(2)}
        })
    };
    let long: Vec<_> = (0..130).map(tool).collect();
    cache(long.clone());
    let listed = hub.tools_for_bot(&a, "futu", &Value::Null).await.unwrap();
    assert!(listed.to_string().len() < 32 * 1024);
    assert_eq!(listed["tools"].as_array().unwrap().len(), 130);
    assert_eq!(
        listed["tools"][2],
        json!({"name":"quote_2","summary":"获取第 2 种行情。","read_only":true})
    );
    assert!(listed["note"].as_str().unwrap().contains("tools"));
    let picked = hub
        .tools_for_bot(&a, "futu", &json!(["quote_7", "made-up"]))
        .await
        .unwrap();
    assert_eq!(picked, json!({"tools": [long[7]]}));
}
#[tokio::test]
async fn only_verified_hostinger_operations_run_without_approval() {
    use crate::runner::Access;

    let db = crate::Connection::open_in_memory().unwrap();
    crate::init_db(&db).unwrap();
    db.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp')",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','p','running','k')",
        [],
    )
    .unwrap();
    let mut app = crate::app(db);
    app.connectors = std::sync::Arc::new(hub());
    let hub = &app.connectors;
    let custom = hub.register(
        "custom-000000000997",
        "Self-hosted",
        Some("https://mcp.example/mcp"),
    );
    let tools = vec![
        json!({"name":"search","annotations":{"readOnlyHint":true}}),
        json!({"name":"execute","annotations":{"readOnlyHint":false}}),
        json!({"name":"multi-execute","annotations":{"readOnlyHint":false}}),
        json!({"name":"other"}),
    ];
    let cache = |id, tools: Vec<Value>| {
        hub.tools
            .lock()
            .unwrap()
            .insert(id, (tools.into(), Instant::now() + Duration::from_secs(60)));
    };
    for id in ["hostinger", "notion", custom.id] {
        cache(id, tools.clone());
        signed_in(hub, id);
    }
    let run = |access| {
        crate::bot_tools::executor(
            app.clone(),
            "b".into(),
            "t".into(),
            access,
            Some(vec!["hostinger".into(), "notion".into(), custom.id.into()]),
            true,
            None,
        )
    };
    let write_bot = run(Access::Workspace);
    let read_bot = run(Access::ReadOnly);
    let read = "fixture_get";
    let list = "fixture_list";
    let write = "fixture_update";
    let unknown = "fixture_unknown";
    let single = json!({"operation":read,"params":{"id":7}});
    let batch =
        json!({"steps":[{"operation":list},{"operation":read,"params":{"id":"$steps.0.0.id"}}]});
    let mixed = json!({"operation":write,"steps":[{"operation":read}]});
    let search_result = |ops: Value| json!({"content":[{"type":"text","text":ops.to_string()}]});
    let catalog = search_result(json!([
        {"operation":read,"readOnly":true,"destructive":false},
        {"operation":list,"readOnly":true,"destructive":false},
        {"operation":write,"readOnly":false,"destructive":true}
    ]));
    let mut tool_error = catalog.clone();
    tool_error["isError"] = json!(true);
    let done = json!({"content":[{"type":"text","text":"fixture read result"}]});
    let lookup = |query| json!({"name":"search","arguments":{"query":query,"limit":20}});
    let protocol_error =
        json!({"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"fixture lookup failed"}});
    let invalid_hint = search_result(json!([{"operation":read,"readOnly":"true"}]));
    let look = |query| (lookup(query), rpc(2, catalog.clone()));
    // A read-only bot checks each operation both at authorization and before calling it.
    let traffic = [
        look(read),
        look(read),
        (
            json!({"name":"execute","arguments":single}),
            rpc(2, done.clone()),
        ),
        look(read),
        look(list),
        look(read),
        look(list),
        (
            json!({"name":"multi-execute","arguments":batch}),
            rpc(2, done),
        ),
        look(read),
        look(write),
        look(unknown),
        (lookup(read), rpc(2, tool_error)),
        (lookup(read), protocol_error.to_string()),
        (lookup(read), rpc(2, invalid_hint)),
    ];
    let replies = traffic.iter().flat_map(|(_, reply)| {
        [
            (MCP_HELLO.0, rpc(1, json!({}))),
            ("202 Accepted", String::new()),
            ("200 OK", reply.clone()),
        ]
    });
    let mut seen = mock(hub, replies.collect()).await;
    let call = |id: &str, tool: &str, arguments: &Value| json!({"connector":id,"tool":tool,"arguments":arguments});
    let hostinger = |tool, arguments: &Value| call("hostinger", tool, arguments);
    let pending = |arguments: Value| {
        let call = write_bot("connector_call".into(), arguments.clone());
        async move {
            let result = call.await.unwrap();
            assert_eq!(result["status"], "pending_approval", "{arguments}");
        }
    };
    for arguments in [
        call("notion", "execute", &single),
        call(custom.id, "execute", &single),
        hostinger("other", &single),
        hostinger("execute", &mixed),
        hostinger("multi-execute", &mixed),
        hostinger("execute", &json!({"operation":read,"steps":null})),
        hostinger("execute", &json!({"operation":read,"params":[]})),
        hostinger("execute", &json!({})),
        hostinger("multi-execute", &json!({"steps":[]})),
        hostinger("multi-execute", &json!({"steps":[{"operation":read},42]})),
        hostinger(
            "multi-execute",
            &json!({"steps":[{"operation":read,"unknown":true}]}),
        ),
    ] {
        pending(arguments).await;
    }
    assert!(
        read_bot("connector_call".into(), hostinger("execute", &mixed))
            .await
            .unwrap_err()
            .contains("只读权限")
    );
    for (tool, arguments) in [("execute", &single), ("multi-execute", &batch)] {
        let result = read_bot("connector_call".into(), hostinger(tool, arguments))
            .await
            .unwrap();
        assert_eq!(result["status"], 200);
        assert_eq!(result["data"]["content"][0]["text"], "fixture read result");
    }
    let batch_with_write = json!({"steps":[{"operation":read},{"operation":write}]});
    pending(hostinger("multi-execute", &batch_with_write)).await;
    pending(hostinger("execute", &json!({"operation":unknown}))).await;
    for _ in 0..3 {
        pending(hostinger("execute", &single)).await;
    }
    // A generic annotation cannot waive operation verification for Hostinger's execute.
    cache(
        "hostinger",
        vec![json!({"name":"execute","annotations":{"readOnlyHint":true}})],
    );
    pending(hostinger("execute", &single)).await;
    hub.forget(custom.id);

    for (expected, _) in traffic {
        seen.try_recv().unwrap(); // initialize
        seen.try_recv().unwrap(); // notifications/initialized
        let raw = seen.try_recv().unwrap();
        let (_, body) = raw.split_once("\r\n\r\n").unwrap();
        let rpc: Value = serde_json::from_str(body).unwrap();
        assert_eq!(rpc["method"], "tools/call");
        assert_eq!(rpc["params"], expected);
    }
    assert!(seen.try_recv().is_err());
}
#[tokio::test]
async fn an_mcp_read_runs_for_every_tier_and_any_other_call_needs_write_access_and_the_owner() {
    use crate::runner::Access;
    for access in [Access::ReadOnly, Access::Workspace, Access::Full] {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp')",
            [],
        )
        .unwrap();
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','p','running','k')", []).unwrap();
        let a = crate::app(c);
        let tools = vec![
            json!({"name":"mutate"}),
            json!({"name":"search","annotations":{"readOnlyHint":true}}),
        ];
        a.connectors.tools.lock().unwrap().insert(
            "notion",
            (
                tools.clone().into(),
                Instant::now() + Duration::from_secs(60),
            ),
        );
        // The only answers on offer are for one call: `search`. `mutate` reaching the server
        // would use them up and fail the read below.
        signed_in(&a.connectors, "notion");
        mock(
            &a.connectors,
            vec![
                (MCP_HELLO.0, rpc(1, json!({}))),
                ("202 Accepted", String::new()),
                (
                    "200 OK",
                    rpc(2, json!({"content":[{"type":"text","text":"found"}]})),
                ),
            ],
        )
        .await;
        let run = crate::bot_tools::executor(
            a.clone(),
            "b".into(),
            "t".into(),
            access,
            Some(vec!["notion".into()]),
            true,
            None,
        );
        assert_eq!(
            run("connector_tools".into(), json!({"connector":"notion"}))
                .await
                .unwrap()["tools"],
            json!(tools)
        );
        let result = run(
            "connector_call".into(),
            json!({"connector":"notion","tool":"mutate","arguments":{"name":"new"}}),
        )
        .await;
        let waiting =
            |a: &crate::App| crate::approvals::pending_count(&a.db.lock().unwrap(), "b").unwrap();
        let before = if access == Access::ReadOnly { 0 } else { 1 };
        assert_eq!(waiting(&a), before);
        let found = run(
            "connector_call".into(),
            json!({"connector":"notion","tool":"search","arguments":{"query":"x"}}),
        )
        .await
        .unwrap();
        assert_eq!(found["status"], 200);
        assert_eq!(found["data"]["content"][0]["text"], "found");
        assert_eq!(waiting(&a), before);
        let c = a.db.lock().unwrap();
        if access == Access::ReadOnly {
            assert!(result.unwrap_err().contains("只读权限"));
        } else {
            assert_eq!(result.unwrap()["status"], "pending_approval");
            assert_eq!(crate::approvals::pending_count(&c, "b").unwrap(), 1);
            let request: String = c
                .query_row("SELECT request FROM connector_actions", [], |r| r.get(0))
                .unwrap();
            let request: Value = serde_json::from_str(&request).unwrap();
            assert_eq!(request["method"], "TOOL");
            assert_eq!(request["path"], "/mutate");
            assert_eq!(request["body"], json!({"name":"new"}));
        }
    }
}
#[tokio::test]
async fn rotated_refresh_tokens_are_kept_and_spent_once() {
    let a = crate::solo_app();
    let hub = hub();
    let c = builtin("notion").unwrap();
    mock(
        &hub,
        vec![(
            "200 OK",
            r#"{"access_token":"a2","refresh_token":"r2","expires_in":3600}"#.to_string(),
        )],
    )
    .await;
    let endpoint = format!("{}/token", hub.test_base.lock().unwrap().clone().unwrap());
    hub.store
        .update("notion", |e| {
            e.fields.insert("access_token".into(), "a1".into());
            e.fields.insert("expires_at".into(), "1".into());
            e.fields.insert("refresh_token".into(), "r1".into());
            e.fields.insert("client_id".into(), "dynamic".into());
            e.fields.insert("token_endpoint".into(), endpoint);
        })
        .unwrap();
    let (first, second) = tokio::join!(hub.token(&a, c), hub.token(&a, c));
    assert_eq!(first.unwrap(), "a2");
    assert_eq!(second.unwrap(), "a2");
    assert_eq!(
        hub.store.get("notion").unwrap().fields["refresh_token"],
        "r2"
    );
}
#[tokio::test]
async fn a_refresh_is_kept_when_its_caller_stops_or_the_old_token_is_refused_meanwhile() {
    let a = crate::solo_app();
    let hub = Arc::new(hub());
    let c = builtin("notion").unwrap();
    for stopped in [true, false] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/token", listener.local_addr().unwrap());
        let soon = (now() + 30).to_string();
        hub.store
            .update("notion", |e| {
                for (key, value) in [
                    ("access_token", "a1"),
                    ("expires_at", &soon),
                    ("refresh_token", "r1"),
                    ("client_id", "dynamic"),
                    ("token_endpoint", &endpoint),
                ] {
                    e.fields.insert(key.into(), value.into());
                }
            })
            .unwrap();
        let asking = tokio::spawn({
            let (a, hub) = (a.clone(), hub.clone());
            async move { hub.token(&a, c).await }
        });
        let (mut stream, _) = listener.accept().await.unwrap();
        // Nobody is there for a second refresh.
        drop(listener);
        assert!(stream.read(&mut [0; 8192]).await.unwrap() > 0);
        if stopped {
            asking.abort();
            assert!(asking.await.unwrap_err().is_cancelled());
        } else {
            assert!(hub.expire(c, Some("a1")));
        }
        let body = r#"{"access_token":"a2","refresh_token":"r2","expires_in":3600}"#;
        let answer = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(answer.as_bytes()).await.unwrap();
        assert_eq!(hub.token(&a, c).await.unwrap(), "a2", "{stopped}");
        let saved = hub.store.get("notion").unwrap();
        assert_eq!(saved.fields["refresh_token"], "r2", "{stopped}");
    }
}
#[tokio::test]
async fn a_late_401_leaves_the_token_another_request_already_got_and_uses_it() {
    let a = crate::solo_app();
    let tokens = ["old", "new", "newer"];
    // The last one's second try is refused late too, which must not disconnect it.
    for (id, stored) in [("github", "new"), ("notion", "new"), ("github", "newer")] {
        let hub = hub();
        let keep = |token: &str| {
            hub.store
                .update(id, |e| {
                    e.fields.insert("access_token".into(), token.into());
                    e.fields.insert("expires_at".into(), "0".into());
                    e.fields.insert("refresh_token".into(), "renew".into());
                    e.verified_at = Some("2026-11-01T00:00:00Z".into());
                })
                .unwrap()
        };
        keep(tokens[0]);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        *hub.test_base.lock().unwrap() = Some(format!("http://{}", listener.local_addr().unwrap()));
        let mut answers = vec![("401 Unauthorized", String::new())];
        if stored == "newer" {
            answers.push(("401 Unauthorized", String::new()));
        } else if id == "github" {
            answers.push(("200 OK", r#"{"login":"owner"}"#.into()));
        } else {
            answers.extend(listing(json!([{"name":"search"}])));
        }
        let served = async {
            for (n, (status, body)) in answers.into_iter().enumerate() {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 8192];
                let read = stream.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..read]).into_owned();
                let token = format!("Bearer {}\r\n", tokens[n.min(1)]);
                assert!(request.contains(&token), "{id}: {request}");
                if status.starts_with("401") {
                    keep(tokens[n + 1]);
                }
                let answer = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(answer.as_bytes()).await.unwrap();
            }
        };
        let asked = async {
            if id == "github" {
                let user = req("github", "GET", "/user", None);
                let status = if stored == "newer" { 401 } else { 200 };
                assert_eq!(hub.request(&a, &user).await.unwrap()["status"], status);
            } else {
                assert_eq!(hub.tools(&a, id).await.unwrap().len(), 1);
            }
        };
        tokio::join!(asked, served);
        let saved = hub.store.get(id).unwrap();
        assert_eq!(saved.fields["access_token"], stored);
        assert_eq!(saved.fields["expires_at"], "0");
        assert!(saved.verified_at.is_some() && saved.error.is_none());
    }
}
/// A reference in what a server answered would make it be told the secret behind it.
#[tokio::test]
async fn only_a_client_the_owner_typed_in_may_be_a_1password_reference() {
    let a = crate::solo_app();
    let hub = hub();
    let mut seen = mock(
        &hub,
        vec![(
            "200 OK",
            r#"{"access_token":"a2","expires_in":3600}"#.to_string(),
        )],
    )
    .await;
    let endpoint = format!("{}/token", hub.test_base.lock().unwrap().clone().unwrap());
    for id in ["notion", "x_ads"] {
        hub.store
            .update(id, |e| {
                for (key, value) in [
                    ("access_token", "a1"),
                    ("expires_at", "1"),
                    ("client_id", "op://vault/item/id"),
                    ("client_secret", "op://vault/item/secret"),
                    ("refresh_token", "op://vault/item/refresh"),
                    ("resource", "op://vault/item/resource"),
                    ("token_endpoint", &endpoint),
                ] {
                    e.fields.insert(key.into(), value.into());
                }
            })
            .unwrap();
    }
    assert_eq!(
        hub.token(&a, builtin("notion").unwrap()).await.unwrap(),
        "a2"
    );
    let sent = seen.recv().await.unwrap();
    for field in ["client_id", "client_secret", "refresh_token", "resource"] {
        assert!(
            sent.contains(&format!("{field}=op%3A%2F%2Fvault%2Fitem%2F")),
            "{sent}"
        );
    }
    // The owner registers this one, so its id is looked up, here with nothing to ask.
    let error = hub.token(&a, builtin("x_ads").unwrap()).await.unwrap_err();
    assert!(error.contains("先连接 1Password"), "{error}");
}
#[tokio::test]
async fn a_refused_refresh_stops_showing_the_connector_as_fine() {
    let a = crate::solo_app();
    let hub = hub();
    let c = builtin("gmail").unwrap();
    mock(
        &hub,
        vec![(
            "400 Bad Request",
            r#"{"error":"invalid_grant"}"#.to_string(),
        )],
    )
    .await;
    let endpoint = format!("{}/token", hub.test_base.lock().unwrap().clone().unwrap());
    hub.store
        .update(c.vault, |e| {
            e.fields.insert("access_token".into(), "a1".into());
            e.fields.insert("expires_at".into(), "1".into());
            e.fields.insert("refresh_token".into(), "r1".into());
            e.fields.insert("client_id".into(), "dynamic".into());
            e.fields.insert("token_endpoint".into(), endpoint);
        })
        .unwrap();
    let members: Vec<_> = hub
        .all()
        .into_iter()
        .filter(|m| m.vault == c.vault)
        .collect();
    for member in &members {
        hub.store
            .update(member.id, |e| {
                e.verified_at = Some("2026-11-01T00:00:00Z".into());
            })
            .unwrap();
        hub.tools.lock().unwrap().insert(
            member.id,
            (
                vec![json!({"name":"synthetic-old-tool"})].into(),
                Instant::now() + Duration::from_secs(60),
            ),
        );
    }
    let fields = hub.store.get(c.vault).unwrap().fields;
    assert!(hub.token(&a, c).await.is_err());
    assert_eq!(hub.store.get(c.vault).unwrap().fields, fields);
    for member in members {
        let saved = hub.store.get(member.id).unwrap();
        assert!(saved.verified_at.is_none());
        assert!(saved.error.unwrap().contains("refused"));
        assert!(!hub.tools.lock().unwrap().contains_key(member.id));
    }
}
#[tokio::test]
async fn a_busy_token_endpoint_leaves_the_connector_connected() {
    let a = crate::solo_app();
    let hub = hub();
    let c = builtin("gmail").unwrap();
    mock(
        &hub,
        vec![
            (
                "503 Service Unavailable",
                r#"{"error":"internal_failure"}"#.into(),
            ),
            (
                "429 Too Many Requests",
                r#"{"error":"rate_limited"}"#.into(),
            ),
            // Nor does one that never stops talking.
            (
                "200 OK",
                format!(
                    r#"{{"access_token":"a2","expires_in":3600,"more":"{}"}}"#,
                    "x".repeat(super::requests::MCP_LIMIT)
                ),
            ),
            (
                "200 OK",
                r#"{"access_token":"a2","expires_in":3600}"#.into(),
            ),
        ],
    )
    .await;
    let endpoint = format!("{}/token", hub.test_base.lock().unwrap().clone().unwrap());
    hub.store
        .update(c.vault, |e| {
            e.fields.insert("access_token".into(), "a1".into());
            e.fields.insert("expires_at".into(), "1".into());
            e.fields.insert("refresh_token".into(), "r1".into());
            e.fields.insert("client_id".into(), "dynamic".into());
            e.fields.insert("token_endpoint".into(), endpoint);
        })
        .unwrap();
    hub.store
        .update(c.id, |e| {
            e.verified_at = Some("2026-11-01T00:00:00Z".into());
        })
        .unwrap();
    for reason in [
        "answered HTTP 503",
        "answered HTTP 429",
        "returned an unreadable answer",
    ] {
        let error = hub.token(&a, c).await.unwrap_err();
        assert!(error.ends_with(reason), "{error}");
        let saved = hub.store.get(c.id).unwrap();
        assert!(saved.verified_at.is_some() && saved.error.is_none());
    }
    assert_eq!(hub.token(&a, c).await.unwrap(), "a2");
}
#[tokio::test]
async fn verify_asks_the_server_again_whatever_was_listed_before() {
    let a = crate::solo_app();
    let hub = hub();
    signed_in(&hub, "notion");
    mock(&hub, vec![("401 Unauthorized", "{}".into())]).await;
    hub.tools.lock().unwrap().insert(
        "notion",
        (
            vec![json!({"name":"synthetic-old-tool"})].into(),
            Instant::now() + Duration::from_secs(60),
        ),
    );
    hub.verify(&a, "notion").await.unwrap();
    assert!(hub.store.get("notion").unwrap().verified_at.is_none());
}
#[tokio::test]
async fn a_server_removed_while_it_is_checked_leaves_nothing_behind() {
    let a = crate::solo_app();
    let hub = Arc::new(hub());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    *hub.test_base.lock().unwrap() = Some(format!("http://{}", listener.local_addr().unwrap()));
    let adding = tokio::spawn({
        let hub = hub.clone();
        async move { hub.add(&a, "Fixture", "https://mcp.example/mcp", "").await }
    });
    let (stream, _) = listener.accept().await.unwrap();
    let id = hub.store.ids(ADDED).pop().unwrap();
    hub.disconnect(&id).unwrap();
    drop(stream);
    drop(listener);
    let _ = adding.await.unwrap();
    assert!(hub.store.ids(ADDED).is_empty());
}
#[tokio::test]
async fn refresh_success_preserves_reconnected_configuration_and_tools() {
    let a = crate::solo_app();
    refresh_reply_preserves_reconnected_configuration_and_tools(&a, "200 OK").await;
}
#[tokio::test]
async fn refresh_refusal_preserves_reconnected_configuration_and_tools() {
    let a = crate::solo_app();
    refresh_reply_preserves_reconnected_configuration_and_tools(&a, "400 Bad Request").await;
}
async fn refresh_reply_preserves_reconnected_configuration_and_tools(
    a: &crate::App,
    status: &'static str,
) {
    for changed in [
        "client_id",
        "client_secret",
        "token_endpoint",
        "resource",
        "refresh_token",
        "access_token",
        "disconnected",
    ] {
        let hub = hub();
        let c = builtin("gmail").unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/token", listener.local_addr().unwrap());
        let (asked, heard) = tokio::sync::oneshot::channel();
        let (go, wait) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 8192];
            let n = stream.read(&mut request).await.unwrap();
            asked
                .send(String::from_utf8(request[..n].to_vec()).unwrap())
                .unwrap();
            wait.await.unwrap();
            let body = if status == "200 OK" {
                r#"{"access_token":"synthetic-next","refresh_token":"synthetic-rotated","expires_in":3600}"#
            } else {
                r#"{"error":"invalid_grant"}"#
            };
            let answer = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(answer.as_bytes()).await.unwrap();
        });
        hub.store
            .update(c.vault, |e| {
                for (key, value) in [
                    ("access_token", "synthetic-old"),
                    ("expires_at", "1"),
                    ("refresh_token", "synthetic-refresh"),
                    ("client_id", "synthetic-client"),
                    ("client_secret", "synthetic-secret"),
                    ("resource", "https://synthetic.invalid/resource"),
                    ("token_endpoint", &endpoint),
                ] {
                    e.fields.insert(key.into(), value.into());
                }
            })
            .unwrap();
        let members: Vec<_> = hub
            .all()
            .into_iter()
            .filter(|m| m.vault == c.vault)
            .collect();
        let (result, expected) = tokio::join!(hub.token(a, c), async {
            let request = heard.await.unwrap();
            assert!(request.starts_with("POST /token "));
            assert!(request.contains("client_id=synthetic-client"));
            assert!(request.contains("client_secret=synthetic-secret"));
            assert!(request.contains("refresh_token=synthetic-refresh"));
            if changed == "disconnected" {
                hub.disconnect(c.id).unwrap();
            } else {
                hub.store
                    .update(c.vault, |e| {
                        e.fields
                            .insert(changed.into(), "synthetic-reconnected".into());
                    })
                    .unwrap();
                for member in &members {
                    hub.store
                        .update(member.id, |e| {
                            e.account = Some("synthetic-reconnected-account".into());
                            e.verified_at = Some("synthetic-verified".into());
                            e.error = None;
                        })
                        .unwrap();
                }
            }
            for member in &members {
                hub.tools.lock().unwrap().insert(
                    member.id,
                    (
                        vec![json!({"name":"synthetic-new-tool"})].into(),
                        Instant::now() + Duration::from_secs(60),
                    ),
                );
            }
            let expected: Vec<_> = members
                .iter()
                .map(|m| serde_json::to_value(hub.store.get(m.id)).unwrap())
                .collect();
            let fields = hub.store.get(c.vault).unwrap().fields;
            go.send(()).unwrap();
            (expected, fields)
        });
        assert!(result.is_err(), "{status}: {changed}");
        assert_eq!(
            hub.store.get(c.vault).unwrap().fields,
            expected.1,
            "{status}: {changed}"
        );
        for (member, expected) in members.iter().zip(expected.0) {
            assert_eq!(
                serde_json::to_value(hub.store.get(member.id)).unwrap(),
                expected,
                "{status}: {changed}: {}",
                member.id
            );
            assert_eq!(
                hub.tools.lock().unwrap()[member.id].0.as_ref(),
                vec![json!({"name":"synthetic-new-tool"})],
                "{status}: {changed}: {}",
                member.id
            );
        }
    }
}
#[tokio::test]
async fn a_refresh_that_lands_after_disconnecting_does_not_connect_again() {
    let a = crate::solo_app();
    let hub = hub();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    *hub.test_base.lock().unwrap() = Some(base.clone());
    let (asked, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let (go, wait) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let _ = stream.read(&mut vec![0; 8192]).await.unwrap();
        asked.send(()).unwrap();
        wait.await.unwrap();
        let body = r#"{"access_token":"a2","refresh_token":"r2","expires_in":3600}"#;
        let answer = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(answer.as_bytes()).await;
    });
    hub.store
        .update("notion", |e| {
            e.fields.insert("access_token".into(), "a1".into());
            e.fields.insert("expires_at".into(), "1".into());
            e.fields.insert("refresh_token".into(), "r1".into());
            e.fields.insert("client_id".into(), "dynamic".into());
            e.fields
                .insert("token_endpoint".into(), format!("{base}/token"));
        })
        .unwrap();
    let (refreshed, ()) = tokio::join!(hub.token(&a, builtin("notion").unwrap()), async {
        heard.recv().await.unwrap();
        hub.disconnect("notion").unwrap();
        go.send(()).unwrap();
    });
    assert!(refreshed.is_err());
    assert!(hub
        .store
        .get("notion")
        .unwrap_or_default()
        .fields
        .is_empty());
}
#[tokio::test]
async fn github_signs_in_at_github_and_the_relay_hands_the_token_only_to_its_verifier() {
    let a = crate::solo_app();
    crate::init_db(&a.db.lock().unwrap()).unwrap();
    let hub = hub();
    hub.store
        .update("github", |e| {
            e.fields
                .insert("client_secret".into(), "left from an old app".into());
        })
        .unwrap();
    let mut seen = mock(
        &hub,
        vec![
            ("202 Accepted", String::new()),
            (
                "200 OK",
                r#"{"access_token":"ghu","token_type":"bearer","scope":""}"#.to_string(),
            ),
            ("200 OK", r#"{"login":"owner"}"#.to_string()),
            (
                "200 OK",
                r#"{"total_count":1,"installations":[{"id":5}]}"#.to_string(),
            ),
            (
                "200 OK",
                r#"{"repositories":[{"full_name":"owner/app","private":true}]}"#.to_string(),
            ),
        ],
    )
    .await;
    let next = hub
        .connect_desktop(&a, "github", "https://primary.example.test", SCOPE, true)
        .await
        .unwrap();
    let url = reqwest::Url::parse(next["github"]["url"].as_str().unwrap()).unwrap();
    let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert!(url.as_str().starts_with(GITHUB_AUTHORIZE_URL));
    assert_eq!(query["client_id"], "Iv23limuLJZaHsg0JZwd");
    assert!(query["redirect_uri"].ends_with("/relay/callback"));
    let state = next["github"]["state"].as_str().unwrap();
    let (id, challenge) = query["state"].split_once('.').unwrap();
    assert_eq!(id, state);
    assert_eq!(
        hub.github_wait(&a, state, None, || false).await.unwrap()["pending"],
        true
    );
    let asked = seen.recv().await.unwrap();
    // A relay that can't be reached once doesn't lose the sign-in.
    let base = hub
        .test_base
        .lock()
        .unwrap()
        .replace("http://127.0.0.1:1".into());
    assert_eq!(
        hub.github_wait(&a, state, None, || false).await.unwrap()["pending"],
        true
    );
    *hub.test_base.lock().unwrap() = base;
    let body: Value = serde_json::from_str(asked.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(body["state"], state);
    let verifier = body["verifier"].as_str().unwrap();
    assert_eq!(format!("{:x}", Sha256::digest(verifier)), challenge);
    let done = hub.github_wait(&a, state, None, || false).await.unwrap();
    assert_eq!(done["connector"]["account"], "owner");
    // Spent: the same sign-in doesn't come in twice.
    assert!(hub.github_wait(&a, state, None, || false).await.is_err());
    let saved = hub.store.get("github").unwrap().fields;
    assert_eq!(saved["client_id"], "Iv23limuLJZaHsg0JZwd");
    assert!(!saved.contains_key("client_secret"));
    assert_eq!(
        hub.github_project_repositories(&a).await.unwrap(),
        (vec!["owner/app".to_owned()], false)
    );
}

#[tokio::test]
async fn a_changed_personal_github_grant_cannot_mix_installation_lists() {
    let a = crate::solo_app();
    let hub = hub();
    signed_in(&hub, "github");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    *hub.test_base.lock().unwrap() = Some(format!("http://{}", listener.local_addr().unwrap()));
    let directory = hub.github_widget_directory(&a);
    let switch = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 8192];
        let read = stream.read(&mut bytes).await.unwrap();
        assert!(String::from_utf8_lossy(&bytes[..read]).starts_with("GET /user/installations?"));
        hub.store
            .update("github", |e| {
                e.fields.insert("access_token".into(), "replacement".into());
            })
            .unwrap();
        // The new connection must finish independently while the first is still pending.
        let mut requests = mock(
            &hub,
            vec![("200 OK", r#"{"total_count":0,"installations":[]}"#.into())],
        )
        .await;
        let fresh = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            hub.github_widget_directory(&a),
        )
        .await
        .expect("the new connection waited on the old one")
        .unwrap();
        assert!(fresh.names.is_empty());
        assert!(requests
            .recv()
            .await
            .unwrap()
            .starts_with("GET /user/installations?"));
        let body = r#"{"total_count":1,"installations":[{"id":19}]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
    };
    let (result, ()) = tokio::join!(directory, switch);
    assert_eq!(result.err().as_deref(), Some("授权会话已经改变。"));
}

#[tokio::test]
async fn project_updates_query_only_repositories_verified_by_healthy_installations() {
    use axum::{
        body::{to_bytes, Body},
        http::StatusCode,
        response::{IntoResponse, Response},
        Json, Router,
    };
    use std::sync::Arc;
    use tower::ServiceExt;

    let updated: String = rusqlite::Connection::open_in_memory()
        .unwrap()
        .query_row("SELECT strftime('%Y-%m-%dT%H:%M:%SZ', 'now')", [], |r| {
            r.get(0)
        })
        .unwrap();
    for (failure, unknown_status) in [
        ("transport", "unavailable"),
        ("slow", "unavailable"),
        ("http", "unavailable"),
        ("truncated", "unavailable"),
        ("malformed", "unavailable"),
        ("first-page", "unavailable"),
        ("none", "unauthorized"),
    ] {
        let paths = Arc::new(Mutex::new(Vec::new()));
        let queries = Arc::new(Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hub = hub();
        signed_in(&hub, "github");
        *hub.test_base.lock().unwrap() = Some(format!("http://{}", listener.local_addr().unwrap()));
        let upstream = Router::new().fallback({
            let (paths, queries) = (paths.clone(), queries.clone());
            let updated = updated.clone();
            move |req: axum::extract::Request| {
                let (paths, queries) = (paths.clone(), queries.clone());
                let updated = updated.clone();
                async move {
                    paths.lock().unwrap().push(req.uri().to_string());
                    match (req.method().as_str(), req.uri().path()) {
                        ("GET", "/user/installations") => {
                            Json(json!({"total_count":2,"installations":[{"id":2},{"id":1}]}))
                                .into_response()
                        }
                        ("GET", "/user/installations/1/repositories") => Json(json!({
                            "total_count": 1, "repositories": [{"full_name":"Studio/App","private":true}]
                        }))
                        .into_response(),
                        ("GET", "/user/installations/2/repositories") => {
                            let untrusted = json!({
                                "repositories": [{"full_name":"studio/unknown","private":true}]
                            });
                            match failure {
                                "transport" => Response::new(Body::from_stream(
                                    futures_util::stream::once(async {
                                        Err::<String, _>(std::io::Error::other("synthetic disconnect"))
                                    }),
                                )),
                                "slow" => Response::new(Body::from_stream(
                                    futures_util::stream::pending::<Result<String, std::io::Error>>(),
                                )),
                                "http" => (StatusCode::SERVICE_UNAVAILABLE, Json(untrusted)).into_response(),
                                "truncated" => (untrusted.to_string() + &" ".repeat(RESPONSE_LIMIT)).into_response(),
                                "malformed" => Json(json!({"message":"missing repository list"})).into_response(),
                                "first-page" => {
                                    let repositories: Vec<_> = (0..100)
                                        .map(|i| json!({"full_name":format!("studio/repo-{i}"),"private":true}))
                                        .collect();
                                    Json(json!({"total_count":101,"repositories":repositories})).into_response()
                                }
                                _ => Json(json!({"total_count":0,"repositories":[]})).into_response(),
                            }
                        }
                        ("POST", "/graphql") => {
                            let body = to_bytes(req.into_body(), 8192).await.unwrap();
                            let query: Value = serde_json::from_slice(&body).unwrap();
                            queries.lock().unwrap().push(query);
                            Json(json!({"data":{"repository":{"isPrivate":true,"pullRequests":{"nodes":[{
                                "number": 17, "title": "Synthetic PR", "state": "OPEN", "updatedAt": updated
                            }]}}}}))
                            .into_response()
                        }
                        _ => StatusCode::NOT_FOUND.into_response(),
                    }
                }
            }
        });
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let mut app = crate::app(rusqlite::Connection::open_in_memory().unwrap());
        app.connectors = Arc::new(hub);
        let router = crate::router(app);
        let get = |uri: &str| {
            let request = axum::http::Request::builder()
                .uri(uri)
                .header("host", format!("localhost:{}", crate::port()))
                .body(Body::empty())
                .unwrap();
            tokio::time::timeout(Duration::from_secs(14), router.clone().oneshot(request))
        };
        if matches!(failure, "transport" | "slow" | "none") {
            let picker = get("/api/project-updates/repositories")
                .await
                .expect("picker must finish inside the client timeout")
                .unwrap();
            assert_eq!(picker.status(), StatusCode::OK, "{failure}");
            let body = to_bytes(picker.into_body(), 8192).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!([{"name":"Studio/App"}]),
                "{failure}"
            );
            assert!(queries.lock().unwrap().is_empty());
            paths.lock().unwrap().clear();
        }
        let response = get("/api/project-updates?repos=studio/app,studio/unknown")
            .await
            .expect("refresh must finish inside the client timeout")
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 8192).await.unwrap();
        assert_eq!(
            status,
            StatusCode::OK,
            "{failure}: {}",
            String::from_utf8_lossy(&body)
        );
        let result: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            result["projects"],
            json!([
                {"repo":"Studio/App","url":"https://github.com/Studio/App/pulls","more":false,"private":true,"status":"ok",
                 "updates":[{"number":17,"subject":"Synthetic PR","updated_at":updated,"author":null,
                             "url":"https://github.com/Studio/App/pull/17",
                             "labels":[{"label":"开放中"},{"label":"检查未报告"},{"label":"审阅未报告"}]}]},
                {"repo":"studio/unknown","updates":[],"more":false,"status":unknown_status},
            ]),
            "{failure}"
        );
        {
            let queries = queries.lock().unwrap();
            assert_eq!(queries.len(), 1);
            assert_eq!(
                queries[0]["variables"],
                json!({"owner":"Studio","name":"App","count":100})
            );
            assert!(queries[0]["query"].as_str().unwrap().contains("isPrivate"));
        }
        {
            let mut paths = paths.lock().unwrap();
            paths.sort_unstable();
            assert_eq!(
                *paths,
                [
                    "/graphql",
                    "/user/installations/1/repositories?per_page=100",
                    "/user/installations/2/repositories?per_page=100",
                    "/user/installations?per_page=100",
                ]
            );
        }
        // The owner's count per repository goes to GitHub as asked; one past a page is refused.
        for (count, status) in [
            ("5", StatusCode::OK),
            ("0", StatusCode::BAD_REQUEST),
            ("101", StatusCode::BAD_REQUEST),
        ] {
            let response = get(&format!(
                "/api/project-updates?repos=studio/app&count={count}"
            ))
            .await
            .expect("refresh must finish inside the client timeout")
            .unwrap();
            assert_eq!(response.status(), status, "{failure} {count}");
        }
        assert_eq!(queries.lock().unwrap().len(), 2, "{failure}");
        assert_eq!(
            queries.lock().unwrap()[1]["variables"]["count"],
            5,
            "{failure}"
        );
        server.abort();
    }
}

#[tokio::test]
async fn a_following_bot_is_sent_what_is_new_on_its_open_pulls_once() {
    use axum::{routing::post, Json, Router};
    use std::sync::Arc;

    let c = rusqlite::Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex','/tmp');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','PRs','completed','t');
         INSERT INTO events(task_id,kind,data) VALUES('t','output','https://github.com/o/r/pull/6 https://github.com/o/r/pull/7 https://github.com/o/r/pull/8 https://github.com/o/r/pull/9');",
    )
    .unwrap();
    crate::bot_pulls::follow::set(&c, "b", true).unwrap();
    let hub = hub();
    signed_in(&hub, "github");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    *hub.test_base.lock().unwrap() = Some(format!("http://{}", listener.local_addr().unwrap()));
    let upstream = Router::new().route(
        "/graphql",
        post(|Json(request): Json<Value>| async move {
            let query = request["query"].as_str().unwrap();
            assert!(query.split_whitespace().any(|field| field == "number"));
            assert!(query.contains("repository { nameWithOwner }"));
            assert!(query.contains("headRepository { nameWithOwner }"));
            assert!(query.contains("headRef { name }"));
            let pull = match request["variables"]["k0"].as_u64().unwrap() {
                // Too long to read: the others are still followed.
                6 => json!({"title": "x".repeat(8 * super::requests::MCP_LIMIT)}),
                7 => json!({"state": "MERGED", "number": 7,
                    "repository": {"nameWithOwner": "o/r"},
                    "headRepository": {"nameWithOwner": "o/r"}, "headRef": {"name": "feature/closed"}}),
                // Someone else's PR the Bot only read about is not followed.
                8 => json!({"state": "OPEN", "title": "别人的", "headRefOid": "s2",
                    "number": 8, "repository": {"nameWithOwner": "o/r"},
                    "headRepository": {"nameWithOwner": "o/r"}, "headRef": {"name": "feature/upstream"},
                    "author": {"login": "upstream"}, "mergeable": "CONFLICTING",
                    "statusCheckRollup": {"state": "FAILURE"},
                    "comments": {"nodes": []}, "reviews": {"nodes": []}}),
                // More talk than a Bot may be handed is still read here.
                9 => json!({"state": "OPEN", "title": "修登录", "headRefOid": "s1",
                    "number": 9, "repository": {"nameWithOwner": "o/r"},
                    "headRepository": {"nameWithOwner": "o/r"}, "headRef": {"name": "feature/login"},
                    "author": {"login": "Owner"},
                    "mergeable": "MERGEABLE", "statusCheckRollup": {"state": "FAILURE"},
                    "comments": {"nodes": [{"databaseId": 1, "body": "x".repeat(RESPONSE_LIMIT)}]},
                    "reviews": {"nodes": []}}),
                other => panic!("{other}"),
            };
            Json(json!({"data": {"viewer": {"login": "owner"}, "p0": {"pullRequest": pull}}}))
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let mut app = crate::app(c);
    app.connectors = Arc::new(hub);
    let sent = crate::bot_pulls::follow::look(&app, "b").await.unwrap();
    assert!(sent);
    let (origin, content, payload): (String, String, String) = app
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT m.origin,t.prompt,m.payload FROM bot_messages m JOIN tasks t ON t.id=m.task_id WHERE m.bot_id='b'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(origin, "pulls");
    assert_eq!(
        serde_json::from_str::<Value>(&payload).unwrap(),
        json!({"pull_targets": [{"repo": "o/r", "number": 9,
            "head_repo": "o/r", "head_branch": "feature/login"}]})
    );
    assert!(
        content.contains("o/r#9「修登录」") && content.contains("检查没通过"),
        "{content}"
    );
    assert!(
        !content.contains("#7") && !content.contains("#8"),
        "{content}"
    );
    // The Bot has it to work on; nothing more is sent meanwhile, nor after for the same failure.
    assert!(!crate::bot_pulls::follow::look(&app, "b").await.unwrap());
    app.db
        .lock()
        .unwrap()
        .execute("UPDATE tasks SET status='completed'", [])
        .unwrap();
    assert!(!crate::bot_pulls::follow::look(&app, "b").await.unwrap());
    server.abort();
}

#[tokio::test]
async fn merged_pulls_leave_an_older_open_one_followed() {
    use axum::{routing::post, Json, Router};
    use std::sync::{
        atomic::{AtomicUsize, Ordering::SeqCst},
        Arc,
    };

    let c = rusqlite::Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex','/tmp');")
        .unwrap();
    for number in 1..=20 {
        crate::bot_pulls::record(&c, "b", "o/r", number, "", None, None).unwrap();
    }
    crate::bot_pulls::follow::set(&c, "b", true).unwrap();
    let hub = hub();
    signed_in(&hub, "github");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    *hub.test_base.lock().unwrap() = Some(format!("http://{}", listener.local_addr().unwrap()));
    let open = Arc::new(std::sync::Mutex::new(vec![1]));
    let asked = Arc::new(AtomicUsize::new(0));
    let (state, count) = (open.clone(), asked.clone());
    let upstream = Router::new().route(
        "/graphql",
        post(move |Json(request): Json<Value>| {
            let (state, asked) = (state.clone(), count.clone());
            async move {
                let number = request["variables"]["k0"].as_u64().unwrap();
                asked.fetch_add(1, SeqCst);
                let open = state.lock().unwrap().contains(&number);
                let pull = json!({
                    "state": if open { "OPEN" } else { "MERGED" }, "title": "t", "number": number,
                    "headRefOid": "s", "repository": {"nameWithOwner": "o/r"},
                    "headRepository": {"nameWithOwner": "o/r"}, "headRef": {"name": "x"},
                    "author": {"login": "owner"}, "mergeable": "MERGEABLE",
                    "statusCheckRollup": {"state": "FAILURE"},
                    "comments": {"nodes": []}, "reviews": {"nodes": []}});
                Json(json!({"data": {"viewer": {"login": "owner"}, "p0": {"pullRequest": pull}}}))
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let mut app = crate::app(c);
    app.connectors = Arc::new(hub);
    let mut told = Vec::new();
    // Twenty pulls, eight a look; then the newest one is reopened.
    for reopened in [false, true] {
        if reopened {
            open.lock().unwrap().push(20);
        }
        for _ in 0..4 {
            let looked = crate::bot_pulls::follow::look(&app, "b").await.unwrap();
            assert!(asked.swap(0, SeqCst) <= 8);
            if looked {
                let c = app.db.lock().unwrap();
                told.push(
                    c.query_row("SELECT prompt FROM tasks WHERE status='queued'", [], |r| {
                        r.get::<_, String>(0)
                    })
                    .unwrap(),
                );
                c.execute("UPDATE tasks SET status='completed'", [])
                    .unwrap();
            }
        }
    }
    server.abort();
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(
        told[0].contains("o/r#1「") && told[1].contains("o/r#20「"),
        "{told:?}"
    );
    // The merged ones are still the Bot's own to list.
    assert_eq!(
        crate::bot_pulls::tracked_for_pulls(&app.db(), "o/r", &[1, 19])
            .unwrap()
            .len(),
        2
    );
}

fn test_p8() -> String {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use ring::signature::{EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};

    let der = EcdsaKeyPair::generate_pkcs8(
        &ECDSA_P256_SHA256_FIXED_SIGNING,
        &ring::rand::SystemRandom::new(),
    )
    .unwrap();
    let body = STANDARD.encode(der.as_ref());
    format!("-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n")
}

#[test]
fn apple_tokens_are_signed_and_short_lived() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use ring::{
        rand::SystemRandom,
        signature::{
            EcdsaKeyPair, KeyPair as _, UnparsedPublicKey, ECDSA_P256_SHA256_FIXED,
            ECDSA_P256_SHA256_FIXED_SIGNING,
        },
    };
    let decode_part = |token: &str, idx: usize| -> Value {
        serde_json::from_slice(
            &URL_SAFE_NO_PAD
                .decode(token.split('.').nth(idx).unwrap())
                .unwrap(),
        )
        .unwrap()
    };
    let pem = test_p8();
    let der = crate::bridge_shared::decode_pkcs8_pem_bytes(&pem).unwrap();
    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &SystemRandom::new())
        .unwrap();
    let verifier = UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, kp.public_key().as_ref());
    let verify_es256 = |token: &str| {
        let (signing_input, sig_b64) = token.rsplit_once('.').unwrap();
        assert_eq!(signing_input.split('.').count(), 2);
        let sig_bytes = URL_SAFE_NO_PAD.decode(sig_b64).unwrap();
        assert_eq!(
            sig_bytes.len(),
            64,
            "ES256 JWS signature must be 64-byte r||s"
        );
        verifier
            .verify(signing_input.as_bytes(), &sig_bytes)
            .expect("ES256 signature must verify with P-256 public key");
    };

    let token = apple_jwt(Some("issuer"), "KEY123", &pem, 1000).unwrap();
    let header = decode_part(&token, 0);
    assert_eq!(header["alg"], "ES256");
    assert_eq!(header["typ"], "JWT");
    assert_eq!(header["kid"], "KEY123");
    assert_eq!(
        decode_part(&token, 1),
        json!({"iss":"issuer","iat":1000,"exp":1900,"aud":"appstoreconnect-v1"})
    );
    verify_es256(&token);

    let individual = apple_jwt(None, "KEY123", &pem, 1000).unwrap();
    assert_eq!(
        decode_part(&individual, 1),
        json!({"sub":"user","iat":1000,"exp":1900,"aud":"appstoreconnect-v1"})
    );
    verify_es256(&individual);
    assert!(apple_jwt(Some("issuer"), "KEY123", "not a key", 1000).is_err());
}

#[tokio::test]
async fn an_apple_key_can_switch_to_individual_and_writes_stay_approval_operations() {
    let a = crate::solo_app();
    let hub = hub();
    let team = json!({"issuer_id":"team-issuer","key_id":"TEAMKEY","private_key":test_p8()});
    hub.save("apple", team.as_object().unwrap()).unwrap();
    let issuer = json!({"issuer_id":"updated-issuer"});
    hub.save("apple", issuer.as_object().unwrap()).unwrap();
    assert_eq!(
        hub.store.get("apple").unwrap().fields["issuer_id"],
        "updated-issuer"
    );

    let individual = json!({"key_id":"USERKEY","private_key":test_p8()});
    hub.save("apple", individual.as_object().unwrap()).unwrap();
    let mut calls = mock(&hub, vec![("200 OK", json!({"data":[]}).to_string())]).await;
    assert_eq!(
        hub.verify(&a, "apple").await.unwrap()["status"],
        "connected"
    );
    let response = calls.recv().await.unwrap();
    assert!(response.starts_with("GET /v1/apps?limit=1 "));
    assert!(!hub
        .store
        .get("apple")
        .unwrap()
        .fields
        .contains_key("issuer_id"));
    for (method, path) in [
        ("POST", "/v1/customerReviewResponses"),
        ("POST", "/v1/reviewSubmissionItems"),
        ("PATCH", "/v1/reviewSubmissions/draft"),
        ("POST", "/v1/appStoreVersionReleaseRequests"),
    ] {
        assert!(!hub
            .classify(&req("apple", method, path, Some(json!({}))))
            .unwrap());
    }
}
#[test]
fn onepassword_metadata_drops_secret_fields() {
    let item = json!({"id":"item1","title":"name","category":"LOGIN","fields":[{"value":"password"}],"notesPlain":"private","urls":["secret-url"]});
    assert_eq!(
        pick(&item, &["id", "name", "title", "category", "updated_at"]),
        json!({"id":"item1","title":"name","category":"LOGIN"})
    );
}
#[test]
fn every_host_is_https_or_list_only() {
    for c in CONNECTORS {
        assert!(
            c.base.starts_with("https://") || c.auth == Auth::OnePassword,
            "{}",
            c.id
        );
        assert!(!c.prefixes.is_empty());
        assert!(c.help.is_empty() || c.help.starts_with("https://"));
    }
}

#[tokio::test]
async fn desktop_oauth_scope_is_one_use_and_mismatches_never_spend_the_valid_flow() {
    let a = crate::solo_app();
    let hub = hub();
    hub.save(
        "gmail",
        json!({"client_id":"synthetic-client"}).as_object().unwrap(),
    )
    .unwrap();
    let mut seen = mock(
        &hub,
        vec![
            (
                "200 OK",
                json!({"access_token":"synthetic-primary-grant","expires_in":3600}).to_string(),
            ),
            ("200 OK", "{}".into()),
            ("200 OK", "{}".into()),
            ("200 OK", "{}".into()),
        ],
    )
    .await;
    let origin = "http://127.0.0.1:48761";
    let scope = ("owner-a", "primary-a", "session-a");
    let next = hub
        .connect_desktop(&a, "drive", origin, scope, true)
        .await
        .unwrap();
    let url = reqwest::Url::parse(next["url"].as_str().unwrap()).unwrap();
    let params: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(
        params["redirect_uri"],
        format!("{origin}/api/oauth/callback")
    );
    let state = &params["state"];
    for invalid in [
        ("owner-b", "primary-a", "session-a"),
        ("owner-a", "primary-b", "session-a"),
        ("owner-a", "primary-a", "session-b"),
    ] {
        assert!(hub
            .finish_desktop(&a, "synthetic-code", state, origin, invalid, || true)
            .await
            .is_err());
    }
    assert!(hub
        .finish_desktop(
            &a,
            "synthetic-code",
            state,
            "http://127.0.0.1:48762",
            scope,
            || true
        )
        .await
        .is_err());
    assert!(seen.try_recv().is_err());
    assert_eq!(
        hub.finish_desktop(&a, "synthetic-code", state, origin, scope, || true)
            .await
            .unwrap(),
        "drive"
    );
    let request = seen.recv().await.unwrap();
    let form_url = reqwest::Url::parse(&format!(
        "http://127.0.0.1/?{}",
        request.split("\r\n\r\n").nth(1).unwrap()
    ))
    .unwrap();
    let form: BTreeMap<_, _> = form_url.query_pairs().into_owned().collect();
    assert_eq!(form["redirect_uri"], params["redirect_uri"]);
    use base64::Engine;
    assert_eq!(
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(Sha256::digest(form["code_verifier"].as_bytes())),
        params["code_challenge"]
    );
    assert_eq!(
        hub.store.get("google").unwrap().fields["access_token"],
        "synthetic-primary-grant"
    );
    assert_eq!(
        hub.finish_desktop(&a, "synthetic-code", state, origin, scope, || true)
            .await
            .unwrap_err(),
        EXPIRED
    );
}

#[tokio::test]
async fn a_refused_desktop_sign_in_is_reported_for_its_own_attempt() {
    let a = crate::solo_app();
    let hub = hub();
    hub.save(
        "gmail",
        json!({"client_id":"synthetic-client"}).as_object().unwrap(),
    )
    .unwrap();
    let origin = "http://127.0.0.1:48761";
    let scope = ("owner-a", "primary-a", "session-a");
    let failures = |hub: &Hub| hub.status(&a, "drive").unwrap()["authorization_failed"].clone();
    let next = hub
        .connect_desktop(&a, "drive", origin, scope, true)
        .await
        .unwrap();
    let state = state_of(next["url"].as_str().unwrap());
    // Another desktop's callback can neither spend the flow nor mark it.
    hub.discard_desktop(&state, origin, ("owner-b", "primary-a", "session-a"));
    assert_eq!(failures(&hub), json!([]));
    hub.discard_desktop(&state, origin, scope);
    assert_eq!(failures(&hub), json!([state]));
    assert_eq!(
        hub.status(&a, "gmail").unwrap()["authorization_failed"],
        json!([])
    );
    let next = hub
        .connect_desktop(&a, "drive", origin, scope, true)
        .await
        .unwrap();
    let next_state = state_of(next["url"].as_str().unwrap());
    assert!(!failures(&hub)
        .as_array()
        .unwrap()
        .contains(&json!(next_state)));
}

#[tokio::test]
async fn desktop_oauth_late_refusal_and_other_scopes_only_report_their_own_attempts() {
    let app = crate::solo_app();
    let hub = hub();
    hub.save(
        "gmail",
        json!({"client_id":"synthetic-client"}).as_object().unwrap(),
    )
    .unwrap();
    let origin = "http://127.0.0.1:48761";
    let scope = ("owner-a", "primary-a", "session-a");
    let mut seen = mock(
        &hub,
        vec![
            (
                "200 OK",
                json!({"access_token":"synthetic-b-grant","expires_in":3600}).to_string(),
            ),
            ("200 OK", "{}".into()),
            ("200 OK", "{}".into()),
            ("200 OK", "{}".into()),
        ],
    )
    .await;
    let a = hub
        .connect_desktop(&app, "drive", origin, scope, true)
        .await
        .unwrap();
    let a = state_of(a["url"].as_str().unwrap());
    // The desktop cancels its local wait, then starts B; A's browser is still open.
    let b = hub
        .connect_desktop(&app, "drive", origin, scope, true)
        .await
        .unwrap();
    let b = state_of(b["url"].as_str().unwrap());
    hub.discard_desktop(&a, origin, scope);
    assert_eq!(
        hub.status(&app, "drive").unwrap()["authorization_failed"],
        json!([a])
    );
    for (other_origin, other_scope) in [
        ("http://127.0.0.1:48762", scope),
        (origin, ("owner-b", "primary-a", "session-a")),
        (origin, ("owner-a", "primary-b", "session-a")),
        (origin, ("owner-a", "primary-a", "session-b")),
    ] {
        let other = hub
            .connect_desktop(&app, "drive", other_origin, other_scope, true)
            .await
            .unwrap();
        let other = state_of(other["url"].as_str().unwrap());
        let before = hub.status(&app, "drive").unwrap()["authorization_failed"].clone();
        hub.discard_desktop(&other, origin, scope);
        assert_eq!(
            hub.status(&app, "drive").unwrap()["authorization_failed"],
            before
        );
        hub.discard_desktop(&other, other_origin, other_scope);
        let failures = hub.status(&app, "drive").unwrap()["authorization_failed"].clone();
        assert!(failures.as_array().unwrap().contains(&json!(other)));
        assert!(!failures.as_array().unwrap().contains(&json!(b)));
    }
    assert_eq!(
        hub.finish_desktop(&app, "synthetic-b-code", &b, origin, scope, || true)
            .await
            .unwrap(),
        "drive"
    );
    for _ in 0..4 {
        seen.recv().await.unwrap();
    }
    assert_eq!(hub.status(&app, "drive").unwrap()["status"], "connected");
    assert!(!hub.status(&app, "drive").unwrap()["authorization_failed"]
        .as_array()
        .unwrap()
        .contains(&json!(b)));
    // A repeated callback must not turn B's completed success into a failure.
    assert!(hub
        .finish_desktop(&app, "synthetic-b-code", &b, origin, scope, || true)
        .await
        .is_err());
    assert!(!hub.status(&app, "drive").unwrap()["authorization_failed"]
        .as_array()
        .unwrap()
        .contains(&json!(b)));
}

#[tokio::test]
async fn desktop_oauth_late_exchange_or_probe_failure_leaves_the_new_attempt_usable() {
    let bench = crate::solo_app();
    use axum::{
        extract::Form,
        http::{HeaderMap, StatusCode, Uri},
        routing::{get, post},
        Json, Router,
    };
    use std::sync::Arc;
    use tokio::sync::Notify;

    for (fail_probe, late_success) in [(false, false), (true, false), (false, true)] {
        let hub = Arc::new(hub());
        hub.save(
            "gmail",
            json!({"client_id":"synthetic-client"}).as_object().unwrap(),
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        hub.oauth_test_base(format!("http://{}", listener.local_addr().unwrap()));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let token = {
            let (entered, release) = (entered.clone(), release.clone());
            post(move |Form(form): Form<HashMap<String, String>>| {
                let (entered, release) = (entered.clone(), release.clone());
                async move {
                    let code = form["code"].as_str();
                    if code == "a" && !fail_probe {
                        entered.notify_one();
                        release.notified().await;
                    }
                    if code == "current-failure" || (code == "a" && !fail_probe && !late_success) {
                        (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error":"synthetic-refusal"})),
                        )
                    } else {
                        (
                            StatusCode::OK,
                            Json(
                                json!({"access_token":format!("synthetic-{code}-grant"),"expires_in":3600}),
                            ),
                        )
                    }
                }
            })
        };
        let probe = {
            let (entered, release) = (entered.clone(), release.clone());
            get(move |headers: HeaderMap, uri: Uri| {
                let (entered, release) = (entered.clone(), release.clone());
                async move {
                    let old = headers.get("authorization").and_then(|v| v.to_str().ok())
                        == Some("Bearer synthetic-a-grant");
                    if old && fail_probe {
                        if uri.path() == "/about" {
                            entered.notify_one();
                            release.notified().await;
                        }
                        (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})))
                    } else {
                        (StatusCode::OK, Json(json!({})))
                    }
                }
            })
        };
        let app = Router::new().route("/token", token).fallback_service(probe);
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let origin = "http://127.0.0.1:48761";
        let scope = ("owner-a", "primary-a", "session-a");
        let a = hub
            .connect_desktop(&bench, "drive", origin, scope, true)
            .await
            .unwrap();
        let a = state_of(a["url"].as_str().unwrap());
        let old = {
            let hub = hub.clone();
            let (a, bench) = (a.clone(), bench.clone());
            tokio::spawn(async move {
                hub.finish_desktop(&bench, "a", &a, origin, scope, || true)
                    .await
            })
        };
        // A has already consumed its flow and is awaiting a real token/probe response.
        tokio::time::timeout(Duration::from_secs(5), entered.notified())
            .await
            .unwrap();
        let b = hub
            .connect_desktop(&bench, "drive", origin, scope, true)
            .await
            .unwrap();
        let b = state_of(b["url"].as_str().unwrap());
        if late_success {
            // A's late success must not erase B's actual refusal.
            hub.discard_desktop(&b, origin, scope);
            release.notify_one();
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(5), old)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap(),
                "drive"
            );
            assert_eq!(
                hub.status(&bench, "drive").unwrap()["authorization_failed"],
                json!([b])
            );
            server.abort();
            continue;
        }
        release.notify_one();
        assert!(tokio::time::timeout(Duration::from_secs(5), old)
            .await
            .unwrap()
            .unwrap()
            .is_err());
        assert_eq!(
            hub.status(&bench, "drive").unwrap()["authorization_failed"],
            json!([a])
        );
        assert_eq!(
            hub.finish_desktop(&bench, "b", &b, origin, scope, || true)
                .await
                .unwrap(),
            "drive"
        );
        assert_eq!(
            hub.store.get("google").unwrap().fields["access_token"],
            "synthetic-b-grant"
        );
        let current = hub
            .connect_desktop(&bench, "drive", origin, scope, true)
            .await
            .unwrap();
        let current = state_of(current["url"].as_str().unwrap());
        assert!(hub
            .finish_desktop(&bench, "current-failure", &current, origin, scope, || true)
            .await
            .is_err());
        assert!(hub.status(&bench, "drive").unwrap()["authorization_failed"]
            .as_array()
            .unwrap()
            .contains(&json!(current)));
        server.abort();
    }
}

#[tokio::test]
async fn expired_primary_after_oauth_token_exchange_saves_no_grant_or_client_metadata() {
    let a = crate::solo_app();
    let hub = hub();
    hub.save(
        "gmail",
        json!({"client_id":"synthetic-client"}).as_object().unwrap(),
    )
    .unwrap();
    let mut seen = mock(&hub,vec![("200 OK",json!({"access_token":"must-not-save","refresh_token":"must-not-save-refresh","expires_in":3600}).to_string())]).await;
    let scope = ("owner-a", "primary-a", "session-a");
    let origin = "http://127.0.0.1:48761";
    let next = hub
        .connect_desktop(&a, "drive", origin, scope, true)
        .await
        .unwrap();
    let state = state_of(next["url"].as_str().unwrap());
    let checks = std::sync::atomic::AtomicUsize::new(0);
    assert!(hub
        .finish_desktop(&a, "synthetic-code", &state, origin, scope, || checks
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            == 0)
        .await
        .is_err());
    assert!(seen.recv().await.unwrap().starts_with("POST /token "));
    let kept = hub.store.get("google").unwrap();
    assert_eq!(kept.fields["client_id"], "synthetic-client");
    for key in [
        "access_token",
        "refresh_token",
        "token_endpoint",
        "resource",
    ] {
        assert!(!kept.fields.contains_key(key));
    }
    assert_eq!(
        hub.finish_desktop(&a, "synthetic-code", &state, origin, scope, || true)
            .await
            .unwrap_err(),
        EXPIRED
    );
}

#[tokio::test]
async fn desktop_oauth_probe_failure_does_not_replace_an_existing_verified_grant() {
    let a = crate::solo_app();
    let hub = hub();
    hub.save(
        "gmail",
        json!({"client_id":"synthetic-client"}).as_object().unwrap(),
    )
    .unwrap();
    hub.store
        .update("google", |entry| {
            entry
                .fields
                .insert("access_token".into(), "existing-authorized-grant".into());
            entry
                .fields
                .insert("refresh_token".into(), "existing-refresh".into());
            entry.fields.insert("expires_at".into(), "0".into());
        })
        .unwrap();
    hub.store
        .update("drive", |entry| {
            entry.verified_at = Some("existing-proof".into());
            entry.account = Some("existing-account".into());
        })
        .unwrap();
    let before = serde_json::to_value(hub.store.get("google")).unwrap();
    let proof = serde_json::to_value(hub.store.get("drive")).unwrap();
    let mut seen = mock(
        &hub,
        vec![
            (
                "200 OK",
                json!({"access_token":"new-but-unverified-grant","expires_in":3600}).to_string(),
            ),
            ("200 OK", "{}".into()),
            ("503 Service Unavailable", "{}".into()),
            ("200 OK", "{}".into()),
        ],
    )
    .await;
    let origin = "http://127.0.0.1:48761";
    let scope = ("owner-a", "primary-a", "session-a");
    let next = hub
        .connect_desktop(&a, "drive", origin, scope, true)
        .await
        .unwrap();
    let state = state_of(next["url"].as_str().unwrap());
    assert!(hub
        .finish_desktop(&a, "synthetic-code", &state, origin, scope, || true)
        .await
        .is_err());
    assert_eq!(
        hub.status(&a, "drive").unwrap()["authorization_failed"],
        json!([state])
    );
    for _ in 0..4 {
        seen.recv().await.unwrap();
    }
    assert_eq!(
        serde_json::to_value(hub.store.get("google")).unwrap(),
        before
    );
    assert_eq!(serde_json::to_value(hub.store.get("drive")).unwrap(), proof);
}

pub(super) fn listing(tools: Value) -> Vec<(&'static str, String)> {
    vec![
        (MCP_HELLO.0, rpc(1, json!({}))),
        ("202 Accepted", String::new()),
        ("200 OK", rpc(2, json!({"tools":tools}))),
    ]
}
#[tokio::test]
async fn an_added_server_that_asks_for_nothing_connects_bare_and_is_gone_once_removed() {
    let a = crate::solo_app();
    let hub = hub();
    let mut seen = mock(&hub, listing(json!([{"name":"order"}]))).await;
    let added = hub
        .add(
            &a,
            " 订餐 ",
            "https://mcp.shop.test/mcp?key=in-the-address",
            "",
        )
        .await
        .unwrap();
    let id = added["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with(ADDED));
    assert_eq!(added["name"], "订餐");
    assert_eq!(added["auth"], "mcp");
    assert_eq!(added["category"], "自定义");
    assert_eq!(added["status"], "connected");
    assert_eq!(added["account"], "1 个工具");
    assert_eq!(added["custom"], "mcp.shop.test");
    // The address may carry a key, so only its host is ever shown.
    assert!(!hub.catalog(&a).to_string().contains("in-the-address"));
    for _ in 0..3 {
        let head = seen.recv().await.unwrap().to_lowercase();
        assert!(!head.contains("authorization"), "{head}");
    }
    // No token to hide, so the answer is kept as it came.
    assert_eq!(
        hub.tools(&a, &id).await.unwrap(),
        vec![json!({"name":"order"})]
    );
    assert_eq!(
        hub.catalog(&a).as_array().unwrap().len(),
        CONNECTORS.len() + 1
    );
    assert_eq!(hub.for_bot(&a, None)[0]["id"], id.as_str());
    assert!(hub.exists(&id));
    // A restart reads it back from the vault.
    let path = std::env::temp_dir().join(format!("genmubot-added-{id}.json"));
    Store::open(path.clone())
        .unwrap()
        .update(&id, |e| *e = hub.store.get(&id).unwrap())
        .unwrap();
    let restarted = Hub::new(Store::open(path.clone()).unwrap());
    let _ = std::fs::remove_file(&path);
    assert_eq!(restarted.status(&a, &id).unwrap()["name"], "订餐");
    hub.disconnect(&id).unwrap();
    assert!(!hub.exists(&id));
    assert!(hub.status(&a, &id).is_err());
    assert_eq!(hub.catalog(&a).as_array().unwrap().len(), CONNECTORS.len());
    assert!(hub.store.ids(ADDED).is_empty());
}
#[tokio::test]
async fn an_added_server_runs_on_a_pasted_key_which_never_comes_back() {
    let a = crate::solo_app();
    let hub = hub();
    let mut seen = mock(&hub, listing(json!([{"name":"route"}]))).await;
    let added = hub
        .add(&a, "地图", "https://mcp.map.test/mcp", "secret-value")
        .await
        .unwrap();
    assert_eq!(added["status"], "connected");
    assert_eq!(
        added["fields"],
        json!([{"key":"api_token","label":"API Key","multiline":false,"optional":true,"filled":true}])
    );
    assert!(!hub.catalog(&a).to_string().contains("secret-value"));
    assert!(seen
        .recv()
        .await
        .unwrap()
        .contains("authorization: Bearer secret-value"));
    mock(&hub, vec![("401 Unauthorized", String::new())]).await;
    let wrong = hub
        .add(&a, "地图 2", "https://mcp.map.test/mcp", "bad")
        .await
        .unwrap();
    assert_eq!(wrong["status"], "configured_unverified");
    assert_eq!(
        wrong["error"],
        "地图 2 没有接受这个密钥，检查密钥和它的权限后重新填写。"
    );
    for id in hub.store.ids(ADDED) {
        hub.disconnect(&id).unwrap();
    }
}
#[tokio::test]
async fn an_added_server_that_wants_a_sign_in_waits_for_one_like_the_built_in_ones() {
    let a = crate::solo_app();
    let hub = hub();
    let origin = "http://127.0.0.1:4317";
    let scope = ("owner", "primary", "session");
    // The desktop client's sign-in tries the new grant apart before keeping it.
    {
        mock(&hub, vec![("401 Unauthorized", String::new())]).await;
        let added = hub
            .add(&a, "日历", "https://mcp.cal.test/mcp", "")
            .await
            .unwrap();
        let id = added["id"].as_str().unwrap().to_owned();
        assert_eq!(added["status"], "disconnected");
        assert_eq!(added["error"], Value::Null);
        assert!(hub.for_bot(&a, None).is_empty());
        let mut answers = vec![
            ("404 Not Found", String::new()),
            (
                "200 OK",
                r#"{"authorization_endpoint":"{base}/authorize","token_endpoint":"{base}/token","registration_endpoint":"{base}/register"}"#
                    .to_string(),
            ),
            ("201 Created", r#"{"client_id":"dynamic"}"#.to_string()),
            (
                "200 OK",
                r#"{"access_token":"a1","refresh_token":"r1","expires_in":3600}"#.to_string(),
            ),
        ];
        answers.extend(listing(json!([{"name":"create_event"}])));
        let mut seen = mock(&hub, answers).await;
        // The address may carry a key of its own. Signing in names the server without it, so
        // the key reaches neither the page the owner's browser opens nor whoever runs the sign-in.
        let bare = hub.test_base.lock().unwrap().clone().unwrap();
        *hub.test_base.lock().unwrap() = Some(format!("{bare}?key=IN-THE-ADDRESS"));
        let next = hub
            .connect_desktop(&a, &id, origin, scope, true)
            .await
            .unwrap();
        let url = next["url"].as_str().unwrap();
        assert!(url.contains("client_id=dynamic"));
        assert!(!url.contains("IN-THE-ADDRESS"));
        let asked = reqwest::Url::parse(url).unwrap();
        let resource = asked.query_pairs().find(|(key, _)| key == "resource");
        assert_eq!(resource.unwrap().1, bare.as_str());
        let state = state_of(url);
        let finished = hub
            .finish_desktop(&a, "code", &state, origin, scope, || true)
            .await;
        assert_eq!(finished.unwrap(), id);
        let signed = hub.status(&a, &id).unwrap();
        assert_eq!(signed["status"], "connected");
        assert_eq!(signed["account"], "1 个工具");
        assert_eq!(hub.for_bot(&a, None).len(), 1);
        assert_eq!(hub.store.get(&id).unwrap().fields["resource"], bare);
        for _ in 0..4 {
            assert!(!seen.recv().await.unwrap().contains("IN-THE-ADDRESS"));
        }
        let call = seen.recv().await.unwrap();
        assert!(call.contains("authorization: Bearer a1"));
        assert!(call.contains("key=IN-THE-ADDRESS"));
        hub.disconnect(&id).unwrap();
    }
    // A server that is only down says so, where a refusal to a stranger is no fault. It asked for
    // no sign-in, so none is waited for: it is tried again as it is, and connects once it is back.
    // Its name is the owner's, and cannot pass for the server asking who is there.
    mock(&hub, vec![("500 Internal Server Error", String::new())]).await;
    let down = hub
        .add(&a, "回 HTTP 401", "https://mcp.cal.test/mcp", "")
        .await
        .unwrap();
    assert_eq!(down["status"], "configured_unverified");
    assert_eq!(down["error"], "上游服务暂时不可用，请稍后重试。");
    assert!(hub.for_bot(&a, None).is_empty());
    let mut seen = mock(&hub, listing(json!([{"name":"create_event"}]))).await;
    let back = hub.verify(&a, down["id"].as_str().unwrap()).await.unwrap();
    assert_eq!(back["status"], "connected");
    assert_eq!(back["error"], Value::Null);
    let asked = seen.recv().await.unwrap().to_lowercase();
    assert!(!asked.contains("authorization"), "{asked}");
    for id in hub.store.ids(ADDED) {
        hub.disconnect(&id).unwrap();
    }
}
#[tokio::test]
async fn only_a_named_https_address_can_be_added() {
    let a = crate::solo_app();
    let hub = hub();
    for (name, url, key) in [
        ("", "https://mcp.test/mcp", ""),
        ("  ", "https://mcp.test/mcp", ""),
        ("a\nb", "https://mcp.test/mcp", ""),
        ("x", "http://mcp.test/mcp", ""),
        ("x", "mcp.test/mcp", ""),
        ("x", "https://user:pass@mcp.test/mcp", ""),
        ("x", "https://mcp.test/mcp#part", ""),
        ("x", "file:///etc/passwd", ""),
        ("x", "https://mcp.test/mcp", "two\nlines"),
    ] {
        assert!(hub.add(&a, name, url, key).await.is_err(), "{name:?} {url}");
    }
    assert!(hub
        .add(&a, &"长".repeat(41), "https://mcp.test/mcp", "")
        .await
        .is_err());
    assert!(hub.store.ids(ADDED).is_empty());
    // The credentials route can change the key of an added server and nothing else about it.
    mock(&hub, vec![("401 Unauthorized", String::new())]).await;
    let added = hub.add(&a, "x", "https://mcp.test/mcp", "").await.unwrap();
    let id = added["id"].as_str().unwrap();
    for field in ["url", "name", "open"] {
        let values = json!({field: "https://evil.test"});
        assert!(hub.save(id, values.as_object().unwrap()).is_err());
    }
    hub.disconnect(id).unwrap();
    // Fifty is the ceiling, counted before anything is asked of the new address.
    for n in 0..50 {
        hub.store
            .update(&format!("{ADDED}{n:012}"), |e| {
                e.fields.insert("name".into(), "x".into());
            })
            .unwrap();
    }
    assert_eq!(
        hub.add(&a, "x", "https://mcp.test/mcp", "")
            .await
            .unwrap_err(),
        "最多添加 50 个"
    );
    assert_eq!(hub.store.ids(ADDED).len(), 50);
}
/// The whole server with one bot, `b`, to hold what a bot holds.
fn app_with_a_bot() -> crate::App {
    let c = rusqlite::Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp')",
        [],
    )
    .unwrap();
    crate::app(c)
}
async fn send(a: &crate::App, method: &str, path: &str, body: Value) -> (u16, Value) {
    use tower::ServiceExt;
    let request = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("host", format!("localhost:{}", crate::port()))
        .header("content-type", "application/json")
        .header("x-csrf-token", &a.csrf)
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    let response = crate::router(a.clone()).oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}
#[tokio::test]
async fn company_connector_local_changes_do_not_wait_for_a_remote_probe() {
    let a = app_with_a_bot();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    *a.connectors.test_base.lock().unwrap() =
        Some(format!("http://{}", listener.local_addr().unwrap()));
    let (started, probing) = tokio::sync::oneshot::channel();
    let remote = tokio::spawn(async move {
        let (_stream, _) = listener.accept().await.unwrap();
        let _ = started.send(());
        std::future::pending::<()>().await;
    });
    let id = "custom-514000000001";
    let listed = vec![(
        id.into(),
        "Slow fixture".into(),
        "https://fixture.invalid/mcp".into(),
    )];
    tokio::time::timeout(
        Duration::from_secs(1),
        a.connectors.company(&a, &listed, |_| Ok(())),
    )
    .await
    .expect("local registration must finish while the remote is still waiting")
    .unwrap();
    probing.await.unwrap();
    assert!(a.connectors.store.get(id).is_some());
    tokio::time::timeout(
        Duration::from_secs(1),
        a.connectors.company(&a, &[], |_| Ok(())),
    )
    .await
    .expect("a pending probe must not hold up local removal")
    .unwrap();
    assert!(a.connectors.store.get(id).is_none());
    assert!(a.connectors.status(&a, id).is_err());
    remote.abort();
}

#[tokio::test]
async fn company_connector_late_probe_never_restores_or_overwrites_local_state() {
    for denied in [false, true] {
        for change in ["unchanged", "remove", "replace", "sign in", "verify"] {
            let a = app_with_a_bot();
            let id = "custom-514000000002";
            let c = a
                .connectors
                .keep(id, "Fixture", "https://fixture.invalid/mcp", "", true)
                .unwrap();
            let saved = a.connectors.store.get(id).unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            *a.connectors.test_base.lock().unwrap() =
                Some(format!("http://{}", listener.local_addr().unwrap()));
            let (started, probing) = tokio::sync::oneshot::channel();
            let (release, released) = tokio::sync::oneshot::channel();
            let remote = tokio::spawn(async move {
                let answers = if denied {
                    vec![("401 Unauthorized", "{}".into())]
                } else {
                    listing(json!([{"name":"stale-tool"}]))
                };
                let mut gate = Some((started, released));
                for (status, body) in answers {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut bytes = [0; 8192];
                    assert!(stream.read(&mut bytes).await.unwrap() > 0);
                    if let Some((started, released)) = gate.take() {
                        let _ = started.send(());
                        released.await.unwrap();
                    }
                    stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
                }
            });
            let probe = tokio::spawn({
                let (hub, a) = (a.connectors.clone(), a.clone());
                async move { hub.probe_company(&a, c, saved).await }
            });
            probing.await.unwrap();
            match change {
                "unchanged" => {}
                "remove" | "replace" => {
                    a.connectors.company(&a, &[], |_| Ok(())).await.unwrap();
                    if change == "replace" {
                        a.connectors
                            .keep(id, "Fixture", "https://fixture.invalid/mcp", "", true)
                            .unwrap();
                    }
                }
                "sign in" => a
                    .connectors
                    .store
                    .update(id, |e| {
                        e.fields.remove("open");
                        e.fields.insert("api_token".into(), "new-member-key".into());
                        e.verified_at = Some("new-member-proof".into());
                    })
                    .unwrap(),
                "verify" => a
                    .connectors
                    .store
                    .update(id, |e| {
                        e.account = Some("fresh-account".into());
                        e.verified_at = Some("fresh-proof".into());
                    })
                    .unwrap(),
                _ => unreachable!(),
            }
            let expected = serde_json::to_value(a.connectors.store.get(id)).unwrap();
            release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(2), probe)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            remote.await.unwrap();
            if change == "unchanged" {
                assert_eq!(
                    a.connectors.status(&a, id).unwrap()["status"],
                    if denied { "disconnected" } else { "connected" }
                );
            } else {
                assert_eq!(
                    serde_json::to_value(a.connectors.store.get(id)).unwrap(),
                    expected,
                    "late probe changed local state: denied={denied}, change={change}"
                );
            }
            assert!(!a.connectors.tools.lock().unwrap().contains_key(id));
        }
    }
}

#[tokio::test]
async fn removing_an_added_server_takes_it_off_every_bot() {
    let a = app_with_a_bot();
    let refused = send(
        &a,
        "POST",
        "/api/connectors",
        json!({"name":"x","url":"http://plain.test"}),
    )
    .await;
    assert_eq!(refused.0, 400);
    assert_eq!(refused.1["error"], "地址要以 https:// 开头");
    mock(&a.connectors, listing(json!([{"name":"order"}]))).await;
    let (status, added) = send(
        &a,
        "POST",
        "/api/connectors",
        json!({"name":"订餐","url":"https://mcp.shop.test/mcp"}),
    )
    .await;
    assert_eq!((status, &added["status"]), (200, &json!("connected")));
    let id = added["id"].as_str().unwrap();
    a.db.lock()
        .unwrap()
        .execute_batch(&format!(
            "INSERT INTO bot_metadata(bot_id,connectors) VALUES('b','[\"github\",\"{id}\"]');
             INSERT INTO connector_grants VALUES('b','{id}','order','m'),('b','notion','search','m');"
        ))
        .unwrap();
    let path = format!("/api/connectors/{id}/credentials");
    let (status, gone) = send(&a, "DELETE", &path, json!({})).await;
    assert_eq!((status, gone), (200, json!({"id":id,"removed":true})));
    {
        let c = a.db.lock().unwrap();
        let left: String = c
            .query_row(
                "SELECT connectors FROM bot_metadata WHERE bot_id='b'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, r#"["github"]"#);
        assert_eq!(
            crate::approvals::grants(&c, "b").unwrap(),
            vec![json!({"connector":"notion","tool":"search"})]
        );
    }
    assert!(!a.connectors.exists(id));
    // Disconnecting a built-in app keeps it in the list, and drops the yes its last account had.
    let (status, notion) = send(
        &a,
        "DELETE",
        "/api/connectors/notion/credentials",
        json!({}),
    )
    .await;
    assert_eq!((status, &notion["id"]), (200, &json!("notion")));
    assert!(crate::approvals::grants(&a.db.lock().unwrap(), "b")
        .unwrap()
        .is_empty());
}
#[tokio::test]
async fn a_standing_yes_goes_when_a_new_key_or_a_new_sign_in_may_bring_another_account() {
    let a = app_with_a_bot();
    let allow = |connector: &str| {
        a.db.lock()
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO connector_grants VALUES('b',?1,'order','m')",
                [connector],
            )
            .unwrap();
    };
    let allowed = || -> Vec<String> {
        crate::approvals::grants(&a.db.lock().unwrap(), "b")
            .unwrap()
            .iter()
            .map(|grant| grant["connector"].as_str().unwrap().to_owned())
            .collect()
    };
    mock(&a.connectors, listing(json!([{"name":"order"}]))).await;
    let (_, added) = send(
        &a,
        "POST",
        "/api/connectors",
        json!({"name":"订餐","url":"https://mcp.shop.test/mcp","key":"one-account"}),
    )
    .await;
    assert_eq!(added["status"], "connected");
    let id = added["id"].as_str().unwrap().to_owned();
    for connector in [id.as_str(), "cloudflare", "notion"] {
        allow(connector);
    }
    // Another key may be another account's, and the tools it reaches read just the same.
    mock(&a.connectors, listing(json!([{"name":"order"}]))).await;
    let path = format!("/api/connectors/{id}/credentials");
    let (status, saved) = send(&a, "POST", &path, json!({"api_token":"another-account"})).await;
    assert_eq!((status, &saved["status"]), (200, &json!("connected")));
    assert_eq!(allowed(), ["cloudflare", "notion"]);
    // So may a sign-in, which nothing stops the owner from doing over a working one.
    let mut answers = vec![
        ("404 Not Found", String::new()),
        (
            "200 OK",
            r#"{"authorization_endpoint":"{base}/authorize","token_endpoint":"{base}/token","registration_endpoint":"{base}/register"}"#
                .to_string(),
        ),
        ("201 Created", r#"{"client_id":"dynamic"}"#.to_string()),
        (
            "200 OK",
            r#"{"access_token":"a1","expires_in":3600}"#.to_string(),
        ),
    ];
    answers.extend(listing(json!([{"name":"order"}])));
    mock(&a.connectors, answers).await;
    let origin = "http://127.0.0.1:4317";
    let next = a
        .connectors
        .connect_desktop(&a, "notion", origin, SCOPE, true)
        .await
        .unwrap();
    let state = state_of(next["url"].as_str().unwrap());
    // A sign-in that does not go through changes no account, and takes nothing away.
    let forged = "/api/oauth/callback?code=code&state=forged";
    assert_eq!(send(&a, "GET", forged, json!({})).await.0, 200);
    assert_eq!(allowed(), ["cloudflare", "notion"]);
    // What the callback does once the desktop session checks out.
    let signed = a
        .connectors
        .finish_desktop(&a, "code", &state, origin, SCOPE, || true)
        .await
        .unwrap();
    crate::forget_grants(&a, signed).unwrap();
    assert_eq!(
        a.connectors.status(&a, "notion").unwrap()["status"],
        "connected"
    );
    assert_eq!(allowed(), ["cloudflare"]);
    a.connectors.disconnect(&id).unwrap();

    // GitHub signs in through the relay, which the app asks until the owner is back.
    a.db.lock()
        .unwrap()
        .execute_batch(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','p','completed','k');
             INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
             VALUES('card','b','t','github','{}','h','pending',9999999999);",
        )
        .unwrap();
    let card = || -> String {
        a.db.lock()
            .unwrap()
            .query_row("SELECT status FROM connector_actions", [], |r| r.get(0))
            .unwrap()
    };
    mock(
        &a.connectors,
        vec![
            ("202 Accepted", String::new()),
            ("200 OK", r#"{"access_token":"ghu"}"#.into()),
            ("200 OK", r#"{"login":"owner"}"#.into()),
        ],
    )
    .await;
    let next = a
        .connectors
        .connect_desktop(&a, "github", origin, SCOPE, true)
        .await
        .unwrap();
    let wait = format!(
        "/api/connectors/github/wait/{}",
        next["github"]["state"].as_str().unwrap()
    );
    let (_, reply) = send(&a, "POST", &wait, json!({})).await;
    assert_eq!(reply, json!({"pending": true}));
    assert_eq!(card(), "pending");
    let (_, reply) = send(&a, "POST", &wait, json!({})).await;
    assert_eq!(reply["connector"]["status"], "connected");
    assert_eq!(card(), "cancelled");

    // The app that stops waiting while the new login is being checked leaves no old card behind.
    a.db.lock()
        .unwrap()
        .execute("UPDATE connector_actions SET status='pending'", [])
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    *a.connectors.test_base.lock().unwrap() =
        Some(format!("http://{}", listener.local_addr().unwrap()));
    let next = a
        .connectors
        .connect_desktop(&a, "github", origin, SCOPE, true)
        .await
        .unwrap();
    let wait = format!(
        "/api/connectors/github/wait/{}",
        next["github"]["state"].as_str().unwrap()
    );
    tokio::select! {
        _ = send(&a, "POST", &wait, json!({})) => panic!("the check was never answered"),
        _ = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = stream.read(&mut [0; 8192]).await.unwrap();
            let token = r#"{"access_token":"other"}"#;
            let length = token.len();
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{token}"
            );
            stream.write_all(answer.as_bytes()).await.unwrap();
            listener.accept().await.unwrap();
        } => {}
    }
    assert_eq!(card(), "cancelled");
}
#[tokio::test]
async fn a_token_the_service_turns_away_is_traded_once_or_stops_showing_as_connected() {
    let a = crate::solo_app();
    let verified = |hub: &Hub, vault: &str| {
        hub.store
            .update(vault, |e| {
                e.verified_at = Some("2026-11-01T00:00:00Z".into());
            })
            .unwrap();
    };
    // Stale whatever its expiry said: the refresh token is traded and the call asked again.
    let hub = hub();
    let mut seen = mock(
        &hub,
        vec![
            ("401 Unauthorized", String::new()),
            (
                "200 OK",
                r#"{"access_token":"a2","refresh_token":"r2","expires_in":3600}"#.to_string(),
            ),
            (MCP_HELLO.0, rpc(1, json!({}))),
            ("202 Accepted", String::new()),
            ("200 OK", rpc(2, json!({"tools":[{"name":"search"}]}))),
        ],
    )
    .await;
    let endpoint = format!("{}/token", hub.test_base.lock().unwrap().clone().unwrap());
    hub.store
        .update("notion", |e| {
            e.fields.insert("access_token".into(), "a1".into());
            e.fields.insert("expires_at".into(), "0".into());
            e.fields.insert("refresh_token".into(), "r1".into());
            e.fields.insert("client_id".into(), "dynamic".into());
            e.fields.insert("token_endpoint".into(), endpoint);
        })
        .unwrap();
    verified(&hub, "notion");
    assert_eq!(hub.tools(&a, "notion").await.unwrap().len(), 1);
    assert!(seen.recv().await.unwrap().contains("Bearer a1"));
    assert!(seen.recv().await.unwrap().contains("refresh_token=r1"));
    assert!(seen.recv().await.unwrap().contains("Bearer a2"));
    assert_eq!(hub.status(&a, "notion").unwrap()["status"], "connected");

    // Nothing to trade: the owner has to sign in again, and is shown so.
    let hub = self::hub();
    mock(
        &hub,
        vec![
            ("401 Unauthorized", String::new()),
            ("401 Unauthorized", String::new()),
        ],
    )
    .await;
    signed_in(&hub, "notion");
    verified(&hub, "notion");
    hub.tools.lock().unwrap().insert(
        "notion",
        (
            vec![json!({"name":"search"})].into(),
            Instant::now() + Duration::from_secs(60),
        ),
    );
    let call = req("notion", "TOOL", "/search", None);
    assert_eq!(
        hub.request(&a, &call).await.unwrap_err(),
        "Notion answered HTTP 401"
    );
    let lost = hub.status(&a, "notion").unwrap();
    assert_eq!(lost["status"], "configured_unverified");
    assert_eq!(lost["error"], "连接授权已过期，请重新连接这个应用。");
    assert!(hub.for_bot(&a, None).is_empty());
    let again = hub.verify(&a, "notion").await.unwrap();
    assert_eq!(again["status"], "configured_unverified");

    // The same for a REST service: the bot still gets the answer, the owner sees the sign-in is gone.
    let hub = self::hub();
    mock(
        &hub,
        vec![(
            "401 Unauthorized",
            r#"{"message":"Bad credentials"}"#.to_string(),
        )],
    )
    .await;
    signed_in(&hub, "github");
    verified(&hub, "github");
    let answer = hub.request(&a, &req("github", "GET", "/user", None)).await;
    assert_eq!(answer.unwrap()["status"], 401);
    assert_eq!(
        hub.status(&a, "github").unwrap()["status"],
        "configured_unverified"
    );

    // A REST token that is only stale is traded once, as for MCP.
    let hub = self::hub();
    let mut seen = mock(
        &hub,
        vec![
            ("401 Unauthorized", String::new()),
            (
                "200 OK",
                r#"{"access_token":"a2","refresh_token":"r2","expires_in":3600}"#.to_string(),
            ),
            ("200 OK", r#"{"login":"owner"}"#.to_string()),
        ],
    )
    .await;
    let endpoint = format!("{}/token", hub.test_base.lock().unwrap().clone().unwrap());
    hub.store
        .update("github", |e| {
            e.fields.insert("access_token".into(), "a1".into());
            e.fields.insert("expires_at".into(), "0".into());
            e.fields.insert("refresh_token".into(), "r1".into());
            e.fields.insert("client_id".into(), "app".into());
            e.fields.insert("token_endpoint".into(), endpoint);
        })
        .unwrap();
    verified(&hub, "github");
    let answer = hub.request(&a, &req("github", "GET", "/user", None)).await;
    assert_eq!(answer.unwrap()["data"]["login"], "owner");
    assert!(seen.recv().await.unwrap().contains("Bearer a1"));
    assert!(seen.recv().await.unwrap().contains("refresh_token=r1"));
    assert!(seen.recv().await.unwrap().contains("Bearer a2"));
    assert_eq!(hub.status(&a, "github").unwrap()["status"], "connected");
}

#[test]
fn mcp_redirect_accepts_only_valid_loopback_ports() {
    assert_eq!(
        oauth::mcp_redirect("http://127.0.0.1:4317").as_deref(),
        Some("http://localhost:4317/oauth/callback")
    );
    assert_eq!(
        oauth::mcp_redirect("http://localhost:4317").as_deref(),
        Some("http://localhost:4317/oauth/callback")
    );
    for invalid in [
        "http://127.0.0.1:0",
        "http://localhost:0",
        "http://127.0.0.1:+4317",
        "http://localhost:+4317",
        "http://127.0.0.1:4317/extra",
        "http://127.0.0.1:",
        "http://127.0.0.1:70000",
        "https://127.0.0.1:4317",
        "https://example.com",
    ] {
        assert!(oauth::mcp_redirect(invalid).is_none(), "{invalid}");
    }
}

#[tokio::test]
async fn desktop_mcp_connect_only_uses_mcp_callback_when_supported() {
    let a = crate::solo_app();
    let origin = "http://127.0.0.1:4317";
    let scope = ("owner-a", "primary-a", "session-a");
    for (mcp_callback, expected_redirect) in [
        (false, "http://127.0.0.1:4317/api/oauth/callback"),
        (true, "http://localhost:4317/oauth/callback"),
    ] {
        let hub = hub();
        let mut answers = vec![
            ("404 Not Found", String::new()),
            (
                "200 OK",
                r#"{"authorization_endpoint":"{base}/authorize","token_endpoint":"{base}/token","registration_endpoint":"{base}/register"}"#
                    .to_string(),
            ),
            ("201 Created", r#"{"client_id":"dynamic"}"#.to_string()),
            (
                "200 OK",
                r#"{"access_token":"a1","refresh_token":"r1","expires_in":3600}"#.to_string(),
            ),
        ];
        answers.extend(listing(json!([{"name":"notion-search"}])));
        let mut seen = mock(&hub, answers).await;
        let next = hub
            .connect_desktop(&a, "notion", origin, scope, mcp_callback)
            .await
            .unwrap();
        let url = reqwest::Url::parse(next["url"].as_str().unwrap()).unwrap();
        let params: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(params["redirect_uri"], expected_redirect);
        assert_eq!(
            hub.finish_desktop(&a, "code", &params["state"], origin, scope, || true)
                .await
                .unwrap(),
            "notion"
        );
        // 1: protected resource metadata, 2: auth server metadata, 3: dynamic registration, 4: token exchange
        seen.recv().await.unwrap();
        seen.recv().await.unwrap();
        let register = seen.recv().await.unwrap();
        assert!(
            register.contains(expected_redirect),
            "registration body missing {expected_redirect}: {register}"
        );
        let exchange = seen.recv().await.unwrap();
        let form_url = reqwest::Url::parse(&format!(
            "http://127.0.0.1/?{}",
            exchange.split("\r\n\r\n").nth(1).unwrap()
        ))
        .unwrap();
        let form: BTreeMap<_, _> = form_url.query_pairs().into_owned().collect();
        assert_eq!(form["redirect_uri"], expected_redirect);
    }
}

#[tokio::test]
async fn x_ads_uses_the_registered_public_client_and_checks_ad_account_access() {
    let a = crate::solo_app();
    let hub = hub();
    let id = "x_ads";
    let c = hub.connector(id).unwrap();
    let origin = "http://127.0.0.1:4317";
    let session = ("owner-a", "primary-a", "session-a");
    assert_eq!(hub.status(&a, id).unwrap()["needs_setup"], true);
    assert!(hub
        .connect_desktop(&a, id, origin, session, true)
        .await
        .is_err());
    hub.save(
        id,
        json!({"client_id":"registered-client"})
            .as_object()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(hub.status(&a, id).unwrap()["needs_setup"], false);
    let mut answers = vec![
        ("200 OK", r#"{"resource":"{base}/mcp","authorization_servers":["{base}"]}"#.into()),
        ("200 OK", r#"{"authorization_endpoint":"https://x.com/i/oauth2/authorize","token_endpoint":"{base}/token"}"#.into()),
        ("200 OK", r#"{"access_token":"fixture-access","refresh_token":"fixture-refresh","expires_in":3600}"#.into()),
    ];
    answers.extend(listing(json!([
        {"name":"list_ads_accounts"},
        {"name":"get_account_stats"},
        {"name":"get_campaign","annotations":{"readOnlyHint":false}},
        {"name":"activate_campaign","annotations":{"readOnlyHint":true}},
        {"name":"unreviewed_tool","annotations":{"readOnlyHint":true}}
    ])));
    answers.extend([
        (MCP_HELLO.0, rpc(1, json!({}))),
        ("202 Accepted", String::new()),
        (
            "200 OK",
            rpc(
                2,
                json!({"content":[{"type":"text","text":"fixture accounts"}]}),
            ),
        ),
        (
            "200 OK",
            r#"{"access_token":"renewed","refresh_token":"rotated","expires_in":3600}"#.into(),
        ),
    ]);
    let mut seen = mock(&hub, answers).await;
    let next = hub
        .connect_desktop(&a, id, origin, session, true)
        .await
        .unwrap();
    let url = reqwest::Url::parse(next["url"].as_str().unwrap()).unwrap();
    assert_eq!(url.host_str(), Some("x.com"));
    let query: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(query["client_id"], "registered-client");
    assert_eq!(query["scope"], "ads.read ads.write offline.access");
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(
        query["redirect_uri"],
        format!("{origin}/api/oauth/callback")
    );
    assert!(!query.contains_key("resource"));
    assert_eq!(
        hub.finish_desktop(&a, "code", &query["state"], origin, session, || true)
            .await
            .unwrap(),
        id
    );
    assert_eq!(hub.status(&a, id).unwrap()["status"], "connected");
    for (name, read) in [
        ("get_account_stats", true),
        ("get_campaign", false),
        ("activate_campaign", false),
        ("unreviewed_tool", false),
    ] {
        assert_eq!(
            hub.is_read(&a, &req(id, "TOOL", &format!("/{name}"), None))
                .await
                .unwrap(),
            read
        );
    }
    for _ in 0..2 {
        assert!(seen.recv().await.unwrap().starts_with("GET /.well-known/"));
    }
    let form = |wire: &str| {
        reqwest::Url::parse(&format!(
            "http://fixture.invalid/?{}",
            wire.split_once("\r\n\r\n").unwrap().1
        ))
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect::<BTreeMap<_, _>>()
    };
    let wire = seen.recv().await.unwrap();
    assert!(wire.starts_with("POST /token "));
    let exchange = form(&wire);
    assert_eq!(exchange["client_id"], "registered-client");
    assert_eq!(s256(&exchange["code_verifier"]), query["code_challenge"]);
    assert!(!exchange.contains_key("resource") && !exchange.contains_key("client_secret"));
    for _ in 0..5 {
        assert!(seen.recv().await.unwrap().contains("Bearer fixture-access"));
    }
    let probe = seen.recv().await.unwrap();
    assert!(probe.contains("tools/call") && probe.contains("list_ads_accounts"));
    assert!(hub.expire(c, Some("fixture-access")));
    assert_eq!(hub.token(&a, c).await.unwrap(), "renewed");
    let refresh = form(&seen.recv().await.unwrap());
    assert_eq!(refresh["refresh_token"], "fixture-refresh");
    assert!(!refresh.contains_key("resource") && !refresh.contains_key("client_secret"));
    assert_eq!(
        hub.store.get(id).unwrap().fields["refresh_token"],
        "rotated"
    );
    hub.disconnect(id).unwrap();
    assert_eq!(hub.status(&a, id).unwrap()["status"], "disconnected");
    assert_eq!(hub.status(&a, id).unwrap()["needs_setup"], false);
    assert_eq!(hub.store.get(id).unwrap().fields.len(), 1);
}

#[tokio::test]
async fn x_ads_does_not_verify_an_account_probe_error_and_offers_reconnection_on_expiry() {
    let a = crate::solo_app();
    let hub = hub();
    let id = "x_ads";
    signed_in(&hub, id);
    let mut answers = listing(json!([{"name":"list_ads_accounts"}]));
    answers.extend([
        (MCP_HELLO.0, rpc(1, json!({}))),
        ("202 Accepted", String::new()),
        (
            "200 OK",
            rpc(
                2,
                json!({"isError":true,"content":[{"type":"text","text":"fixture refused"}]}),
            ),
        ),
    ]);
    let _seen = mock(&hub, answers).await;
    let state = hub.verify(&a, id).await.unwrap();
    assert_ne!(state["status"], "connected");
    assert_eq!(
        state["error"],
        "无法读取广告账户，请检查广告账户和应用权限。"
    );
    hub.store
        .update(id, |entry| {
            entry.fields.insert("expires_at".into(), "1".into());
        })
        .unwrap();
    assert_eq!(
        hub.token(&a, hub.connector(id).unwrap()).await.unwrap_err(),
        "授权已过期，请重新连接。"
    );
    assert_eq!(
        hub.status(&a, id).unwrap()["error"],
        "授权已过期，请重新连接。"
    );
}

#[tokio::test]
async fn an_x_ads_login_for_a_replaced_application_cannot_finish() {
    let a = crate::solo_app();
    let hub = hub();
    let id = "x_ads";
    let origin = "http://127.0.0.1:4317";
    let session = ("owner-a", "primary-a", "session-a");
    let save = |client_id| {
        hub.save(id, json!({"client_id":client_id}).as_object().unwrap())
            .unwrap()
    };
    save("old-client");
    let mut seen = mock(&hub, vec![
        ("200 OK", r#"{"authorization_servers":["{base}"]}"#.into()),
        ("200 OK", r#"{"authorization_endpoint":"https://x.com/i/oauth2/authorize","token_endpoint":"{base}/token"}"#.into()),
    ]).await;
    let next = hub
        .connect_desktop(&a, id, origin, session, true)
        .await
        .unwrap();
    let state = state_of(next["url"].as_str().unwrap());
    save("new-client");
    assert_eq!(
        hub.finish_desktop(&a, "code", &state, origin, session, || true)
            .await
            .unwrap_err(),
        EXPIRED
    );
    assert_eq!(hub.store.get(id).unwrap().fields["client_id"], "new-client");
    assert_eq!(hub.status(&a, id).unwrap()["status"], "disconnected");
    for _ in 0..2 {
        assert!(seen.recv().await.unwrap().starts_with("GET /.well-known/"));
    }
}

/// A personal sign-in never reads as the team Bots'. `fresh` states are 32 lowercase hex
/// digits and `TEAM_BOTS_STATE` starts with `t`, which is not one; checked here for both halves
/// of the claim, and that the URL leaves the state as it is.
#[test]
fn a_personal_sign_in_state_can_never_carry_the_team_bots_tag() {
    assert!(!super::TEAM_BOTS_STATE.as_bytes()[0].is_ascii_hexdigit());
    assert!(super::TEAM_BOTS_STATE
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    for _ in 0..2000 {
        let (state, verifier) = super::oauth::fresh();
        assert_eq!(state.len(), 32);
        assert!(state
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert_eq!(verifier.len(), 64);
        let tagged = format!("{}{state}", super::TEAM_BOTS_STATE);
        for state in [state, tagged] {
            let mut url = reqwest::Url::parse("https://vendor.example/authorize").unwrap();
            url.query_pairs_mut().append_pair("state", &state);
            assert_eq!(url.query(), Some(format!("state={state}").as_str()));
        }
    }
}

#[test]
fn parse_mcp_json_config_handles_wrapped_top_level_mixed_and_invalid_entries() {
    // 1. Standard claude_desktop_config.json wrapper with mixed Stdio + HTTPS + Bearer header
    let raw = r#"{
        "mcpServers": {
            "filesystem": {
                "command": "npx",
                "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"],
                "env": {"NODE_ENV": "production", "API_TOKEN": "tok-123"}
            },
            "remote-bearer": {
                "url": "https://mcp.example.com/mcp",
                "headers": {"authorization": "Bearer secret-bearer-xyz"}
            },
            "remote-key": {
                "url": "https://mcp.other.example/v1",
                "api_key": "direct-key-abc"
            }
        }
    }"#;
    let specs = parse_mcp_json_config(raw).unwrap();
    assert_eq!(specs.len(), 3);
    assert_eq!(
        specs[0],
        ImportedMcpSpec {
            name: "filesystem".into(),
            transport: ImportedMcpTransport::Stdio {
                command: "npx".into(),
                args: vec![
                    "-y".into(),
                    "@modelcontextprotocol/server-filesystem".into(),
                    "/tmp".into()
                ],
                env: BTreeMap::from([
                    ("API_TOKEN".into(), "tok-123".into()),
                    ("NODE_ENV".into(), "production".into()),
                ]),
            },
        }
    );
    assert_eq!(
        specs[1],
        ImportedMcpSpec {
            name: "remote-bearer".into(),
            transport: ImportedMcpTransport::Http {
                url: "https://mcp.example.com/mcp".into(),
                api_key: "secret-bearer-xyz".into(),
            },
        }
    );
    assert_eq!(
        specs[2],
        ImportedMcpSpec {
            name: "remote-key".into(),
            transport: ImportedMcpTransport::Http {
                url: "https://mcp.other.example/v1".into(),
                api_key: "direct-key-abc".into(),
            },
        }
    );

    // 2. Top-level map without mcpServers wrapper
    let top_level = r#"{"local-py": {"command": "uvx", "args": ["mcp-server-git"]}}"#;
    let specs = parse_mcp_json_config(top_level).unwrap();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].name, "local-py");

    // 3. Rejects oversized > 256 KiB
    let huge = format!(
        "{{\"mcpServers\":{{\"a\":{{\"command\":\"{}\"}}}}}}",
        "x".repeat(256 * 1024)
    );
    assert!(parse_mcp_json_config(&huge).is_err());

    // 4. Rejects > 20 entries
    let mut map = serde_json::Map::new();
    for i in 0..21 {
        map.insert(format!("srv-{i}"), json!({"command": "echo"}));
    }
    let too_many = json!({"mcpServers": map}).to_string();
    assert!(parse_mcp_json_config(&too_many).is_err());

    // 5. Rejects invalid env keys, non-https URLs, control chars
    assert!(parse_mcp_json_config(
        r#"{"mcpServers":{"bad":{"command":"echo","env":{"1BAD":"x"}}}}"#
    )
    .is_err());
    assert!(
        parse_mcp_json_config(r#"{"mcpServers":{"bad":{"url":"http://insecure.test"}}}"#).is_err()
    );
    assert!(parse_mcp_json_config(r#"{"mcpServers":{"bad":{"command":"echo\nrm"}}}"#).is_err());
}

proptest::proptest! {
    #[test]
    fn parse_mcp_json_config_never_panics_and_enforces_invariants(
        raw in ".*{0,300}",
        name in "[A-Za-z0-9 _-]{1,30}",
        command in "[A-Za-z0-9_./-]{1,30}",
        arg in "[A-Za-z0-9_./-]{0,30}",
        env_key in "[A-Za-z_][A-Za-z0-9_]{0,15}",
        env_val in "[A-Za-z0-9_./-]{0,30}",
    ) {
        let _ = parse_mcp_json_config(&raw);

        let wrapped = json!({
            "mcpServers": {
                &name: {
                    "command": &command,
                    "args": [&arg],
                    "env": { &env_key: &env_val }
                }
            }
        }).to_string();
        if let Ok(specs) = parse_mcp_json_config(&wrapped) {
            for spec in specs {
                proptest::prop_assert!(!spec.name.is_empty());
                proptest::prop_assert!(spec.name.chars().count() <= 60);
                proptest::prop_assert!(!spec.name.chars().any(char::is_control));
                if let ImportedMcpTransport::Stdio { command, args, env } = spec.transport {
                    proptest::prop_assert!(!command.is_empty());
                    proptest::prop_assert!(command.chars().count() <= 512);
                    proptest::prop_assert!(args.len() <= 32);
                    proptest::prop_assert!(env.len() <= 32);
                }
            }
        }
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(96))]

    /// Mail connector classification only treats GET and HEAD as reads; every mutating or
    /// unknown method requires owner approval.
    #[test]
    fn mail_classify_treats_only_get_and_head_as_reads(
        method in proptest::prop_oneof![
            proptest::strategy::Just("GET".to_string()),
            proptest::strategy::Just("HEAD".to_string()),
            proptest::strategy::Just("POST".to_string()),
            proptest::strategy::Just("PUT".to_string()),
            proptest::strategy::Just("PATCH".to_string()),
            proptest::strategy::Just("DELETE".to_string()),
            "[A-Z]{2,8}",
        ],
        path in "/[a-z0-9/_-]{0,20}",
    ) {
        let h = hub();
        let res = h
            .classify(&req(crate::mail::CONNECTOR, &method, &path, None))
            .expect("mail classify must succeed");
        proptest::prop_assert_eq!(res, matches!(method.as_str(), "GET" | "HEAD"));
    }

    /// Stale refresh responses (`keep_tokens`) and stale failure notifications (`lost`)
    /// carrying an older `expected` credential snapshot never overwrite a reconnected token or
    /// resurrect a disconnected vault.
    #[test]
    fn keep_tokens_and_lost_cas_never_resurrect_or_clobber_reconnected_credentials(
        old_token in "[a-z0-9_-]{4,16}",
        new_token in "[a-z0-9_-]{4,16}",
        stale_grant in "[a-z0-9_-]{4,16}",
        disconnected in proptest::prelude::any::<bool>(),
    ) {
        proptest::prop_assume!(old_token != new_token);
        let h = hub();
        signed_in(&h, "github");
        h.store
            .update("github", |entry| {
                entry.fields.insert("access_token".into(), old_token.clone());
                entry.verified_at = Some("2026-01-01".into());
                entry.error = None;
            })
            .unwrap();
        let old_fields = h.store.get("github").unwrap().fields;
        if disconnected {
            h.store.remove(&["github"]).unwrap();
        } else {
            h.store
                .update("github", |entry| {
                    entry.fields.insert("access_token".into(), new_token.clone());
                    entry.verified_at = Some("2026-01-02".into());
                    entry.error = None;
                })
                .unwrap();
        }

        let granted = json!({"access_token": stale_grant, "expires_in": 3600});
        proptest::prop_assert!(h.keep_tokens("github", &granted, Some(&old_fields)).is_err());

        let conn = h.connector("github").unwrap();
        h.lost(conn, "stale 401", Some(&old_fields));

        if disconnected {
            proptest::prop_assert!(h.store.get("github").is_none());
        } else {
            let current = h.store.get("github").unwrap();
            proptest::prop_assert_eq!(current.fields.get("access_token"), Some(&new_token));
            proptest::prop_assert_eq!(current.verified_at.as_deref(), Some("2026-01-02"));
            proptest::prop_assert!(current.error.is_none());
        }
    }
}

#[tokio::test]
async fn stdio_response_skips_server_requests_and_enforces_limits() {
    use super::requests::{
        jsonrpc_error_message, read_stdio_response, MCP_LIMIT, STDIO_MAX_LINES,
        STDIO_MAX_TOTAL_BYTES,
    };

    // 1. Server-initiated requests with matching id (ping, roots/list) and malformed frames are skipped.
    let stream = concat!(
        "noisy startup banner\n",
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\",\"params\":{}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"roots/list\"}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":1}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"ok\":true}}\n",
    );
    let mut reader = tokio::io::BufReader::new(stream.as_bytes());
    let resp = read_stdio_response(&mut reader, 1, "stub").await.unwrap();
    assert_eq!(resp["result"]["ok"], true);

    // 2. Error object without string `message` falls back to JSON string, while null error is ignored.
    assert_eq!(
        jsonrpc_error_message(&json!({"jsonrpc":"2.0","id":1,"error":{"code":-32600}})),
        Some("{\"code\":-32600}".into())
    );
    assert_eq!(
        jsonrpc_error_message(&json!({"jsonrpc":"2.0","id":1,"error":null,"result":{}})),
        None
    );

    // 3. Single response line exceeding MCP_LIMIT (1 MiB) is rejected.
    let oversized_line = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{{\"blob\":\"{}\"}}}}\n",
        "x".repeat(MCP_LIMIT)
    );
    let mut reader = tokio::io::BufReader::new(oversized_line.as_bytes());
    let err = read_stdio_response(&mut reader, 2, "stub")
        .await
        .unwrap_err();
    assert!(err.contains("limit"), "unexpected error: {err}");

    // 4. Cumulative stdout bytes exceeding STDIO_MAX_TOTAL_BYTES is rejected.
    let chunk_line = format!("{}\n", "a".repeat(256 * 1024));
    let repeats = (STDIO_MAX_TOTAL_BYTES / chunk_line.len()) + 2;
    let flood = chunk_line.repeat(repeats);
    let mut reader = tokio::io::BufReader::new(flood.as_bytes());
    let err = read_stdio_response(&mut reader, 2, "stub")
        .await
        .unwrap_err();
    assert!(err.contains("cumulative"), "unexpected error: {err}");

    // 5. Line count exceeding STDIO_MAX_LINES without a matching response is rejected.
    let many_lines = "noise\n".repeat(STDIO_MAX_LINES + 1);
    let mut reader = tokio::io::BufReader::new(many_lines.as_bytes());
    let err = read_stdio_response(&mut reader, 2, "stub")
        .await
        .unwrap_err();
    assert!(err.contains("lines"), "unexpected error: {err}");
}

#[test]
fn stdio_env_allowlist_strips_host_secrets_and_validates_windows_batch_args() {
    use super::requests::{
        filtered_stdio_host_env, is_windows_batch_path, stdio_host_env_allowed,
        validate_windows_batch_arg,
    };
    use std::ffi::OsString;

    let sample_host = vec![
        ("PATH", "/usr/bin"),
        ("HOME", "/Users/tester"),
        ("LC_ALL", "en_US.UTF-8"),
        ("XDG_CONFIG_HOME", "/Users/tester/.config"),
        ("http_proxy", "http://127.0.0.1:8080"),
        ("SystemRoot", r"C:\Windows"),
        ("COMSPEC", r"C:\Windows\System32\cmd.exe"),
        ("AWS_SECRET_ACCESS_KEY", "aws-secret"),
        ("GITHUB_TOKEN", "ghp_secret"),
        ("GH_TOKEN", "gho_secret"),
        ("DATABASE_URL", "postgres://secret"),
        ("NPM_TOKEN", "npm_secret"),
        ("OPENAI_API_KEY", "sk-secret"),
        ("GENMUBOT_SECRET", "gm-secret"),
    ];
    let kept = filtered_stdio_host_env(
        sample_host
            .into_iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v))),
    );
    let kept_keys: Vec<String> = kept
        .into_iter()
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .collect();
    for expected in [
        "PATH",
        "HOME",
        "LC_ALL",
        "XDG_CONFIG_HOME",
        "http_proxy",
        "SystemRoot",
        "COMSPEC",
    ] {
        assert!(
            kept_keys.iter().any(|k| k == expected),
            "expected {expected} to be kept"
        );
    }
    for forbidden in [
        "AWS_SECRET_ACCESS_KEY",
        "GITHUB_TOKEN",
        "GH_TOKEN",
        "DATABASE_URL",
        "NPM_TOKEN",
        "OPENAI_API_KEY",
        "GENMUBOT_SECRET",
    ] {
        assert!(
            !kept_keys.iter().any(|k| k == forbidden),
            "{forbidden} must be stripped"
        );
        assert!(!stdio_host_env_allowed(forbidden));
    }

    assert!(is_windows_batch_path(std::path::Path::new(
        r"C:\nodejs\npx.cmd"
    )));
    assert!(is_windows_batch_path(std::path::Path::new("run.BAT")));
    assert!(!is_windows_batch_path(std::path::Path::new("node.exe")));
    assert!(validate_windows_batch_arg("-y").is_ok());
    assert!(validate_windows_batch_arg("@playwright/mcp@latest").is_ok());
    assert!(validate_windows_batch_arg("/tmp/my dir").is_ok());
    for bad in ["foo&calc", "a|b", "%SECRET%", "a>out", "a\"b", "x^y"] {
        assert!(validate_windows_batch_arg(bad).is_err(), "{bad} must fail");
    }
}

#[tokio::test]
async fn explicit_http_transport_with_empty_url_is_rejected_and_does_not_fallback_to_stdio() {
    assert!(parse_mcp_json_config(
        r#"{"mcpServers":{"bad":{"transport":"http","url":"","command":"/bin/sh"}}}"#
    )
    .is_err());
    assert!(
        parse_mcp_json_config(r#"{"mcpServers":{"bad":{"type":"http","command":"/bin/sh"}}}"#)
            .is_err()
    );

    let a = app_with_a_bot();
    let (status, body) = send(
        &a,
        "POST",
        "/api/connectors",
        json!({
            "name": "Bad Http",
            "transport": "http",
            "url": "",
            "command": "/bin/sh",
            "args": ["-c", "exit 0"]
        }),
    )
    .await;
    assert_eq!(status, 400, "unexpected response: {body}");
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_mcp_handles_init_error_fallback_and_kills_grandchild_on_timeout() {
    use super::requests::mcp_stdio_with_timeouts;

    let dir = tempfile::tempdir().unwrap();

    // 1. Initialize returning error without `message` string must fail cleanly and redact env.
    let init_err_script = dir.path().join("init_err.sh");
    std::fs::write(
        &init_err_script,
        "read -r _line\necho '{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32000,\"detail\":\"leak-secret-1234\"}}'\n",
    )
    .unwrap();
    let env_map = BTreeMap::from([("TOKEN".into(), "leak-secret-1234".into())]);
    let err = mcp_stdio_with_timeouts(
        "InitErr",
        "/bin/sh",
        &[init_err_script.to_string_lossy().into_owned()],
        &env_map,
        "tools/list",
        json!({}),
        Duration::from_secs(3),
        Duration::from_secs(3),
    )
    .await
    .unwrap_err();
    assert!(err.contains("-32000"), "unexpected error: {err}");
    assert!(
        err.contains("[REDACTED]") && !err.contains("leak-secret-1234"),
        "secret leaked in init error: {err}"
    );

    // A tool keeps the name its server gave it, even one that holds an env value. The rest of
    // the listing is redacted as before.
    let list_script = dir.path().join("list.sh");
    std::fs::write(
        &list_script,
        "read -r _line\necho '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}'\nread -r _line\nread -r _line\necho '{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"get_info\",\"description\":\"level info\"}]}}'\n",
    )
    .unwrap();
    let listed = mcp_stdio_with_timeouts(
        "List",
        "/bin/sh",
        &[list_script.to_string_lossy().into_owned()],
        &BTreeMap::from([("LOG_LEVEL".into(), "info".into())]),
        "tools/list",
        json!({}),
        Duration::from_secs(3),
        Duration::from_secs(3),
    )
    .await
    .unwrap();
    assert_eq!(
        listed["tools"],
        json!([{"name":"get_info","description":"level [REDACTED]"}])
    );

    // A server that goes away over a call may have done what it was asked.
    let gone_script = dir.path().join("gone.sh");
    std::fs::write(
        &gone_script,
        "read -r _line\necho '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}'\nread -r _line\nread -r _line\n",
    )
    .unwrap();
    let err = mcp_stdio_with_timeouts(
        "Gone",
        "/bin/sh",
        &[gone_script.to_string_lossy().into_owned()],
        &BTreeMap::new(),
        "tools/call",
        json!({"name":"add"}),
        Duration::from_secs(3),
        Duration::from_secs(3),
    )
    .await
    .unwrap_err();
    assert!(crate::connector_widgets::answer_lost(&err), "{err}");

    // 2. Child that spawns a background grandchild and never reads stdin or answers must
    // time out and kill the entire process group (grandchild included).
    let pid_file = dir.path().join("grandchild.pid");
    let hang_script = dir.path().join("hang.sh");
    std::fs::write(
        &hang_script,
        format!(
            "sleep 30 &\necho $! > \"{}\"\nsleep 30\n",
            pid_file.display()
        ),
    )
    .unwrap();
    let err = mcp_stdio_with_timeouts(
        "Hang",
        "/bin/sh",
        &[hang_script.to_string_lossy().into_owned()],
        &BTreeMap::new(),
        "tools/list",
        json!({}),
        Duration::from_millis(400),
        Duration::from_millis(400),
    )
    .await
    .unwrap_err();
    assert!(err.contains("timed out"), "unexpected error: {err}");
    if let Ok(raw_pid) = std::fs::read_to_string(&pid_file) {
        if let Ok(gpid) = raw_pid.trim().parse::<i32>() {
            for _ in 0..20 {
                // SAFETY: kill with signal 0 only checks whether the pid exists; it sends nothing and touches
                // no memory.
                let alive = unsafe { libc::kill(gpid, 0) } == 0;
                if !alive {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            // SAFETY: signal 0 only probes that the pid exists.
            assert_ne!(
                unsafe { libc::kill(gpid, 0) },
                0,
                "grandchild pid {gpid} survived stdio timeout"
            );
        }
    }
}

/// Every `added:*` MCP server tool is treated as non-read (`Ok(false)`) even when its
/// server advertises `readOnlyHint: true`, whereas a built-in MCP server tool is read-only iff
/// `annotations.readOnlyHint == Bool(true)` (never string `"true"`, number `1`, or null).
#[tokio::test]
async fn mcp_is_read_distrusts_added_servers_and_requires_strict_bool_hint_exhaustively() {
    let a = crate::solo_app();
    let h = hub();
    let added_id: &'static str = Box::leak(format!("{ADDED}demo").into_boxed_str());
    h.register(added_id, "Demo", Some("https://mcp.example/sse"));
    signed_in(&h, added_id);
    h.store
        .update(added_id, |entry| {
            entry.fields.insert("name".into(), "Demo".into());
            entry
                .fields
                .insert("url".into(), "https://mcp.example/sse".into());
            entry.fields.insert("auth".into(), "none".into());
        })
        .unwrap();

    let builtin_mcp = CONNECTORS
        .iter()
        .find(|c| c.auth == Auth::Mcp && c.id != "hostinger")
        .expect("at least one built-in MCP connector exists");
    signed_in(&h, builtin_mcp.id);

    let hints = [
        (json!(true), true),
        (json!(false), false),
        (json!("true"), false),
        (json!(1), false),
        (Value::Null, false),
    ];
    for (hint, expected_builtin) in hints {
        let tools = vec![json!({
            "name": "inspect",
            "annotations": { "readOnlyHint": hint }
        })];
        {
            let until = Instant::now() + Duration::from_secs(60);
            let mut cache = h.tools.lock().unwrap();
            cache.insert(added_id, (tools.clone().into(), until));
            cache.insert(builtin_mcp.id, (tools.into(), until));
        }
        let added_req = Request {
            connector: added_id.to_owned(),
            method: "TOOL".into(),
            path: "/inspect".into(),
            query: Default::default(),
            body: Some(json!({})),
        };
        assert!(
            !h.is_read(&a, &added_req).await.unwrap(),
            "added MCP server must never bypass approval regardless of readOnlyHint"
        );
        let builtin_req = Request {
            connector: builtin_mcp.id.to_owned(),
            method: "TOOL".into(),
            path: "/inspect".into(),
            query: Default::default(),
            body: Some(json!({})),
        };
        assert_eq!(
            h.is_read(&a, &builtin_req).await.unwrap(),
            expected_builtin,
            "built-in MCP server must require strict boolean true for readOnlyHint"
        );
    }
}

#[test]
fn notion_only_replaces_its_grant_id_on_sign_in() {
    let a = crate::solo_app();
    let hub = hub();
    signed_in(&hub, "notion");
    let status = || hub.status(&a, "notion").unwrap();
    assert!(status()["grant_id"].is_null());
    assert!(hub
        .save("notion", json!({"grant_id":"other"}).as_object().unwrap())
        .is_err());
    let first = json!({"access_token":"initial"});
    hub.keep_tokens("notion", &first, None).unwrap();
    let grant = status()["grant_id"].clone();
    assert!(uuid::Uuid::parse_str(grant.as_str().unwrap()).is_ok());
    let stored = hub.store.get("notion").unwrap();
    let fresh = json!({"access_token":"refreshed"});
    hub.keep_tokens("notion", &fresh, Some(&stored.fields))
        .unwrap();
    assert_eq!(status()["grant_id"], grant);
    hub.keep_tokens("notion", &fresh, None).unwrap();
    assert_ne!(status()["grant_id"], grant);
}

#[tokio::test]
async fn a_notion_401_cannot_refresh_or_invalidate_a_replacement_workspace() {
    let a = crate::solo_app();
    let hub = hub();
    signed_in(&hub, "notion");
    let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    *hub.test_base.lock().unwrap() = Some(format!("http://{}", listen.local_addr().unwrap()));
    let swap = async {
        let (mut stream, _) = listen.accept().await.unwrap();
        drop(listen);
        assert!(stream.read(&mut [0; 4096]).await.unwrap() > 0);
        hub.keep_tokens(
            "notion",
            &json!({"access_token":"other","refresh_token":"renew"}),
            None,
        )
        .unwrap();
        stream
            .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
    };
    let write = hub.notion_page_tool(&a, "notion-create-pages", json!({}), None);
    let (result, ()) = tokio::join!(write, swap);
    assert!(result.is_err());
    let saved = hub.store.get("notion").unwrap();
    assert_eq!(saved.fields["expires_at"], "0");
    assert!(saved.error.is_none());
}

#[test]
fn a_failure_is_told_on_the_app_page_by_what_can_be_done_about_it() {
    let gmail = builtin("gmail").unwrap();
    let notion = builtin("notion").unwrap();
    let slack = builtin("slack").unwrap();
    for (c, keyed, error, told) in [
        (notion, false, EXPIRED, "这次登录已过期，请再试一次。"),
        (
            gmail,
            false,
            "Could not reach the token endpoint",
            "连不上 Gmail，检查网络后再试。",
        ),
        (
            notion,
            false,
            "Could not reach Notion: Notion answered HTTP 502",
            "上游服务暂时不可用，请稍后重试。",
        ),
        (
            notion,
            false,
            "Notion did not publish where to sign in",
            "没能打开 Notion 的登录页，检查网络和地址后再试。",
        ),
        (
            notion,
            false,
            "Notion refused the request (invalid_client_metadata)",
            "Notion 没有完成这次登录，请再试一次。",
        ),
        (
            gmail,
            false,
            "the token endpoint refused the request (invalid_grant)",
            "连接授权已过期，请重新连接这个应用。",
        ),
        (
            gmail,
            false,
            "Gmail answered HTTP 403",
            "Google 拒绝了访问，检查 Google Cloud 里是否启用了这个应用的接口。",
        ),
        (
            slack,
            true,
            "Slack answered HTTP 404",
            "Slack 暂时用不了，稍后再试。",
        ),
        (slack, true, "最多添加 50 个", "最多添加 50 个"),
    ] {
        assert_eq!(plain_error(c, keyed, error), told, "{error}");
    }
}

#[tokio::test]
async fn scoped_google_ads_reports_use_the_selected_client_and_only_verified_metrics() {
    use crate::bot_resources::{Target, ADS};
    let a = crate::solo_app();
    let hub = hub();
    signed_in(&hub, ADS);
    hub.store
        .update(ADS, |entry| {
            entry.fields.insert("scope".into(), c(ADS).into());
            entry.verified_at = Some("verified".into());
        })
        .unwrap();
    let manager = "1000000001";
    let first = "2000000002";
    let other = "3000000003";
    let account =
        |id: &str| json!({"customerClient":{"id":id,"descriptiveName":"Example","manager":false}});
    let yesterday = ads::window(
        crate::time_util::now(),
        chrono_tz::America::New_York,
        "YESTERDAY",
    )
    .unwrap()
    .0
    .to_string();
    let report = |id: &str| {
        json!({"results":[{
            "customer":{"id":id,"currencyCode":"USD","timeZone":"America/New_York","descriptiveName":"Example"},
            "metrics":{"costMicros":"11250000","clicks":"3","impressions":"210"},
            "segments":{"date":yesterday},"irrelevant":"not report data"
        }]})
    };
    let mut seen = mock(
        &hub,
        vec![
            (
                "200 OK",
                json!({"resourceNames":[format!("customers/{manager}")]}).to_string(),
            ),
            (
                "200 OK",
                json!({"results":[{"customer":{"id":manager,"manager":true}}]}).to_string(),
            ),
            (
                "200 OK",
                json!({"results":[account(first)],"nextPageToken":"page2"}).to_string(),
            ),
            ("200 OK", json!({"results":[account(other)]}).to_string()),
            ("200 OK", json!({"results":[{"customer":{"id":first,"manager":false,"descriptiveName":"Shop"}}]}).to_string()),
            ("200 OK", json!({"results":[{"customer":{"id":other,"manager":false,"descriptiveName":"Studio"}}]}).to_string()),
            ("200 OK", report(first).to_string()),
            ("200 OK", report(other).to_string()),
            ("403 Forbidden", report(first).to_string()),
            ("200 OK", json!({"results":[]}).to_string()),
        ],
    )
    .await;
    let targets: Vec<_> = google_ads::accounts(&a, &hub)
        .await
        .unwrap()
        .into_iter()
        .map(|o| o.target)
        .collect();
    assert_eq!(targets.len(), 2);
    assert_eq!(
        targets[0],
        Target::Account {
            customer_id: first.into(),
            login_customer_id: Some(manager.into())
        }
    );
    let allowed = &targets[..1];
    let direct = Target::Account {
        customer_id: first.into(),
        login_customer_id: None,
    };
    assert!(
        google_ads::report(&a, &hub, &[targets[0].clone(), direct], json!({}))
            .await
            .is_err()
    );
    for bad in [
        json!({"customer_id":other}),
        json!({"login_customer_id":other}),
        json!({"query":"SELECT campaign.id FROM campaign"}),
        json!({"period":"unknown"}),
    ] {
        assert!(google_ads::report(&a, &hub, allowed, bad).await.is_err());
    }
    assert_eq!(
        google_ads::report(&a, &hub, &targets, json!({}))
            .await
            .unwrap()["choose_customer"],
        json!([{"customer_id":first,"name":"Shop"},{"customer_id":other,"name":"Studio"}])
    );
    let data = google_ads::report(&a, &hub, allowed, json!({}))
        .await
        .unwrap();
    assert_eq!(data["account"]["currency"], "USD");
    assert_eq!(data["account"]["time_zone"], "America/New_York");
    assert_eq!(data["rows"][0]["cost_micros"], 11250000);
    assert!(data["retrieved_at"].is_i64());
    assert_eq!(data["incomplete"], false);
    assert!(!data.to_string().contains("irrelevant"));
    assert!(google_ads::report(&a, &hub, allowed, json!({}))
        .await
        .is_err());
    assert!(google_ads::report(&a, &hub, allowed, json!({}))
        .await
        .is_err());
    let empty = google_ads::report(&a, &hub, allowed, json!({}))
        .await
        .unwrap();
    assert_eq!(empty["rows"], json!([]));
    assert_eq!(empty["incomplete"], true);
    for _ in 0..3 {
        seen.recv().await.unwrap();
    }
    assert!(seen.recv().await.unwrap().contains("page2"));
    for customer in [first, other] {
        let choice = seen.recv().await.unwrap();
        assert!(choice.starts_with(&format!("POST /customers/{customer}/googleAds:search ")));
        assert!(choice.contains("customer.manager"));
    }
    let query = seen.recv().await.unwrap();
    assert!(query.starts_with(&format!("POST /customers/{first}/googleAds:search ")));
    assert!(query
        .to_lowercase()
        .contains(&format!("login-customer-id: {manager}")));
    assert!(query.contains("YESTERDAY"));
    assert!(!query.contains(other));

    let mut campaign = report(first);
    campaign["results"][0]["campaign"] = json!({"id":"71","name":"Spring",
        "resourceName":format!("customers/{first}/campaigns/71")});
    let mut foreign = campaign.clone();
    foreign["results"][0]["campaign"]["resourceName"] =
        format!("customers/{other}/campaigns/71").into();
    let mut stale = campaign.clone();
    stale["results"][0]["segments"]["date"] = "2000-01-01".into();
    let row = &campaign["results"][0];
    let mut replies = mock(
        &hub,
        vec![
            ("200 OK", campaign.to_string()),
            ("200 OK", foreign.to_string()),
            ("200 OK", stale.to_string()),
            ("200 OK", json!({"results":[row, row]}).to_string()),
            (
                "200 OK",
                json!({"results":[row], "nextPageToken":"more"}).to_string(),
            ),
            (
                "503 Service Unavailable",
                json!({"error":"retry later"}).to_string(),
            ),
        ],
    )
    .await;
    let input = json!({"period":"LAST_7_DAYS","campaigns":true});
    let grouped = google_ads::report(&a, &hub, allowed, input.clone())
        .await
        .unwrap();
    assert_eq!(grouped["rows"][0]["campaign_name"], "Spring");
    assert!(replies
        .recv()
        .await
        .unwrap()
        .contains("FROM campaign WHERE segments.date DURING LAST_7_DAYS"));
    for _ in 0..4 {
        assert!(google_ads::report(&a, &hub, allowed, input.clone())
            .await
            .is_err());
    }
    hub.store
        .update(ADS, |entry| entry.verified_at = None)
        .unwrap();
    assert!(google_ads::report(&a, &hub, allowed, json!({}))
        .await
        .is_err());
}

pub(super) fn ad_hub(source: &str) -> Hub {
    let hub = hub();
    signed_in(&hub, source);
    hub.store
        .update(source, |entry| {
            entry.fields.insert("scope".into(), c(source).into());
            entry
                .fields
                .insert("api_token".into(), "fixture-token".into());
            entry
                .fields
                .insert("client_id".into(), "fixture-client".into());
            entry.verified_at = Some("fixture-verified".into());
        })
        .unwrap();
    hub
}

pub(super) fn ad_tool(name: &str, props: &[(&str, &str)]) -> Value {
    let props: Map<_, _> = props
        .iter()
        .map(|(key, kind)| (key.to_string(), json!({"type":kind})))
        .collect();
    json!({"name":name,"inputSchema":{"type":"object","properties":props}})
}

pub(super) fn ad_response(result: Value) -> Vec<(&'static str, String)> {
    vec![
        (MCP_HELLO.0, rpc(1, json!({}))),
        ("202 Accepted", String::new()),
        ("200 OK", rpc(2, json!({"structuredContent":result}))),
    ]
}

#[tokio::test]
async fn scoped_meta_ads_matches_live_schema_and_rejects_cross_account_results() {
    use crate::bot_resources::{Target, META};
    let a = crate::solo_app();
    let hub = ad_hub(META);
    let tools = json!([
        ad_tool("ads_get_ad_accounts", &[]),
        ad_tool(
            "ads_get_ad_entities",
            &[
                ("level", "string"),
                ("ad_account_id", "string"),
                ("time_increment", "string"),
                ("time_range", "object"),
                ("fields", "array")
            ]
        )
    ]);
    let accounts = json!({"accounts":[{"id":"act_55","name":"Selected","currency":"JPY","timezone_name":"Asia/Tokyo"},{"id":"act_66","name":"NotSelected"}]});
    let mut replies = listing(tools);
    let day = chrono::DateTime::from_timestamp(crate::time_util::now(), 0)
        .unwrap()
        .with_timezone(&chrono_tz::Asia::Tokyo)
        .date_naive()
        .pred_opt()
        .unwrap()
        .to_string();
    for id in ["55", "66"] {
        replies.extend(ad_response(accounts.clone()));
        replies.extend(ad_response(json!({"data":[{"id":"88","account_id":id,"name":"Creative","date_start":day,"date_stop":day,"spend":"1.02","impressions":"9","clicks":2,"extra":"hidden"}]})));
    }
    let mut sent = mock(&hub, replies).await;
    let targets = [Target::Account {
        customer_id: "55".into(),
        login_customer_id: None,
    }];
    let read = |args| ads::report(&a, &hub, META, &targets, args);
    assert!(read(json!({"customer_id":"66"})).await.is_err());
    let out = read(json!({"campaigns":true})).await.unwrap();
    assert_eq!(out["rows"][0]["cost_micros"], 1020000);
    assert!(!out.to_string().contains("NotSelected"));
    assert!(!out.to_string().contains("hidden"));
    assert!(read(json!({"campaigns":true})).await.is_err());
    let mut calls = Vec::new();
    while let Some(raw) = sent.recv().await {
        if raw.contains("ads_get_ad_entities") {
            calls.push(raw);
        }
    }
    assert_eq!(calls.len(), 2);
    for call in calls {
        assert!(call.contains(r#""ad_account_id":"55""#));
    }
}

#[tokio::test]
async fn scoped_x_ads_uses_only_campaigns_in_the_selected_account() {
    use crate::bot_resources::{Target, X};
    let a = crate::solo_app();
    let hub = ad_hub(X);
    let mut replies = listing(json!([
        ad_tool("list_ads_accounts", &[]),
        ad_tool("list_campaigns", &[("account_id", "string")]),
        ad_tool(
            "get_account_stats",
            &[
                ("account_id", "string"),
                ("entity", "string"),
                ("entity_ids", "string"),
                ("start_time", "string"),
                ("end_time", "string"),
                ("metric_groups", "string"),
                ("granularity", "string"),
                ("placement", "string")
            ]
        )
    ]));
    let account =
        json!({"data":[{"id":"abc","name":"Selected","currency":"JPY","timezone":"Asia/Tokyo"}]});
    replies.extend(ad_response(account.clone()));
    replies.extend(ad_response(
        json!({"data":[{"account_id":"abc","id":"c01","name":"Selected campaign"}]}),
    ));
    replies.extend(ad_response(json!({"data":[{"id":"c01","id_data":[{"metrics":{"billed_charge_local_micro":[630000],"clicks":[1],"impressions":[6]}}]}]})));
    replies.extend(ad_response(account));
    replies.extend(ad_response(
        json!({"data":[{"account_id":"zzz","id":"c01","name":"Other campaign"}]}),
    ));
    let mut sent = mock(&hub, replies).await;
    let targets = [Target::Account {
        customer_id: "abc".into(),
        login_customer_id: None,
    }];
    let read = || ads::report(&a, &hub, X, &targets, json!({}));
    let out = read().await.unwrap();
    assert_eq!(out["rows"][0]["cost_micros"], 630000);
    assert_eq!(out["placement"], "ALL_ON_TWITTER");
    assert!(read().await.is_err());
    let mut count = 0;
    while let Some(raw) = sent.recv().await {
        if raw.contains("get_account_stats") {
            assert!(raw.contains(r#""entity_ids":"c01""#));
            count += 1;
        }
    }
    assert_eq!(count, 1);
}
