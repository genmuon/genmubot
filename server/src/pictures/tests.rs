use super::*;

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 13, 10, 26, 10, 1, 2, 3];

fn reference() -> Reference {
    Reference {
        path: "cat.png".into(),
        mime: "image/png",
        bytes: PNG.to_vec(),
    }
}

fn vendor(id: &str, base_url: String) -> Vendor {
    Vendor {
        protocols: Vec::new(),
        company: false,
        id: id.into(),
        name: "Maker".into(),
        base_url,
        key: "fixture-key".into(),
        version: 0,
    }
}

/// The path, the key and the body of one request.
type Asked = (String, String, Vec<u8>);

/// A vendor that gives one fixed answer, and what it was asked.
async fn answers(status: u16, body: Value) -> (String, Arc<Mutex<Vec<Asked>>>) {
    let asked: Arc<Mutex<Vec<Asked>>> = Arc::default();
    let seen = asked.clone();
    let router = axum::Router::new().fallback(
        move |uri: axum::http::Uri, headers: HeaderMap, bytes: axum::body::Bytes| {
            let key = ["authorization", "x-goog-api-key"]
                .iter()
                .find_map(|name| headers.get(*name))
                .map_or("", |value| value.to_str().unwrap())
                .to_owned();
            seen.lock()
                .unwrap()
                .push((uri.path().to_owned(), key, bytes.to_vec()));
            let reply = (StatusCode::from_u16(status).unwrap(), Json(body.clone()));
            async move { reply }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (base, asked)
}

#[test]
fn a_signed_in_cli_is_offered_only_where_its_read_only_run_starts() {
    for os in ["macos", "linux", "windows"] {
        assert!(draws_on("codex", os), "{os}");
        assert_eq!(draws_on("antigravity", os), os == "macos", "{os}");
    }
}

#[test]
fn every_built_in_vendor_draws_or_is_known_not_to() {
    let silent = [
        "anthropic",
        "opencode-console",
        "deepseek",
        "moonshot",
        "ollama",
        "lmstudio",
    ];
    for preset in providers::preset_catalogue(false) {
        let id = preset["id"].as_str().unwrap();
        let api = vendor_api(id, "https://vendor.example");
        assert_eq!(api.is_none(), silent.contains(&id), "{id}");
    }
    let coding = "https://coding.dashscope.aliyuncs.com/apps/anthropic";
    assert!(vendor_api("dashscope", coding).is_none());
    let added = "0b0e8f0c-7f59-4a65-9d57-2b8a5e4f8a11";
    assert!(vendor_api(added, "https://relay.example/v1").is_some());
    assert!(vendor_api(added, "https://relay.example/v1/messages").is_none());
}

#[test]
fn each_vendor_is_asked_in_its_own_words() {
    // The API, a saved base, where a new picture and an edit go, and where the shape is said.
    let cases = [
        (Api::OpenAi, "https://api.openai.com/v1", "https://api.openai.com/v1/images/generations", "/size", "1536x1024"),
        (Api::Custom, "https://relay.example", "https://relay.example/v1/images/generations", "/size", "1536x1024"),
        (Api::OpenRouter, "https://openrouter.ai/api", "https://openrouter.ai/api/v1/images", "/aspect_ratio", "3:2"),
        (Api::Xai, "https://api.x.ai/v1", "https://api.x.ai/v1/images/generations", "/aspect_ratio", "3:2"),
        (Api::Zhipu, "https://api.z.ai/api/anthropic", "https://api.z.ai/api/paas/v4/images/generations", "/size", "1568x1056"),
        (Api::DashScope, "https://dashscope-intl.aliyuncs.com/apps/anthropic", "https://dashscope-intl.aliyuncs.com/api/v1/services/aigc/multimodal-generation/generation", "/parameters/size", "1536*1024"),
        (Api::Ark, "https://ark.cn-beijing.volces.com/api/compatible", "https://ark.cn-beijing.volces.com/api/v3/images/generations", "/size", "2304x1536"),
        (Api::MiniMax, "https://api.minimax.io/anthropic", "https://api.minimax.io/v1/image_generation", "/aspect_ratio", "3:2"),
        (Api::SiliconFlow, "https://api.siliconflow.cn", "https://api.siliconflow.cn/v1/images/generations", "/image_size", "1664x928"),
        (Api::Gemini(VendorKind::Google), "", "", "/generationConfig/imageConfig/aspectRatio", "3:2"),
    ];
    for (api, base, url, at, said) in cases {
        let (to, body) = request(api, base, "m", "a cat", Some("landscape"), &[]);
        let Body::Json(body) = body else {
            panic!("{api:?}")
        };
        assert_eq!(
            (to.as_str(), body.pointer(at)),
            (url, Some(&json!(said))),
            "{api:?}"
        );
        assert!(body.to_string().contains("a cat"), "{api:?}");
    }
    let picture = reference().data_url();
    for (api, at) in [
        (Api::OpenRouter, "/input_references/0/image_url/url"),
        (Api::Xai, "/image/url"),
        (Api::DashScope, "/input/messages/0/content/0/image"),
        (Api::Ark, "/image/0"),
        (Api::SiliconFlow, "/image"),
    ] {
        let (_, body) = request(
            api,
            "https://v.example/v1",
            "m",
            "a cat",
            None,
            &[reference()],
        );
        let Body::Json(body) = body else {
            panic!("{api:?}")
        };
        assert_eq!(body.pointer(at), Some(&json!(picture)), "{api:?}");
    }
}

#[test]
fn a_picture_is_found_in_every_vendors_answer_and_a_draft_is_not() {
    for reply in [
        json!({"data":[{"b64_json":"found"}]}),
        json!({"data":[{"url":"found"}],"created":1}),
        json!({"images":[{"url":"found"}]}),
        json!({"data":{"image_base64":["found"]},"base_resp":{"status_code":0,"status_msg":"success"}}),
        json!({"output":{"choices":[{"message":{"content":[{"text":"x"},{"image":"found"}]}}]}}),
        json!({"candidates":[{"content":{"parts":[
            {"inlineData":{"data":"draft"},"thought":true},{"text":"here"},{"inlineData":{"data":"found"}}]}}]}),
    ] {
        assert_eq!(answered(&reply), Some("found"), "{reply}");
    }
    let drafts = json!({"candidates":[{"finishReason":"IMAGE_SAFETY","content":{"parts":[
        {"inlineData":{"data":"draft"},"thought":true}]}}]});
    assert_eq!(answered(&drafts), None);
    assert_eq!(refusal(&drafts), Some("IMAGE_SAFETY"));
}

#[tokio::test]
async fn a_picture_is_asked_for_once_with_the_right_key() {
    let good = json!({"data":[{"b64_json":STANDARD.encode(PNG)}]});
    let (base, asked) = answers(200, good).await;
    let openai = vendor("openai", format!("{base}/v1"));
    let bytes = ask(Api::OpenAi, &openai, "m", "a cat", None, &[])
        .await
        .unwrap();
    assert_eq!(bytes, PNG);
    ask(
        Api::OpenAi,
        &openai,
        "m",
        "a hat on it",
        None,
        &[reference(), reference()],
    )
    .await
    .unwrap();
    {
        let asked = asked.lock().unwrap();
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[0].0, "/v1/images/generations");
        assert_eq!(asked[0].1, "Bearer fixture-key");
        assert_eq!(asked[1].0, "/v1/images/edits");
        let form = String::from_utf8_lossy(&asked[1].2).into_owned();
        assert_eq!(form.matches("name=\"image[]\"").count(), 2);
        assert!(form.contains("a hat on it"));
    }

    let drawn = json!({"candidates":[{"content":{"parts":[{"inlineData":{"data":STANDARD.encode(PNG)}}]}}]});
    let (base, asked) = answers(200, drawn).await;
    let google = vendor(GOOGLE, format!("{base}/v1beta"));
    let api = Api::Gemini(VendorKind::Google);
    assert_eq!(
        ask(api, &google, "gemini-x", "a cat", None, &[])
            .await
            .unwrap(),
        PNG
    );
    let asked = asked.lock().unwrap();
    assert_eq!(asked[0].0, "/v1beta/models/gemini-x:generateContent");
    assert_eq!(asked[0].1, "fixture-key");
}

#[tokio::test]
async fn a_failure_says_why_once_and_never_shows_the_key() {
    let (base, asked) = answers(
        429,
        json!({"error":{"message":"no credit for fixture-key"}}),
    )
    .await;
    let maker = vendor("openai", base);
    let why = ask(Api::OpenAi, &maker, "m", "a cat", None, &[])
        .await
        .unwrap_err();
    assert!(
        why.starts_with("Maker answered HTTP 429: no credit"),
        "{why}"
    );
    assert!(!why.contains("fixture-key"), "{why}");
    assert_eq!(asked.lock().unwrap().len(), 1);

    let refused = json!({"data":{},"base_resp":{"status_code":1026,"status_msg":"sensitive"}});
    let (base, _) = answers(200, refused).await;
    let why = ask(
        Api::MiniMax,
        &vendor("minimax", base),
        "m",
        "a cat",
        None,
        &[],
    )
    .await
    .unwrap_err();
    assert_eq!(why, "Maker made no picture: sensitive");
    for inside in [
        "http://pictures.example/a.png",
        "https://127.0.0.1/a.png",
        "https://localhost/a.png",
    ] {
        assert!(fetch(inside, "Maker")
            .await
            .unwrap_err()
            .contains("could not be downloaded"));
    }
}

#[tokio::test]
async fn an_added_addresss_picture_model_comes_from_its_own_list() {
    let list = json!({"data":[{"id":"gpt-6"},{"id":"qwen-image-edit"},{"id":"gpt-image-2"},{"id":"flux"}]});
    let (base, _) = answers(200, list).await;
    assert_eq!(
        custom_model(&vendor("x", base)).await.as_deref(),
        Some("gpt-image-2")
    );
    let (base, _) = answers(200, json!({"data":[{"id":"gpt-6"}]})).await;
    assert_eq!(custom_model(&vendor("x", base)).await, None);
}

#[test]
fn the_newest_picture_in_a_conversations_folder_is_the_one_taken() {
    let folder = tempfile::tempdir().unwrap();
    let write = |name: &str, bytes: &[u8], age: u64| {
        let path = folder.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        let at = std::time::SystemTime::now() - Duration::from_secs(age);
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    };
    assert!(newest_picture(folder.path()).is_none());
    write("old.png", PNG, 60);
    write("new.jpg", &[0xff, 0xd8, 0xff, 7], 5);
    write("plan.md", b"notes", 0);
    assert_eq!(
        newest_picture(folder.path()),
        Some(("jpg", vec![0xff, 0xd8, 0xff, 7]))
    );
}
