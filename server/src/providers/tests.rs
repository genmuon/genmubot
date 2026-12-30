use super::*;
use std::collections::BTreeSet;
use tokio::io::AsyncReadExt;
/// Answers one request with `body` and hands back what it was sent.
async fn vendor_stub(body: &'static str) -> (String, tokio::task::JoinHandle<String>) {
    vendor_reply(200, body).await
}
async fn vendor_reply(
    status: u16,
    body: &'static str,
) -> (String, tokio::task::JoinHandle<String>) {
    vendor_replies(vec![(status, body)]).await
}
async fn vendor_replies(
    replies: Vec<(u16, &'static str)>,
) -> (String, tokio::task::JoinHandle<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let served = tokio::spawn(async move {
        let mut requests = String::new();
        for (status, body) in replies {
            let (mut stream, _) =
                tokio::time::timeout(std::time::Duration::from_secs(5), listener.accept())
                    .await
                    .unwrap()
                    .unwrap();
            let mut seen = vec![0; 4096];
            let n = stream.read(&mut seen).await.unwrap();
            let reply = format!(
                "HTTP/1.1 {status} Reply\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
            requests.push_str(&String::from_utf8_lossy(&seen[..n]));
        }
        requests
    });
    (url, served)
}
fn form(url: &str) -> VendorForm {
    VendorForm {
        name: " Router ".into(),
        engine: "claude".into(),
        base_url: format!("{url}/"),
        api_key: "sk-never-shown".into(),
    }
}

#[tokio::test]
async fn catalogue_refresh_follows_the_vendor_cursor_and_keeps_the_first_entry() {
    for (engine, query) in [("codex", "?after="), ("claude", "?limit=1000&after_id=")] {
        let (url, served) = vendor_replies(vec![
            (200, r#"{"data":[{"id":"chat"},{"id":"embed-v1"}],"last_id":"group/end","has_more":true}"#),
            (200, r#"{"data":[{"id":"chat","name":"duplicate"},{"id":"chat-new"}],"has_more":false}"#),
        ]).await;
        let models = probe_custom(engine, &url, "fixture-key").await.unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0]["name"], "chat");
        assert_eq!(models[1]["id"], "chat-new");
        let requests = served.await.unwrap();
        assert!(
            requests.contains(&format!("GET /v1/models{query}group%2Fend HTTP/")),
            "{requests}"
        );
        assert_eq!(requests.matches("fixture-key").count(), 2);
    }
    let (url, served) = vendor_replies(vec![
        (200, r#"{"models":[{"name":"models/gemini-one","supportedGenerationMethods":["generateContent"]}],"nextPageToken":"a+b="}"#),
        (200, r#"{"models":[{"name":"models/gemini-two","supportedGenerationMethods":["generateContent"]}]}"#),
    ]).await;
    let models = probe_google(&format!("{url}/models?pageSize=1000"), "fixture-key")
        .await
        .unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[1]["id"], "gemini-two");
    assert!(served
        .await
        .unwrap()
        .contains("GET /models?pageSize=1000&pageToken=a%2Bb%3D HTTP/"));
}

#[tokio::test]
async fn incomplete_catalogues_do_not_replace_the_last_good_list() {
    let page = r#"{"data":[{"id":"partial"}],"last_id":"same","has_more":true}"#;
    for last in [
        (200, page),
        (200, r#"{"data":[],"has_more":true}"#),
        (
            200,
            r#"{"data":[],"has_more":true,"last_id":"sk-never-shown"}"#,
        ),
        (503, "{}"),
    ] {
        let (url, served) = vendor_replies(vec![
            (200, r#"{"data":[{"id":"original"}]}"#),
            (200, page),
            last,
        ])
        .await;
        let (a, _dir) = crate::tests::with_bot();
        let saved = create_vendor(State(a.clone()), Json(form(&url)))
            .await
            .unwrap()
            .0;
        let mut refresh = form(&url);
        refresh.api_key.clear();
        let reply = update_vendor(
            State(a),
            Path(saved["id"].as_str().unwrap().into()),
            Json(refresh),
        )
        .await
        .unwrap()
        .0;
        assert!(reply["error"].is_string());
        assert!(!reply.to_string().contains("sk-never-shown"));
        assert_eq!(reply["models"], saved["models"]);
        assert_eq!(served.await.unwrap().matches("GET ").count(), 3);
    }
    let (url, served) = vendor_replies(vec![
        (200, r#"{"models":[],"nextPageToken":"next"}"#),
        (200, r#"{"models":[],"nextPageToken":123}"#),
    ])
    .await;
    assert!(probe_google(&url, "fixture-key").await.is_err());
    assert_eq!(served.await.unwrap().matches("GET ").count(), 2);
}

#[tokio::test]
async fn failed_personal_credential_changes_leave_the_vendor_and_selection_consistent() {
    let (mut a, dir) = crate::tests::with_bot();
    let credential_dir = dir.path().join("credentials");
    let store = crate::credentials::Store::open(credential_dir.join("saved.json")).unwrap();
    a.connectors = Arc::new(crate::connectors::Hub::new(store));
    let attempted = || {
        let mut form = form("https://example.invalid");
        // The fixture has no 1Password connection, so probing never reaches the network.
        form.api_key = "op://fixture/personal/key".into();
        create_vendor(State(a.clone()), Json(form))
    };
    let count = || vendor_rows(&a, &a.db()).unwrap().len();
    assert!(attempted().await.is_err());
    assert_eq!(count(), 0);
    assert!(a.connectors.store.ids("vendor:").is_empty());

    std::fs::create_dir(&credential_dir).unwrap();
    let saved = attempted().await.unwrap().0;
    assert_eq!(saved["has_key"], true);
    assert_eq!(count(), 1);
    assert_eq!(a.connectors.store.ids("vendor:").len(), 1);

    let id = saved["id"].as_str().unwrap();
    a.db()
        .execute(
            "INSERT INTO bot_metadata(bot_id,vendor,model) VALUES('b',?1,'fixture-model')
             ON CONFLICT(bot_id) DO UPDATE SET vendor=excluded.vendor,model=excluded.model",
            [id],
        )
        .unwrap();
    let moved = dir.path().join("credentials-moved");
    std::fs::rename(&credential_dir, &moved).unwrap();
    let revisions = || (a.sync.bots_revision(), a.sync.chat_revision("b"));
    let initial = revisions();
    assert!(delete_vendor(State(a.clone()), Path(id.into()))
        .await
        .is_err());
    assert_eq!(revisions(), initial);
    assert_eq!(count(), 1);
    assert_eq!(
        bot_config::model_choice(&a.db(), "b").vendor.as_deref(),
        Some(id)
    );
    assert_eq!(crate::task_context::generation(&a.db(), "b").unwrap(), 0);
    std::fs::rename(moved, &credential_dir).unwrap();
    let _ = delete_vendor(State(a.clone()), Path(id.into()))
        .await
        .unwrap();
    assert_eq!(count(), 0);
    assert!(bot_config::model_choice(&a.db(), "b").vendor.is_none());
    assert_eq!(revisions(), (initial.0 + 1, initial.1 + 1));
}

#[test]
fn a_short_vendor_choice_keeps_its_model_and_vendor_without_turn_options() {
    let a = crate::app(Connection::open_in_memory().unwrap());
    let short = quick_choice(
        &a,
        "codex",
        bot_config::ModelChoice {
            model: Some("company-model".into()),
            vendor: Some("openai".into()),
            effort: Some("high".into()),
            speed: Some("priority".into()),
        },
    );
    assert_eq!(short.model.as_deref(), Some("company-model"));
    assert_eq!(short.vendor.as_deref(), Some("openai"));
    assert!(short.effort.is_none() && short.speed.is_none());
}

#[test]
fn a_saved_preset_shows_its_current_name_and_a_custom_vendor_the_saved_one() {
    let (a, _dir) = crate::tests::with_bot();
    let c = a.db.lock().unwrap();
    c.execute_batch(
        "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('zhipu','Zhipu GLM','claude','https://open.bigmodel.cn/api/anthropic','[]');
         INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('v','Router','claude','https://vendor.test','[]');",
    )
    .unwrap();
    let names: Vec<String> = vendor_rows(&a, &c)
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["Z.ai", "Router"]);
}
#[test]
fn a_run_leaves_out_a_level_or_speed_its_model_does_not_list() {
    let (a, _dir) = crate::tests::with_bot();
    let c = a.db.lock().unwrap();
    c.execute(
        "INSERT INTO model_vendors(id,name,engine,base_url,models,fast) VALUES('v','Vendor','codex','https://vendor.test','[{\"id\":\"deep\",\"efforts\":[\"low\",\"high\"]},{\"id\":\"plain\",\"efforts\":[]}]',1)",
        [],
    )
    .unwrap();
    let fitted = |model: &str, effort: &str, speed: &str| {
        let mut choice = bot_config::ModelChoice {
            model: Some(model.into()),
            effort: Some(effort.into()),
            speed: Some(speed.into()),
            vendor: Some("v".into()),
        };
        fit_choice(&a, &c, "codex", &mut choice);
        (choice.effort, choice.speed)
    };
    let some = |v: &str| Some(v.to_owned());
    assert_eq!(
        fitted("deep", "high", "priority"),
        (some("high"), some("priority"))
    );
    // Kept from another model, or a tier this engine's vendors don't have.
    assert_eq!(fitted("deep", "xhigh", "fast"), (None, None));
    assert_eq!(
        fitted("plain", "high", "priority"),
        (None, some("priority"))
    );
    // Nothing says what a model added by hand offers.
    assert_eq!(
        fitted("by-hand", "xhigh", "fast"),
        (some("xhigh"), some("fast"))
    );
}
#[test]
fn a_preset_gives_each_model_the_levels_its_vendor_documents() {
    let (a, _dir) = crate::tests::with_bot();
    let c = a.db.lock().unwrap();
    c.execute_batch(
        "INSERT INTO model_vendors(id,name,engine,base_url,models,fast) VALUES('dashscope','Qwen','claude','https://dashscope.aliyuncs.com/apps/anthropic','[{\"id\":\"qwen4-max\"},{\"id\":\"glm-5.2\"},{\"id\":\"qwen-turbo\"}]',1);
         INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('minimax','MiniMax','claude','https://api.minimax.io/anthropic','[{\"id\":\"MiniMax-M3.1-Flash\"},{\"id\":\"MiniMax-M3\"}]');
         INSERT INTO model_vendors(id,name,engine,base_url,models,efforts) VALUES('deepseek','DeepSeek','claude','https://api.deepseek.com/anthropic','[{\"id\":\"deepseek-v4-pro\"}]','[\"high\",\"max\"]');",
    )
    .unwrap();
    let rows = vendor_rows(&a, &c).unwrap();
    let levels = |row: usize, model: usize| rows[row]["models"][model]["efforts"].clone();
    assert_eq!(levels(0, 0), json!(["low", "high", "xhigh"]));
    assert_eq!(levels(0, 1), json!(["high", "max"]));
    assert_eq!(levels(0, 2), json!([]));
    assert_eq!(
        (&rows[0]["can_fast"], &rows[0]["speeds"]),
        (&json!(false), &json!([]))
    );
    assert_eq!(
        levels(1, 0),
        json!(["low", "medium", "high", "xhigh", "max"])
    );
    assert_eq!(levels(1, 1), json!([]));
    assert_eq!(levels(2, 0), json!(["high", "max"]));
}
#[tokio::test]
async fn a_preset_without_its_key_is_refused_before_the_run_and_a_custom_address_is_not() {
    let (a, _dir) = crate::tests::with_bot();
    a.db.lock().unwrap().execute_batch(
        "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('deepseek','Old name','claude','https://api.deepseek.com/anthropic','[]');
         INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('relay','Relay','codex','https://relay.test/v1','[]');
         INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('local','Local','codex','http://localhost:11434/v1','[]');",
    ).unwrap();
    for (id, name) in [("deepseek", "DeepSeek"), ("relay", "Relay")] {
        assert_eq!(
            launch_vendor(&a, id).await.err().unwrap(),
            format!("还没给 {name} 填 API Key，到设置的模型供应商页填上再发消息")
        );
    }
    // A server on this machine may ask for no key, and saving one without is allowed.
    assert_eq!(launch_vendor(&a, "local").await.unwrap().key, "");
    a.connectors
        .store
        .update(&key_slot("deepseek"), |entry| {
            entry.fields.insert("api_key".into(), "key-fixture".into());
        })
        .unwrap();
    assert_eq!(
        launch_vendor(&a, "deepseek").await.unwrap().key,
        "key-fixture"
    );
}
#[test]
fn a_key_refused_in_a_run_marks_the_vendor_until_a_run_finishes() {
    let (a, _dir) = crate::tests::with_bot();
    a.db.lock().unwrap().execute_batch(
        "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('v','Vendor','claude','https://vendor.test','[]');
         INSERT INTO model_vendors(id,name,engine,base_url,models,error) VALUES('other','Other','claude','https://other.test','[]','这个地址没有模型列表');",
    ).unwrap();
    let error = |id: &str| {
        let c = a.db.lock().unwrap();
        vendor_rows(&a, &c)
            .unwrap()
            .into_iter()
            .find(|row| row["id"] == id)
            .unwrap()["error"]
            .clone()
    };
    // Another failure says nothing about the key.
    let v_ver = a.probes.vendor_version("v");
    let other_ver = a.probes.vendor_version("other");
    key_outcome(&a, "v", v_ver, &Err("CLI exited unsuccessfully".into()));
    key_outcome(&a, "v", v_ver, &Err(runner::LIMITED.into()));
    assert!(error("v").is_null());
    key_outcome(&a, "v", v_ver, &Err(runner::KEY_REFUSED.into()));
    assert_eq!(error("v"), "这个 API Key 被拒绝了");
    assert_eq!(error("other"), "这个地址没有模型列表");
    key_outcome(&a, "v", v_ver, &Err("boom".into()));
    assert_eq!(error("v"), "这个 API Key 被拒绝了");
    // A finished run proves the key, and nothing about what a save found.
    key_outcome(&a, "v", v_ver, &Ok(()));
    key_outcome(&a, "other", other_ver, &Ok(()));
    assert!(error("v").is_null());
    assert_eq!(error("other"), "这个地址没有模型列表");
    // Late outcomes from an older vendor config version neither mark nor clear the newer config.
    a.probes.bump_vendor_version("v");
    let v2 = a.probes.vendor_version("v");
    assert_ne!(v2, v_ver);
    key_outcome(&a, "v", v_ver, &Err(runner::KEY_REFUSED.into()));
    assert!(error("v").is_null());
    key_outcome(&a, "v", v2, &Err(runner::KEY_REFUSED.into()));
    assert_eq!(error("v"), "这个 API Key 被拒绝了");
    key_outcome(&a, "v", v_ver, &Ok(()));
    assert_eq!(error("v"), "这个 API Key 被拒绝了");
    key_outcome(&a, "v", v2, &Ok(()));
    assert!(error("v").is_null());
    let c = a.db.lock().unwrap();
    assert_eq!(vendor_name(&c, "v").as_deref(), Some("Vendor"));
    assert_eq!(vendor_name(&c, "deepseek").as_deref(), Some("DeepSeek"));
    assert_eq!(vendor_name(&c, "gone"), None);
}
#[tokio::test]
async fn stale_run_outcomes_do_not_overwrite_a_rotated_vendor_key() {
    async fn stub(status: &'static str, body: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut seen = vec![0; 4096];
                let _ = stream.read(&mut seen).await;
                let reply = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            }
        });
        url
    }
    let (a, _dir) = crate::tests::with_bot();
    let good_url = stub("200 OK", r#"{"data":[{"id":"m1"}]}"#).await;
    let bad_url = stub("401 Unauthorized", r#"{"error":"invalid_api_key"}"#).await;
    let Json(created) = create_vendor(
        State(a.clone()),
        Json(VendorForm {
            name: "Relay".into(),
            engine: "codex".into(),
            base_url: good_url.clone(),
            api_key: "sk-v1".into(),
        }),
    )
    .await
    .unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    let run_v1 = launch_vendor(&a, &id).await.unwrap();
    // Rotate to a new valid key (v2); a late failure from v1 must not mark v2 red.
    let _ = update_vendor(
        State(a.clone()),
        Path(id.clone()),
        Json(VendorForm {
            name: "Relay".into(),
            engine: "codex".into(),
            base_url: good_url,
            api_key: "sk-v2".into(),
        }),
    )
    .await
    .unwrap();
    let run_v2 = launch_vendor(&a, &id).await.unwrap();
    assert_ne!(run_v1.version, run_v2.version);
    let err = || {
        let c = a.db.lock().unwrap();
        vendor_rows(&a, &c)
            .unwrap()
            .into_iter()
            .find(|r| r["id"] == id)
            .unwrap()["error"]
            .clone()
    };
    key_outcome(&a, &id, run_v1.version, &Err(runner::KEY_REFUSED.into()));
    assert!(err().is_null());
    // A rejected candidate must not replace the key, address, models or run version.
    for (url, reason) in [
        (bad_url, KEY_REJECTED),
        (
            region("503 Service Unavailable", "{}").await,
            "这个地址返回了 503",
        ),
        (
            region("200 OK", r#"{"error":"bad"}"#).await,
            "这个地址返回的不是模型列表",
        ),
    ] {
        let rejected = update_vendor(
            State(a.clone()),
            Path(id.clone()),
            Json(VendorForm {
                name: "New relay".into(),
                engine: "claude".into(),
                base_url: url,
                api_key: "fixture-replacement".into(),
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(rejected.1, reason);
        let active = launch_vendor(&a, &id).await.unwrap();
        assert_eq!(active.version, run_v2.version);
        assert_eq!(active.base_url, run_v2.base_url);
        assert!(active.key == run_v2.key);
        let row = &vendor_rows(&a, &a.db()).unwrap()[0];
        assert_eq!(row["engine"], "codex");
        assert_eq!(row["name"], "Relay");
        assert_eq!(row["models"][0]["id"], "m1");
        assert!(err().is_null());
    }
    key_outcome(&a, &id, run_v2.version, &Err(runner::KEY_REFUSED.into()));
    assert!(sync_candidates(&a, std::slice::from_ref(&id)).is_err());
    key_outcome(&a, &id, run_v1.version, &Ok(()));
    assert_eq!(err(), KEY_REJECTED);
    key_outcome(&a, &id, run_v2.version, &Ok(()));
    assert!(err().is_null());
    assert!(sync_candidates(&a, &[id]).is_ok());
}
#[tokio::test]
async fn rejected_vendor_credentials_do_not_create_a_connection() {
    let (a, _dir) = crate::tests::with_bot();
    let url = region("403 Forbidden", "{}").await;
    let rejected = create_vendor(State(a.clone()), Json(form(&url)))
        .await
        .unwrap_err();
    assert_eq!(rejected.1, KEY_REJECTED);
    assert!(vendor_rows(&a, &a.db()).unwrap().is_empty());
    assert!(a.connectors.store.ids("vendor:").is_empty());
}

#[test]
fn company_policy_accepts_custom_identifiers_without_enabling_local_vendors_or_clis() {
    let valid = |id: &str| {
        hooks::ModelRef {
            vendor: id.into(),
            model: "fixture".into(),
        }
        .valid()
    };
    assert!(valid(&Uuid::new_v4().to_string()));
    assert!(valid("openai"));
    for id in ["codex", OLLAMA, LMSTUDIO, "own-proxy", ""] {
        assert!(!valid(id));
    }
}

#[tokio::test]
async fn local_model_discovery_uses_the_generation_prefix() {
    for suffix in ["", "/v1/", "/v1/chat/completions", "/custom/v1"] {
        let (root, served) = vendor_stub(r#"{"data":[{"id":"chat"}]}"#).await;
        let base = format!("{root}{suffix}");
        let models = probe_local_vendor(LMSTUDIO, &base, "").await.unwrap();
        assert_eq!(models[0]["id"], "chat");
        let prefix = if suffix.starts_with("/custom") {
            "/custom/v1"
        } else {
            "/v1"
        };
        let request = served.await.unwrap();
        assert!(
            request.starts_with(&format!("GET {prefix}/models ")),
            "{}",
            request.lines().next().unwrap()
        );
        assert_eq!(
            crate::api_bridge::openai_chat_url(&base),
            format!("{root}{prefix}/chat/completions")
        );
    }
}

#[tokio::test]
async fn loopback_catalogue_keys_bypass_the_system_proxy() {
    // A child owns the proxy environment and the process-wide HTTP client.
    if std::env::var_os("GENMUBOT_TEST_MODEL_PROXY").is_none() {
        let proxy = region("502 Bad Gateway", "{}").await;
        let status = tokio::process::Command::new(std::env::current_exe().unwrap())
            .arg("loopback_catalogue_keys_bypass_the_system_proxy")
            .env("GENMUBOT_TEST_MODEL_PROXY", "1")
            .env("http_proxy", &proxy)
            .env("HTTP_PROXY", &proxy)
            .env("no_proxy", "unrelated.invalid")
            .env("NO_PROXY", "unrelated.invalid")
            .status()
            .await
            .unwrap();
        assert!(status.success());
        return;
    }
    for (engine, header) in [
        ("codex", "authorization: bearer fixture-key"),
        ("claude", "x-api-key: fixture-key"),
    ] {
        let (url, served) = vendor_stub(r#"{"data":[{"id":"chat"}]}"#).await;
        let models = probe_custom(engine, &url, "fixture-key").await.unwrap();
        assert_eq!(models[0]["id"], "chat");
        assert!(served.await.unwrap().to_ascii_lowercase().contains(header));
    }
}

#[tokio::test]
async fn automatic_catalogue_discovery_only_retries_format_errors() {
    const LIST: &str = r#"{"data":[{"id":"chat"}]}"#;
    let auto = VendorForm {
        api_key: "fixture-key".into(),
        ..Default::default()
    };
    for (code, body) in [
        (400, "{}"),
        (401, "{}"),
        (403, "{}"),
        (404, "{}"),
        (405, "{}"),
        (422, "{}"),
        (200, "not-json"),
        (200, "{}"),
        (200, r#"{"data":[]}"#),
        (200, r#"{"data":[{"id":"fixture-key"}]}"#),
    ] {
        let (url, served) = vendor_replies(vec![(code, body), (200, LIST)]).await;
        let mut engine = String::new();
        let list = auto
            .discover_custom(&mut engine, &format!("{url}/gateway/v1"), "fixture-key")
            .await
            .unwrap();
        assert_eq!(engine, "claude");
        assert_eq!(list[0]["id"], "chat");
        let requests = served.await.unwrap().to_ascii_lowercase();
        let (first, second) = requests.split_once("\r\n\r\n").unwrap();
        assert!(first.starts_with("get /gateway/v1/models "));
        assert!(first.contains("authorization: bearer fixture-key"));
        assert!(second.starts_with("get /gateway/v1/models?limit=1000 "));
        assert!(second.contains("x-api-key: fixture-key"));
        assert_eq!(requests.matches("fixture-key").count(), 2);
    }
    for status in [302, 408, 429, 500, 503] {
        let (url, served) = vendor_reply(status, "{}").await;
        let mut engine = String::new();
        let reason = auto
            .discover_custom(&mut engine, &url, "fixture-key")
            .await
            .unwrap_err();
        assert!(reason.contains(&status.to_string()));
        assert!(engine.is_empty());
        assert!(served.await.unwrap().starts_with("GET /v1/models "));
    }
    for (suffix, engine, expected) in [
        ("/v1/messages", "", "GET /v1/models?limit=1000 "),
        ("/v1/chat/completions", "", "GET /v1/models "),
        ("/v1/responses", "", "GET /v1/models "),
        ("/v1", "claude", "GET /v1/models?limit=1000 "),
        ("/v1", "codex", "GET /v1/models "),
    ] {
        let (url, served) = vendor_reply(401, "{}").await;
        let mut selection = engine.to_owned();
        assert_eq!(
            VendorForm {
                engine: engine.into(),
                ..Default::default()
            }
            .discover_custom(&mut selection, &format!("{url}{suffix}"), "fixture-key")
            .await
            .unwrap_err(),
            KEY_REJECTED
        );
        assert_eq!(selection, engine);
        assert!(served.await.unwrap().starts_with(expected));
    }
}

#[tokio::test]
async fn automatic_saves_reuse_the_detected_format_and_never_install_a_failed_draft() {
    let (a, _dir) = crate::tests::with_bot();
    let (url, served) = vendor_replies(vec![(401, "{}"), (404, "{}")]).await;
    let auto = |url: &str| VendorForm {
        base_url: format!("{url}/v1"),
        api_key: "fixture-key".into(),
        ..Default::default()
    };
    assert!(create_vendor(State(a.clone()), Json(auto(&url)))
        .await
        .is_err());
    served.await.unwrap();
    assert!(vendor_rows(&a, &a.db()).unwrap().is_empty());
    assert!(a.connectors.store.ids("vendor:").is_empty());

    let list = r#"{"data":[{"id":"claude-opus"}]}"#;
    let (url, served) = vendor_replies(vec![
        (401, "{}"),
        (200, list), // Initial discovery
        (200, list), // Rename
        (200, list), // The new key accepts the previous format
        (401, "{}"),
        (200, list), // The next key requires the other format
        (200, list), // The owner corrects the format explicitly
    ])
    .await;
    let saved = create_vendor(State(a.clone()), Json(auto(&url)))
        .await
        .unwrap()
        .0;
    assert_eq!(saved["name"], "127.0.0.1");
    assert_eq!(saved["engine"], "claude");
    assert!(!saved.to_string().contains("fixture-key"));
    let id = saved["id"].as_str().unwrap();
    let mut refresh = auto(&url);
    refresh.api_key.clear();
    refresh.name = "Custom".into();
    let refreshed = save_vendor(&a, id, refresh).await.unwrap().0;
    assert_eq!(refreshed["engine"], "claude");
    assert_eq!(refreshed["name"], "Custom");
    a.db()
        .execute(
            "INSERT INTO bot_metadata(bot_id,vendor,model) VALUES('b',?1,'claude-opus')
         ON CONFLICT(bot_id) DO UPDATE SET vendor=excluded.vendor,model=excluded.model",
            [id],
        )
        .unwrap();
    let mut rotated = auto(&url);
    rotated.api_key = "rotated-key".into();
    let same = save_vendor(&a, id, rotated).await.unwrap().0;
    assert_eq!(same["engine"], "claude");
    let choice = bot_config::model_choice(&a.db(), "b");
    assert_eq!(choice.vendor.as_deref(), Some(id));
    assert_eq!(choice.model.as_deref(), Some("claude-opus"));
    let mut replaced = auto(&url);
    replaced.api_key = "other-key".into();
    a.db()
        .execute_batch(
            "UPDATE bots SET provider='claude' WHERE id='b';
         INSERT INTO bot_threads(id,bot_id) VALUES('tab','b');
         INSERT INTO thread_models(thread_id,provider,vendor,model)
            SELECT 'tab','claude',vendor,model FROM bot_metadata WHERE bot_id='b';",
        )
        .unwrap();
    let before = a.sync.chat_revision("b");
    let saved = save_vendor(&a, id, replaced).await.unwrap().0;
    assert_eq!(a.sync.chat_revision("b"), before + 1);
    assert_eq!(saved["engine"], "codex");
    {
        let c = a.db();
        let choice = bot_config::model_choice(&c, "b");
        assert_eq!(choice.vendor.as_deref(), Some(id));
        assert_eq!(choice.model.as_deref(), Some("claude-opus"));
        for sql in [
            "SELECT provider FROM bots WHERE id='b'",
            "SELECT provider FROM thread_models WHERE thread_id='tab'",
        ] {
            assert_eq!(
                c.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap(),
                "codex"
            );
        }
    }
    let mut manual = auto(&url);
    manual.engine = "claude".into();
    manual.api_key.clear();
    assert_eq!(
        save_vendor(&a, id, manual).await.unwrap_err().0,
        StatusCode::BAD_REQUEST
    );
    let mut manual = auto(&url);
    manual.engine = "claude".into();
    let corrected = save_vendor(&a, id, manual).await.unwrap().0;
    assert_eq!(corrected["engine"], "claude");
    assert_eq!(
        bot_config::model_choice(&a.db(), "b").vendor.as_deref(),
        Some(id)
    );
    assert_eq!(
        a.db()
            .query_row(
                "SELECT provider FROM thread_models WHERE thread_id='tab'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
        "claude"
    );
    let requests = served.await.unwrap().to_ascii_lowercase();
    assert_eq!(requests.matches("authorization:").count(), 2);
    assert!(requests.contains("authorization: bearer other-key"));
    assert!(requests.contains("x-api-key: rotated-key"));
    assert_eq!(requests.matches("x-api-key:").count(), 5);
    let mut changed = auto("https://other.example");
    changed.api_key.clear();
    assert_eq!(
        save_vendor(&a, id, changed).await.unwrap_err().0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        vendor_rows(&a, &a.db()).unwrap()[0]["base_url"],
        saved["base_url"]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn company_auto_discovery_returns_a_concrete_provider_and_filters_echoed_secrets() {
    let (url, served) = vendor_replies(vec![
        (403, "{}"),
        (200, r#"{"data":[{"id":"ok"},{"id":"fixture-key"}]}"#),
    ])
    .await;
    let form: VendorForm =
        serde_json::from_value(json!({"base_url":url,"api_key":"fixture-key"})).unwrap();
    let (name, engine, _, _, models) = probe_company_custom_vendor(&form, None, None, None)
        .await
        .unwrap();
    assert_eq!((name.as_str(), engine.as_str()), ("127.0.0.1", "claude"));
    let models = models.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0]["id"], "ok");
    served.await.unwrap();
}

#[tokio::test]
async fn mixed_models_only_override_custom_shared_api_bases() {
    use crate::api_bridge::Protocol::{Anthropic, OpenAi};
    for (engine, expected) in [("claude", Anthropic), ("codex", OpenAi)] {
        let (url, served) = vendor_stub(
            r#"{"data":[
            {"id":"both","supported_endpoint_types":["openai","anthropic"]},
            {"id":"alias","supported_endpoint_types":["https://other.example"]},
            {"id":"anthropic/Claude-Opus-5-5"},{"id":"openai/GPT-6.3-Astra"}
        ]}"#,
        )
        .await;
        let models = probe_custom(engine, &format!("{url}/v1"), "fixture-key")
            .await
            .unwrap();
        served.await.unwrap();
        let route = |id| relay_protocols(engine, id, &models).first().copied();
        assert_eq!(route("both"), Some(expected));
        assert_eq!(relay_protocols(engine, "both", &models).len(), 2);
        for id in ["gpt6.3", "openai/GPT-6.3-Astra", "GPT_6"] {
            assert_eq!(route(id), Some(OpenAi));
        }
        assert_eq!(route("anthropic/Claude-Opus-5-5"), Some(Anthropic));
        if engine == "codex" {
            for id in [
                "anthropic/Claude-Opus-5-5",
                "Opus5.5",
                "sonnet-5",
                "haiku_5",
            ] {
                assert_eq!(route(id), Some(Anthropic));
            }
        }
        for id in ["alias", "not-gpt-6", "gptish", "claudette", "opusplus"] {
            assert_eq!(route(id), Some(expected));
        }
        for url in [
            "https://models.example",
            "https://models.example/",
            "https://models.example/relay/v1/",
        ] {
            assert!(shared_api("custom", engine, url));
        }
        for url in [
            "https://models.example/v1/messages",
            "https://models.example/v1/chat/completions",
            "https://models.example/v1/responses",
            "https://models.example/anthropic",
            "https://api.anthropic.com",
            "https://api.openai.com",
            "https://api.openai.com/v1",
            "https://api.anthropic.com/v1",
        ] {
            assert!(!shared_api("custom", engine, url));
        }
        for preset in PRESETS {
            assert!(!shared_api(preset.id, engine, "https://models.example/v1"));
        }
    }
    assert_eq!(
        relay_protocols("codex", "gpt-6", &[json!({"id":"gpt-6"})]),
        [OpenAi, crate::api_bridge::Protocol::Responses, Anthropic]
    );
    assert!(!shared_api("custom", "gemini", "https://models.example/v1"));
}

#[tokio::test]
async fn custom_model_discovery_matches_the_generation_url_and_uses_one_key_header() {
    for (engine, suffix, path) in [
        ("codex", "", "/v1/models"),
        ("codex", "/v1", "/v1/models"),
        ("codex", "/relay/chat/completions", "/relay/models"),
        ("claude", "", "/v1/models?limit=1000"),
        ("claude", "/v1", "/v1/models?limit=1000"),
        (
            "claude",
            "/relay/v1/messages",
            "/relay/v1/models?limit=1000",
        ),
    ] {
        let (url, served) = vendor_stub(r#"{"data":[{"id":"chat"}]}"#).await;
        probe_custom(engine, &format!("{url}{suffix}"), "fixture-key")
            .await
            .unwrap();
        let request = served.await.unwrap().to_ascii_lowercase();
        assert!(
            request.starts_with(&format!("get {path} ")),
            "{engine} {suffix}: {}",
            request.lines().next().unwrap()
        );
        assert_eq!(
            request.matches("fixture-key").count(),
            1,
            "{engine} {suffix}"
        );
        assert_eq!(request.contains("anthropic-version:"), engine == "claude");
        let expected = if engine == "claude" {
            "x-api-key: fixture-key"
        } else {
            "authorization: bearer fixture-key"
        };
        assert!(request.contains(expected), "{engine} {suffix}");
    }
}

#[tokio::test]
async fn a_vendor_is_tried_on_save_and_its_key_never_comes_back() {
    let (a, _dir) = crate::tests::with_bot();
    let (url, served) = vendor_stub(
        r#"{"data":[{"id":"org/model-1"},{"id":"~org/latest"},{"id":"--not a model"}]}"#,
    )
    .await;
    let saved = create_vendor(State(a.clone()), Json(form(&url)))
        .await
        .unwrap()
        .0;
    let seen = served.await.unwrap().to_lowercase();
    assert!(seen.starts_with("get /v1/models?limit=1000 "));
    assert!(seen.contains("x-api-key: sk-never-shown"));
    assert_eq!(seen.matches("sk-never-shown").count(), 1);
    assert_eq!(saved["name"], "Router");
    assert_eq!(saved["base_url"], url);
    assert_eq!(saved["models"][0]["id"], "org/model-1");
    assert_eq!(saved["models"][1]["id"], "~org/latest");
    assert_eq!(saved["models"].as_array().unwrap().len(), 2);
    assert_eq!(saved["has_key"], true);
    assert!(saved["error"].is_null());
    let id = saved["id"].as_str().unwrap().to_owned();
    let listed = list(State(a.clone()), Query(On::default()))
        .await
        .unwrap()
        .0;
    assert!(!listed.to_string().contains("sk-never-shown"));
    assert_eq!(listed["vendors"][0]["id"], json!(id));
    let row: String =
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT id||name||engine||base_url||models FROM model_vendors",
                [],
                |r| r.get(0),
            )
            .unwrap();
    assert!(!row.contains("sk-never-shown"));
    assert_eq!(launch_vendor(&a, &id).await.unwrap().key, "sk-never-shown");
}
#[tokio::test]
async fn a_failed_check_is_kept_and_a_blank_key_keeps_the_old_one() {
    let (a, _dir) = crate::tests::with_bot();
    // Nothing listens here: bound, then dropped.
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://127.0.0.1:{}", closed.local_addr().unwrap().port());
    drop(closed);
    let saved = create_vendor(State(a.clone()), Json(form(&url)))
        .await
        .unwrap()
        .0;
    assert_eq!(saved["error"], "连不上这个地址");
    assert_eq!(saved["models"], json!([]));
    let id = saved["id"].as_str().unwrap().to_owned();
    assert!(sync_candidates(&a, std::slice::from_ref(&id)).is_err());
    a.db.lock()
        .unwrap()
        .execute("UPDATE model_vendors SET models='[{\"id\":\"m1\"}]'", [])
        .unwrap();
    let mut again = form(&url);
    again.api_key = String::new();
    let saved = update_vendor(State(a.clone()), Path(id.clone()), Json(again))
        .await
        .unwrap()
        .0;
    assert_eq!(saved["models"][0]["id"], "m1");
    assert_eq!(launch_vendor(&a, &id).await.unwrap().key, "sk-never-shown");
}
/// Answers every request alike, the way a vendor does before it reads the body.
async fn region(status: &'static str, body: &'static str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut seen = vec![0; 4096];
            let _ = stream.read(&mut seen).await;
            let reply = format!(
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes()).await;
        }
    });
    url
}
fn preset(engine: &'static str, regions: &[&str]) -> Preset {
    let regions: Vec<(&'static str, &'static str)> = regions
        .iter()
        .map(|url| {
            let base: &'static str = Box::leak(url.to_string().into_boxed_str());
            let list = Box::leak(format!("{url}/v1/models").into_boxed_str());
            (base, &*list)
        })
        .collect();
    Preset {
        id: "stand-in",
        name: "Stand-in",
        engine,
        keys_page: "",
        regions: Box::leak(regions.into_boxed_slice()),
        efforts: &[],
    }
}
#[tokio::test]
async fn a_preset_finds_the_region_that_takes_the_key() {
    let refused = region("401 Unauthorized", "{}").await;
    let taken = region(
        "200 OK",
        r#"{"data":[{"id":"m1"},{"id":"text-embedding-3"}]}"#,
    )
    .await;
    let (base, found) = find_region(&preset("claude", &[&refused, &taken]), "k").await;
    assert_eq!(base, taken);
    let found = found.unwrap();
    assert_eq!((found.len(), &found[0]["id"]), (1, &json!("m1")));
    let (base, found) = find_region(&preset("claude", &[&refused, &refused]), "k").await;
    assert_eq!(base, refused);
    assert_eq!(found.unwrap_err(), "这个 API Key 被拒绝了");
    // The address out of reach may be the key's own, so the other's refusal is no verdict on it.
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let away = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    for regions in [[&away, &refused], [&refused, &away]] {
        let regions = regions.map(String::as_str);
        let (_, found) = find_region(&preset("claude", &regions), "k").await;
        assert_eq!(found.unwrap_err(), "连不上这个地址");
    }
    let (base, found) = find_region(&preset("codex", &[&refused, &taken]), "k").await;
    assert_eq!((base, found.unwrap().len()), (taken.as_str(), 1));
}
#[tokio::test]
async fn a_missing_model_list_never_invents_model_ids() {
    let no_list = region("404 Not Found", "{}").await;
    let (base, found) = find_region(&preset("claude", &[&no_list]), "k").await;
    assert_eq!(base, no_list);
    assert_eq!(found.unwrap_err(), "这个地址没有模型列表");
}

#[tokio::test]
async fn opencode_console_only_lists_models_its_builtin_provider_can_run() {
    let taken = region(
        "200 OK",
        r#"{
            "opencode": {"models": {
                "sonnet": {"id":"sonnet","name":"Sonnet","type":"chat"},
                "vector": {"id":"vector","type":"embedding"}
            }},
            "opencode-go": {"models": {"other":{"id":"other","type":"chat"}}},
            "console-team": {"models": {"custom":{"id":"custom","type":"chat"}}}
        }"#,
    )
    .await;
    let console = Preset {
        id: OPENCODE_CONSOLE,
        ..preset("opencode", &[&taken])
    };
    let (base, models) = find_region(&console, "oc_sk_fixture").await;
    assert_eq!(base, taken);
    assert_eq!(
        models.unwrap(),
        vec![json!({"id":"sonnet","name":"Sonnet","efforts":null})]
    );
}

#[test]
fn multi_region_presets_keep_their_existing_first_endpoint() {
    let expected = [
        ("moonshot", "https://api.moonshot.cn/anthropic"),
        ("zhipu", "https://open.bigmodel.cn/api/anthropic"),
        ("dashscope", "https://dashscope.aliyuncs.com/apps/anthropic"),
        ("minimax", "https://api.minimaxi.com/anthropic"),
        ("siliconflow", "https://api.siliconflow.cn"),
    ];
    let actual = expected.map(|(id, _)| {
        let preset = PRESETS.iter().find(|preset| preset.id == id).unwrap();
        (id, preset.regions[0].0)
    });
    assert_eq!(actual, expected);
}

#[test]
fn presets_only_send_keys_over_https_to_the_vendors_own_hosts() {
    let mut ids = BTreeSet::new();
    for preset in PRESETS {
        assert!(ids.insert(preset.id), "{}", preset.id);
        if preset.id == OPENCODE_CONSOLE {
            assert_eq!(preset.engine, "opencode");
            assert_eq!(
                preset.regions,
                &[(
                    "https://opencode.ai/console/api/v1",
                    "https://opencode.ai/console/api/v1/models",
                )]
            );
        } else if preset.id == GOOGLE || preset.id == VERTEX {
            assert_eq!(preset.engine, "gemini");
        } else {
            assert!(["claude", "codex"].contains(&preset.engine));
        }
        assert!(!["claude", "codex", "cursor"].contains(&preset.id));
        for (base, list) in preset.regions {
            let host = |url: &str| {
                reqwest::Url::parse(url)
                    .unwrap()
                    .host_str()
                    .unwrap()
                    .to_owned()
            };
            if is_local_vendor(preset.id) {
                assert!(
                    base.starts_with("http://127.0.0.1:") && list.starts_with("http://127.0.0.1:"),
                    "{base}"
                );
            } else {
                assert!(base.starts_with("https://") && list.starts_with("https://"));
            }
            assert_eq!(host(base), host(list), "{base}");
            assert_eq!(clean_url_for(base, &[crate::port()]).unwrap(), *base);
        }
    }
}
#[test]
fn a_vendors_list_says_what_each_model_can_do_or_nothing_at_all() {
    let open_router = json!({"id":"x/a","name":"A","supported_parameters":["reasoning"]});
    let plain = json!({"id":"x/b","name":"B","supported_parameters":["tools"]});
    let anthropic = json!({"id":"c","display_name":"C","capabilities":{"effort":{
        "supported":true,"low":{"supported":true},"high":{"supported":false},"max":{"supported":true}
    }}});
    let silent = json!({"id":"d","capabilities":null});
    assert_eq!(
        listed_model(&open_router).unwrap()["efforts"],
        json!(["low", "medium", "high"])
    );
    assert_eq!(listed_model(&plain).unwrap()["efforts"], json!([]));
    let c = listed_model(&anthropic).unwrap();
    assert_eq!(
        (&c["name"], &c["efforts"]),
        (&json!("C"), &json!(["low", "max"]))
    );
    let d = listed_model(&silent).unwrap();
    assert_eq!((&d["name"], &d["efforts"]), (&json!("d"), &Value::Null));
    assert!(listed_model(&json!({"id":"--bad id"})).is_none());
    assert!(listed_model(&json!({"id":"gpt-image-1"})).is_none());
    assert!(listed_model(&json!({"id":"openai/Whisper-1"})).is_none());
}
#[test]
fn gateway_effort_metadata_takes_precedence_over_a_generic_reasoning_flag() {
    let list = |reasoning: Value| {
        listed_model(
            &json!({"id":"x/model","supported_parameters":["reasoning"],"reasoning":reasoning}),
        )
        .unwrap()
    };
    let row = list(
        json!({"supported_efforts":["high","low","minimal","none","unknown"],"mandatory":true,"default_effort":"low"}),
    );
    assert_eq!(row["efforts"], json!(["minimal", "low", "high"]));
    assert_eq!(row["default_effort"], "low");
    let all =
        list(json!({"supported_efforts":null,"default_enabled":false,"default_effort":"medium"}));
    assert_eq!(all["efforts"], json!(LEVELS));
    assert!(all["default_effort"].is_null());
    assert_eq!(list(json!({"mandatory":true}))["efforts"], json!([]));
    assert_eq!(list(json!({"supported_efforts":[]}))["efforts"], json!([]));
}

#[test]
fn a_saved_vendor_filter_cannot_give_an_unrelated_model_a_slider() {
    let chosen = vec![json!("high")];
    for (id, engine, model) in [
        ("openai", "codex", "gpt-4o"),
        ("deepseek", "claude", "deepseek-chat"),
    ] {
        let row = vendor_models(id, engine, &[json!({"id":model})], Some(&chosen), false);
        assert_eq!(row["models"][0]["efforts"], json!([]));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn every_api_preset_supplies_a_model_without_a_cli_default() {
    let mut missing = Vec::new();
    for preset in PRESETS {
        let (a, _workspace) = crate::tests::with_bot();
        {
            let c = a.db();
            c.execute("UPDATE bots SET provider=?1 WHERE id='b'", [preset.engine])
                .unwrap();
            c.execute(
                "INSERT INTO bot_metadata(bot_id,vendor) VALUES('b',?1)",
                [preset.id],
            )
            .unwrap();
            c.execute(
                "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES(?1,?2,?3,?4,?5)",
                params![
                    preset.id,
                    preset.name,
                    preset.engine,
                    preset.regions[0].0,
                    json!([{"id":"hidden"},{"id":"available"}]).to_string()
                ],
            )
            .unwrap();
            c.execute(
                "INSERT INTO provider_choices(id,hidden) VALUES(?1,'[\"hidden\"]')",
                [preset.id],
            )
            .unwrap();
        }
        if !is_key_optional_vendor(preset.id) {
            a.connectors
                .store
                .update(&format!("vendor:{}", preset.id), |entry| {
                    entry.fields.insert("api_key".into(), "fixture-key".into());
                })
                .unwrap();
        }
        let (running, _) = crate::tests::worker_launch_events(&a, "", "use-default").await;
        assert_eq!(running["vendor"], preset.id);
        if running["model"] != "available" {
            missing.push(preset.id);
        }
    }
    assert!(missing.is_empty(), "missing model for {missing:?}");
}

#[tokio::test]
async fn google_discovers_generate_content_models_with_the_native_key_header() {
    let (url, served) = vendor_stub(r#"{"models":[
        {"name":"models/gemini-chat","displayName":"Gemini Chat","supportedGenerationMethods":["generateContent","countTokens"]},
        {"name":"models/gemini-other","supportedGenerationMethods":["countTokens"]},
        {"name":"models/gemini-speech-tts","supportedGenerationMethods":["generateContent"]},
        {"name":"models/gemini-unsafe/path","supportedGenerationMethods":["generateContent"]}
    ]}"#).await;
    let preset = PRESETS.iter().find(|p| p.id == GOOGLE).unwrap();
    let path = preset.regions[0]
        .1
        .strip_prefix(preset.regions[0].0)
        .unwrap();
    let models = probe_google(&format!("{url}{path}"), "fixture-key")
        .await
        .unwrap();
    let request = served.await.unwrap().to_ascii_lowercase();
    assert!(request.starts_with("get /models?pagesize=1000 http/"));
    assert!(request.contains("x-goog-api-key: fixture-key"));
    assert_eq!(request.matches("fixture-key").count(), 1);
    assert_eq!(
        models,
        vec![json!({"id":"gemini-chat","name":"Gemini Chat","efforts":null})]
    );
}

#[tokio::test]
async fn google_catalogue_respects_account_access_without_generating_content() {
    use axum::{extract::Path, http::HeaderMap, routing::post};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/v1beta/models?pageSize=1000",
        listener.local_addr().unwrap()
    );
    let checked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = checked.clone();
    let router = axum::Router::new()
        .route("/v1beta/models", axum::routing::get(|| async {
            Json(json!({"models": [
                {"name":"models/gemini-flash-latest", "supportedGenerationMethods":["generateContent","countTokens"]},
                {"name":"models/gemini-2.5-flash", "supportedGenerationMethods":["generateContent","countTokens"]},
                {"name":"models/gemini-2.5-pro", "supportedGenerationMethods":["generateContent","countTokens"]},
                {"name":"models/gemini-4-argon", "supportedGenerationMethods":["generateContent","countTokens"]},
                {"name":"models/gemini-2.5-flash-lite", "supportedGenerationMethods":["generateContent","countTokens"]}
            ]}))
        }))
        .route("/v1beta/models/{op}", post(move |Path(op): Path<String>, headers: HeaderMap, Json(body): Json<Value>| async move {
            assert_eq!(headers["x-goog-api-key"], "fixture-key");
            assert!(body["contents"][0]["parts"][0]["text"].is_string());
            let id = op.strip_suffix(":countTokens").unwrap();
            seen.lock().unwrap().push(id.to_owned());
            match id {
                "gemini-2.5-flash" =>
                    (StatusCode::OK, Json(json!({"totalTokens":1}))),
                "gemini-2.5-pro" => (StatusCode::TOO_MANY_REQUESTS, Json(json!({}))),
                "gemini-4-argon" => (StatusCode::NOT_FOUND, Json(json!({"error":{"status":"NOT_FOUND","message":"Method unavailable"}}))),
                _ => (StatusCode::NOT_FOUND, Json(json!({"error":{"status":"NOT_FOUND","message":format!("This model models/{id} is no longer available to new users.")}}))),
            }
        }));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let items = probe_google(&url, "fixture-key").await.unwrap();
    server.abort();
    assert_eq!(
        items
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "gemini-flash-latest",
            "gemini-2.5-flash",
            "gemini-2.5-pro",
            "gemini-4-argon"
        ]
    );
    assert_eq!(checked.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn google_distinguishes_key_rejection_from_other_http_errors() {
    for (status, body, rejected) in [
        (
            400,
            r#"{"error":{"details":[{"reason":"API_KEY_INVALID"}]}}"#,
            true,
        ),
        (
            400,
            r#"{"error":{"message":"API_KEY_INVALID quoted_secret","status":"INVALID_ARGUMENT"}}"#,
            false,
        ),
        (401, "unauthorized", true),
        (403, r#"{"error":{"status":"PERMISSION_DENIED"}}"#, false),
        (429, r#"{"error":{"status":"RESOURCE_EXHAUSTED"}}"#, false),
    ] {
        let (url, served) = vendor_reply(status, body).await;
        let reason = probe_google(&url, "fixture-key").await.unwrap_err();
        served.await.unwrap();
        assert_eq!(reason == KEY_REJECTED, rejected, "{status}");
        assert!(rejected || reason == format!("这个地址返回了 {status}"));
    }
}

#[test]
fn only_a_retired_catalogue_default_moves_to_the_next_model() {
    let (a, _dir) = crate::tests::with_bot();
    let c = a.db();
    c.execute_batch(
        r#"INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES
           ('local','Local','codex','http://127.0.0.2/v1','[{"id":"old"},{"id":"selected"}]');
           INSERT OR REPLACE INTO bot_metadata(bot_id,vendor,model) VALUES ('b','local','selected');
           INSERT INTO bot_threads(id,bot_id) VALUES('tab','b');
           INSERT INTO thread_models(thread_id,provider,vendor,model) VALUES('tab','codex','local','old');"#
    ).unwrap();
    assert!(cat_vendor_candidates(&a, &c)
        .iter()
        .any(|(id, _, _)| id == "local"));
    let next = [json!({"id":"new"})];
    assert!(refresh_vendor_choices(&a, &c, "local", &[])
        .unwrap()
        .is_empty());
    let affected = refresh_vendor_choices(&a, &c, "local", &next).unwrap();
    assert_eq!(affected, BTreeSet::from(["b".to_owned()]));
    assert_eq!(
        bot_config::model_choice(&c, "b").model.as_deref(),
        Some("selected")
    );
    assert_eq!(
        c.query_row(
            "SELECT model FROM thread_models WHERE thread_id='tab'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "new"
    );
    assert!(refresh_vendor_choices(&a, &c, "local", &next)
        .unwrap()
        .is_empty());
}

/// The Bot `away` runs on the computer `desktop`.
pub(super) struct Away;
impl crate::hooks::ExecutionHooks for Away {
    fn placements(&self, _: &App, _: &Connection) -> rusqlite::Result<crate::hooks::Placements> {
        Ok(crate::hooks::Placements {
            computers: [("away".into(), "desktop".into())].into(),
            ..Default::default()
        })
    }
}
impl crate::hooks::ServerHooks for Away {
    fn execution(&self) -> &dyn crate::hooks::ExecutionHooks {
        self
    }
}

#[test]
fn a_google_refresh_repairs_local_choices_without_touching_other_sources() {
    let (mut a, _root) = crate::tests::with_bot();
    a.hooks = Arc::new(Away);
    let c = a.db();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES
           ('away','Away','gemini','away'),('other','Other','gemini','other');
         UPDATE bots SET provider='gemini' WHERE id='b';
         INSERT OR REPLACE INTO bot_metadata(bot_id,vendor,model) VALUES
           ('b','google','gemini-2.5-flash-lite'),('away','google','gemini-2.5-flash-lite'),
           ('other','vertex','gemini-2.5-flash-lite');
         INSERT INTO bot_threads(id,bot_id) VALUES('tab','b'),('custom','b'),('available','b');
         INSERT INTO thread_models(thread_id,provider,vendor,model) VALUES
           ('tab','gemini','google','gemini-2.5-flash'),
           ('custom','gemini','google','gemini-2.5-pro'),
           ('available','gemini','google','gemini-4-argon');
         INSERT INTO provider_choices(id,preferred,added) VALUES
           ('google','gemini-selected','[\"gemini-2.5-pro\"]');",
    )
    .unwrap();
    let selected = |bot: &str| bot_config::model_choice(&c, bot).model.unwrap();
    let tab = |id: &str| {
        crate::bot_workbench::thread_choice(&a, &c, "b", id)
            .model
            .unwrap()
    };
    refresh_vendor_choices(&a, &c, GOOGLE, &[]).unwrap();
    assert_eq!(selected("b"), "gemini-2.5-flash-lite");
    let models = [
        json!({"id":"gemini-4-argon"}),
        json!({"id":"gemini-selected"}),
    ];
    refresh_vendor_choices(&a, &c, GOOGLE, &models).unwrap();
    assert_eq!(selected("b"), "gemini-selected");
    assert_eq!(tab("tab"), "gemini-selected");
    assert_eq!(tab("custom"), "gemini-2.5-pro");
    assert_eq!(tab("available"), "gemini-4-argon");
    assert_eq!(selected("away"), "gemini-2.5-flash-lite");
    assert_eq!(selected("other"), "gemini-2.5-flash-lite");
}

#[tokio::test]
async fn a_legacy_gemini_turn_uses_the_checked_catalogue_only_for_an_unambiguous_source() {
    let (a, _dir) = crate::tests::with_bot();
    a.db()
        .execute_batch(
            "UPDATE bots SET provider='gemini' WHERE id='b';
         INSERT OR REPLACE INTO bot_metadata(bot_id,model) VALUES('b','gemini-2.5-flash');
         INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES
           ('google','Google','gemini','https://generativelanguage.googleapis.com/v1beta',
            '[{\"id\":\"gemini-current\"},{\"id\":\"gemini-preferred\"}]'),
           ('vertex','Vertex AI','gemini','https://aiplatform.googleapis.com','[]');
         INSERT INTO provider_choices(id,preferred) VALUES ('google','gemini-preferred');",
        )
        .unwrap();
    a.connectors
        .store
        .update("vendor:google", |entry| {
            entry.fields.insert("api_key".into(), "fixture-key".into());
        })
        .unwrap();
    // This process has already checked this key for another Bot.
    a.probes.bump_vendor_version(GOOGLE);
    prepare_gemini(&a, "b", "queued").await.unwrap();
    assert!(bot_config::model_choice(&a.db(), "b").vendor.is_none());
    a.db()
        .execute("DELETE FROM model_vendors WHERE id='vertex'", [])
        .unwrap();
    prepare_gemini(&a, "b", "queued").await.unwrap();
    let fixed = bot_config::model_choice(&a.db(), "b");
    assert_eq!(fixed.vendor.as_deref(), Some(GOOGLE));
    assert_eq!(fixed.model.as_deref(), Some("gemini-preferred"));
    prepare_gemini(&a, "b", "queued").await.unwrap();
    assert!(fixed == bot_config::model_choice(&a.db(), "b"));
    assert_eq!(a.probes.vendor_version(GOOGLE), 1);
}

#[test]
fn google_and_vertex_use_native_gemini_engine_and_clean_model_ids() {
    let list = json!({"models":[
        {"name":"models/gemini-2.5-pro","supportedGenerationMethods":["generateContent"]},
        {"name":"google/gemini-2.5-flash","supportedGenerationMethods":["generateContent"]},
        {"name":"models/gemini-embedding-001","supportedGenerationMethods":["embedContent"]},
        {"name":"models/imagen-4.0-generate-001","supportedGenerationMethods":["generateContent"]},
        {"name":"models/gemma-3-27b-it","supportedGenerationMethods":["generateContent"]}
    ]});
    assert_eq!(
        google_models(list).0,
        vec![
            json!({"id":"gemini-2.5-pro","name":"gemini-2.5-pro","efforts":null}),
            json!({"id":"gemini-2.5-flash","name":"gemini-2.5-flash","efforts":null}),
        ]
    );
    let vertex_list = json!({"models":[
        {"name":"publishers/google/models/gemini-3-pro"},
        {"name":"publishers/google/models/gemini-2.5-pro"}
    ]});
    let parsed_vertex = vertex_models(vertex_list);
    let vertex_ids: Vec<&str> = parsed_vertex
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(vertex_ids.contains(&"gemini-3-pro"));
    assert!(vertex_ids.contains(&"gemini-2.5-pro"));
    assert!(vertex_ids.contains(&"gemini-2.5-flash"));
    assert!(vertex_ids.contains(&"gemini-2.5-flash-lite"));
    assert!(vertex_ids.contains(&"gemini-2.0-flash"));

    for id in [GOOGLE, VERTEX] {
        let row = vendor_models(
            id,
            "gemini",
            &[json!({"id":"gemini-2.5-pro","name":"gemini-2.5-pro","efforts":null})],
            None,
            false,
        );
        assert_eq!(row["engine"], "gemini");
        assert_eq!(row["efforts"], json!(["low", "medium", "high"]));
        assert_eq!(row["supported_efforts"], json!(["low", "medium", "high"]));
        assert_eq!(
            row["models"][0]["efforts"],
            json!(["low", "medium", "high"])
        );
        for company in [false, true] {
            for team in [false, true] {
                assert!(
                    crate::providers::preset_catalogue_for(company, team)
                        .iter()
                        .any(|p| p["id"] == id && p["engine"] == "gemini"),
                    "preset {id} must be offered for company={company} team={team}"
                );
            }
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn company_custom_vendor_rejects_keyless_or_endpoint_change_and_strips_echoed_key() {
    let secret = "sk-team-secret-12345";
    let empty_form = VendorForm {
        name: "Relay".into(),
        engine: "codex".into(),
        base_url: "https://relay.example.com/v1".into(),
        api_key: String::new(),
    };
    let err = probe_company_custom_vendor(&empty_form, None, None, None)
        .await
        .unwrap_err();
    assert_eq!(err.0, StatusCode::BAD_REQUEST);
    assert_eq!(err.1, "API Key 无效");

    // Changing base_url or engine without re-entering the API key must be refused before probing.
    let changed_url = VendorForm {
        name: "Relay".into(),
        engine: "codex".into(),
        base_url: "https://attacker.example.com/v1".into(),
        api_key: String::new(),
    };
    let err = probe_company_custom_vendor(
        &changed_url,
        Some(secret),
        Some("https://relay.example.com/v1"),
        Some("codex"),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::BAD_REQUEST);
    assert_eq!(err.1, "更换供应商地址时请重新输入 API Key");

    let changed_engine = VendorForm {
        name: "Relay".into(),
        engine: "claude".into(),
        base_url: "https://relay.example.com/v1".into(),
        api_key: String::new(),
    };
    let err = probe_company_custom_vendor(
        &changed_engine,
        Some(secret),
        Some("https://relay.example.com/v1"),
        Some("codex"),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::BAD_REQUEST);
    assert_eq!(err.1, "更换供应商地址时请重新输入 API Key");

    // Any model ID or name echoing the secret key is stripped from discovered models.
    let (url, served) = vendor_stub(
        r#"{"data":[{"id":"safe-model"},{"id":"leaked-sk-team-secret-12345"},{"id":"m2","name":"echo sk-team-secret-12345"}]}"#,
    )
    .await;
    let form = VendorForm {
        name: "Relay".into(),
        engine: "codex".into(),
        base_url: url.clone(),
        api_key: secret.into(),
    };
    let (_, _, _, key, discovered) = probe_company_custom_vendor(&form, None, None, None)
        .await
        .unwrap();
    served.await.unwrap();
    assert_eq!(key, secret);
    let models = discovered.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0]["id"], "safe-model");
}
#[tokio::test]
async fn only_changing_the_active_cli_preference_releases_old_bot_and_tab_models() {
    for (provider, vendor, node, preferred, reset) in [
        ("codex", None, None, Some("next"), true),
        ("codex", None, None, None, true),
        ("codex", None, None, Some("before"), false),
        ("codex", None, Some("other"), Some("next"), false),
        ("claude", None, None, Some("next"), false),
        ("codex", Some("api"), None, Some("next"), false),
    ] {
        let (a, _dir) = crate::tests::with_bot();
        {
            let c = a.db();
            c.execute(
                "INSERT INTO provider_choices(id,preferred) VALUES('codex','before')",
                [],
            )
            .unwrap();
            c.execute("UPDATE bots SET provider=?1 WHERE id='b'", [provider])
                .unwrap();
            c.execute(
                "INSERT INTO bot_metadata(bot_id,vendor,model,effort,speed)
                      VALUES('b',?1,'old','high','fast')",
                [vendor],
            )
            .unwrap();
            c.execute("INSERT INTO bot_threads(id,bot_id) VALUES('t','b')", [])
                .unwrap();
            c.execute(
                "INSERT INTO thread_models(thread_id,provider,vendor,model,effort,speed)
                      VALUES('t',?1,?2,'tab','low','fast')",
                params![provider, vendor],
            )
            .unwrap();
        }
        let _ = set_choices(
            State(a.clone()),
            Path("codex".into()),
            Query(On {
                preview: None,
                computer: node.map(str::to_owned),
            }),
            Json(ProviderChoices {
                preferred: preferred.map(str::to_owned),
                hidden: vec!["hidden".into()],
                ..Default::default()
            }),
        )
        .await
        .unwrap();
        let c = a.db();
        let main = bot_config::model_choice(&c, "b");
        let tab = crate::bot_workbench::thread_choice(&a, &c, "b", "t");
        assert_eq!(main.model.as_deref(), (!reset).then_some("old"));
        assert_eq!(tab.model.as_deref(), (!reset).then_some("tab"));
        assert_eq!(main.vendor.as_deref(), vendor);
        assert_eq!(tab.vendor.as_deref(), vendor);
        assert_eq!(main.effort.as_deref(), (!reset).then_some("high"));
        assert_eq!(tab.speed.as_deref(), (!reset).then_some("fast"));
        assert_eq!(
            super::preferred(&c, "codex").as_deref(),
            if node.is_none() {
                preferred
            } else {
                Some("before")
            }
        );
    }
}

#[tokio::test]
async fn the_owners_choices_shape_what_a_provider_offers() {
    let (a, _dir) = crate::tests::with_bot();
    let (url, served) = vendor_stub(
        r#"{"data":[{"id":"a","supported_parameters":["reasoning"]},{"id":"b","supported_parameters":[]},{"id":"c"}]}"#,
    )
    .await;
    let saved = create_vendor(State(a.clone()), Json(form(&url)))
        .await
        .unwrap()
        .0;
    served.await.unwrap();
    assert_eq!(saved["efforts"], json!(["low", "medium", "high"]));
    assert_eq!(saved["models"][1]["efforts"], json!([]));
    assert_eq!(saved["models"][2]["efforts"], json!([]));
    assert_eq!(saved["models"][0]["speeds"], json!([]));
    let id = saved["id"].as_str().unwrap().to_owned();
    let choose = |id: &str, body: Value| {
        set_choices(
            State(a.clone()),
            Path(id.to_owned()),
            Query(On::default()),
            Json(serde_json::from_value(body).unwrap()),
        )
    };
    let _ = choose(
        &id,
        json!({"preferred":"a","hidden":["b"],"added":["mine"],"efforts":["low","max"],"fast":true}),
    )
    .await
    .unwrap();
    let listed = list(State(a.clone()), Query(On::default()))
        .await
        .unwrap()
        .0;
    let vendor = &listed["vendors"][0];
    assert_eq!(vendor["preferred"], "a");
    assert_eq!(vendor["hidden"], json!(["b"]));
    assert_eq!(vendor["models"][0]["efforts"], json!(["low"]));
    assert_eq!(vendor["models"][2]["efforts"], json!(["low", "max"]));
    assert_eq!(vendor["models"][3]["id"], "mine");
    // Claude Code only turns fast mode on for Anthropic's own key, so no other vendor offers it.
    assert_eq!(vendor["models"][3]["speeds"], json!([]));
    assert_eq!(vendor["can_fast"], false);
    assert!(listed["providers"][0]["models"]
        .to_string()
        .find("mine")
        .is_none());
    let _ = choose("claude", json!({"preferred":"opus"})).await.unwrap();
    assert_eq!(
        preferred(&a.db.lock().unwrap(), "claude").as_deref(),
        Some("opus")
    );
    for (target, body) in [
        ("nobody", json!({})),
        ("claude", json!({"hidden":["--bad id"]})),
        ("claude", json!({"efforts":["ultra"]})),
    ] {
        assert!(choose(target, body).await.is_err());
    }
    let _ = delete_vendor(State(a.clone()), Path(id.clone()))
        .await
        .unwrap();
    assert!(preferred(&a.db.lock().unwrap(), &id).is_none());
}
#[test]
fn keys_only_go_to_https_or_this_machine() {
    for good in [
        "https://openrouter.ai/api",
        "http://localhost:11434/v1",
        "http://127.0.0.1:8080",
    ] {
        assert_eq!(
            clean_url_for(&format!(" {good}/ "), &[crate::port()]).unwrap(),
            good
        );
    }
    for bad in [
        "",
        "openrouter.ai",
        "http://openrouter.ai/api",
        "http://192.168.1.2:11434",
        "http://localhost.evil.test",
        "ftp://x.test",
        "https://user:pass@x.test",
        "https://x.test/?key=1",
    ] {
        assert!(clean_url_for(bad, &[crate::port()]).is_err(), "{bad}");
    }
}
#[test]
fn cursor_lists_id_and_name_lines_and_ignores_the_rest() {
    let models = parse_cursor(
        "Available models\n\nauto - Auto  (current)\ngpt-5.3-codex - GPT-5.3 Codex\nTip: use --model <id>\n",
    );
    assert!(models[0]["id"].is_null());
    assert_eq!(models[1]["id"], "auto");
    assert_eq!(models[1]["name"], "Auto");
    assert_eq!(models[2]["name"], "GPT-5.3 Codex");
    assert_eq!(models.len(), 3);
    assert!(parse_cursor("No models available").is_empty());
}
#[test]
fn antigravity_lists_models_only_once_signed_in() {
    let models = parse_antigravity(
        "Fetching available models...\ngemini-3.8-flash-high\tGemini 3.8 Flash (High)\ngemini-3.8-flash-low\tGemini 3.8 Flash (Low)\ngemini-pro-orchestrator-neon\tOrchestrator (Neon)\n",
    );
    assert_eq!(models[0]["id"], Value::Null);
    // One row per model; its efforts in order, run with `--effort`.
    assert_eq!(models[1]["id"], "gemini-3.8-flash");
    assert_eq!(models[1]["name"], "Gemini 3.8 Flash");
    assert_eq!(models[1]["efforts"], json!(["low", "high"]));
    assert_eq!(models[2]["id"], "gemini-pro-orchestrator-neon");
    assert_eq!(models[2]["efforts"], json!([]));
    assert_eq!(models.len(), 3);
    assert!(parse_antigravity("Error: Please sign in to view available models.").is_empty());
    let a = crate::app(Connection::open_in_memory().unwrap());
    a.probes
        .heard
        .lock()
        .unwrap()
        .models
        .insert("antigravity", (Instant::now(), models));
    let quick = quick_choice(&a, "antigravity", bot_config::ModelChoice::default());
    assert_eq!(quick.model.as_deref(), Some("gemini-3.8-flash"));
    assert_eq!(quick.effort.as_deref(), Some("low"));
}
#[test]
fn antigravity_legacy_grouped_model_and_preferred_reconcile_without_conflicting_effort() {
    let (a, _dir) = crate::tests::with_bot();
    let models = parse_antigravity(
        "gemini-4-neon-high\tGemini 4 Neon (High)\ngemini-4-neon-low\tGemini 4 Neon (Low)\n",
    );
    assert!(in_catalogue("antigravity", &models, "gemini-4-neon-high", false).is_ok());
    assert!(in_catalogue("antigravity", &models, "gemini-4-neon-max", false).is_err());
    assert!(in_catalogue("codex", &models, "gemini-4-neon-high", false).is_err());
    assert!(in_catalogue("gemini", &models, "models/gemini-4-neon", false).is_ok());
    let exact = json!({"id":"gemini-4-neon-high"});
    let mut both = models.clone();
    both.push(exact.clone());
    assert_eq!(
        catalogue_entry(&both, Some("gemini-4-neon-high"), true),
        Some((&exact, None))
    );
    a.probes
        .heard
        .lock()
        .unwrap()
        .models
        .insert("antigravity", (Instant::now(), models));
    let c = a.db.lock().unwrap();
    c.execute(
        "INSERT INTO provider_choices(id,preferred) VALUES('antigravity','gemini-4-neon-high')",
        [],
    )
    .unwrap();

    // A new task with choice.model == None resolves preferred = "gemini-4-neon-high" to base + High.
    let mut from_preferred = bot_config::ModelChoice {
        model: preferred(&c, "antigravity"),
        ..Default::default()
    };
    fit_choice(&a, &c, "antigravity", &mut from_preferred);
    assert_eq!(from_preferred.model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(from_preferred.effort.as_deref(), Some("high"));

    // Explicit valid effort alongside legacy suffixed model overrides cleanly without conflicting flags.
    let mut with_explicit_low = bot_config::ModelChoice {
        model: Some("gemini-4-neon-high".into()),
        effort: Some("low".into()),
        speed: Some("fast".into()),
        vendor: None,
    };
    fit_choice(&a, &c, "antigravity", &mut with_explicit_low);
    assert_eq!(with_explicit_low.model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(with_explicit_low.effort.as_deref(), Some("low"));
    assert_eq!(with_explicit_low.speed, None);

    // Unsupported explicit effort falls back to the saved suffixed effort.
    let mut with_invalid_effort = bot_config::ModelChoice {
        model: Some("gemini-4-neon-high".into()),
        effort: Some("max".into()),
        speed: None,
        vendor: None,
    };
    fit_choice(&a, &c, "antigravity", &mut with_invalid_effort);
    assert_eq!(with_invalid_effort.model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(with_invalid_effort.effort.as_deref(), Some("high"));
}
#[test]
fn opencode_starts_on_a_free_model_that_keeps_nothing() {
    let listed = [
        "opencode/big-pickle",
        "opencode/glm-5.3-flash-free",
        "opencode/deepseek-v4.1-flash-free",
        "deepseek/deepseek-chat",
    ];
    assert_eq!(
        private_free_model(listed.into_iter()),
        Some("opencode/deepseek-v4.1-flash-free")
    );
    assert_eq!(
        private_free_model(listed[..2].iter().copied()),
        Some("opencode/glm-5.3-flash-free")
    );
    assert_eq!(
        private_free_model(["opencode/big-pickle"].into_iter()),
        None
    );
}
#[cfg(not(windows))]
#[test]
fn opencode_offers_only_that_model_until_the_owner_chooses() {
    let (a, _dir) = crate::tests::with_bot();
    let models = parse_opencode(
        "opencode/big-pickle\nopencode/deepseek-v4.1-flash-free\nopencode/glm-5.3-flash-free\n",
    );
    let c = a.db.lock().unwrap();
    let saved = opencode_defaults(&c, None, &models).unwrap();
    assert_eq!(saved["preferred"], "opencode/deepseek-v4.1-flash-free");
    assert_eq!(
        saved["hidden"],
        json!(["opencode/big-pickle", "opencode/glm-5.3-flash-free"])
    );
    assert_eq!(saved_choices(&c).unwrap()["opencode"], saved);
    // Once there is a choice, even everything shown, it stays the owner's.
    c.execute(
        "UPDATE provider_choices SET hidden='[]' WHERE id='opencode'",
        [],
    )
    .unwrap();
    assert!(opencode_defaults(&c, None, &models).is_none());
    assert_eq!(saved_choices(&c).unwrap()["opencode"]["hidden"], json!([]));
    assert!(opencode_defaults(&c, None, &parse_opencode("opencode/big-pickle\n")).is_none());
    // Another computer's OpenCode gets defaults of its own; this one's stay as chosen.
    let theirs = opencode_defaults(&c, Some("studio"), &models).unwrap();
    assert_eq!(saved_on(&c, Some("studio")).unwrap()["opencode"], theirs);
    assert_eq!(saved_choices(&c).unwrap()["opencode"]["hidden"], json!([]));
}
#[test]
fn claude_lists_what_it_reports_with_the_default_first() {
    let models = parse_claude(
        &json!({"type":"control_response","response":{"response":{"models":[
            {"value":"default","displayName":"Default","description":"Opus 5.5","supportedEffortLevels":["low","max"],"supportsFastMode":true},
            {"value":"opus","displayName":"Opus 5.5","description":"Best","supportedEffortLevels":["low","max"],"supportsFastMode":true},
            {"value":"old","displayName":"Old","description":"","supportsEffort":false}
        ]}}}),
    );
    assert_eq!(models.len(), 3);
    assert!(models[0]["id"].is_null());
    assert_eq!(models[0]["description"], "Opus 5.5");
    assert_eq!(models[1]["speeds"][0]["id"], "fast");
    assert_eq!(models[2]["efforts"], json!([]));
    assert_eq!(models[2]["speeds"], json!([]));
}
#[test]
fn claude_recovers_model_versions_when_display_name_is_bare() {
    let models = parse_claude(
        &json!({"type":"control_response","response":{"response":{"models":[
            {"value":"opus","displayName":"Opus","description":"Opus 5.5 · Best for everyday, complex tasks","resolvedModel":"claude-opus-5-5"},
            {"value":"fable","displayName":"Fable","description":"Fable 5.2 · Most capable for your hardest tasks"},
            {"value":"sonnet","displayName":"Sonnet","description":"Claude Sonnet 5.5 · Balanced"},
            {"value":"opus[1m]","displayName":"Opus (1M context)","description":"Opus 5.5 · Extended context","resolvedModel":"claude-opus-5-5[1m]"},
            {"value":"haiku","displayName":"Haiku","description":"最快的小模型","resolvedModel":"claude-haiku-5-5"},
            {"value":"bedrock","displayName":"Opus","description":"Cloud","resolvedModel":"us.anthropic.claude-opus-4-8-v1:0"},
            {"value":"claude-sonnet-4-5-20250929","displayName":"Sonnet","description":"Balanced"},
            {"value":"claude-3-5-sonnet-20241022","displayName":"Sonnet","description":""},
            {"value":"claude-opus-4-6[1m]","displayName":"Opus 4.6 (1M context)","description":"Opus 5.5 · Ignored when displayName already has version"},
            {"value":"old","displayName":"Old","description":"中文说明"}
        ]}}}),
    );
    let names: Vec<&str> = models.iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "Opus 5.5",
            "Fable 5.2",
            "Sonnet 5.5",
            "Opus 5.5 (1M context)",
            "Haiku 5.5",
            "Opus 4.8",
            "Sonnet 4.5",
            "Sonnet 3.5",
            "Opus 4.6 (1M context)",
            "Old",
        ]
    );
}
#[test]
fn codex_lists_its_visible_models_and_names_the_configured_default() {
    let cache = json!({"models":[
        {"slug":"b","display_name":"B","description":"","visibility":"list","priority":2,
         "supported_reasoning_levels":[{"effort":"low"}],
         "service_tiers":[{"id":"priority","name":"Fast"}]},
        {"slug":"hidden","visibility":"hide","priority":0},
        {"slug":"a","display_name":"A","description":"","visibility":"list","priority":1,
         "supported_reasoning_levels":[{"effort":"high"}]}
    ]});
    let models = parse_codex(&cache, "model = \"b\"\n[profiles.x]\nmodel = \"a\"\n");
    let ids: Vec<&Value> = models.iter().map(|m| &m["id"]).collect();
    assert_eq!(ids, [&Value::Null, &json!("a"), &json!("b")]);
    assert_eq!(models[0]["description"], "B");
    assert_eq!(models[0]["speeds"][0]["id"], "priority");
    assert_eq!(parse_codex(&cache, "")[0]["description"], "A");
    assert!(parse_codex(&json!({}), "").is_empty());
}
#[test]
fn a_fresh_codex_lists_models_from_its_app_server_answer() {
    let reply = json!({"id":2,"result":{"data":[
        {"id":"sol","displayName":"Sol","description":"Workhorse","hidden":false,
         "supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"max"}],
         "serviceTiers":[{"id":"priority","name":"Fast"}]},
        {"id":"secret","displayName":"Secret","hidden":true},
        {"id":"luna","displayName":"Luna","description":"Small","hidden":false}
    ]}});
    let models = parse_codex(&codex_listed(&reply), "");
    let ids: Vec<&Value> = models.iter().map(|m| &m["id"]).collect();
    assert_eq!(ids, [&Value::Null, &json!("sol"), &json!("luna")]);
    assert_eq!(models[0]["description"], "Sol");
    assert_eq!(models[1]["efforts"], json!(["low", "max"]));
    assert_eq!(models[1]["speeds"][0]["id"], "priority");
    assert!(parse_codex(&codex_listed(&json!({"error":{}})), "").is_empty());
}
#[test]
fn model_source_changes_only_with_the_effective_device_and_policy() {
    use ModelSource::*;
    for (company, shared, here, there) in [
        (false, false, Local, Computer),
        (false, true, Local, Computer),
        (true, false, Company, Company),
        (true, true, Company, Computer),
    ] {
        for remote in [false, true, false, true] {
            assert_eq!(
                ModelSource::resolve(company, shared, remote),
                if remote { there } else { here }
            );
        }
    }
}

#[test]
fn a_local_key_login_never_becomes_a_machine_subscription() {
    for provider in ["claude", "codex"] {
        for signed_in in [None, Some(false), Some(true)] {
            for subscription in [None, Some(false), Some(true)] {
                let found = Found {
                    signed_in,
                    subscription,
                    ..Default::default()
                };
                assert_eq!(found.status(provider, false), signed_in);
                assert_eq!(
                    found.status(provider, true),
                    Some(signed_in == Some(true) && subscription == Some(true))
                );
                assert_eq!(found.status("cursor", true), signed_in);
            }
        }
    }
}

#[tokio::test]
async fn a_codex_bot_uses_the_picture_tool_only_with_another_named_source() {
    let (mut a, _dir) = crate::tests::with_bot();
    a.catalog_override = Some(json!([{"id":"codex","installed":true}]));
    a.probes.heard.lock().unwrap().found.insert(
        "codex".into(),
        Found {
            signed_in: Some(true),
            ..Default::default()
        },
    );
    assert!(crate::pictures::definition(&a, &a.db(), "b").is_none());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let id = "0b0e8f0c-7f59-4a65-9d57-2b8a5e4f8a11";
    a.db()
        .execute(
            "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES(?1,'Relay','codex',?2,'[]')",
            [id, &base],
        )
        .unwrap();
    let schema = &crate::pictures::definition(&a, &a.db(), "b").unwrap()["inputSchema"];
    assert_eq!(schema["properties"]["from"]["enum"], json!([id]));
    assert_eq!(schema["required"], json!(["prompt", "from"]));
    // Reject a missing or hidden source before even opening the reference.
    for input in [
        json!({"prompt":"cat","references":["missing.png"]}),
        json!({"prompt":"cat","from":"codex","references":["missing.png"]}),
    ] {
        let why = crate::pictures::draw(&a, "b", "t", &input)
            .await
            .unwrap_err();
        assert!(why.contains("from"), "{why}");
    }
}

#[tokio::test]
async fn a_remote_codex_check_does_not_queue_behind_another_cli() {
    let a = crate::solo_app();
    let ids = ["antigravity".to_owned(), "codex".to_owned()];
    // The personal page has already checked login. Only the remote view needs the store.
    a.probes.heard.lock().unwrap().found.insert(
        "codex".into(),
        Found {
            checked: Some(Instant::now()),
            signed_in: Some(true),
            subscription: Some(true),
            ..Default::default()
        },
    );
    // Hold both probes so neither can launch a real CLI. A single poll should enqueue
    // both, even while Antigravity is blocked.
    let _other = a.probes.antigravity.lock().await;
    let store = a.probes.codex.lock().await;
    let mut round = std::pin::pin!(ask_all(&a, &ids, true, false));
    assert!(futures_util::poll!(round.as_mut()).is_pending());
    drop(store);
    assert!(a.probes.codex.try_lock().is_err());
}

#[tokio::test]
async fn a_machine_catalogue_and_launch_require_the_same_codex_store() {
    let mut a = crate::solo_app();
    a.catalog_override = Some(json!([{"id":"codex","installed":true,"enabled":true}]));
    for store in [None, Some("file"), Some("keyring"), Some("auto")] {
        let found = Found {
            signed_in: Some(true),
            subscription: Some(true),
            machine_store: Some(store),
            ..Default::default()
        };
        let ready = found.machine_subscription("codex").ready;
        assert_eq!(ready, store.is_some());
        assert!(keep(
            &mut a.probes.heard.lock().unwrap(),
            0,
            &BTreeMap::from([("codex".into(), found)]),
            Instant::now()
        ));
        let local = engines(&a, false, None).await;
        let machine = engines(&a, true, None).await;
        assert_eq!(local[0]["signed_in"], true);
        assert!(local[0]["bots_unavailable"].is_null());
        assert_eq!(machine[0]["signed_in"] == true, ready);
        assert_eq!(machine[0]["bots_unavailable"].is_null(), ready);
        assert!(machine[0].get("machine_store").is_none());
    }
    a.probes.forget_cli("codex");
    assert!(!a.probes.heard.lock().unwrap().found.contains_key("codex"));
}

#[tokio::test]
async fn a_listing_cannot_overrule_a_failed_turn_with_a_cached_account_or_models() {
    let mut a = crate::solo_app();
    a.catalog_override = Some(json!([
        {"id":"claude","installed":true,"enabled":true},
        {"id":"codex","installed":true,"enabled":true}
    ]));
    let probes = &a.probes;
    let reply = |id: &str| {
        (
            id.to_owned(),
            Found {
                signed_in: Some(true),
                subscription: Some(true),
                machine_store: Some(Some("file")),
                account: Some("fixture".into()),
                models: vec![json!({"id":"fixture"})],
                ..Default::default()
            },
        )
    };
    let found = BTreeMap::from([reply("claude"), reply("codex")]);
    let answer = |era| {
        keep(
            &mut probes.heard.lock().unwrap(),
            era,
            &found,
            Instant::now(),
        )
    };
    assert!(answer(0));
    assert!(probes.record_login("claude", 0, true));
    assert!(!answer(0));
    assert_eq!(signed_in_lately(probes, "codex"), Some(true));
    for machine in [false, true] {
        assert!(answer(1));
        let rows = engines(&a, machine, None).await;
        assert!(rows[0]["signed_in"].is_null() && rows[0]["account"].is_null());
        assert_eq!(rows[0]["login_unconfirmed"], true);
        assert_eq!(rows[1]["signed_in"], true);
        assert_eq!(signed_in_lately(probes, "claude"), None);
    }
    probes.finish_setup("claude", false);
    assert!(probes.login_unconfirmed("claude"));
    probes.finish_setup("claude", true);
    assert!(!probes.record_login("claude", 0, true));
    assert!(answer(3));
    let rows = engines(&a, false, None).await;
    assert_eq!(rows[0]["signed_in"], true);
    assert!(rows[0]["login_unconfirmed"].is_null());
}

#[tokio::test]
async fn provider_preview_can_show_one_login_while_another_probe_is_busy() {
    let (mut a, _dir) = crate::tests::with_bot();
    a.catalog_override = Some(json!([
        {"id":"claude","installed":true,"enabled":true},
        {"id":"codex","installed":true,"enabled":true},
        {"id":"cursor","installed":false,"enabled":true}
    ]));
    let _busy = a.probes.round.lock().await;
    let publish = |id: &str| {
        let mut heard = a.probes.heard.lock().unwrap();
        let era = heard.era;
        assert!(keep(
            &mut heard,
            era,
            &BTreeMap::from([(
                id.to_owned(),
                Found {
                    signed_in: Some(true),
                    account: Some("visible".into()),
                    ..Default::default()
                }
            )]),
            Instant::now()
        ));
    };
    let progress = list(
        State(a.clone()),
        Query(On {
            preview: Some(2),
            computer: None,
        }),
    );
    tokio::pin!(progress);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut progress)
            .await
            .is_err()
    );
    publish("codex");
    a.probes.row_ready.notify_waiters();
    let Json(changed) = tokio::time::timeout(Duration::from_secs(1), progress)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(changed["providers"][1]["signed_in"], true);
    assert_eq!(changed["providers"][0]["checking"], true);
    let preview = || {
        list(
            State(a.clone()),
            Query(On {
                preview: Some(0),
                computer: None,
            }),
        )
    };
    let Json(first) = tokio::time::timeout(Duration::from_secs(2), preview())
        .await
        .expect("settings waited for an unrelated CLI")
        .unwrap();
    assert_eq!(first["providers"][0]["checking"], true);
    assert!(first["providers"][0]["signed_in"].is_null());
    assert_eq!(first["providers"][1]["signed_in"], true);
    assert!(first["providers"][2].get("checking").is_none());
    assert!(tokio::time::timeout(
        Duration::from_millis(20),
        list(State(a.clone()), Query(On::default()))
    )
    .await
    .is_err());
    a.probes.forget_cli("codex");
    publish("claude");
    let Json(next) = preview().await.unwrap();
    assert_eq!(next["providers"][0]["signed_in"], true);
    assert_eq!(next["providers"][1]["checking"], true);
    assert!(next["providers"][1]["account"].is_null());
}

#[test]
fn the_page_shows_the_last_answers_and_asks_again_only_when_due() {
    let start = Instant::now();
    let mut heard = Heard {
        era: 3,
        ..Default::default()
    };
    let ids = vec!["claude".to_owned(), "codex".to_owned()];
    // Nothing heard yet: the first listing waits for the CLIs.
    assert!(recent(&heard, &ids, start).is_empty());
    let answers = BTreeMap::from([
        (
            "claude".to_owned(),
            Found {
                signed_in: Some(true),
                ..Default::default()
            },
        ),
        (
            "codex".to_owned(),
            Found {
                signed_in: Some(false),
                ..Default::default()
            },
        ),
    ]);
    assert!(keep(&mut heard, 3, &answers, start));
    let found = recent(&heard, &ids, start + RECHECK / 2);
    assert_eq!(found.len(), ids.len());
    assert_eq!(found["claude"].signed_in, Some(true));
    assert!(recent(&heard, &ids, start + RECHECK).is_empty());
    // A CLI that can answer now and was never asked is asked, not shown as nothing.
    assert!(recent(&heard, &["cursor".to_owned()], start).is_empty());
    // Answers asked for before a sign-in moved the era on are dropped.
    heard.era = 4;
    let stale = BTreeMap::from([(
        "claude".to_owned(),
        Found {
            signed_in: Some(false),
            ..Default::default()
        },
    )]);
    assert!(!keep(&mut heard, 3, &stale, start + RECHECK));
    assert_eq!(heard.found["claude"].signed_in, Some(true));
}
#[tokio::test]
async fn a_public_catalogue_cannot_enable_a_keyless_remote_vendor() {
    let (a, _dir) = crate::tests::with_bot();
    let form = VendorForm {
        base_url: "https://models.example/v1".into(),
        ..Default::default()
    };
    assert_eq!(
        create_vendor(State(a), Json(form)).await.unwrap_err().0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn fresh_codex_models_do_not_wait_for_a_quota_probe() {
    use futures_util::FutureExt;

    let mut a = crate::solo_app();
    let dir = tempfile::tempdir().unwrap();
    Arc::make_mut(&mut a.profile).codex = dir.path().to_owned();
    let _quota = a.probes.codex.lock().await;
    let models = vec![json!({"id":"fixture"})];
    a.probes.remember_models("codex", models.clone());
    assert_eq!(codex_models_now(&a).now_or_never(), Some(models.clone()));

    a.probes
        .heard
        .lock()
        .unwrap()
        .models
        .insert("codex", (Instant::now() - FRESH, models.clone()));
    assert!(codex_models_now(&a).now_or_never().is_none());
    a.probes.remember_models("codex", models);
    a.probes.forget_cli("codex");
    assert!(codex_models_now(&a).now_or_never().is_none());
}

#[tokio::test]
async fn antigravity_login_cannot_outlive_its_models_probe() {
    let cache = Mutex::new(Heard::default());
    let old = vec![json!({"id":"signed-in"})];
    let at = Instant::now() - RECHECK;
    for provider in ["antigravity", "claude"] {
        cache
            .lock()
            .unwrap()
            .models
            .insert(provider, (at, old.clone()));
        let models = remembered_in(&cache, provider, async { vec![] }).await;
        assert_eq!(models.is_empty(), provider == "antigravity");
    }
    assert!(!cache.lock().unwrap().models.contains_key("antigravity"));
    let login = [Some(std::time::SystemTime::now()), None];
    {
        let mut heard = cache.lock().unwrap();
        heard.check_antigravity(login);
        heard.models.insert("antigravity", (at, old.clone()));
        heard.found.insert("antigravity".into(), Found::default());
        heard.check_antigravity(login);
    }
    assert_eq!(
        remembered_in(&cache, "antigravity", async { vec![] }).await,
        old
    );
    let mut heard = cache.lock().unwrap();
    heard.check_antigravity([None, None]);
    assert!(!heard.models.contains_key("antigravity"));
    assert!(!heard.found.contains_key("antigravity"));
    assert!(heard.models.contains_key("claude"));
}

#[tokio::test]
async fn a_model_lookup_discarded_by_sign_in_cannot_populate_the_new_cache() {
    let cache = Mutex::new(Heard {
        era: 0,
        ..Default::default()
    });
    let old = remembered_in(&cache, "claude", async {
        cache.lock().unwrap().era += 1;
        vec![json!({"id": "old-model"})]
    })
    .await;
    assert!(old.is_empty());
    assert!(cache.lock().unwrap().models.is_empty());
    let current = remembered_in(&cache, "claude", async { vec![json!({"id": "new-model"})] }).await;
    assert_eq!(current, vec![json!({"id": "new-model"})]);
    assert_eq!(cache.lock().unwrap().models["claude"].1, current);
}
#[cfg(unix)]
#[tokio::test]
async fn cli_commands_start_in_a_folder_of_the_servers_own_data() {
    use std::os::unix::fs::PermissionsExt;
    let data = tempfile::tempdir().unwrap();
    let folder = discovery::folder_in(Ok(data.path().to_owned())).unwrap();
    assert_eq!(folder, data.path().join("cli"));
    assert_eq!(
        std::fs::metadata(&folder).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        discovery::folder_in(Ok(data.path().to_owned())),
        Some(folder.clone())
    );
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(discovery::folder_in(Ok(data.path().to_owned())).is_none());
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    let unexpected = folder.join("unexpected-file");
    std::fs::write(&unexpected, "unchanged").unwrap();
    assert!(discovery::folder_in(Ok(data.path().to_owned())).is_none());
    assert_eq!(std::fs::read_to_string(&unexpected).unwrap(), "unchanged");
    std::fs::remove_file(unexpected).unwrap();
    std::fs::remove_dir(&folder).unwrap();
    let other = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(other.path(), &folder).unwrap();
    assert!(discovery::folder_in(Ok(data.path().to_owned())).is_none());
    // No data folder: nothing starts, rather than starting somewhere a bot can write.
    let none = discovery::folder_in(Err(std::io::ErrorKind::NotFound.into()));
    assert!(none.is_none());
    let started = Command::new("true")
        .current_dir(discovery::working_directory(none))
        .status()
        .await;
    assert!(started.is_err());
}

#[test]
fn opencode_is_signed_in_only_for_a_saved_console_account() {
    assert_eq!(parse_opencode_accounts(b"[]"), Some(false));
    let other = br#"[{"id":"openai","name":"OpenAI","connections":[{"type":"credential"}]},
        {"id":"opencode-go","connections":[{"type":"credential"}]},
        {"id":"opencode","connections":[{"type":"env","name":"OPENCODE_API_KEY"}]}]"#;
    assert_eq!(parse_opencode_accounts(other), Some(false));
    let console = br#"[{"id":"opencode","name":"OpenCode Console","connections":[{"type":"credential","method":"key","id":"cred_1","label":"Personal"}]}]"#;
    assert_eq!(parse_opencode_accounts(console), Some(true));
    assert_eq!(parse_opencode_accounts(b"opencode auth list"), None);
}

#[test]
fn legacy_opencode_login_counts_only_the_console_credential_row() {
    let empty = "┌  Credentials ~/data/opencode/auth.json\n│\n└  0 credentials\n";
    assert!(!has_legacy_opencode_account(empty.as_bytes()));
    let other = "┌  Credentials ~/data/opencode/auth.json\n│\n●  Anthropic api\n●  OpenCode Go api\n│\n└  2 credentials\n┌  Environment\n│\n●  OpenCode api\n└  1 environment variable\n";
    assert!(!has_legacy_opencode_account(other.as_bytes()));
    let console = "┌  Credentials ~/data/opencode/auth.json\n│\n●  \u{1b}[36mOpenCode\u{1b}[0m api\n│\n└  1 credential\n";
    assert!(has_legacy_opencode_account(console.as_bytes()));
}
#[tokio::test]
async fn a_company_key_whose_check_failed_is_checked_again() {
    let (a, _dir) = crate::tests::with_bot();
    // Fails without the network: no 1Password is connected.
    let keys = BTreeMap::from([("anthropic".to_owned(), "op://v/i/k".to_owned())]);
    let error = |a: &App| -> Option<String> {
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT error FROM model_vendors WHERE id='anthropic'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    company_keys(&a, &keys, &BTreeMap::new(), &BTreeMap::new())
        .await
        .unwrap();
    assert!(error(&a).is_some_and(|e| e.contains("1Password")));
    a.db.lock()
        .unwrap()
        .execute("UPDATE model_vendors SET error='earlier'", [])
        .unwrap();
    let choices = BTreeMap::from([("anthropic".to_owned(), json!({"efforts":["low"]}))]);
    company_keys(&a, &keys, &choices, &BTreeMap::new())
        .await
        .unwrap();
    assert!(error(&a).is_some_and(|e| e.contains("1Password")));
    let saved = choices_of(&a.db.lock().unwrap(), "anthropic").unwrap();
    assert_eq!(saved["efforts"], json!(["low"]));
}

#[tokio::test]
async fn replacing_a_company_key_without_choices_resets_the_model_options() {
    let (a, _dir) = crate::tests::with_bot();
    // Unresolved fixture references exercise replacement without probing a real provider.
    let old = BTreeMap::from([("openai".to_owned(), "op://fixture/old/key".to_owned())]);
    let new = BTreeMap::from([("openai".to_owned(), "op://fixture/new/key".to_owned())]);
    let choices = BTreeMap::from([("openai".to_owned(), json!({"efforts":["low"],"fast":true}))]);
    company_keys(&a, &old, &choices, &BTreeMap::new())
        .await
        .unwrap();
    let saved_choices = || choices_of(&a.db(), "openai").unwrap();
    assert_eq!(saved_choices()["efforts"], choices["openai"]["efforts"]);
    assert_eq!(saved_choices()["fast"], choices["openai"]["fast"]);
    let mut explicit = choices.clone();
    explicit.get_mut("openai").unwrap()["allowed"] = json!(["mine"]);
    assert!(company_keys(&a, &old, &explicit, &BTreeMap::new())
        .await
        .is_err());
    let invalid = BTreeMap::from([("openai".to_owned(), json!({"efforts":["unknown"]}))]);
    assert!(company_keys(&a, &new, &invalid, &BTreeMap::new())
        .await
        .is_err());
    assert!(company_key(&a, "openai").as_ref() == old.get("openai"));
    assert_eq!(saved_choices()["efforts"], choices["openai"]["efforts"]);
    assert_eq!(saved_choices()["fast"], choices["openai"]["fast"]);
    company_keys(&a, &new, &BTreeMap::new(), &BTreeMap::new())
        .await
        .unwrap();
    assert!(company_key(&a, "openai").as_ref() == new.get("openai"));
    assert_eq!(
        choices_of(&a.db.lock().unwrap(), "openai").unwrap(),
        json!({"preferred":null,"hidden":[],"added":[],"efforts":null,"fast":false})
    );
}

#[test]
fn cat_and_failover_agree_on_preferred_hidden_and_manual_models() {
    let listed = [json!({"id":"a"}), json!({"id":"a"}), json!({"id":"b"})];
    for (preferred, hidden, expected) in [
        ("a", vec!["a"], "a"),
        ("manual", vec!["a", "b"], "manual"),
        ("gone", vec!["a"], "b"),
        ("gone", vec!["a", "b", "manual"], "a"),
    ] {
        let choices = json!({"preferred":preferred,"hidden":hidden,"added":["b","manual"]});
        for allow_unlisted in [false, true] {
            assert_eq!(
                preferred_vendor_model(&listed, Some(&choices), allow_unlisted).as_deref(),
                Some(expected)
            );
        }
    }
    let saved = json!({"preferred":"saved"});
    assert_eq!(preferred_vendor_model(&[], Some(&saved), false), None);
    assert_eq!(
        preferred_vendor_model(&[], Some(&saved), true).as_deref(),
        Some("saved")
    );
}

#[test]
fn a_cli_that_lists_nothing_keeps_the_models_its_owner_hid() {
    let saved = json!({"preferred":null,"hidden":["a","b","b"],"added":["mine","mine"]});
    let mut row = json!({"id":"opencode","models":[]});
    add_choices(&mut row, Some(&saved));
    let ids: Vec<&Value> = row["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| &model["id"])
        .collect();
    assert_eq!(ids, ["a", "b", "mine"]);
    assert!(row["models"]
        .as_array()
        .unwrap()
        .iter()
        .all(|model| model["listed"] == false));
    // A list that did arrive says what there is.
    let mut row = json!({"id":"opencode","models":[{"id":"c"},{"id":"mine"}]});
    add_choices(&mut row, Some(&saved));
    assert_eq!(row["models"].as_array().unwrap().len(), 2);
    assert_eq!(row["models"][1], json!({"id":"mine"}));
}

#[cfg(not(windows))]
#[test]
fn claude_code_here_is_the_terminals_with_its_sign_in() {
    use std::ffi::OsStr;
    let account = tempfile::tempdir().unwrap();
    let app_home = tempfile::tempdir().unwrap();
    let mut a = crate::solo_app();
    let with = |claude: std::path::PathBuf| crate::service::Profile {
        home: app_home.path().into(),
        codex: account.path().join(".codex"),
        claude,
        history: Some(account.path().into()),
    };
    // Sign-in, `auth status`, models and usage all start Claude here.
    let env = |a: &crate::App, binary: &str, name: &str| {
        cli(a, binary)
            .as_std()
            .get_envs()
            .find(|(key, _)| *key == OsStr::new(name))
            .and_then(|(_, value)| value.map(ToOwned::to_owned))
    };
    a.profile = std::sync::Arc::new(with(account.path().join(".claude")));
    for binary in ["claude", "codex"] {
        assert_eq!(
            env(&a, binary, "HOME"),
            Some(account.path().as_os_str().to_owned())
        );
        // Named, the default folder would be a sign-in of its own in the Keychain.
        assert_eq!(env(&a, binary, "CLAUDE_CONFIG_DIR"), None);
        assert_eq!(env(&a, binary, "CODEX_HOME"), None);
    }
    // A folder the owner set for it in their own environment stays theirs.
    let own = account.path().join("elsewhere");
    a.profile = std::sync::Arc::new(with(own.clone()));
    assert_eq!(
        env(&a, "claude", "CLAUDE_CONFIG_DIR"),
        Some(own.into_os_string())
    );
}

mod claude_model_name_properties {
    use super::discovery::claude_model_name;
    use proptest::prelude::*;
    use serde_json::json;

    fn family_strategy() -> impl Strategy<Value = &'static str> {
        prop_oneof![Just("Opus"), Just("Sonnet"), Just("Haiku"), Just("Fable")]
    }

    fn versioned_display_strategy() -> impl Strategy<Value = String> {
        prop_oneof![
            (family_strategy(), 1u8..=99, 0u8..=99).prop_map(|(fam, maj, min)| format!(
                "claude-{}-{maj}-{min}",
                fam.to_ascii_lowercase()
            )),
            (family_strategy(), 1u8..=99, 0u8..=99)
                .prop_map(|(fam, maj, min)| format!("{fam} {maj}.{min}")),
            (family_strategy(), 1u8..=99, 0u8..=99)
                .prop_map(|(fam, maj, min)| format!("Claude {fam} {maj}.{min} (1M context)")),
        ]
    }

    proptest! {
        #[test]
        fn claude_model_name_recovery_is_idempotent_and_preserves_versioned_names(
            display in any::<String>(),
            description in any::<String>(),
            resolved in any::<String>(),
            value in any::<String>(),
            versioned in versioned_display_strategy(),
            family in family_strategy(),
            with_claude_prefix in any::<bool>(),
            with_suffix in any::<bool>(),
            major in 1u8..=99,
            minor in 0u8..=99,
        ) {
            // 1. Idempotence for any arbitrary input.
            let first = claude_model_name(&json!({
                "displayName": display,
                "description": description,
                "resolvedModel": resolved,
                "value": value,
            }));
            let second = claude_model_name(&json!({
                "displayName": first,
                "description": description,
                "resolvedModel": resolved,
                "value": value,
            }));
            prop_assert_eq!(second, first);

            // 2. Already-versioned names are never altered regardless of description/resolvedModel/value.
            let kept = claude_model_name(&json!({
                "displayName": versioned,
                "description": description,
                "resolvedModel": resolved,
                "value": value,
            }));
            prop_assert_eq!(kept, json!(versioned));

            // 3. Bare family names recover the version from resolvedModel and stay idempotent.
            let bare = match (with_claude_prefix, with_suffix) {
                (true, true) => format!("Claude {family} (1M context)"),
                (true, false) => format!("Claude {family}"),
                (false, true) => format!("{family} (1M context)"),
                (false, false) => family.to_owned(),
            };
            let id = format!("claude-{}-{major}-{minor}", family.to_ascii_lowercase());
            let recovered = claude_model_name(&json!({
                "displayName": bare,
                "description": "",
                "resolvedModel": id,
                "value": family.to_ascii_lowercase(),
            }));
            let expected_ver = format!("{major}.{minor}");
            prop_assert!(
                recovered.as_str().is_some_and(|s| s.contains(&expected_ver)),
                "expected {expected_ver} in {recovered:?} for bare={bare:?}"
            );
            let recovered_again = claude_model_name(&json!({
                "displayName": recovered,
                "description": "",
                "resolvedModel": id,
                "value": family.to_ascii_lowercase(),
            }));
            prop_assert_eq!(recovered_again, recovered);
        }
    }
}

#[tokio::test]
async fn local_vendors_ollama_and_lmstudio_presets_keyless_save_probe_and_isolation() {
    // 1. Preset visibility: exposed with key_optional=true in personal mode only; hidden in company/team.
    let personal = preset_catalogue_for(false, false);
    for id in [OLLAMA, LMSTUDIO] {
        let row = personal
            .iter()
            .find(|p| p["id"] == id)
            .expect("local preset present in personal catalogue");
        assert_eq!(row["key_optional"], true);
        assert_eq!(row["engine"], "codex");
    }
    let openai = personal.iter().find(|p| p["id"] == "openai").unwrap();
    assert_eq!(openai["key_optional"], false);

    for (company, team) in [(true, false), (false, true), (true, true)] {
        let cat = preset_catalogue_for(company, team);
        assert!(
            cat.iter().all(|p| p["id"] != OLLAMA && p["id"] != LMSTUDIO),
            "local presets must not appear in company={company} team={team}"
        );
    }
    assert!(presets().all(|(id, _)| !is_local_vendor(id)));
    #[cfg(unix)]
    {
        assert!(company_preset(OLLAMA).is_err());
        assert!(company_preset(LMSTUDIO).is_err());
    }

    // 2. Non-loopback custom base_url is rejected for local presets.
    let (mut a, _dir) = crate::tests::with_bot();
    a.connectors = Arc::new(crate::connectors::Hub::new(
        crate::credentials::Store::memory(),
    ));
    for bad_url in [
        "https://example.com/v1",
        "http://192.168.1.10:11434/v1",
        "https://ollama.example.org/v1",
    ] {
        let err = update_vendor(
            State(a.clone()),
            Path(OLLAMA.into()),
            Json(VendorForm {
                name: String::new(),
                engine: String::new(),
                base_url: bad_url.into(),
                api_key: String::new(),
            }),
        )
        .await
        .expect_err("non-loopback URL must be rejected");
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
    }

    // 3. Keyless save against loopback /v1/models succeeds and sends no Authorization header.
    let (v1_base, v1_req) =
        vendor_stub(r#"{"data":[{"id":"llama3.2:latest"},{"id":"nomic-embed-text:latest"}]}"#)
            .await;
    let saved = update_vendor(
        State(a.clone()),
        Path(OLLAMA.into()),
        Json(VendorForm {
            name: String::new(),
            engine: String::new(),
            base_url: format!("{v1_base}/v1"),
            api_key: String::new(),
        }),
    )
    .await
    .unwrap()
    .0;
    let raw_req = v1_req.await.unwrap();
    assert!(
        !raw_req.to_ascii_lowercase().contains("authorization:"),
        "keyless local probe must not send Authorization header: {raw_req}"
    );
    assert_eq!(saved["id"], OLLAMA);
    assert_eq!(saved["has_key"], true);
    assert_eq!(saved["key_optional"], true);
    assert!(saved["error"].is_null());
    assert_eq!(saved["models"].as_array().unwrap().len(), 1);
    assert_eq!(saved["models"][0]["id"], "llama3.2:latest");
    assert_eq!(saved["can_fast"], false);

    // Keyless launch_vendor, vendor_for_run, and cat_vendor_candidates all work with empty key.
    let launched = launch_vendor(&a, OLLAMA).await.unwrap();
    assert_eq!(launched.id, OLLAMA);
    assert_eq!(launched.key, "");
    {
        let c = a.db.lock().unwrap();
        let runnable = crate::backup_target(&a, &c, "claude", None, None, "vendor:ollama").unwrap();
        assert_eq!(runnable.provider, "codex");
        assert_eq!(runnable.vendor.unwrap().key, "");
        assert_eq!(runnable.choice.model.as_deref(), Some("llama3.2:latest"));
        let cat_cands = cat_vendor_candidates(&a, &c);
        assert!(cat_cands.iter().any(|(id, eng, model)| id == OLLAMA
            && eng == "codex"
            && model.as_deref() == Some("llama3.2:latest")));
    }

    // key_outcome must never stamp KEY_REJECTED onto a keyless local vendor.
    key_outcome(
        &a,
        OLLAMA,
        launched.version,
        &Err(runner::KEY_REFUSED.into()),
    );
    {
        let c = a.db.lock().unwrap();
        let err: Option<String> = c
            .query_row(
                "SELECT error FROM model_vendors WHERE id=?1",
                [OLLAMA],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            err.is_none(),
            "keyless local vendor must never get KEY_REJECTED"
        );
    }

    // 4. Ollama native /api/tags fallback when /v1/models fails (404), filtering embedding models.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let tag_server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0; 4096];
            let n = stream.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            let resp = if req.starts_with("GET /v1/models ") {
                "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                    .to_owned()
            } else {
                let body =
                    r#"{"models":[{"name":"qwen2.5-coder:7b"},{"name":"bge-embed:latest"}]}"#;
                format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
            };
            stream.write_all(resp.as_bytes()).await.unwrap();
        }
    });
    let tags_saved = update_vendor(
        State(a.clone()),
        Path(OLLAMA.into()),
        Json(VendorForm {
            name: String::new(),
            engine: String::new(),
            base_url: format!("http://127.0.0.1:{port}/v1"),
            api_key: String::new(),
        }),
    )
    .await
    .unwrap()
    .0;
    tag_server.await.unwrap();
    assert!(tags_saved["error"].is_null());
    assert_eq!(tags_saved["models"].as_array().unwrap().len(), 1);
    assert_eq!(tags_saved["models"][0]["id"], "qwen2.5-coder:7b");

    // 5. LM Studio keyless save against loopback /v1/models + offline unreachable error.
    let (lm_base, _lm_req) =
        vendor_stub(r#"{"data":[{"id":"deepseek-r1-distill-qwen-14b"}]}"#).await;
    let lm_saved = update_vendor(
        State(a.clone()),
        Path(LMSTUDIO.into()),
        Json(VendorForm {
            name: String::new(),
            engine: String::new(),
            base_url: format!("{lm_base}/v1"),
            api_key: String::new(),
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(lm_saved["id"], LMSTUDIO);
    assert_eq!(lm_saved["has_key"], true);
    assert_eq!(lm_saved["key_optional"], true);
    assert!(lm_saved["error"].is_null());
    assert_eq!(lm_saved["models"][0]["id"], "deepseek-r1-distill-qwen-14b");

    // Offline port returns concise Chinese error and never KEY_REJECTED.
    let dead_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_port = dead_listener.local_addr().unwrap().port();
    drop(dead_listener);
    let offline = probe_local_vendor(LMSTUDIO, &format!("http://127.0.0.1:{dead_port}/v1"), "")
        .await
        .unwrap_err();
    assert_eq!(offline, LOCAL_UNREACHABLE);
    assert_ne!(offline, KEY_REJECTED);
}

#[test]
fn presets_and_scoped_preset_invariants_hold_exhaustively() {
    // The official Anthropic preset always requests limit=1000 so paging never truncates
    // models at the default 20.
    let anthropic = PRESETS
        .iter()
        .find(|preset| preset.id == "anthropic")
        .expect("anthropic preset must exist");
    for (_, models_url) in anthropic.regions {
        assert!(
            models_url.contains("limit=1000"),
            "Anthropic preset models URL must include limit=1000: {models_url}"
        );
    }

    // scoped_preset only accepts non-local codex presets defined in PRESETS and never
    // matches non-codex, local-only, or arbitrary custom vendor ids.
    for preset in PRESETS {
        let matched = super::node_vendors::scoped_preset(preset.id);
        let expected =
            (preset.engine == "codex" && !is_local_vendor(preset.id)).then_some(preset.id);
        assert_eq!(
            matched.map(|p| p.id),
            expected,
            "scoped_preset mismatch for preset {}",
            preset.id
        );
    }
    for non_preset in [
        "",
        OLLAMA,
        LMSTUDIO,
        "custom-relay",
        "anthropic-copy",
        "vendor:anthropic",
    ] {
        assert!(
            super::node_vendors::scoped_preset(non_preset).is_none(),
            "scoped_preset must reject non-preset vendor id {non_preset:?}"
        );
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(128))]

    /// Every loopback spelling (127.x.y.z, [::1], [::ffff:127.x.y.z], localhost,
    /// localhost.) targeting a blocked self port is rejected by both `clean_loopback_url_for` and
    /// `clean_url_for`, while multi-dot `localhost..` and non-loopback HTTP URLs are rejected.
    #[test]
    fn vendor_url_cleaners_block_all_loopback_aliases_on_blocked_ports(
        b1 in 0u8..=255u8,
        b2 in 0u8..=255u8,
        b3 in 1u8..=254u8,
        blocked_port in 1024u16..=60000u16,
        free_port in 1024u16..=60000u16,
        variant in 0u8..6u8,
        path in "/[a-z0-9/_-]{0,16}",
    ) {
        proptest::prop_assume!(free_port != blocked_port);
        let host = match variant {
            0 => format!("127.{b1}.{b2}.{b3}"),
            1 => "[::1]".to_string(),
            2 => format!("[::ffff:127.{b1}.{b2}.{b3}]"),
            3 => "localhost".to_string(),
            4 => "localhost.".to_string(),
            _ => "LOCALHOST.".to_string(),
        };
        let blocked_url = format!("http://{host}:{blocked_port}{path}");
        proptest::prop_assert!(
            clean_loopback_url_for(&blocked_url, &[blocked_port]).is_err(),
            "clean_loopback_url_for accepted blocked loopback URL: {blocked_url}"
        );
        proptest::prop_assert!(
            clean_url_for(&blocked_url, &[blocked_port]).is_err(),
            "clean_url_for accepted blocked loopback URL: {blocked_url}"
        );

        let allowed_url = format!("http://{host}:{free_port}{path}");
        let ok = clean_loopback_url_for(&allowed_url, &[blocked_port]);
        proptest::prop_assert!(
            ok.is_ok(),
            "clean_loopback_url_for rejected unblocked loopback URL {allowed_url}: {ok:?}"
        );
        let ok_custom = clean_url_for(&allowed_url, &[blocked_port]);
        proptest::prop_assert!(
            ok_custom.is_ok(),
            "clean_url_for rejected unblocked loopback URL {allowed_url}: {ok_custom:?}"
        );

        // Multi-dot localhost.. and non-loopback plain HTTP must never pass either cleaner.
        let double_dot = format!("http://localhost..:{free_port}{path}");
        proptest::prop_assert!(clean_loopback_url_for(&double_dot, &[blocked_port]).is_err());
        proptest::prop_assert!(clean_url_for(&double_dot, &[blocked_port]).is_err());
        let public_http = format!("http://example.com:{free_port}{path}");
        proptest::prop_assert!(clean_loopback_url_for(&public_http, &[blocked_port]).is_err());
    }
}

#[test]
fn effort_metadata_overrides_family_hints_and_intersects_owner_limits() {
    let rows: Vec<_> = [
        json!({"id":"gpt-5.5","supported_reasoning_levels":[{"effort":"high"},{"effort":"low"},{"effort":"high"},{"effort":"bogus"}], "default_reasoning_level":"high"}),
        json!({"id":"gpt-5.4","supported_reasoning_levels":[], "default_reasoning_level":"high"}),
        json!({"id":"gpt-5.2","supported_reasoning_levels":["none","medium","high"],"default_reasoning_level":"medium"}),
    ].iter().filter_map(listed_model).collect();
    let allowed = vec![json!("low"), json!("high"), json!("none")];
    let result = vendor_models("openai", "codex", &rows, Some(&allowed), false);
    let models = &result["models"];
    assert_eq!(models[0]["efforts"], json!(["low", "high"]));
    assert_eq!(models[0]["default_effort"], "high");
    assert_eq!(models[1]["efforts"], json!([]));
    assert!(models[1].get("default_effort").is_none());
    assert_eq!(models[2]["efforts"], json!(["none", "high"]));
    assert!(models[2].get("default_effort").is_none());
}

#[test]
fn effort_fallbacks_are_model_specific_and_never_enabled_for_a_plain_model() {
    for (id, engine, model, levels, default) in [
        (
            "openai",
            "codex",
            "gpt-5.5",
            &["none", "low", "medium", "high", "xhigh"][..],
            Some("medium"),
        ),
        (
            "openai",
            "codex",
            "gpt-5.4-pro",
            &["medium", "high", "xhigh"],
            Some("medium"),
        ),
        ("openai", "codex", "gpt-4o", &[], None),
        (
            "anthropic",
            "claude",
            "claude-opus-5-5",
            &["low", "medium", "high", "xhigh", "max"],
            Some("medium"),
        ),
        (
            "anthropic",
            "claude",
            "claude-sonnet-4-6",
            &["low", "medium", "high", "max"],
            Some("high"),
        ),
        (
            "deepseek",
            "claude",
            "deepseek-v4-pro",
            &["low", "high", "max"],
            Some("high"),
        ),
        (
            GOOGLE,
            "gemini",
            "gemini-3-pro-preview",
            &["low", "high"],
            Some("high"),
        ),
        (
            GOOGLE,
            "gemini",
            "gemini-4-neon",
            &["low", "medium", "high", "xhigh"],
            Some("high"),
        ),
        (
            VERTEX,
            "gemini",
            "gemini-3.6-flash",
            &["minimal", "low", "medium", "high"],
            Some("medium"),
        ),
        (VERTEX, "gemini", "gemini-2.0-flash", &[], None),
        (
            "xai",
            "codex",
            "grok-4.5",
            &["low", "medium", "high"],
            Some("high"),
        ),
        (
            "xai",
            "codex",
            "grok-4.3",
            &["none", "low", "medium"],
            Some("low"),
        ),
    ] {
        let result = vendor_models(id, engine, &[json!({"id":model})], None, false);
        assert_eq!(result["models"][0]["efforts"], json!(levels), "{model}");
        assert_eq!(
            result["models"][0]["default_effort"],
            json!(default),
            "{model}"
        );
    }
}

#[test]
fn effort_defaults_from_native_sources_are_only_advertised_if_selectable() {
    let cache = codex_listed(
        &json!({"id":2,"result":{"data":[{"id":"sample","displayName":"Example","defaultReasoningEffort":"medium","supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"medium"}]}]}}),
    );
    let models = parse_codex(&cache, "");
    assert!(models[0].get("resolved_model").is_none());
    let configured = parse_codex(
        &cache,
        "model = \"sample\"\nmodel_reasoning_effort = \"low\"",
    );
    assert_eq!(configured[0]["resolved_model"], "sample");
    assert_eq!(configured[0]["default_effort"], "low");
    assert_eq!(models[0]["default_effort"], "medium");
    assert_eq!(models[1]["default_effort"], "medium");
    let claude = parse_claude(&json!({"response":{"response":{"models":[
        {"value":"a","supportedEffortLevels":["low","max"],"defaultEffortLevel":"max"},
        {"value":"b","supportedEffortLevels":["high"],"defaultEffortLevel":"max"}
    ]}}}));
    assert_eq!(claude[0]["default_effort"], "max");
    assert!(claude[1].get("default_effort").is_none());
}

#[test]
fn only_a_configured_or_unambiguous_default_can_be_pinned() {
    let cache = codex_listed(&json!({"result":{"data":[
        {"id":"first","displayName":"First"},
        {"id":"second","displayName":"Second","isDefault":true,"supportedReasoningEfforts":["minimal","high"]}
    ]}}));
    let models = parse_codex(&cache, "");
    assert_eq!(models[0]["resolved_model"], "second");
    assert_eq!(models[0]["efforts"], json!(["minimal", "high"]));
    let mut source = json!({"response":{"response":{"models":[
        {"value":"default","resolvedModel":"claude-example"},
        {"value":"example","resolvedModel":"claude-example"}
    ]}}});
    assert_eq!(parse_claude(&source)[0]["resolved_model"], "example");
    source["response"]["response"]["models"]
        .as_array_mut()
        .unwrap()
        .push(json!({"value":"alias","resolvedModel":"claude-example"}));
    assert!(parse_claude(&source)[0].get("resolved_model").is_none());
}

#[test]
fn quick_choice_routes_api_vendors_to_fast_same_family_siblings_and_protects_single_model_endpoints(
) {
    let (a, _dir) = crate::tests::with_bot();
    {
        let c = a.db.lock().unwrap();
        c.execute_batch(
            "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES
                ('anthropic','Anthropic','claude','https://api.anthropic.com',
                 '[{\"id\":\"claude-opus-4-6\"},{\"id\":\"claude-sonnet-4-6\"},{\"id\":\"claude-haiku-5-5\"}]'),
                ('openai','OpenAI','codex','https://api.openai.com/v1',
                 '[{\"id\":\"text-embedding-3-small\"},{\"id\":\"gpt-4o-audio-preview\"},{\"id\":\"gpt-5.4\"},{\"id\":\"gpt-5.4-mini\"}]'),
                ('google','Google','gemini','https://generativelanguage.googleapis.com/v1beta',
                 '[{\"id\":\"gemini-3.1-pro\"},{\"id\":\"gemini-3-flash\"},{\"id\":\"gemini-3.1-flash-lite\"}]'),
                ('deepseek','DeepSeek','claude','https://api.deepseek.com/anthropic',
                 '[{\"id\":\"deepseek-reasoner\"},{\"id\":\"deepseek-chat\"}]'),
                ('openrouter','OpenRouter','claude','https://openrouter.ai/api',
                 '[{\"id\":\"google/gemini-2.5-flash-lite\"},{\"id\":\"anthropic/claude-opus-4-6\"},{\"id\":\"anthropic/claude-3.5-haiku\"}]'),
                ('single-custom','Local Fixture','codex','http://127.0.0.1:19999/v1',
                 '[{\"id\":\"fixture-only-model\"}]'),
                ('single-openai','Pinned OpenAI','codex','https://api.openai.com/v1',
                 '[{\"id\":\"gpt-5.4\"}]');",
        )
        .unwrap();
    }

    // Anthropic vendor: Opus -> Haiku, low effort supported on claude-haiku-5-5.
    let anth = quick_choice(
        &a,
        "claude",
        bot_config::ModelChoice {
            model: Some("claude-opus-4-6".into()),
            vendor: Some("anthropic".into()),
            effort: Some("max".into()),
            speed: Some("fast".into()),
        },
    );
    assert_eq!(anth.model.as_deref(), Some("claude-haiku-5-5"));
    assert_eq!(anth.vendor.as_deref(), Some("anthropic"));
    assert_eq!(anth.effort.as_deref(), Some("low"));
    assert!(anth.speed.is_none());

    // OpenAI vendor: skips embedding and audio models, selects gpt-5.4-mini with low effort.
    let oai = quick_choice(
        &a,
        "codex",
        bot_config::ModelChoice {
            model: Some("gpt-5.4".into()),
            vendor: Some("openai".into()),
            effort: Some("high".into()),
            speed: Some("priority".into()),
        },
    );
    assert_eq!(oai.model.as_deref(), Some("gpt-5.4-mini"));
    assert_eq!(oai.effort.as_deref(), Some("low"));
    assert!(oai.speed.is_none());

    // Google vendor: Pro -> Flash-Lite with low effort.
    let gem = quick_choice(
        &a,
        "gemini",
        bot_config::ModelChoice {
            model: Some("gemini-3.1-pro".into()),
            vendor: Some("google".into()),
            effort: Some("high".into()),
            speed: None,
        },
    );
    assert_eq!(gem.model.as_deref(), Some("gemini-3.1-flash-lite"));
    assert_eq!(gem.effort.as_deref(), Some("low"));

    // DeepSeek vendor: deepseek-reasoner -> deepseek-chat.
    let ds = quick_choice(
        &a,
        "claude",
        bot_config::ModelChoice {
            model: Some("deepseek-reasoner".into()),
            vendor: Some("deepseek".into()),
            effort: None,
            speed: None,
        },
    );
    assert_eq!(ds.model.as_deref(), Some("deepseek-chat"));
    assert!(ds.effort.is_none());

    // Multi-family gateway (OpenRouter): prefers same-family Claude Haiku over Gemini Flash-Lite.
    let or_claude = quick_choice(
        &a,
        "claude",
        bot_config::ModelChoice {
            model: Some("anthropic/claude-opus-4-6".into()),
            vendor: Some("openrouter".into()),
            effort: None,
            speed: None,
        },
    );
    assert_eq!(
        or_claude.model.as_deref(),
        Some("anthropic/claude-3.5-haiku")
    );

    // Single-model custom fixture: keeps bot.model so requests never 404, effort is None.
    let single_custom = quick_choice(
        &a,
        "codex",
        bot_config::ModelChoice {
            model: Some("fixture-only-model".into()),
            vendor: Some("single-custom".into()),
            effort: Some("high".into()),
            speed: Some("priority".into()),
        },
    );
    assert_eq!(single_custom.model.as_deref(), Some("fixture-only-model"));
    assert!(single_custom.effort.is_none());
    assert!(single_custom.speed.is_none());

    // Single-model OpenAI vendor: keeps gpt-5.4 and lowers effort to low.
    let single_oai = quick_choice(
        &a,
        "codex",
        bot_config::ModelChoice {
            model: Some("gpt-5.4".into()),
            vendor: Some("single-openai".into()),
            effort: Some("xhigh".into()),
            speed: Some("priority".into()),
        },
    );
    assert_eq!(single_oai.model.as_deref(), Some("gpt-5.4"));
    assert_eq!(single_oai.effort.as_deref(), Some("low"));
    assert!(single_oai.speed.is_none());
}

#[test]
fn quick_choice_supports_gemini_cursor_and_opencode_cli_catalogs() {
    let a = crate::app(Connection::open_in_memory().unwrap());
    a.probes.remember_models(
        "cursor",
        vec![
            json!({"id":"claude-4.5-sonnet","efforts":[]}),
            json!({"id":"gpt-5-mini","efforts":["low","high"]}),
        ],
    );
    a.probes.remember_models(
        "gemini",
        vec![
            json!({"id":"gemini-3.1-pro","efforts":["low","medium","high"]}),
            json!({"id":"gemini-3.1-flash-lite","efforts":["minimal","low","medium","high"]}),
        ],
    );
    #[cfg(not(windows))]
    {
        a.probes.remember_models(
            "opencode",
            vec![
                json!({"id":"opencode/claude-sonnet-4","efforts":[]}),
                json!({"id":"opencode/deepseek-v4.1-flash-free","efforts":[]}),
            ],
        );
        let oc = quick_choice(&a, "opencode", bot_config::ModelChoice::default());
        assert_eq!(
            oc.model.as_deref(),
            Some("opencode/deepseek-v4.1-flash-free")
        );
    }

    let cur = quick_choice(
        &a,
        "cursor",
        bot_config::ModelChoice {
            model: Some("claude-4.5-sonnet".into()),
            ..Default::default()
        },
    );
    assert_eq!(cur.model.as_deref(), Some("gpt-5-mini"));
    assert_eq!(cur.effort.as_deref(), Some("low"));

    let gem = quick_choice(&a, "gemini", bot_config::ModelChoice::default());
    assert_eq!(gem.model.as_deref(), Some("gemini-3.1-flash-lite"));
    assert_eq!(gem.effort.as_deref(), Some("low"));
}

#[test]
fn auto_effort_for_prompt_preserves_explicit_effort_and_tiers_prompt_complexity() {
    // Explicit user effort overrides are always preserved unchanged.
    for explicit in ["none", "minimal", "low", "medium", "high", "xhigh", "max"] {
        assert_eq!(
            auto_effort_for_prompt(
                "Refactor the entire distributed consensus architecture and prove deadlock freedom",
                Some(explicit),
                true,
            )
            .as_deref(),
            Some(explicit)
        );
    }

    // None, empty, or "auto" trigger prompt classification.
    for auto_cfg in [None, Some(""), Some("auto"), Some("AUTO")] {
        // Trivial conversational turns -> low (note: "interface" must not false-match "race").
        assert_eq!(
            auto_effort_for_prompt("你好，今天辛苦了！", auto_cfg, false).as_deref(),
            Some("low")
        );
        assert_eq!(
            auto_effort_for_prompt("Looks good, nice interface!", auto_cfg, false).as_deref(),
            Some("low")
        );

        // Attachments or moderate multi-sentence prompts without deep keywords -> medium.
        assert_eq!(
            auto_effort_for_prompt("What is in this image?", auto_cfg, true).as_deref(),
            Some("medium")
        );
        assert_eq!(
            auto_effort_for_prompt(
                "Please update the welcome banner copy on the dashboard so it greets returning members by their preferred display name and formats the date in local time.",
                auto_cfg,
                false,
            )
            .as_deref(),
            Some("medium")
        );

        // Deep engineering / analysis / code fences / stack traces / multi-file / >600 chars -> high.
        for complex in [
            "帮我排查一下这个连接池死锁的根因",
            "请做一次完整的安全审计和架构评估",
            "Investigate the data race and panic under load",
            "Refactor server/src/routines.rs and server/src/mail.rs",
            "Why did this fail?\n```rust\nfn main() { unreachable!() }\n```",
            "thread 'main' panicked at server/src/main.rs:42:9:\ncalled `Option::unwrap()` on a `None` value",
            &"Please summarize these notes carefully. ".repeat(20),
        ] {
            assert_eq!(
                auto_effort_for_prompt(complex, auto_cfg, false).as_deref(),
                Some("high"),
                "expected high effort for: {complex}"
            );
        }
    }
}

#[test]
fn vendors_auto_detect_per_provider_and_per_model_speeds_and_efforts() {
    let (a, _dir) = crate::tests::with_bot();
    let c = a.db.lock().unwrap();
    c.execute_batch(
        r#"
        INSERT INTO model_vendors(id,name,engine,base_url,models,fast) VALUES
          ('openai','OpenAI','codex','https://api.openai.com/v1',
           '[{"id":"gpt-6.2-astra"},{"id":"gpt-6.3-astra"},{"id":"gpt-5.4-pro"},{"id":"gpt-5.4-nano"}]',0),
          ('anthropic','Anthropic','claude','https://api.anthropic.com',
           '[{"id":"claude-fable-5-2"},{"id":"claude-opus-5-6"},{"id":"claude-opus-5-5"},{"id":"claude-sonnet-5-6"}]',0),
          ('openrouter','OpenRouter','claude','https://openrouter.ai/api',
           '[{"id":"openai/gpt-6.2-astra","supported_parameters":["reasoning"],"generic_efforts":true},{"id":"deepseek/deepseek-r1:free"}]',0),
          ('groq-custom','Groq','codex','https://api.groq.com/openai/v1',
           '[{"id":"llama-3.3-70b-versatile"}]',0),
          ('xai','xAI Grok','codex','https://api.x.ai/v1',
           '[{"id":"grok-4.7"},{"id":"grok-3-mini"}]',1),
          ('custom-codex','My Relay','codex','https://relay.example.com/v1',
           '[{"id":"gpt-6.2-astra"},{"id":"gpt-5.4"}]',1);
        "#,
    )
    .unwrap();

    let rows = vendor_rows(&a, &c).unwrap();
    let by_id = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap().clone();
    let speed_ids = |row: &Value, idx: usize| -> Vec<String> {
        row["models"][idx]["speeds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_owned())
            .collect()
    };

    // OpenAI preset auto-detects Fast + Ultrafast on GPT-6.2-Astra, Fast on GPT-6.3-Astra, and none on Pro/Nano,
    // even when the legacy `fast` column in SQLite is 0.
    let openai = by_id("openai");
    assert_eq!(openai["can_fast"], false);
    assert_eq!(speed_ids(&openai, 0), ["priority", "ultrafast"]);
    assert_eq!(openai["models"][0]["default_effort"], "low");
    assert_eq!(speed_ids(&openai, 1), ["priority"]);
    assert_eq!(openai["models"][1]["default_effort"], "medium");
    assert!(speed_ids(&openai, 2).is_empty());
    assert!(speed_ids(&openai, 3).is_empty());

    // Anthropic preset auto-detects Fast on Fable 5.2 and Opus 5.5, none on Opus 5.6 / Sonnet 5.6,
    // and recognizes 5-level adaptive effort on Opus 5.6 / Sonnet 5.6.
    let anthropic = by_id("anthropic");
    assert_eq!(anthropic["can_fast"], false);
    assert_eq!(speed_ids(&anthropic, 0), ["fast"]);
    assert!(speed_ids(&anthropic, 1).is_empty());
    assert_eq!(
        anthropic["models"][1]["efforts"],
        json!(["low", "medium", "high", "xhigh", "max"])
    );
    assert_eq!(speed_ids(&anthropic, 2), ["fast"]);
    assert!(speed_ids(&anthropic, 3).is_empty());

    // OpenRouter preset auto-detects `:nitro` speed on standard models, upgrades documented
    // OpenAI/Anthropic slug efforts from generic 3-level hints, and hides speed on `:free` variants.
    let openrouter = by_id("openrouter");
    assert_eq!(openrouter["can_fast"], false);
    assert_eq!(speed_ids(&openrouter, 0), ["nitro"]);
    assert_eq!(
        openrouter["models"][0]["efforts"],
        json!(["low", "medium", "high", "xhigh", "max"])
    );
    assert!(speed_ids(&openrouter, 1).is_empty());

    // Custom Groq host auto-detects `performance` tier without needing manual fast toggle.
    let groq = by_id("groq-custom");
    assert_eq!(groq["can_fast"], false);
    assert_eq!(speed_ids(&groq, 0), ["performance"]);

    // xAI Grok never advertises OpenAI priority service_tier, even if `fast = 1`.
    let xai = by_id("xai");
    assert_eq!(xai["can_fast"], false);
    assert!(speed_ids(&xai, 0).is_empty());
    assert_eq!(xai["models"][1]["efforts"], json!(["low", "high"]));

    // Generic custom Codex relay keeps manual `can_fast` and includes Ultrafast on documented models.
    let custom = by_id("custom-codex");
    assert_eq!(custom["can_fast"], true);
    assert_eq!(speed_ids(&custom, 0), ["priority", "ultrafast"]);
    assert_eq!(speed_ids(&custom, 1), ["priority"]);

    // Codex CLI discovery merges `service_tiers` with `additional_speed_tiers` without dropping `ultrafast`.
    let codex_models = parse_codex(
        &json!({"models": [{
            "slug": "gpt-6.2-astra",
            "display_name": "GPT-6.2-Astra",
            "description": "",
            "visibility": "list",
            "priority": 1,
            "supported_reasoning_levels": [{"effort": "low"}, {"effort": "high"}, {"effort": "ultra"}],
            "service_tiers": [{"id": "priority", "name": "Fast"}],
            "additional_speed_tiers": ["fast", "ultrafast"]
        }]}),
        "",
    );
    assert_eq!(
        codex_models[1]["speeds"],
        json!([
            {"id": "priority", "name": "Fast"},
            {"id": "ultrafast", "name": "Ultrafast"}
        ])
    );
}
