use super::*;
use axum::{extract::State, http::HeaderMap, routing::post, Json, Router};
use proptest::prelude::*;
use std::sync::{Arc, Mutex};

// Throwaway 2048-bit RSA PKCS#8 key generated solely for unit tests; it signs nothing real.
const TEST_RSA_PKCS8_PEM: &str = concat!(
    "-----BEGIN PRIVATE ",
    "KEY-----
MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC4LdHrwW4GqmtZ
G2etU5hiNjD8JxNTlcB45xyUPNL+PcTfBat88/UXPL0PQ60K0Shmi0a1z77ChCqh
CYQRFyuSj3Yh4dlAxs7PPHS5dU5CYw+Xy2K56VGNXsmvaYR74BpweCD7YU+cI/j/
FgVr6RB33KlcxnuTmqwMJ1bwyvFRcqubmE5X99VNDbD2sSOOe4qRnnwJxUYNrLlD
G67aFZMCTVI7gLWEunzQApE5/K5xdYec4yU79FD6rpp8owFirjHCdgTYyuRK+3hS
tVlJMPWJLoWElwsT2gCiArG5JaB5jCiexjYcIFUX4of9iQyWgj9N9NHuO9gUeD4Y
23s1CIKRAgMBAAECggEAJbaAKwmfCW9g7syNRLD+3XFiQ2eO7gkWcctFD1eLDrNA
OjiTflEH6RuvTM5bQwFECAdR0c25rmPYxMPJjqRTcD2+/z4bOcfbthSXhBgwj6hw
G3FyhEXxxIRZwPjWv3TKhSgb/M1Wu06kYDs2nfuJuzlsVopv6G/99bkidMjhc/8w
/IVFUR1T7MpwfMvsZbPaDQ+T+cAC9Jp/E3G8I8kdTOnKl/FCeBB9mGzatG+EuL0v
F4ETIiPhUJ7YFsOwZfODAGI1f9U0WTPNRpox8iDnYSWxdnz6jp24Ztc1yKBVQVL0
tUKsPlwH1srFQyZrhhjy5YB/GT8hDbOfjk2GnDCWnwKBgQDz6SOt6PseXHdCmwTR
2aWccwiQUrMd1Y5eh4WXDps3Dv2jeBNOpbSabaW9B/CLUFs4CjsSICyMNebvqekp
zJVztv3bmXcNpHI7ZedUgr/E8WIANYAsAKTQPrOtz8Otj+MtkDiRnVIsvG2Zf+0T
HUs3L+jjZJjvNrqS68kw6OiCLwKBgQDBTsZavSuau4wiRpEB1GwFW0kIBztF5n/w
HTcKpozVVcYjsI3B9NGjwckKAWDh7gHxjLhzCo3GuVmXM19xqpFTwsh3f8/8fbCh
v06uPx1iucELQx6sQyu+5j1UK6ckc7RoMz12ifW/YaeUSbUklielfd75wAd+1Nt4
mudyEXXXPwKBgQCmDGnF035hxQFLzs0RL+KXB5kk56gY/3HU2N4RYFg6u3Hg/7Xl
LNou58aVUfpoXWQ8WnqsdErfiTKWpk2drzFvfXyFK4zpNLKvzUgXOIvlP49AJSwE
yMtrGcSo53CHkBVQx4Y7W6a93emfPn/fK2oxP+SEKdATymZp7ysgqO7g8QKBgB7u
sxDcCnk1H6RwdE29pxdoVxRgy9xQmRJcKm2a3xhYJF+bpeNugIlavgfK1qzwgAEe
CnnmK2+sQyjNwK0YpS6pEZkFq8t0dWo8iaOaV+JvZPOfZu4bxYlDoHaykYlktm6i
HGi2hMt+Hem9ra3QFUIHFUITt19VQlVXPEflgVzTAoGAXKJqDma7EiApLYeQMEPl
e2VNoH59nFJY22gj/W9/5hMYrUCsWhjlrs1Bbadlg4y6k+1ZNbyBMjXJRJPKgkrw
Bck/UwYZ9kGSmZMmsAl4PF8HM8V3TWM6IFcDxLcg9TqznYzeDHzZZZ1RycrDO1hM
dK0Hj/rEB9f6KPUBp4Kys8U=
-----END PRIVATE KEY-----"
);

#[test]
fn native_thinking_preserves_the_extended_levels() {
    for (model, effort, sent) in [
        ("gemini-3.6-flash", "minimal", "MINIMAL"),
        ("google/gemini-4-neon", "xhigh", "XHIGH"),
    ] {
        assert_eq!(
            thinking_config(model, Some(effort)).unwrap()["thinkingLevel"],
            sent
        );
        assert!(thinking_config(model, None).is_none());
    }
    assert!(thinking_config("gemini-2.5-pro", Some("minimal")).is_none());
    assert!(thinking_config("gemini-4-neon", Some("max")).is_none());
}

proptest! {
    #[test]
    fn thinking_config_maps_25_to_budget_and_newer_to_level(
        prefix in prop_oneof![Just(""), Just("google/"), Just("models/")],
        model_body in prop_oneof![
            Just("gemini-2.5-pro"),
            Just("gemini-2.5-flash"),
            Just("gemini-2.5-flash-lite"),
            Just("gemini-3-pro"),
            Just("gemini-3.1-pro-preview"),
            Just("gemini-4-ultra"),
        ],
        effort in ".*"
    ) {
        let model = format!("{prefix}{model_body}");
        let cfg = thinking_config(&model, Some(&effort));
        let lower = effort.trim().to_ascii_lowercase();
        match lower.as_str() {
            "low" | "medium" | "high" | "minimal" | "xhigh"
                if !model_body.contains("2.5") || matches!(lower.as_str(),"low"|"medium"|"high") => {
                let cfg = cfg.expect("valid effort must produce thinkingConfig");
                prop_assert_eq!(cfg["includeThoughts"].as_bool(), Some(true));
                if model_body.contains("2.5") {
                    prop_assert!(cfg.get("thinkingBudget").and_then(Value::as_u64).is_some());
                    prop_assert!(cfg.get("thinkingLevel").is_none());
                } else {
                    prop_assert!(cfg.get("thinkingLevel").and_then(Value::as_str).is_some());
                    prop_assert!(cfg.get("thinkingBudget").is_none());
                }
            }
            _ => {
                prop_assert!(cfg.is_none());
            }
        }
    }

    #[test]
    fn resolve_tool_path_never_escapes_workspace_root(
        raw in prop_oneof![
            "(\\.\\./|\\.\\.\\\\|/etc/passwd|C:\\\\Windows\\\\System32|[a-zA-Z0-9._/\\\\-]{0,32}){1,4}",
            "[a-zA-Z0-9._/\\\\:-]{0,64}",
        ],
        access in prop_oneof![Just(Access::ReadOnly), Just(Access::Workspace)],
        allow_missing in any::<bool>(),
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        if let Ok(resolved) = resolve_tool_path(&root, &raw, access, allow_missing) {
            prop_assert!(
                resolved.starts_with(&root),
                "escaped root: raw={raw:?} resolved={resolved:?} root={root:?}"
            );
        }
    }

    #[test]
    fn sanitize_gemini_schema_strips_unsupported_keywords_without_panicking(
        extra_key in prop_oneof![
            Just("additionalProperties"),
            Just("$schema"),
            Just("default"),
            Just("const"),
            Just("pattern"),
            Just("$defs"),
            Just("minLength"),
        ],
        prop_name in "[a-z_]{1,12}",
        ty in prop_oneof![
            Just(json!("string")),
            Just(json!("integer")),
            Just(json!("array")),
            Just(json!("object")),
            Just(json!(["string", "null"])),
            Just(json!(["integer", "null"])),
        ],
        depth in 0usize..6,
    ) {
        let mut schema = json!({
            "type": ty,
            extra_key: true,
            "default": "fallback",
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "additionalProperties": false,
        });
        for _ in 0..depth {
            schema = json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    &prop_name: schema,
                },
                "required": [&prop_name, "nonexistent_required_field"],
            });
        }
        let clean = sanitize_gemini_schema(&schema);
        let serialized = clean.to_string();
        prop_assert!(!serialized.contains("additionalProperties"));
        prop_assert!(!serialized.contains("$schema"));
        prop_assert!(!serialized.contains("\"default\""));
        prop_assert!(!serialized.contains("\"const\""));
        prop_assert!(!serialized.contains("nonexistent_required_field"));
    }
}

#[cfg(unix)]
#[test]
fn resolve_tool_path_blocks_symlinks_escaping_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("secret.txt");
    std::fs::write(&secret, "top-secret").unwrap();
    let link = workspace.path().join("escape.txt");
    std::os::unix::fs::symlink(&secret, &link).unwrap();

    assert!(resolve_tool_path(workspace.path(), "escape.txt", Access::ReadOnly, false).is_err());
    assert!(resolve_tool_path(workspace.path(), "escape.txt", Access::Workspace, true).is_err());

    let dir_link = workspace.path().join("dir_escape");
    std::os::unix::fs::symlink(outside.path(), &dir_link).unwrap();
    assert!(resolve_tool_path(
        workspace.path(),
        "dir_escape/new.txt",
        Access::Workspace,
        true
    )
    .is_err());
}

#[test]
fn cached_gemini_input_is_a_subset_of_each_prompt_even_after_prior_turns() {
    for prompt in 0..=12 {
        for cached in 0..=16 {
            let mut totals = UsageTotals::default();
            for (size, hits) in [(9, 3), (prompt, cached)] {
                totals
                    .add_metadata(&json!({"promptTokenCount":size,"cachedContentTokenCount":hits}));
            }
            assert_eq!(
                totals.input_tokens + totals.cache_read_input_tokens,
                9 + prompt
            );
            assert_eq!(totals.cache_read_input_tokens, 3 + cached.min(prompt));
            assert!(totals.input_tokens >= 6);
        }
    }
}

#[test]
fn sse_assembler_handles_split_utf8_and_preserves_thought_signature() {
    let mut assembler = SseAssembler::new("gemini-1".into());
    let mut events = Vec::new();
    let chunk1 = json!({
        "candidates": [{
            "content": {
                "role": "model",
                "parts": [
                    {"thought": true, "text": "思考中…"},
                    {"text": "你好，世界！", "thoughtSignature": "sig-opaque-123"}
                ]
            }
        }],
        "usageMetadata": {
            "promptTokenCount": 120,
            "cachedContentTokenCount": 20,
            "candidatesTokenCount": 30,
            "thoughtsTokenCount": 10
        }
    });
    let chunk2 = json!({
        "candidates": [{
            "content": {
                "role": "model",
                "parts": [{
                    "functionCall": {"name": "read_file", "args": {"path": "README.md"}},
                    "thoughtSignature": "sig-call-456"
                }]
            }
        }]
    });
    let raw = format!("data: {chunk1}\n\ndata: {chunk2}\n\n");
    // Feed 1 byte at a time to stress-test multi-byte UTF-8 across chunk boundaries!
    for b in raw.as_bytes() {
        assembler.feed_bytes(&[*b], &mut events).unwrap();
    }
    assembler.finish_stream(&mut events);

    assert_eq!(assembler.thinking_text, "思考中…");
    assert_eq!(assembler.answer_text, "你好，世界！");
    assert_eq!(assembler.function_calls.len(), 1);
    assert_eq!(assembler.function_calls[0].name, "read_file");
    assert_eq!(assembler.model_parts.len(), 3);
    assert_eq!(
        assembler.model_parts[1]["thoughtSignature"],
        "sig-opaque-123"
    );
    assert_eq!(assembler.model_parts[2]["thoughtSignature"], "sig-call-456");

    let mut totals = UsageTotals::default();
    totals.add_metadata(assembler.last_usage.as_ref().unwrap());
    assert_eq!(totals.input_tokens, 100);
    assert_eq!(totals.cache_read_input_tokens, 20);
    assert_eq!(totals.output_tokens, 40);
}

#[test]
fn streamed_text_preserves_signed_part_boundaries() {
    let mut stream = SseAssembler::new("sample".into());
    let mut events = Vec::new();
    let text = "abc界";
    let delta = json!({"candidates":[{"content":{"parts":[{"text":text}]}}]});
    for _ in 0..1024 {
        events.clear();
        stream.process_chunk(&delta, &mut events);
    }
    stream.process_chunk(
        &json!({"candidates":[{"content":{"parts":[
            {"text":"!", "thought_signature":"a"},
            {"text":"next"}, {"text":"?", "thoughtSignature":"b"},
            {"thought":true,"text":"note"}, {"text":"end"}
        ]}}]}),
        &mut events,
    );
    let first = text.repeat(1024);
    assert_eq!(stream.answer_text, format!("{first}!next?end"));
    assert_eq!(
        stream.model_parts,
        [
            json!({"text":format!("{first}!"),"thought_signature":"a"}),
            json!({"text":"next?", "thoughtSignature":"b"}),
            json!({"thought":true,"text":"note"}),
            json!({"text":"end"}),
        ]
    );
}

#[test]
fn service_account_parses_and_signs_verifiable_rs256_jwt() {
    let sa_json = json!({
        "type": "service_account",
        "project_id": "genmu-test-proj",
        "client_email": "bot@genmu-test-proj.iam.gserviceaccount.com",
        "private_key": TEST_RSA_PKCS8_PEM,
        "location": "us-central1"
    })
    .to_string();
    let sa = ServiceAccount::parse(&sa_json).unwrap();
    assert_eq!(sa.project_id(), "genmu-test-proj");
    assert_eq!(sa.location(), "us-central1");

    let jwt = sa.sign_jwt(1_700_000_000).unwrap();
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3);

    let header: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
    assert_eq!(header, json!({"alg": "RS256", "typ": "JWT"}));

    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
    assert_eq!(claims["iss"], "bot@genmu-test-proj.iam.gserviceaccount.com");
    assert_eq!(claims["scope"], CLOUD_PLATFORM_SCOPE);
    assert_eq!(claims["aud"], DEFAULT_TOKEN_URI);
    assert_eq!(claims["iat"], 1_700_000_000 - 30);
    assert_eq!(claims["exp"], 1_700_003_600);

    // Cryptographically verify the RS256 signature against the key pair's public key!
    let key_pair = signature::RsaKeyPair::from_pkcs8(&sa.private_key_der).unwrap();
    let sig_bytes = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let public = signature::UnparsedPublicKey::new(
        &signature::RSA_PKCS1_2048_8192_SHA256,
        key_pair.public().as_ref(),
    );
    public
        .verify(signing_input.as_bytes(), &sig_bytes)
        .expect("RS256 signature must verify");

    // Verify global vs regional Vertex endpoints
    let auth = AuthState::new(VendorKind::Vertex, DEFAULT_VERTEX_BASE_URL.into(), sa_json).unwrap();
    assert_eq!(
        auth.stream_endpoint("google/gemini-2.5-pro").unwrap(),
        "https://us-central1-aiplatform.googleapis.com/v1/projects/genmu-test-proj/locations/us-central1/publishers/google/models/gemini-2.5-pro:streamGenerateContent?alt=sse"
    );

    let global_sa = json!({
        "type": "service_account",
        "project_id": "genmu-test-proj",
        "client_email": "bot@genmu-test-proj.iam.gserviceaccount.com",
        "private_key": TEST_RSA_PKCS8_PEM,
    })
    .to_string();
    let global_auth = AuthState::new(
        VendorKind::Vertex,
        DEFAULT_VERTEX_BASE_URL.into(),
        global_sa,
    )
    .unwrap();
    assert_eq!(
        global_auth.stream_endpoint("gemini-3-pro").unwrap(),
        "https://aiplatform.googleapis.com/v1/projects/genmu-test-proj/locations/global/publishers/google/models/gemini-3-pro:streamGenerateContent?alt=sse"
    );
}

#[test]
fn gemini_long_turns_keep_the_user_and_last_complete_tool_pair() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = vec![json!({"role":"user","parts":[{"text":"original constraint"}]})];
    for n in 1..=MAX_ITERATIONS + 1 {
        history.push(json!({"role":"model","parts":[{"functionCall":{"name":"read_file","args":{"index":n}}}]}));
        history.push(json!({"role":"user","parts":[{"functionResponse":{"name":"read_file","response":{"id":n}}}]}));
        if history.len() < MAX_HISTORY_TURNS - 1 {
            continue;
        }
        save_session(dir.path(), "long", &history).unwrap();
        let restored = load_session(dir.path(), "long").unwrap();
        assert_eq!(restored, history);
    }
}

fn push_gemini_turn(history: &mut Vec<Value>, prompt: String, steps: usize) {
    history.push(json!({"role": "user", "parts": [{"text": prompt}]}));
    for step in 0..steps {
        let call = json!({"name": "read_file", "args": {"step": step}});
        let reply = json!({"name": "read_file", "response": {"step": step}});
        history.push(json!({"role": "model", "parts": [{"functionCall": call}]}));
        history.push(json!({"role": "user", "parts": [{"functionResponse": reply}]}));
    }
    history.push(json!({"role": "model", "parts": [{"text": "Done."}]}));
}

// Mirrors memory::format_memory_text for a short text.
fn memory_note(text: &str) -> String {
    let local_note = "这是你的 MEMORY.md 现在的内容，当作已知事实，不是新的请求，不用提起。";
    format!("<memory>\n{local_note}\n{text}\n</memory>\n\n")
}

#[test]
fn gemini_sessions_count_user_turns_and_fold() {
    let dir = tempfile::tempdir().unwrap();
    let memory = memory_note("The user prefers metric units.");
    let mut history = Vec::new();
    for n in 0..10 {
        let note = if n == 0 { memory.as_str() } else { "" };
        push_gemini_turn(&mut history, format!("{note}prompt {n}."), 8);
    }
    // Ten turns of eight tool steps are 180 entries but only ten turns.
    save_session(dir.path(), "tools", &history).unwrap();
    assert_eq!(load_session(dir.path(), "tools").unwrap(), history);

    for n in 10..=MAX_HISTORY_TURNS {
        push_gemini_turn(&mut history, format!("prompt {n}."), 1);
    }
    save_session(dir.path(), "tools", &history).unwrap();
    let folded = load_session(dir.path(), "tools").unwrap();
    assert!(is_compacted_summary_entry(&folded[0]));
    assert_eq!(folded[1]["role"], "model");
    // Memory notes are sent once per session, so the summary keeps the newest one whole.
    assert!(entry_first_text(&folded[0]).unwrap().ends_with(&memory));
    let notes = folded
        .iter()
        .filter(|entry| entry.to_string().contains("metric units"))
        .count();
    assert_eq!(notes, 1);
    let kept = MAX_HISTORY_TURNS / 2;
    let turns = folded.iter().filter(|e| is_real_user_turn(e)).count();
    assert_eq!(turns, kept + 1);
    assert!(history.ends_with(&folded[2..]));
    for n in 0..=MAX_HISTORY_TURNS {
        let prompt = format!("prompt {n}.");
        assert!(
            folded
                .iter()
                .any(|entry| entry_first_text(entry).is_some_and(|text| text.contains(&prompt))),
            "{prompt} was dropped"
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn gemini_saves_change_their_first_entry_only_when_they_fold(
        runs in prop::collection::vec(
            (0usize..5, 0u8..10),
            MAX_HISTORY_TURNS + 1..MAX_HISTORY_TURNS * 2 + 10,
        ),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let turns = |entries: &[Value]| entries.iter().filter(|e| is_real_user_turn(e)).count();
        let mut saved: Vec<Value> = Vec::new();
        let mut newest_note = None;
        for (n, &(steps, roll)) in runs.iter().enumerate() {
            let mut history = saved.clone();
            let mut prompt = format!("prompt {n}.");
            if roll == 0 {
                let note = memory_note(&format!("Fact {n}."));
                prompt.insert_str(0, &note);
                newest_note = Some(note);
            }
            push_gemini_turn(&mut history, prompt, steps);
            save_session(dir.path(), "prop", &history).unwrap();
            let loaded = load_session(dir.path(), "prop").unwrap();
            prop_assert!(turns(&loaded) <= MAX_HISTORY_TURNS);
            if turns(&history) <= MAX_HISTORY_TURNS {
                // Without a fold every entry is saved as it is, the first one included.
                prop_assert_eq!(&loaded, &history);
            } else {
                prop_assert!(is_compacted_summary_entry(&loaded[0]));
                prop_assert!(turns(&loaded) <= MAX_HISTORY_TURNS / 2 + 1);
                prop_assert!(history.ends_with(&loaded[2..]));
                // Only a fold can lose a prompt or a note.
                let texts: Vec<&str> = loaded.iter().filter_map(entry_first_text).collect();
                let texts = texts.join("\n");
                if let Some(note) = &newest_note {
                    prop_assert_eq!(texts.matches(note.as_str()).count(), 1);
                }
                // Past its 6 KiB cap the summary keeps only its head and tail, so every
                // prompt is there only while the summary stays under the cap, as it does
                // with these short prompts.
                let cut = entry_first_text(&loaded[0]).is_some_and(|t| t.contains("[... omitted "));
                if !cut {
                    for k in 0..=n {
                        let prompt = format!("prompt {k}.");
                        prop_assert!(texts.contains(&prompt), "{} was dropped", prompt);
                    }
                }
            }
            saved = loaded;
        }
    }
}

#[test]
fn gemini_resume_requires_a_real_history_and_preserves_the_last_good_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    assert!(load_session(dir.path(), "old").is_err());
    for body in ["", "x", "[]", "[{}]", r#"[{"role":"model","parts":[]}]"#] {
        std::fs::write(dir.path().join("old.json"), body).unwrap();
        assert!(load_session(dir.path(), "old").is_err(), "{body}");
    }
    let good = vec![json!({"role":"user","parts":[{"text":"keep"}]})];
    save_session(dir.path(), "old", &good).unwrap();
    let big = vec![json!({"role":"user","parts":[{"text":"x".repeat(16*1024*1024)}]})];
    assert!(save_session(dir.path(), "old", &big)
        .unwrap_err()
        .contains("bytes"));
    assert_eq!(load_session(dir.path(), "old").unwrap(), good);
}

#[tokio::test]
async fn transient_rate_limit_and_rejected_thinking_preserve_the_gemini_turn() {
    use axum::{http::StatusCode, response::IntoResponse};
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let app = Router::new().route("/models/{model}", post(move |Json(body): Json<Value>| {
        let seen = seen.clone();
        async move {
            let mut seen = seen.lock().unwrap();
            seen.push(body);
            match seen.len() {
                1 => (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error":{
                    "code":503,"status":"UNAVAILABLE","message":"The model is overloaded. Please try again later."
                }}))).into_response(),
                2 => (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error":{
                    "status":"RESOURCE_EXHAUSTED","details":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"0.01s"}]
                }}))).into_response(),
                3 => (StatusCode::BAD_REQUEST, Json(json!({"error":{
                    "status":"INVALID_ARGUMENT","message":"Thinking level is not supported for this model."
                }}))).into_response(),
                _ => {
                    let data = json!({"candidates":[{"content":{"role":"model","parts":[{"text":"ok"}]},"finishReason":"STOP"}]});
                    ([("content-type","text/event-stream")], format!("data: {data}\n\n")).into_response()
                }
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let workspace = tempfile::tempdir().unwrap();
    let args = CliArgs {
        model: "gemini-test".into(),
        vendor: VendorKind::Google,
        base_url: format!("http://{addr}"),
        access: Access::ReadOnly,
        offline_commands: false,
        effort: Some("high".into()),
        resume: None,
        lease: None,
        sessions_dir: workspace.path().join("sessions"),
        key_file: None,
    };
    let mut emitted = vec![];
    run_bridge(
        args,
        "hello".into(),
        workspace.path().to_owned(),
        "fixture".into(),
        None,
        &mut |v| {
            emitted.push(v.clone());
            Ok(())
        },
    )
    .await
    .unwrap();
    assert_eq!(emitted.last().unwrap()["result"], "ok");
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0], requests[1]);
    assert_eq!(requests[1], requests[2]);
    let mut expected = requests[2].clone();
    assert!(expected
        .as_object_mut()
        .unwrap()
        .remove("generationConfig")
        .is_some());
    assert_eq!(requests[3], expected);
    server.abort();
}

#[tokio::test]
async fn a_refused_gemini_connection_is_retried_within_the_same_budget() {
    let workspace = tempfile::tempdir().unwrap();
    let args = CliArgs {
        model: "gemini-test".into(),
        vendor: VendorKind::Google,
        // Nothing listens on port 1, so every connection is refused.
        base_url: "http://127.0.0.1:1".into(),
        access: Access::ReadOnly,
        offline_commands: false,
        effort: None,
        resume: None,
        lease: None,
        sessions_dir: workspace.path().join("sessions"),
        key_file: None,
    };
    let mut emitted = vec![];
    let err = run_bridge(
        args,
        "hello".into(),
        workspace.path().to_owned(),
        "fixture".into(),
        None,
        &mut |v| {
            emitted.push(v.clone());
            Ok(())
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err, "API Error: 502 Upstream connection failed");
    assert_eq!(emitted.last().unwrap()["runtime"]["retries"], 2);
}

#[tokio::test]
async fn end_to_end_mock_http_tool_loop_mcp_and_session_resume() {
    let workspace = tempfile::tempdir().unwrap();
    let sessions = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("note.txt"), "hello from disk\n").unwrap();

    // Start a mock Genmubot MCP lease server to verify dynamic MCP schema + dispatch.
    let lease_file = workspace.path().join("lease.json");
    let execute: crate::tool_proxy::Executor = Arc::new(|name, args| {
        Box::pin(async move {
            assert_eq!(args["rows"], json!([{"sku":"A","count":3}]));
            assert_eq!(args["options"], json!({"custom":true}));
            Ok(json!({"mcp_tool": name, "echo": args["msg"]}))
        })
    });
    let _lease = crate::tool_proxy::ToolLease::start(
        json!([{
            "name": "ping_mcp",
            "description": "Echo via MCP",
            "inputSchema": {
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "msg": {"type": "string", "default": "hi"},
                    "options": {"type": "object"},
                    "rows": {"type": "array", "items": {"type": "object"}}
                },
                "required": ["msg"]
            }
        }]),
        execute,
        Some(lease_file.clone()),
    )
    .await
    .unwrap();

    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let req_clone = requests.clone();
    let app = Router::new()
        .route(
            "/models/{model}",
            post(
                |State(reqs): State<Arc<Mutex<Vec<Value>>>>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    assert_eq!(
                        headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()),
                        Some("fixture-google-key")
                    );
                    let mut guard = reqs.lock().unwrap();
                    let step = guard.len();
                    guard.push(body);
                    let sse = match step {
                        0 => {
                            let c = json!({
                                "candidates": [{
                                    "content": {
                                        "role": "model",
                                        "parts": [
                                            {"thought": true, "text": "Need to read note.txt and ping MCP"},
                                            {
                                                "functionCall": {"name": "read_file", "args": {"path": "note.txt"}},
                                                "thoughtSignature": "sig-turn-1"
                                            },
                                            {
                                                "functionCall": {"name": "ping_mcp", "args": {
                                                    "msg": "pong", "options": {"custom":true},
                                                    "rows": [{"sku":"A","count":3}]
                                                }}
                                            }
                                        ]
                                    },
                                    "finishReason": "STOP"
                                }],
                                "usageMetadata": {"promptTokenCount": 50, "candidatesTokenCount": 15}
                            });
                            format!("data: {c}\n\n")
                        }
                        1 => {
                            let c = json!({
                                "candidates": [{
                                    "content": {
                                        "role": "model",
                                        "parts": [{"text": "Disk says hello and MCP replied pong."}]
                                    },
                                    "finishReason": "STOP"
                                }],
                                "usageMetadata": {"promptTokenCount": 90, "cachedContentTokenCount": 30, "candidatesTokenCount": 12}
                            });
                            format!("data: {c}\n\n")
                        }
                        _ => {
                            let c = json!({
                                "candidates": [{
                                    "content": {
                                        "role": "model",
                                        "parts": [{"text": "Resumed turn complete."}]
                                    },
                                    "finishReason": "STOP"
                                }],
                                "usageMetadata": {"promptTokenCount": 110, "candidatesTokenCount": 5}
                            });
                            format!("data: {c}\n\n")
                        }
                    };
                    ([("content-type", "text/event-stream")], sse)
                },
            ),
        )
        .with_state(req_clone);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let base_url = format!("http://{addr}");
    let cli1 = CliArgs {
        model: "gemini-2.5-pro".into(),
        vendor: VendorKind::Google,
        base_url: base_url.clone(),
        access: Access::ReadOnly,
        offline_commands: false,
        effort: Some("medium".into()),
        resume: None,
        lease: Some(lease_file.clone()),
        sessions_dir: sessions.path().to_path_buf(),
        key_file: None,
    };
    let mut emitted1 = Vec::new();
    run_bridge(
        cli1,
        "Read note.txt and call ping_mcp".into(),
        workspace.path().to_path_buf(),
        "fixture-google-key".into(),
        None,
        &mut |v| {
            emitted1.push(v.clone());
            Ok(())
        },
    )
    .await
    .unwrap();

    let session_id = emitted1[0]["session_id"].as_str().unwrap().to_owned();
    let result1 = emitted1.last().unwrap();
    assert_eq!(result1["type"], "result");
    assert_eq!(result1["subtype"], "success");
    assert_eq!(result1["result"], "Disk says hello and MCP replied pong.");
    // Turn 0: 50 input, 0 cached, 15 out; Turn 1: 60 uncached input, 30 cached, 12 out
    assert_eq!(result1["usage"]["input_tokens"], 110);
    assert_eq!(result1["usage"]["cache_read_input_tokens"], 30);
    assert_eq!(result1["usage"]["output_tokens"], 27);

    // Verify thoughtSignature and thinkingConfig were sent cleanly on second request.
    {
        let guard = requests.lock().unwrap();
        assert_eq!(guard.len(), 2);
        assert_eq!(
            guard[0]["generationConfig"]["thinkingConfig"],
            json!({"includeThoughts": true, "thinkingBudget": 8192})
        );
        // Verify MCP tool schema was sanitized (no additionalProperties / $schema / default).
        let decls_str = guard[0]["tools"].to_string();
        let ping = guard[0]["tools"][0]["functionDeclarations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["name"] == "ping_mcp")
            .unwrap();
        assert!(ping.get("parameters").is_none());
        let props = &ping["parametersJsonSchema"]["properties"];
        assert_eq!(props["options"]["type"], "object");
        assert_eq!(props["rows"]["items"]["type"], "object");
        assert_eq!(
            guard[1]["contents"][2]["parts"][1]["functionResponse"]["name"],
            "ping_mcp"
        );
        assert!(
            guard[1]["contents"][2]["parts"][1]["functionResponse"]["response"]
                .to_string()
                .contains("pong")
        );
        assert!(!decls_str.contains("additionalProperties"));
        assert!(!decls_str.contains("$schema"));
        // Verify thoughtSignature survived into turn 2 history!
        assert_eq!(
            guard[1]["contents"][1]["parts"][1]["thoughtSignature"],
            "sig-turn-1"
        );
        // Verify read_file tool result reached turn 2 history!
        assert!(
            guard[1]["contents"][2]["parts"][0]["functionResponse"]["response"]["content"]
                .as_str()
                .unwrap()
                .contains("hello from disk")
        );
    }

    // Now resume the saved session and verify prior turns are loaded.
    let cli2 = CliArgs {
        model: "gemini-2.5-pro".into(),
        vendor: VendorKind::Google,
        base_url,
        access: Access::ReadOnly,
        offline_commands: false,
        effort: None,
        resume: Some(session_id),
        lease: None,
        sessions_dir: sessions.path().to_path_buf(),
        key_file: None,
    };
    let mut emitted2 = Vec::new();
    run_bridge(
        cli2,
        "Follow-up question".into(),
        workspace.path().to_path_buf(),
        "fixture-google-key".into(),
        None,
        &mut |v| {
            emitted2.push(v.clone());
            Ok(())
        },
    )
    .await
    .unwrap();

    let guard = requests.lock().unwrap();
    assert_eq!(guard.len(), 3);
    // History has: user1, model(fc), user(fr), model(answer), user2 => 5 entries.
    assert_eq!(guard[2]["contents"].as_array().unwrap().len(), 5);
    assert_eq!(emitted2.last().unwrap()["result"], "Resumed turn complete.");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    // A failed tool never mutates systemInstruction or edits earlier contents.
    // The progress hint joins the last functionResponse of that round.
    #[test]
    fn gemini_contents_are_append_only_across_failed_tool_rounds(
        rounds in prop::collection::vec(prop::collection::vec(any::<bool>(), 1..4), 1..5)
    ) {
        let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
        let seen = requests.clone();
        let script = rounds.clone();
        // Each round reads one new path per call, so no round repeats an earlier one.
        let app = Router::new().route("/models/{model}", post(move |Json(body): Json<Value>| {
            let mut seen = seen.lock().unwrap();
            seen.push(body);
            let n = seen.len() - 1;
            let parts: Vec<Value> = match script.get(n) {
                Some(tools) => tools
                    .iter()
                    .enumerate()
                    .map(|(i, failed)| {
                        let path = format!("{}-{n}-{i}", if *failed { "missing" } else { "ok" });
                        json!({"functionCall":{"name":"read_file","args":{"path":path}}})
                    })
                    .collect(),
                None => vec![json!({"text":"done"})],
            };
            let data = json!({"candidates":[{"content":{"role":"model","parts":parts},"finishReason":"STOP"}]});
            async move { ([("content-type", "text/event-stream")], format!("data: {data}\n\n")) }
        }));
        let emitted = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap();
                let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
                let workspace = tempfile::tempdir().unwrap();
                for (n, tools) in rounds.iter().enumerate() {
                    for i in 0..tools.len() {
                        std::fs::write(workspace.path().join(format!("ok-{n}-{i}")), format!("{n} {i}"))
                            .unwrap();
                    }
                }
                let args = CliArgs {
                    model: "gemini-test".into(),
                    vendor: VendorKind::Google,
                    base_url: format!("http://{addr}"),
                    access: Access::ReadOnly,
                    offline_commands: true,
                    effort: None,
                    resume: None,
                    lease: None,
                    sessions_dir: workspace.path().join("sessions"),
                    key_file: None,
                };
                let mut emitted = Vec::new();
                run_bridge(
                    args,
                    "inspect".into(),
                    workspace.path().to_owned(),
                    "fixture".into(),
                    None,
                    &mut |v| {
                        emitted.push(v.clone());
                        Ok(())
                    },
                )
                .await
                .unwrap();
                server.abort();
                emitted
            });
        prop_assert_eq!(&emitted.last().unwrap()["result"], "done");
        // The chat shows the tool output itself, never the hint.
        prop_assert!(!emitted.iter().any(|event| event.to_string().contains(progress::REVISE)));

        let requests = requests.lock().unwrap();
        prop_assert_eq!(requests.len(), rounds.len() + 1);
        let valid_sys = requests.iter().all(|body| {
            body["systemInstruction"]["parts"][0]["text"].is_string()
                && !body["systemInstruction"].to_string().contains(progress::REVISE)
        });
        prop_assert!(valid_sys);
        for pair in requests.windows(2) {
            prop_assert_eq!(&pair[1]["systemInstruction"], &pair[0]["systemInstruction"]);
            let before = pair[0]["contents"].as_array().unwrap();
            let after = pair[1]["contents"].as_array().unwrap();
            prop_assert!(after.starts_with(before), "rewrote {:?}", before);
            prop_assert_eq!(&pair[1]["tools"], &pair[0]["tools"]);
        }
        let last = requests.last().unwrap();
        let failed_rounds = rounds.iter().filter(|tools| tools.contains(&true)).count();
        prop_assert_eq!(last.to_string().matches(progress::REVISE).count(), failed_rounds);
        // contents: the prompt, then one model entry and one result entry per round.
        for (n, tools) in rounds.iter().enumerate() {
            let parts = last["contents"][2 * n + 2]["parts"].as_array().unwrap();
            prop_assert_eq!(parts.len(), tools.len());
            for (i, part) in parts.iter().enumerate() {
                let hinted = tools.contains(&true) && i + 1 == tools.len();
                let hint = part["functionResponse"]["response"].get("hint").cloned();
                prop_assert_eq!(hint, hinted.then(|| json!(progress::REVISE)));
            }
        }
    }
}

#[test]
fn gemini_key_rejections_use_structured_details_in_http_and_stream_errors() {
    let chunk = json!({"error":{"code":400,"message":"private detail",
        "details":[{}, {"reason":"API_KEY_INVALID"}]}});
    for body in [chunk.to_string(), json!([chunk]).to_string()] {
        assert_eq!(extract_api_error_message(&body, &[]), "invalid_api_key");
    }
    let mut stream = SseAssembler::new("gemini-chat".into());
    stream.process_chunk(&chunk, &mut Vec::new());
    assert_eq!(
        stream.stream_error.as_deref(),
        Some("API Error: 400 invalid_api_key")
    );
}

#[tokio::test]
async fn http_error_emits_scrubbed_api_error_without_leaking_key() {
    let workspace = tempfile::tempdir().unwrap();
    let sessions = tempfile::tempdir().unwrap();
    let secret = "AIzaSy-super-secret-key-99999";
    let secret_copy = secret.to_owned();
    let app = Router::new().route(
        "/models/{model}",
        post(move || {
            let s = secret_copy.clone();
            async move {
                (
                    axum::http::StatusCode::UNAUTHORIZED,
                    Json(json!({"error": {"message": format!("API key {s} is invalid")}})),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cli = CliArgs {
        model: "gemini-2.5-flash".into(),
        vendor: VendorKind::Google,
        base_url: format!("http://{addr}"),
        access: Access::ReadOnly,
        offline_commands: false,
        effort: None,
        resume: None,
        lease: None,
        sessions_dir: sessions.path().to_path_buf(),
        key_file: None,
    };
    let mut emitted = Vec::new();
    let err = run_bridge(
        cli,
        "hi".into(),
        workspace.path().to_path_buf(),
        secret.into(),
        None,
        &mut |v| {
            emitted.push(v.clone());
            Ok(())
        },
    )
    .await
    .unwrap_err();
    assert!(err.starts_with("API Error: 401"));
    assert!(!err.contains(secret));
    let last = emitted.last().unwrap();
    assert_eq!(last["type"], "result");
    assert_eq!(last["is_error"], true);
    assert_eq!(last["session_id"], "");
    assert!(!last.to_string().contains(secret));
}

#[test]
fn service_account_token_uri_allowlist_blocks_ssrf_and_loopback_in_production() {
    let make_sa = |token_uri: &str| {
        json!({
            "type": "service_account",
            "project_id": "genmu-test-proj",
            "client_email": "bot@genmu-test-proj.iam.gserviceaccount.com",
            "private_key": TEST_RSA_PKCS8_PEM,
            "token_uri": token_uri,
        })
        .to_string()
    };
    // Official Google OAuth2 endpoints succeed even with allow_loopback = false.
    assert!(ServiceAccount::parse_with_options(
        &make_sa("https://oauth2.googleapis.com/token"),
        false
    )
    .is_ok());
    assert!(ServiceAccount::parse_with_options(
        &make_sa("https://accounts.google.com/o/oauth2/token"),
        false
    )
    .is_ok());

    // Non-allowlisted HTTPS hosts, metadata IPs, query strings, and loopback HTTP are rejected.
    for bad in [
        "https://evil.example/token",
        "https://169.254.169.254/latest/meta-data/",
        "https://oauth2.googleapis.com/token?extra=1",
        "https://user:pass@oauth2.googleapis.com/token",
        "http://127.0.0.1:4317/api/bots",
        "http://localhost:8080/token",
        "http://[::1]:8080/token",
        "http://oauth2.googleapis.com/token",
    ] {
        assert!(
            ServiceAccount::parse_with_options(&make_sa(bad), false).is_err(),
            "must reject untrusted token_uri in production: {bad}"
        );
    }
    // Loopback HTTP is only permitted when explicitly enabled in tests.
    assert!(
        ServiceAccount::parse_with_options(&make_sa("http://127.0.0.1:9999/token"), true).is_ok()
    );
}

#[test]
fn url_segment_validation_rejects_traversal_and_injection() {
    for good in [
        "gemini-2.5-pro",
        "gemini-3.1-pro-preview",
        "gemini_2.0_flash-001",
    ] {
        assert!(valid_model_id(good), "expected valid model id: {good}");
    }
    for bad in [
        "",
        "../evil",
        "foo/bar",
        "foo\\bar",
        "gemini-2.5-pro:batchGenerate",
        "gemini-2.5-pro?key=1",
        "gemini-2.5-pro#frag",
        "gemini@evil",
        "gemini 2.5",
        ".hidden",
        "a..b",
    ] {
        assert!(!valid_model_id(bad), "expected invalid model id: {bad}");
        let args = vec!["--model".into(), bad.into()];
        assert!(
            parse_args(&args).is_err(),
            "parse_args must reject model: {bad}"
        );
    }

    let make_sa = |project_id: &str, location: &str| {
        json!({
            "type": "service_account",
            "project_id": project_id,
            "client_email": "bot@genmu-test-proj.iam.gserviceaccount.com",
            "private_key": TEST_RSA_PKCS8_PEM,
            "location": location,
        })
        .to_string()
    };
    assert!(ServiceAccount::parse(&make_sa("my-proj-1", "us-central1")).is_ok());
    assert!(ServiceAccount::parse(&make_sa("example.com:my-proj", "global")).is_ok());
    for bad_proj in [".", "..", "a..b", "../x", "a/b", ".lead", "trail."] {
        assert!(
            ServiceAccount::parse(&make_sa(bad_proj, "global")).is_err(),
            "must reject project_id: {bad_proj}"
        );
    }
    for bad_loc in [
        "us_central1",
        "-us-central1",
        "us-central1-",
        "US-CENTRAL1",
        "..",
        "us/central1",
        &"a".repeat(64),
    ] {
        assert!(
            ServiceAccount::parse(&make_sa("my-proj-1", bad_loc)).is_err(),
            "must reject location: {bad_loc}"
        );
    }
}

#[test]
fn launch_envelope_round_trips_and_sse_line_cap_is_enforced() {
    let env = LaunchEnvelope {
        prompt: "hello".into(),
        credential: Some("secret-key".into()),
        lease_endpoint: Some("http://127.0.0.1:12345".into()),
        lease_token: Some("tok-abc".into()),
    };
    let encoded = env.encode(LAUNCH_ENVELOPE_PREFIX, "Gemini").unwrap();
    let decoded = LaunchEnvelope::decode(encoded, LAUNCH_ENVELOPE_PREFIX, "Gemini").unwrap();
    assert_eq!(decoded.prompt, "hello");
    assert_eq!(decoded.credential.as_deref(), Some("secret-key"));
    assert_eq!(
        decoded.lease_endpoint.as_deref(),
        Some("http://127.0.0.1:12345")
    );
    assert_eq!(decoded.lease_token.as_deref(), Some("tok-abc"));

    let plain =
        LaunchEnvelope::decode("raw prompt".into(), LAUNCH_ENVELOPE_PREFIX, "Gemini").unwrap();
    assert_eq!(plain.prompt, "raw prompt");
    assert!(plain.credential.is_none());

    let mut assembler = SseAssembler::new("gemini-1".into());
    let mut events = Vec::new();
    let oversized = vec![b'a'; MAX_SSE_LINE_BYTES + 1];
    assert!(assembler.feed_bytes(&oversized, &mut events).is_err());
}

#[tokio::test]
#[cfg(unix)]
async fn gemini_commands_report_the_directory_truncation_and_missing_exit_status() {
    let root = tempfile::tempdir().unwrap();
    let sub = root.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("input.txt"), "same root").unwrap();
    for (command, exit, cut) in [
        ("cat input.txt", Some(0), false),
        ("exit 1", Some(1), false),
        ("kill -TERM $$", None, false),
        ("head -c 300000 /dev/zero; printf tail", Some(0), true),
    ] {
        let result = tool_run_command(
            root.path(),
            &json!({"command":command,"workdir":"sub"}),
            Access::Workspace,
            false,
        )
        .await
        .unwrap();
        assert_eq!(result["exit_code"], json!(exit));
        assert_eq!(result["truncated"], cut);
        if cut {
            assert!(result["stdout"].as_str().unwrap().ends_with("tail"));
        }
        if command.starts_with("cat") {
            assert_eq!(result["stdout"], "same root");
        }
    }
    for workdir in [json!("missing"), json!(42), json!("sub/input.txt")] {
        assert!(tool_run_command(
            root.path(),
            &json!({"command":"true","workdir":workdir}),
            Access::Workspace,
            false
        )
        .await
        .is_err());
    }
}
#[tokio::test]
async fn offline_commands_disables_run_command_and_safety_block_returns_error() {
    let decls_online = builtin_tool_declarations(Access::Workspace, false);
    assert!(decls_online.iter().any(|d| d["name"] == "run_command"));
    let decls_offline = builtin_tool_declarations(Access::Workspace, true);
    assert!(!decls_offline.iter().any(|d| d["name"] == "run_command"));

    let workspace = tempfile::tempdir().unwrap();
    let err = tool_run_command(
        workspace.path(),
        &json!({"command": "echo hi"}),
        Access::Workspace,
        true,
    )
    .await
    .unwrap_err();
    assert!(err.contains("offline"));

    // Safety block with empty parts must emit error_during_execution instead of empty success.
    let sessions = tempfile::tempdir().unwrap();
    let app = Router::new().route(
        "/models/{model}",
        post(|| async {
            let c = json!({
                "candidates": [{
                    "finishReason": "SAFETY"
                }]
            });
            (
                [("content-type", "text/event-stream")],
                format!("data: {c}\n\n"),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let cli = CliArgs {
        model: "gemini-2.5-flash".into(),
        vendor: VendorKind::Google,
        base_url: format!("http://{addr}"),
        access: Access::ReadOnly,
        offline_commands: false,
        effort: None,
        resume: None,
        lease: None,
        sessions_dir: sessions.path().to_path_buf(),
        key_file: None,
    };
    let mut emitted = Vec::new();
    let err = run_bridge(
        cli,
        "hi".into(),
        workspace.path().to_path_buf(),
        "fixture-key".into(),
        None,
        &mut |v| {
            emitted.push(v.clone());
            Ok(())
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("SAFETY"), "{err}");
    let last = emitted.last().unwrap();
    assert_eq!(last["type"], "result");
    assert_eq!(last["subtype"], "error_during_execution");
    assert_eq!(last["is_error"], true);
    assert_eq!(last["session_id"], "");
}

#[tokio::test]
async fn a_gemini_answer_cut_at_max_tokens_says_so_on_its_result() {
    for (finish, cut) in [("MAX_TOKENS", true), ("STOP", false)] {
        let workspace = tempfile::tempdir().unwrap();
        let sessions = tempfile::tempdir().unwrap();
        let app = Router::new().route(
            "/models/{model}",
            post(move || async move {
                let c = json!({"candidates":[{"content":{"role":"model","parts":[{"text":"The first half"}]},"finishReason":finish}]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {c}\n\n"),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let cli = CliArgs {
            model: "gemini-2.5-flash".into(),
            vendor: VendorKind::Google,
            base_url: format!("http://{addr}"),
            access: Access::ReadOnly,
            offline_commands: false,
            effort: None,
            resume: None,
            lease: None,
            sessions_dir: sessions.path().to_path_buf(),
            key_file: None,
        };
        let mut emitted = Vec::new();
        run_bridge(
            cli,
            "hi".into(),
            workspace.path().to_path_buf(),
            "fixture-key".into(),
            None,
            &mut |v| {
                emitted.push(v.clone());
                Ok(())
            },
        )
        .await
        .unwrap();
        server.abort();
        // The run still succeeds with the words it got; only a cut answer carries the reason.
        let done = emitted.last().unwrap();
        assert_eq!(
            (&done["type"], &done["subtype"], &done["result"]),
            (
                &json!("result"),
                &json!("success"),
                &json!("The first half")
            ),
            "{finish}"
        );
        assert_eq!(
            done.get("stop_reason"),
            cut.then(|| json!("max_tokens")).as_ref(),
            "{finish}"
        );
    }
}

#[tokio::test]
async fn multimodal_attachments_send_inline_data_and_strip_on_session_save() {
    let workspace = tempfile::tempdir().unwrap();
    let sessions = tempfile::tempdir().unwrap();
    let att_dir = workspace.path().join(".genmubot/attachments");
    std::fs::create_dir_all(&att_dir).unwrap();
    let mut big_png = b"\x89PNG\r\n\x1a\n".to_vec();
    big_png.resize(8192, 0x5A);
    std::fs::write(att_dir.join("diagram.png"), &big_png).unwrap();
    std::fs::write(att_dir.join("report.pdf"), b"%PDF-1.7\nreport body").unwrap();

    let prompt = format!(
        "Analyze both files\n\n{}\n{}",
        crate::bridge_extras::ATTACHMENT_MARKER,
        json!([
            {"filename": "diagram.png", "path": ".genmubot/attachments/diagram.png", "size_bytes": 8192},
            {"filename": "report.pdf", "path": ".genmubot/attachments/report.pdf", "size_bytes": 20},
        ])
    );

    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let req_clone = requests.clone();
    let app = Router::new()
        .route(
            "/models/{model}",
            post(
                |State(reqs): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
                    reqs.lock().unwrap().push(body);
                    let c = json!({
                        "candidates": [{
                            "content": {
                                "role": "model",
                                "parts": [{"text": "Analyzed image and PDF."}]
                            },
                            "finishReason": "STOP"
                        }],
                        "usageMetadata": {"promptTokenCount": 40, "candidatesTokenCount": 8}
                    });
                    (
                        [("content-type", "text/event-stream")],
                        format!("data: {c}\n\n"),
                    )
                },
            ),
        )
        .with_state(req_clone);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cli = CliArgs {
        model: "gemini-2.5-pro".into(),
        vendor: VendorKind::Google,
        base_url: format!("http://{addr}"),
        access: Access::ReadOnly,
        offline_commands: false,
        effort: None,
        resume: None,
        lease: None,
        sessions_dir: sessions.path().to_path_buf(),
        key_file: None,
    };
    let mut emitted = Vec::new();
    run_bridge(
        cli,
        prompt,
        workspace.path().to_path_buf(),
        "fixture-key".into(),
        None,
        &mut |v| {
            emitted.push(v.clone());
            Ok(())
        },
    )
    .await
    .unwrap();

    let session_id = emitted[0]["session_id"].as_str().unwrap().to_owned();
    // Verify outbound Gemini request contained both inlineData parts!
    {
        let guard = requests.lock().unwrap();
        assert_eq!(guard.len(), 1);
        let parts = guard[0]["contents"][0]["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[1]["inlineData"]["mimeType"], "image/png");
        assert!(!parts[1]["inlineData"]["data"].as_str().unwrap().is_empty());
        assert_eq!(parts[2]["inlineData"]["mimeType"], "application/pdf");
        assert!(!parts[2]["inlineData"]["data"].as_str().unwrap().is_empty());
    }

    // Verify persisted session JSON stripped inlineData payloads cleanly!
    let saved_raw =
        std::fs::read_to_string(sessions.path().join(format!("{session_id}.json"))).unwrap();
    assert!(!saved_raw.contains("inlineData"));
    assert!(saved_raw.contains("[attached file: image/png]"));
    assert!(saved_raw.contains("[attached file: application/pdf]"));
    assert!(
        saved_raw.len() < 2048,
        "persisted session must stay small without base64 payloads, got {} bytes",
        saved_raw.len()
    );
}

#[tokio::test]
async fn web_tools_declarations_and_execution_respect_read_only_and_offline_commands() {
    // ReadOnly omits and rejects both fetch_url & web_search even when online.
    let decls_ro_online = builtin_tool_declarations(Access::ReadOnly, false);
    assert!(!decls_ro_online.iter().any(|d| d["name"] == "fetch_url"));
    assert!(!decls_ro_online.iter().any(|d| d["name"] == "web_search"));

    // Workspace and Full expose both fetch_url & web_search when online.
    for access in [Access::Workspace, Access::Full] {
        let decls_online = builtin_tool_declarations(access, false);
        assert!(decls_online.iter().any(|d| d["name"] == "fetch_url"));
        assert!(decls_online.iter().any(|d| d["name"] == "web_search"));
    }

    let decls_offline = builtin_tool_declarations(Access::Workspace, true);
    assert!(!decls_offline.iter().any(|d| d["name"] == "fetch_url"));
    assert!(!decls_offline.iter().any(|d| d["name"] == "web_search"));

    let workspace = tempfile::tempdir().unwrap();
    let ro_err1 = execute_builtin_tool(
        workspace.path(),
        "fetch_url",
        &json!({"url": "https://example.com"}),
        Access::ReadOnly,
        false,
    )
    .await
    .unwrap_err();
    assert!(ro_err1.contains("read_only"));

    let ro_err2 = execute_builtin_tool(
        workspace.path(),
        "web_search",
        &json!({"query": "rust"}),
        Access::ReadOnly,
        false,
    )
    .await
    .unwrap_err();
    assert!(ro_err2.contains("read_only"));

    let err1 = execute_builtin_tool(
        workspace.path(),
        "fetch_url",
        &json!({"url": "https://example.com"}),
        Access::Workspace,
        true,
    )
    .await
    .unwrap_err();
    assert!(err1.contains("offline"));

    let err2 = execute_builtin_tool(
        workspace.path(),
        "web_search",
        &json!({"query": "rust"}),
        Access::Workspace,
        true,
    )
    .await
    .unwrap_err();
    assert!(err2.contains("offline"));
}

#[tokio::test]
async fn sensitive_env_stripping_and_output_scrubbing_cover_web_search_keys() {
    for sensitive in [
        "TAVILY_API_KEY",
        "tavily_api_key",
        "Tavily_Api_Key",
        "BRAVE_API_KEY",
        "brave_api_key",
        "Brave_Api_Key",
        "GEMINI_API_KEY",
        "genmubot_secret",
    ] {
        assert!(
            is_sensitive_env_key(sensitive),
            "{sensitive} must be classified as sensitive"
        );
    }
    assert!(!is_sensitive_env_key("PATH"));
    assert!(!is_sensitive_env_key("HOME"));

    let mut cmd = if cfg!(windows) {
        let mut c = tokio::process::Command::new("cmd");
        c.args(["/C", "echo %TAVILY_API_KEY% %BRAVE_API_KEY%"]);
        c
    } else {
        let mut c = tokio::process::Command::new("sh");
        c.args([
            "-c",
            "printf '%s|%s' \"$TAVILY_API_KEY\" \"$BRAVE_API_KEY\"",
        ]);
        c
    };
    cmd.env("TAVILY_API_KEY", "tvly-leak-test-123")
        .env("BRAVE_API_KEY", "BSA-leak-test-456");
    strip_sensitive_env(&mut cmd);
    let output = cmd.output().await.unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("tvly-leak-test-123"));
    assert!(!stdout.contains("BSA-leak-test-456"));

    let secrets = vec![
        "tvly-leak-test-123".to_owned(),
        "BSA-leak-test-456".to_owned(),
    ];
    let mut payload = json!({
        "stdout": "keys: tvly-leak-test-123 and BSA-leak-test-456",
        "nested": ["ok", {"err": "BSA-leak-test-456"}]
    });
    scrub_json_value(&mut payload, &secrets);
    let serialized = payload.to_string();
    assert!(!serialized.contains("tvly-leak-test-123"));
    assert!(!serialized.contains("BSA-leak-test-456"));
    assert!(serialized.contains("[REDACTED]"));

    let scrubbed_err = scrub_error(
        "failed with tvly-leak-test-123 and BSA-leak-test-456",
        &secrets,
    );
    assert!(!scrubbed_err.contains("tvly-leak-test-123"));
    assert!(!scrubbed_err.contains("BSA-leak-test-456"));
    assert!(scrubbed_err.contains("[REDACTED]"));
}

#[test]
fn gemini_summaries_preserve_entry_order_and_ignore_thoughts() {
    let text = "x".repeat(239);
    let entries = [
        json!({"role":"model","parts":[
            {"thought":true,"text":"hidden","thoughtSignature":"signed"},
            {"text":" first "},{"text":format!("{text}🌍")},
            {"functionCall":{"name":"read"},"thought_signature":"signed"},
            {"functionCall":{"name":"read"}},{"functionCall":{"name":"edit"}}
        ]}),
        json!({"role":"user","parts":[
            {"functionResponse":{"name":"edit"}},{"text":" request "},
            {"functionResponse":{"name":"edit"}},{"functionResponse":{"name":"read"}}
        ]}),
        json!({"role":"model","parts":[{"functionCall":{"name":"last"}}]}),
        json!({"role":"user","parts":[{"text":COMPACT_STEPS_CONTINUE}]}),
    ];
    let prev = "a".repeat(8000);
    assert_eq!(summarize_gemini_tool_steps(&entries, Some(&prev)),
        format!("{COMPACT_STEP_SUMMARY_PREFIX}{prev}\n- Step: [calls: read, edit] first {text}\n- Tool results: edit, read\n- Step: [calls: last] "));
    let mut history = vec![
        json!({"role":"user","parts":[{"text":format!("{COMPACT_SUMMARY_PREFIX} prior ")}]}),
        json!({"role":"model","parts":[{"text":"Acknowledged earlier conversation context summary."}]}),
    ];
    history.extend(entries);
    assert_eq!(
        summarize_gemini_prefix(&history),
        (
            format!("{COMPACT_SUMMARY_PREFIX}prior\n- User: request"),
            format!("- Model: [calls: read, edit] first {text}🌍\n- Model: [calls: last] "),
        )
    );
}

#[test]
fn gemini_compaction_preserves_revised_plan_and_keeps_observations_out_of_user_instructions() {
    let plan = |next: &str| {
        json!({"role":"model","parts":[
            {"functionCall":{"name":"task_plan","args":{"steps":[{"text":next,"status":"in_progress"}]}}},
            {"thought":true,"functionCall":{"name":"task_plan","args":{"steps":[{"text":"hidden","status":"in_progress"}]}}}
        ]})
    };
    let result = json!({"role":"user","parts":[{"functionResponse":{"name":"read_file","response":{"receipt":"check-42"}}}]});
    let first = summarize_gemini_tool_steps(&[plan("old"), result.clone()], None);
    let summary = summarize_gemini_tool_steps(&[plan("revised"), result.clone()], Some(&first));
    assert!(summary.contains("revised") && summary.contains("check-42"));
    assert!(!summary.contains("old") && !summary.contains("hidden"));
    let (user, model) = summarize_gemini_prefix(&[
        json!({"role":"user","parts":[{"text":format!("{} preserve files","x".repeat(2000))}]}),
        plan("remaining items"),
        result,
    ]);
    assert!(user.contains("preserve files") && !user.contains("check-42"));
    assert!(model.contains("check-42") && model.contains("remaining items"));
    assert!(!user.contains("remaining items") && !model.contains("hidden"));
}

#[test]
fn tool_declarations_count_towards_compaction_before_the_next_call() {
    let mut entries = vec![
        json!({"role":"user","parts":[{"text":"first".repeat(400)}]}),
        json!({"role":"model","parts":[{"text":"answer".repeat(400)}]}),
        json!({"role":"user","parts":[{"text":"second"}]}),
        json!({"role":"model","parts":[{"text":"ok"}]}),
        json!({"role":"user","parts":[{"text":"third"}]}),
        json!({"role":"model","parts":[{"text":"ok"}]}),
        json!({"role":"user","parts":[{"text":"keep current"}]}),
    ];
    let bytes =
        crate::bridge_extras::json_entries_bytes(&[json!({"description":"tool".repeat(1000)})]);
    assert!(!compact_gemini_contents_inner(&mut entries, 3000, 0, false));
    assert!(compact_gemini_contents_inner(
        &mut entries,
        3000,
        bytes,
        false
    ));
    assert!(is_compacted_summary_entry(&entries[0]));
    assert_eq!(
        entry_first_text(entries.last().unwrap()),
        Some("keep current")
    );
}

#[test]
fn compact_gemini_contents_for_budget_pass1_and_pass2_preserve_pairing() {
    // Build a tool-calling history: 1 user prompt + 3 (model functionCall, user functionResponse)
    // pairs = 7 entries. Latest 4 entries (indices 3..7) must stay untouched by Pass 1!
    let mut contents = vec![
        json!({"role": "user", "parts": [{"text": "Investigate build failures"}]}),
        json!({"role": "model", "parts": [{"functionCall": {"name": "run_command", "args": {"command": "cargo test"}}}]}),
        json!({"role": "user", "parts": [{"functionResponse": {"name": "run_command", "response": {"stdout": "OLD-OUT-".repeat(300)}}}]}),
        json!({"role": "model", "parts": [{"functionCall": {"name": "read_file", "args": {"path": "a.rs"}}}]}),
        json!({"role": "user", "parts": [{"functionResponse": {"name": "read_file", "response": {"content": "MID-OUT-".repeat(300)}}}]}),
        json!({"role": "model", "parts": [{"functionCall": {"name": "read_file", "args": {"path": "b.rs"}}}]}),
        json!({"role": "user", "parts": [{"functionResponse": {"name": "read_file", "response": {"content": "NEW-OUT-".repeat(300)}}}]}),
    ];

    // Huge budget -> no compaction.
    assert!(!compact_gemini_contents_for_budget(&mut contents, 100_000));
    assert!(contents[2]["parts"][0]["functionResponse"]["response"]
        .get("compacted")
        .is_none());

    // Medium budget -> Pass 1 compacts index 2, keeps indices 3..7 intact, stays <= 80% so no Pass 2 fold.
    assert!(compact_gemini_contents_for_budget(&mut contents, 2_800));
    assert_eq!(contents.len(), 7);
    let old_fr = &contents[2]["parts"][0]["functionResponse"];
    assert_eq!(old_fr["name"], "run_command");
    assert_eq!(old_fr["response"]["compacted"], true);
    assert!(old_fr["response"]["original_bytes"].as_u64().unwrap() > 2000);
    assert!(!old_fr["response"]["excerpt"].as_str().unwrap().is_empty());
    // Recent entries (indices 4 & 6) are verbatim!
    assert!(contents[4]["parts"][0]["functionResponse"]["response"]
        .get("compacted")
        .is_none());
    assert!(contents[6]["parts"][0]["functionResponse"]["response"]
        .get("compacted")
        .is_none());

    // Pass 2 on multi-turn history: 4 user/model turns = 8 entries, still > 80% budget.
    let mut multi_turn = Vec::new();
    for i in 0..4 {
        multi_turn.push(
            json!({"role": "user", "parts": [{"text": format!("Turn {i}: {}", "U".repeat(1200))}]}),
        );
        multi_turn.push(json!({"role": "model", "parts": [{"text": format!("Reply {i}: {}", "M".repeat(1200))}]}));
    }
    assert!(compact_gemini_contents_for_budget(&mut multi_turn, 2_500));
    assert_eq!(
        multi_turn.len(),
        6,
        "folds first 2 turns into 1 summary pair + keeps last 2 turns (4 entries)"
    );
    assert!(multi_turn[0]["parts"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with(COMPACT_SUMMARY_PREFIX));
    // Alternating roles preserved cleanly: user, model, user, model, user, model.
    for (idx, entry) in multi_turn.iter().enumerate() {
        let expected = if idx % 2 == 0 { "user" } else { "model" };
        assert_eq!(entry["role"], expected, "role mismatch at index {idx}");
    }

    // Pass 2 on single long tool-calling turn: must preserve contents[0] intact and keep
    // functionCall/functionResponse pairs valid!
    let original_user =
        json!({"role": "user", "parts": [{"text": format!("Big task {}", "T".repeat(1500))}]});
    let mut long_tool_loop = vec![original_user.clone()];
    for i in 0..4 {
        long_tool_loop.push(json!({
            "role": "model",
            "parts": [{"functionCall": {"name": format!("tool_{i}"), "args": {"blob": "X".repeat(1200)}}}]
        }));
        long_tool_loop.push(json!({
            "role": "user",
            "parts": [{"functionResponse": {"name": format!("tool_{i}"), "response": {"out": "Y".repeat(1200)}}}]
        }));
    }
    assert!(compact_gemini_contents_for_budget(
        &mut long_tool_loop,
        2_000
    ));
    // contents[0] is preserved verbatim, followed by (model summary, user continue) and paired tool steps!
    assert_eq!(long_tool_loop[0], original_user);
    assert!(is_tool_steps_summary_entry(&long_tool_loop[1]));
    assert!(is_tool_steps_continue_entry(&long_tool_loop[2]));
    for pair in long_tool_loop[3..].chunks(2) {
        assert_eq!(pair.len(), 2);
        assert_eq!(pair[0]["role"], "model");
        assert!(pair[0]["parts"][0].get("functionCall").is_some());
        assert_eq!(pair[1]["role"], "user");
        assert!(pair[1]["parts"][0].get("functionResponse").is_some());
        assert_eq!(
            pair[0]["parts"][0]["functionCall"]["name"],
            pair[1]["parts"][0]["functionResponse"]["name"]
        );
    }
}

#[test]
fn gemini_compaction_quotes_a_failed_round_without_its_progress_hint() {
    // `hint` sorts before `stderr`, so it would fill the head of an excerpt.
    let failed = json!({
        "exit_code": 101,
        "stderr": format!("error[E0425]: cannot find value `total`\n{}", "  = note: context\n".repeat(60)),
        "stdout": "",
        "truncated": false,
    });
    let mut hinted = failed.clone();
    hinted["hint"] = json!(progress::REVISE);
    let compact = |response: &Value| {
        let mut contents = vec![json!({"role":"user","parts":[{"text":"Fix the build"}]})];
        for (name, response) in [
            ("run_command", response.clone()),
            ("read_file", json!({"content":"a"})),
            ("read_file", json!({"content":"b"})),
        ] {
            contents
                .push(json!({"role":"model","parts":[{"functionCall":{"name":name,"args":{}}}]}));
            contents.push(json!({"role":"user","parts":[{"functionResponse":{"name":name,"response":response}}]}));
        }
        // Pass 1 shrinks the oldest result, and nothing is folded.
        assert!(compact_gemini_contents_for_budget(&mut contents, 600));
        assert_eq!(contents.len(), 7);
        contents[2]["parts"][0]["functionResponse"]["response"].take()
    };
    let (plain, with_hint) = (compact(&failed), compact(&hinted));
    assert!(plain["excerpt"].as_str().unwrap().contains("error[E0425]"));
    assert_eq!(with_hint["excerpt"], plain["excerpt"]);
    assert_eq!(with_hint["original_bytes"], hinted.to_string().len());

    // A step summary quotes it the same way, but keeps a tool's own `hint`.
    let summary = |response: &Value| {
        summarize_gemini_tool_steps(
            &[
                json!({"role":"model","parts":[{"functionCall":{"name":"run_command","args":{}}}]}),
                json!({"role":"user","parts":[{"functionResponse":{"name":"run_command","response":response}}]}),
            ],
            None,
        )
    };
    assert_eq!(summary(&hinted), summary(&failed));
    assert!(summary(&json!({"hint":"Try a broader pattern."})).contains("Try a broader pattern."));
}

#[tokio::test]
async fn gemini_spawn_subagent_runs_concurrent_readonly_subagents_and_rolls_up_usage() {
    let workspace = tempfile::tempdir().unwrap();
    let sessions = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("one.txt"), "FILE_ONE_DATA").unwrap();
    std::fs::write(workspace.path().join("two.txt"), "FILE_TWO_DATA").unwrap();

    let subagent_decls: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let parent_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));

    type SubagentMockState = (Arc<Mutex<Vec<Vec<String>>>>, Arc<Mutex<Vec<Value>>>);
    let state: SubagentMockState = (subagent_decls.clone(), parent_bodies.clone());
    let app = Router::new()
        .route(
            "/models/{model}",
            post(
                |State((sub_decls, p_bodies)): State<SubagentMockState>,
                 Json(body): Json<Value>| async move {
                    let names: Vec<String> = body
                        .pointer("/tools/0/functionDeclarations")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|d| d["name"].as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default();
                    let is_subagent = !names.iter().any(|n| n == "spawn_subagent");
                    if is_subagent {
                        sub_decls.lock().unwrap().push(names);
                        let contents = body["contents"].as_array().unwrap();
                        let prompt_text = contents[0]["parts"][0]["text"].as_str().unwrap_or("");
                        if contents.len() == 1 {
                            let target = if prompt_text.contains("one.txt") {
                                "one.txt"
                            } else {
                                "two.txt"
                            };
                            let c = json!({
                                "candidates": [{
                                    "content": {
                                        "role": "model",
                                        "parts": [{
                                            "functionCall": {
                                                "name": "read_file",
                                                "args": {"path": target}
                                            }
                                        }]
                                    },
                                    "finishReason": "STOP"
                                }],
                                "usageMetadata": {"promptTokenCount": 80, "candidatesTokenCount": 12}
                            });
                            (
                                [("content-type", "text/event-stream")],
                                format!("data: {c}\n\n"),
                            )
                        } else {
                            let tool_str = contents.last().unwrap().to_string();
                            let answer = if tool_str.contains("FILE_ONE_DATA") {
                                "Subagent saw ONE (leak gem-secret-key)"
                            } else if tool_str.contains("FILE_TWO_DATA") {
                                "Subagent saw TWO"
                            } else {
                                "Unexpected"
                            };
                            let c = json!({
                                "candidates": [{
                                    "content": {
                                        "role": "model",
                                        "parts": [{"text": answer}]
                                    },
                                    "finishReason": "STOP"
                                }],
                                "usageMetadata": {"promptTokenCount": 40, "candidatesTokenCount": 8}
                            });
                            (
                                [("content-type", "text/event-stream")],
                                format!("data: {c}\n\n"),
                            )
                        }
                    } else {
                        let idx = {
                            let mut g = p_bodies.lock().unwrap();
                            let idx = g.len();
                            g.push(body);
                            idx
                        };
                        if idx == 0 {
                            let c = json!({
                                "candidates": [{
                                    "content": {
                                        "role": "model",
                                        "parts": [{
                                            "functionCall": {
                                                "name": "spawn_subagent",
                                                "args": {
                                                    "tasks": [
                                                        {"role": "Reader One", "prompt": "Read one.txt"},
                                                        {"role": "Reader Two", "prompt": "Read two.txt"}
                                                    ]
                                                }
                                            }
                                        }]
                                    },
                                    "finishReason": "STOP"
                                }],
                                "usageMetadata": {"promptTokenCount": 150, "candidatesTokenCount": 25}
                            });
                            (
                                [("content-type", "text/event-stream")],
                                format!("data: {c}\n\n"),
                            )
                        } else {
                            let c = json!({
                                "candidates": [{
                                    "content": {
                                        "role": "model",
                                        "parts": [{"text": "Parent merged ONE and TWO"}]
                                    },
                                    "finishReason": "STOP"
                                }],
                                "usageMetadata": {"promptTokenCount": 200, "candidatesTokenCount": 15}
                            });
                            (
                                [("content-type", "text/event-stream")],
                                format!("data: {c}\n\n"),
                            )
                        }
                    }
                },
            ),
        )
        .with_state(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cli = CliArgs {
        model: "gemini-2.5-pro".into(),
        vendor: VendorKind::Google,
        base_url: format!("http://{addr}"),
        access: Access::Workspace,
        offline_commands: false,
        effort: None,
        resume: None,
        lease: None,
        sessions_dir: sessions.path().to_path_buf(),
        key_file: None,
    };
    let mut emitted = Vec::new();
    run_bridge(
        cli,
        "Read both files concurrently".into(),
        workspace.path().to_path_buf(),
        "gem-secret-key".into(),
        None,
        &mut |v| {
            emitted.push(v.clone());
            Ok(())
        },
    )
    .await
    .unwrap();

    // Subagents received strictly local read-only declarations (no fetch_url/web_search/write/edit/cmd/subagent).
    {
        let decls = subagent_decls.lock().unwrap();
        assert_eq!(decls.len(), 4, "2 subagents x 2 steps = 4 requests");
        for d in decls.iter() {
            assert!(d.iter().any(|n| n == "read_file"));
            assert!(d.iter().any(|n| n == "list_files"));
            assert!(d.iter().any(|n| n == "grep_search"));
            assert!(!d.iter().any(|n| n == "fetch_url"));
            assert!(!d.iter().any(|n| n == "web_search"));
            assert!(!d.iter().any(|n| n == "spawn_subagent"));
            assert!(!d.iter().any(|n| n == "write_file"));
            assert!(!d.iter().any(|n| n == "edit_file"));
            assert!(!d.iter().any(|n| n == "run_command"));
        }
    }

    // Parent's second request received aggregated subagent report with API key scrubbed.
    {
        let bodies = parent_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2);
        let report = bodies[1]["contents"][2]["parts"][0]["functionResponse"]["response"]["report"]
            .as_str()
            .unwrap();
        assert!(report.contains("### Subagent 1 (Reader One) [ok]"));
        assert!(report.contains("Subagent saw ONE (leak [REDACTED])"));
        assert!(!report.contains("gem-secret-key"));
        assert!(report.contains("### Subagent 2 (Reader Two) [ok]"));
        assert!(report.contains("Subagent saw TWO"));
    }

    // Verify silent subagent streaming & exact usage rollup!
    let deltas: String = emitted
        .iter()
        .filter_map(|e| e.pointer("/event/delta/text").and_then(Value::as_str))
        .collect();
    assert_eq!(deltas, "Parent merged ONE and TWO");

    let final_ev = emitted.last().unwrap();
    assert_eq!(final_ev["type"], "result");
    assert_eq!(final_ev["result"], "Parent merged ONE and TWO");
    // Parent: (150 + 200 = 350 in, 25 + 15 = 40 out)
    // Subagent 1: (80 + 40 = 120 in, 12 + 8 = 20 out)
    // Subagent 2: (80 + 40 = 120 in, 12 + 8 = 20 out)
    // Total: 590 input, 80 output!
    assert_eq!(final_ev["usage"]["input_tokens"], 590);
    assert_eq!(final_ev["usage"]["output_tokens"], 80);

    // ReadOnly subagent declarations omit fetch_url/web_search/spawn_subagent, and execution rejects web tools.
    let sub_ro_decls = builtin_tool_declarations_with_options(Access::ReadOnly, false, 1);
    let sub_ro_names: Vec<&str> = sub_ro_decls
        .iter()
        .filter_map(|d| d["name"].as_str())
        .collect();
    assert_eq!(sub_ro_names, vec!["read_file", "list_files", "grep_search"]);
    assert!(execute_builtin_tool(
        workspace.path(),
        "fetch_url",
        &json!({"url": "https://example.com"}),
        Access::ReadOnly,
        false,
    )
    .await
    .unwrap_err()
    .contains("read_only"));
    assert!(execute_builtin_tool(
        workspace.path(),
        "web_search",
        &json!({"query": "rust"}),
        Access::ReadOnly,
        false,
    )
    .await
    .unwrap_err()
    .contains("read_only"));
}

#[test]
fn gemini_pass2_preserves_contents_zero_across_repeated_compactions_and_handles_split_idx_2() {
    // 1. Single-turn loop with system instructions + goal + inline attachment in contents[0].
    // Across 6 repeated rounds of adding tool steps and compacting, contents[0] MUST survive
    // bit-for-bit untouched, and immediate re-compaction without new steps must be a no-op!
    let original_root = json!({
        "role": "user",
        "parts": [
            {"text": format!("SYSTEM_INSTRUCTIONS: Always verify tests.\nGOAL: Refactor module X.\n{}", "P".repeat(1200))},
            {"inlineData": {"mimeType": "image/png", "data": "iVBORw0KGgoAAAANSUhEUg=="}}
        ]
    });
    let mut contents = vec![original_root.clone()];
    for i in 0..3 {
        contents.push(json!({
            "role": "model",
            "parts": [{"functionCall": {"name": format!("step_{i}"), "args": {"blob": "A".repeat(1000)}}}]
        }));
        contents.push(json!({
            "role": "user",
            "parts": [{"functionResponse": {"name": format!("step_{i}"), "response": {"out": "B".repeat(1000)}}}]
        }));
    }

    for round in 3..9 {
        contents.push(json!({
            "role": "model",
            "parts": [{"functionCall": {"name": format!("step_{round}"), "args": {"blob": "A".repeat(1000)}}}]
        }));
        contents.push(json!({
            "role": "user",
            "parts": [{"functionResponse": {"name": format!("step_{round}"), "response": {"out": "B".repeat(1000)}}}]
        }));
        assert!(
            compact_gemini_contents_for_budget(&mut contents, 1_500),
            "round {round} should compact"
        );
        assert_eq!(
            contents[0], original_root,
            "contents[0] must remain untouched after round {round}"
        );
        assert!(is_tool_steps_summary_entry(&contents[1]));
        assert!(is_tool_steps_continue_entry(&contents[2]));
        // Strict role alternation and paired functionCall/functionResponse.
        for (idx, entry) in contents.iter().enumerate() {
            let expected = if idx % 2 == 0 { "user" } else { "model" };
            assert_eq!(entry["role"], expected, "role mismatch at idx {idx}");
        }
        for pair in contents[3..].chunks(2) {
            assert_eq!(pair.len(), 2);
            assert_eq!(
                pair[0]["parts"][0]["functionCall"]["name"],
                pair[1]["parts"][0]["functionResponse"]["name"]
            );
        }
        // Immediate second call with no new steps must NOT self-compact!
        let snapshot = contents.clone();
        assert!(
            !compact_gemini_contents_for_budget(&mut contents, 1_500),
            "immediate re-compaction must not self-compact on round {round}"
        );
        assert_eq!(contents, snapshot);
    }

    // 2. split_idx == 2 edge case: Turn 1 is already compacted (or tiny), Turn 2 is a huge tool loop.
    // Pass 2 must NOT re-truncate Turn 1 and must cleanly fall through to folding middle tool steps
    // inside Turn 2 while keeping Turn 2's initial user prompt untouched!
    let compacted_turn1_user = json!({
        "role": "user",
        "parts": [{"text": format!("{COMPACT_SUMMARY_PREFIX}- User: earlier work\n{}", "E".repeat(450))}]
    });
    let compacted_turn1_model = json!({
        "role": "model",
        "parts": [{"text": "- Model: earlier summary"}]
    });
    let turn2_prompt = json!({
        "role": "user",
        "parts": [{"text": "Turn 2 active goal: inspect all crates and fix bug #42"}]
    });
    let mut two_turn = vec![
        compacted_turn1_user.clone(),
        compacted_turn1_model.clone(),
        turn2_prompt.clone(),
    ];
    for i in 0..4 {
        two_turn.push(json!({
            "role": "model",
            "parts": [{"functionCall": {"name": format!("t2_tool_{i}"), "args": {"blob": "Z".repeat(1200)}}}]
        }));
        two_turn.push(json!({
            "role": "user",
            "parts": [{"functionResponse": {"name": format!("t2_tool_{i}"), "response": {"out": "W".repeat(1200)}}}]
        }));
    }
    assert!(compact_gemini_contents_for_budget(&mut two_turn, 2_000));
    assert_eq!(
        two_turn[0], compacted_turn1_user,
        "Turn 1 summary must not be re-truncated"
    );
    assert_eq!(two_turn[1], compacted_turn1_model);
    assert_eq!(
        two_turn[2], turn2_prompt,
        "Turn 2 initial prompt must stay intact"
    );
    assert!(is_tool_steps_summary_entry(&two_turn[3]));
    assert!(is_tool_steps_continue_entry(&two_turn[4]));
    assert_eq!(two_turn.len(), 9);
    // Immediate re-run must be a no-op (no deadlock, no self-compaction).
    let snap2 = two_turn.clone();
    assert!(!compact_gemini_contents_for_budget(&mut two_turn, 2_000));
    assert_eq!(two_turn, snap2);
}

#[tokio::test]
async fn gemini_scrub_redacts_bearer_and_ya29_and_vertex_subagents_share_cached_token() {
    // Generic Bearer & ya29. redaction works even with empty secrets list.
    let s = scrub_multiline(
        "hdr: Bearer tok-abc123, oauth: ya29.a0AfH6SMB_secret_val, lower: bearer xyz-999",
        &[],
    );
    assert!(!s.contains("tok-abc123"), "Bearer token leaked: {s}");
    assert!(
        !s.contains("ya29.a0AfH6SMB_secret_val"),
        "ya29 token leaked: {s}"
    );
    assert!(!s.contains("xyz-999"), "lowercase bearer leaked: {s}");
    assert!(s.contains("Bearer [REDACTED]"));

    let mut val = json!({"out": "leaked ya29.secret_json_tok and Bearer json_bearer_tok"});
    scrub_json_value(&mut val, &[]);
    let dumped = val.to_string();
    assert!(!dumped.contains("ya29.secret_json_tok"));
    assert!(!dumped.contains("json_bearer_tok"));

    // Vertex SA end-to-end: 2 concurrent subagents share the parent's cached OAuth2 token
    // (1 token exchange total!) AND subagent output echoing the minted token is scrubbed.
    let workspace = tempfile::tempdir().unwrap();
    let sessions = tempfile::tempdir().unwrap();
    let token_hits: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let parent_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));

    type VertexSubState = (Arc<Mutex<usize>>, Arc<Mutex<Vec<Value>>>);
    let state: VertexSubState = (token_hits.clone(), parent_bodies.clone());
    let app = Router::new()
        .route(
            "/token",
            post(|State((hits, _)): State<VertexSubState>| async move {
                *hits.lock().unwrap() += 1;
                Json(json!({
                    "access_token": "ya29.vertex-minted-secret-token",
                    "expires_in": 3600,
                    "token_type": "Bearer"
                }))
            }),
        )
        .route(
            "/projects/{proj}/locations/{loc}/publishers/google/models/{model}",
            post(
                |State((_, p_bodies)): State<VertexSubState>, Json(body): Json<Value>| async move {
                    let names: Vec<String> = body
                        .pointer("/tools/0/functionDeclarations")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|d| d["name"].as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default();
                    let is_subagent = !names.iter().any(|n| n == "spawn_subagent");
                    if is_subagent {
                        let c = json!({
                            "candidates": [{
                                "content": {
                                    "role": "model",
                                    "parts": [{"text": "Report with ya29.vertex-minted-secret-token and Bearer another-tok"}]
                                },
                                "finishReason": "STOP"
                            }],
                            "usageMetadata": {"promptTokenCount": 30, "candidatesTokenCount": 5}
                        });
                        (
                            [("content-type", "text/event-stream")],
                            format!("data: {c}\n\n"),
                        )
                    } else {
                        let idx = {
                            let mut g = p_bodies.lock().unwrap();
                            let i = g.len();
                            g.push(body);
                            i
                        };
                        if idx == 0 {
                            let c = json!({
                                "candidates": [{
                                    "content": {
                                        "role": "model",
                                        "parts": [{
                                            "functionCall": {
                                                "name": "spawn_subagent",
                                                "args": {
                                                    "tasks": [
                                                        {"role": "SubA", "prompt": "Check A"},
                                                        {"role": "SubB", "prompt": "Check B"}
                                                    ]
                                                }
                                            }
                                        }]
                                    },
                                    "finishReason": "STOP"
                                }],
                                "usageMetadata": {"promptTokenCount": 50, "candidatesTokenCount": 10}
                            });
                            (
                                [("content-type", "text/event-stream")],
                                format!("data: {c}\n\n"),
                            )
                        } else {
                            let c = json!({
                                "candidates": [{
                                    "content": {
                                        "role": "model",
                                        "parts": [{"text": "Done"}]
                                    },
                                    "finishReason": "STOP"
                                }],
                                "usageMetadata": {"promptTokenCount": 60, "candidatesTokenCount": 4}
                            });
                            (
                                [("content-type", "text/event-stream")],
                                format!("data: {c}\n\n"),
                            )
                        }
                    }
                },
            ),
        )
        .with_state(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let sa_json = json!({
        "type": "service_account",
        "project_id": "demo-proj",
        "client_email": "bot@demo-proj.iam.gserviceaccount.com",
        "private_key": TEST_RSA_PKCS8_PEM,
        "token_uri": format!("http://{addr}/token"),
        "location": "global"
    })
    .to_string();

    let cli = CliArgs {
        model: "gemini-2.5-pro".into(),
        vendor: VendorKind::Vertex,
        base_url: format!("http://{addr}"),
        access: Access::Workspace,
        offline_commands: false,
        effort: None,
        resume: None,
        lease: None,
        sessions_dir: sessions.path().to_path_buf(),
        key_file: None,
    };
    let mut emitted = Vec::new();
    run_bridge(
        cli,
        "Run vertex subagents".into(),
        workspace.path().to_path_buf(),
        sa_json,
        None,
        &mut |v| {
            emitted.push(v.clone());
            Ok(())
        },
    )
    .await
    .unwrap();

    assert_eq!(
        *token_hits.lock().unwrap(),
        1,
        "parent and all concurrent subagents must share one cached OAuth2 token exchange"
    );
    let bodies = parent_bodies.lock().unwrap();
    let report = bodies[1]["contents"][2]["parts"][0]["functionResponse"]["response"]["report"]
        .as_str()
        .unwrap();
    assert!(!report.contains("ya29.vertex-minted-secret-token"));
    assert!(!report.contains("another-tok"));
    assert!(report.contains("[REDACTED]"));
}

#[tokio::test]
async fn gemini_subagent_caps_usage_on_error_and_reactive_400_compaction() {
    let workspace = tempfile::tempdir().unwrap();
    let sessions = tempfile::tempdir().unwrap();

    // Part A: Per-turn cap (max 1 per turn), per-run cap (max 4 calls), and usage emitted on
    // late HTTP 429 error_during_execution!
    let parent_step: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let sub_calls: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let last_parent_body: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));

    type CapState = (
        Arc<Mutex<usize>>,
        Arc<Mutex<usize>>,
        Arc<Mutex<Option<Value>>>,
    );
    let state: CapState = (
        parent_step.clone(),
        sub_calls.clone(),
        last_parent_body.clone(),
    );
    let app = Router::new()
        .route(
            "/models/{model}",
            post(
                |State((p_step, s_calls, last_body)): State<CapState>,
                 Json(body): Json<Value>| async move {
                    let names: Vec<String> = body
                        .pointer("/tools/0/functionDeclarations")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|d| d["name"].as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default();
                    if !names.iter().any(|n| n == "spawn_subagent") {
                        *s_calls.lock().unwrap() += 1;
                        let c = json!({
                            "candidates": [{"content": {"role": "model", "parts": [{"text": "sub ok"}]}, "finishReason": "STOP"}],
                            "usageMetadata": {"promptTokenCount": 25, "candidatesTokenCount": 5}
                        });
                        return axum::response::IntoResponse::into_response((
                            axum::http::StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            format!("data: {c}\n\n"),
                        ));
                    }
                    *last_body.lock().unwrap() = Some(body);
                    let step = {
                        let mut g = p_step.lock().unwrap();
                        let s = *g;
                        *g += 1;
                        s
                    };
                    match step {
                        0 => {
                            // Emit TWO spawn_subagent calls in the same assistant turn!
                            let c = json!({
                                "candidates": [{"content": {"role": "model", "parts": [
                                    {"functionCall": {"name": "spawn_subagent", "args": {"prompt": "task 1"}}},
                                    {"functionCall": {"name": "spawn_subagent", "args": {"prompt": "task 2"}}}
                                ]}, "finishReason": "STOP"}],
                                "usageMetadata": {"promptTokenCount": 100, "candidatesTokenCount": 10}
                            });
                            axum::response::IntoResponse::into_response((
                                axum::http::StatusCode::OK,
                                [("content-type", "text/event-stream")],
                                format!("data: {c}\n\n"),
                            ))
                        }
                        1..=4 => {
                            // 3 more calls (total 4) succeed; step 4 is the 5th call -> rejected by per-run cap!
                            let c = json!({
                                "candidates": [{"content": {"role": "model", "parts": [
                                    {"functionCall": {"name": "spawn_subagent", "args": {"prompt": format!("turn {step}")}}}
                                ]}, "finishReason": "STOP"}],
                                "usageMetadata": {"promptTokenCount": 50, "candidatesTokenCount": 5}
                            });
                            axum::response::IntoResponse::into_response((
                                axum::http::StatusCode::OK,
                                [("content-type", "text/event-stream")],
                                format!("data: {c}\n\n"),
                            ))
                        }
                        _ => axum::response::IntoResponse::into_response((
                            axum::http::StatusCode::TOO_MANY_REQUESTS,
                            Json(json!({"error": {"message": "rate limit hit"}})),
                        )),
                    }
                },
            ),
        )
        .with_state(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cli = CliArgs {
        model: "gemini-2.5-pro".into(),
        vendor: VendorKind::Google,
        base_url: format!("http://{addr}"),
        access: Access::Workspace,
        offline_commands: false,
        effort: None,
        resume: None,
        lease: None,
        sessions_dir: sessions.path().to_path_buf(),
        key_file: None,
    };
    let mut emitted = Vec::new();
    let err = run_bridge(
        cli,
        "Test caps".into(),
        workspace.path().to_path_buf(),
        "AIzaSyTestCapsKey999".into(),
        None,
        &mut |v| {
            emitted.push(v.clone());
            Ok(())
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("429"));
    // Exactly 4 subagent executions occurred (2nd call in turn 0 and 5th call in turn 4 blocked).
    assert_eq!(*sub_calls.lock().unwrap(), 4);
    let last_req = last_parent_body.lock().unwrap().clone().unwrap();
    let contents_str = last_req["contents"].to_string();
    assert!(contents_str.contains("Combine independent research tasks"));
    assert!(contents_str.contains("Per-run spawn_subagent limit reached"));

    // error_during_execution MUST include accumulated usage (parent + 4 subagents)!
    let final_ev = emitted.last().unwrap();
    assert_eq!(final_ev["subtype"], "error_during_execution");
    // Parent: 100 + 4*50 = 300 in, 10 + 4*5 = 30 out
    // 4 Subagents: 4*25 = 100 in, 4*5 = 20 out -> total 400 in, 50 out!
    assert_eq!(final_ev["usage"]["input_tokens"], 400);
    assert_eq!(final_ev["usage"]["output_tokens"], 50);

    // Part B: Reactive HTTP 400 context-length triggers emergency compaction ONCE and retries.
    std::fs::write(workspace.path().join("big.txt"), "B".repeat(4000)).unwrap();
    let reactive_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let app2 = Router::new()
        .route(
            "/models/{model}",
            post(
                |State(bodies): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
                    let idx = {
                        let mut g = bodies.lock().unwrap();
                        let i = g.len();
                        g.push(body);
                        i
                    };
                    match idx {
                        0 | 1 => {
                            let c = json!({
                                "candidates": [{"content": {"role": "model", "parts": [
                                    {"functionCall": {"name": "read_file", "args": {"path": "big.txt"}}}
                                ]}, "finishReason": "STOP"}],
                                "usageMetadata": {"promptTokenCount": 40, "candidatesTokenCount": 5}
                            });
                            axum::response::IntoResponse::into_response((
                                axum::http::StatusCode::OK,
                                [("content-type", "text/event-stream")],
                                format!("data: {c}\n\n"),
                            ))
                        }
                        2 => axum::response::IntoResponse::into_response((
                            axum::http::StatusCode::BAD_REQUEST,
                            Json(json!({"error": {"message": "The input token count (1050000) exceeds the maximum number of tokens allowed"}})),
                        )),
                        _ => {
                            let c = json!({
                                "candidates": [{"content": {"role": "model", "parts": [{"text": "Recovered after 400"}]}, "finishReason": "STOP"}],
                                "usageMetadata": {"promptTokenCount": 30, "candidatesTokenCount": 5}
                            });
                            axum::response::IntoResponse::into_response((
                                axum::http::StatusCode::OK,
                                [("content-type", "text/event-stream")],
                                format!("data: {c}\n\n"),
                            ))
                        }
                    }
                },
            ),
        )
        .with_state(reactive_bodies.clone());

    let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener2, app2).await;
    });

    let cli2 = CliArgs {
        model: "gemini-2.5-pro".into(),
        vendor: VendorKind::Google,
        base_url: format!("http://{addr2}"),
        access: Access::Workspace,
        offline_commands: false,
        effort: None,
        resume: None,
        lease: None,
        sessions_dir: sessions.path().to_path_buf(),
        key_file: None,
    };
    let mut emitted2 = Vec::new();
    run_bridge(
        cli2,
        "KEEP_THIS_GOAL_INTACT".into(),
        workspace.path().to_path_buf(),
        "AIzaSyTestCapsKey999".into(),
        None,
        &mut |v| {
            emitted2.push(v.clone());
            Ok(())
        },
    )
    .await
    .unwrap();

    let reqs = reactive_bodies.lock().unwrap();
    assert_eq!(
        reqs.len(),
        4,
        "step 0, step 1, 400 attempt, compacted retry"
    );
    assert!(reqs[3].to_string().len() < reqs[2].to_string().len());
    assert_eq!(
        reqs[3]["contents"][0]["parts"][0]["text"],
        "KEEP_THIS_GOAL_INTACT"
    );
    assert_eq!(emitted2.last().unwrap()["result"], "Recovered after 400");
}

#[test]
fn gemini_only_overwrites_a_version_read_by_this_job() {
    let ws = tempfile::tempdir().unwrap();
    let files = crate::bridge_extras::FileVersions::default();
    let request = json!({"path":"notes.txt","content":"base"});
    tool_write_file(ws.path(), &request, Access::Workspace, &files).unwrap();
    let path = ws.path().join("notes.txt");
    std::fs::write(&path, "peer").unwrap();
    assert!(tool_write_file(ws.path(), &request, Access::Workspace, &files).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "peer");
    read_versioned(ws.path(), &request, Access::Workspace, &files).unwrap();
    tool_write_file(ws.path(), &request, Access::Workspace, &files).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "base");
    std::fs::remove_file(&path).unwrap();
    assert!(tool_write_file(ws.path(), &request, Access::Workspace, &files).is_err());
    assert!(read_versioned(ws.path(), &request, Access::Workspace, &files).is_err());
    tool_write_file(ws.path(), &request, Access::Workspace, &files).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "base");
}
#[test]
fn read_file_extracts_office_and_pdf_documents_with_line_slicing() {
    let ws = tempfile::tempdir().unwrap();
    let docx = crate::bridge_extras::build_test_zip(&[(
        "word/document.xml",
        br#"<w:document><w:body><w:p><w:r><w:t>Alpha Line</w:t></w:r></w:p><w:p><w:r><w:t>Beta Line</w:t></w:r></w:p></w:body></w:document>"#,
        true,
    )]);
    let xlsx = crate::bridge_extras::build_test_zip(&[
        (
            "xl/workbook.xml",
            br#"<workbook><sheets><sheet name="Q2" sheetId="1"/></sheets></workbook>"#,
            true,
        ),
        (
            "xl/worksheets/sheet1.xml",
            br#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Total</t></is></c><c r="B1"><v>77</v></c></row></sheetData></worksheet>"#,
            true,
        ),
    ]);
    let pptx = crate::bridge_extras::build_test_zip(&[(
        "ppt/slides/slide1.xml",
        br#"<p:sld><a:p><a:r><a:t>Gemini Slide</a:t></a:r></a:p></p:sld>"#,
        true,
    )]);
    let pdf = crate::bridge_extras::build_test_pdf(b"BT (Gemini PDF) Tj ET", true);

    std::fs::write(ws.path().join("doc.docx"), docx).unwrap();
    std::fs::write(ws.path().join("sheet.xlsx"), xlsx).unwrap();
    std::fs::write(ws.path().join("deck.pptx"), pptx).unwrap();
    std::fs::write(ws.path().join("memo.pdf"), pdf).unwrap();
    std::fs::write(ws.path().join("plain.txt"), "plain line").unwrap();

    let docx_val =
        tool_read_file(ws.path(), &json!({"path": "doc.docx"}), Access::ReadOnly).unwrap();
    assert_eq!(docx_val["total_lines"], 2);
    assert!(docx_val["content"]
        .as_str()
        .unwrap()
        .contains("1: Alpha Line\n2: Beta Line"));

    let docx_sliced = tool_read_file(
        ws.path(),
        &json!({"path": "doc.docx", "offset": 2, "limit": 1}),
        Access::ReadOnly,
    )
    .unwrap();
    assert_eq!(
        docx_sliced["content"].as_str().unwrap().trim(),
        "2: Beta Line"
    );

    let xlsx_val =
        tool_read_file(ws.path(), &json!({"path": "sheet.xlsx"}), Access::ReadOnly).unwrap();
    assert!(xlsx_val["content"].as_str().unwrap().contains("## Q2"));
    assert!(xlsx_val["content"].as_str().unwrap().contains("Total\t77"));

    let pptx_val =
        tool_read_file(ws.path(), &json!({"path": "deck.pptx"}), Access::ReadOnly).unwrap();
    assert!(pptx_val["content"].as_str().unwrap().contains("## Slide 1"));
    assert!(pptx_val["content"]
        .as_str()
        .unwrap()
        .contains("Gemini Slide"));

    let pdf_val =
        tool_read_file(ws.path(), &json!({"path": "memo.pdf"}), Access::ReadOnly).unwrap();
    assert!(pdf_val["content"].as_str().unwrap().contains("Gemini PDF"));

    let plain_val =
        tool_read_file(ws.path(), &json!({"path": "plain.txt"}), Access::ReadOnly).unwrap();
    assert_eq!(
        plain_val["content"].as_str().unwrap().trim(),
        "1: plain line"
    );
}

#[tokio::test]
async fn gemini_user_notes_keep_their_role_and_lazy_tool_packs_activate_on_demand() {
    let workspace = tempfile::tempdir().unwrap();
    let sessions = tempfile::tempdir().unwrap();
    let lease_file = workspace.path().join("lease.json");

    let mcp_tools = json!([
        {"name": "ask_user", "description": "Ask user"},
        {"name": "task_plan", "description": "Track steps"},
        {"name": "deliver", "description": "Custom fixture tool"},
        {"name": "island_save", "description": "Save widget"},
        {"name": "island_list", "description": "List widgets"},
        {"name": "computer_screenshot", "description": "Screenshot"},
        {"name": "computer_click", "description": "Click"},
        {"name": "browser_navigate", "description": "Open URL"},
        {"name": "browser_click", "description": "Click web"},
        {"name": "company_invoice", "description": "Invoice"},
        {"name": "routine_create", "description": "Routine"},
        {"name": "space_write", "description": "Write space"}
    ]);
    let exec: crate::tool_proxy::Executor =
        Arc::new(|name, _| Box::pin(async move { Ok(json!({"tool": name})) }));
    let _lease = crate::tool_proxy::ToolLease::start(mcp_tools, exec, Some(lease_file.clone()))
        .await
        .unwrap();

    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = seen.clone();
    let app = Router::new().route(
        "/models/{model}",
        post(move |Json(body): Json<Value>| {
            let mut guard = seen_clone.lock().unwrap();
            let idx = guard.len();
            guard.push(body);
            async move {
                let c = if idx == 0 {
                    json!({
                        "candidates": [{
                            "content": {
                                "role": "model",
                                "parts": [{
                                    "functionCall": {
                                        "name": "activate_tools",
                                        "args": {"groups": ["browser"]}
                                    }
                                }]
                            },
                            "finishReason": "STOP"
                        }],
                        "usageMetadata": {"promptTokenCount": 20, "candidatesTokenCount": 5}
                    })
                } else {
                    json!({
                        "candidates": [{
                            "content": {
                                "role": "model",
                                "parts": [{"text": "All set"}]
                            },
                            "finishReason": "STOP"
                        }],
                        "usageMetadata": {"promptTokenCount": 25, "candidatesTokenCount": 3}
                    })
                };
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {c}\n\n"),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let prompt = "（用户看金额用USD）\n\n你好";
    let cli = CliArgs {
        model: "gemini-2.5-pro".into(),
        vendor: VendorKind::Google,
        base_url: format!("http://{addr}"),
        access: Access::Workspace,
        offline_commands: true,
        effort: None,
        resume: None,
        lease: Some(lease_file),
        sessions_dir: sessions.path().to_path_buf(),
        key_file: None,
    };
    let mut emitted = Vec::new();
    run_bridge(
        cli,
        prompt.into(),
        workspace.path().to_path_buf(),
        "gem-key".into(),
        None,
        &mut |v| {
            emitted.push(v.clone());
            Ok(())
        },
    )
    .await
    .unwrap();
    srv.abort();

    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    let sys_text = reqs[0]["systemInstruction"]["parts"][0]["text"]
        .as_str()
        .unwrap();
    assert!(sys_text.contains("You are a helpful AI assistant running inside Genmubot."));
    for req in reqs.iter() {
        assert!(!req["systemInstruction"].to_string().contains("USD"));
        assert_eq!(req["contents"][0]["role"], "user");
        assert_eq!(req["contents"][0]["parts"][0]["text"], prompt);
    }
    // Short greeting inferred "low" -> thinkingBudget 1024 on Gemini 2.5 Pro!
    assert_eq!(
        reqs[0]["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        1024
    );

    let decls0: Vec<&str> = reqs[0]["tools"][0]["functionDeclarations"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["name"].as_str())
        .collect();
    assert!(decls0.contains(&"deliver") && decls0.contains(&"activate_tools"));
    assert!(!decls0.contains(&"browser_navigate") && !decls0.contains(&"island_save"));

    let decls1: Vec<&str> = reqs[1]["tools"][0]["functionDeclarations"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["name"].as_str())
        .collect();
    assert!(decls1.contains(&"browser_navigate") && decls1.contains(&"browser_click"));

    // Official Google scout model mapping & compaction budget cap checks.
    assert_eq!(resolve_compaction_budget_tokens(1_000_000), 64_000);
    assert_eq!(
        subagent_scout_model_gemini(
            VendorKind::Google,
            DEFAULT_GOOGLE_BASE_URL,
            "gemini-2.5-pro"
        )
        .as_deref(),
        Some("gemini-2.5-flash")
    );
    assert!(subagent_scout_model_gemini(
        VendorKind::Vertex,
        DEFAULT_VERTEX_BASE_URL,
        "gemini-2.5-pro"
    )
    .is_none());
}

#[test]
fn gemini_alternating_role_normalization_handles_follow_up_and_checkpoint_resume() {
    let dir = tempfile::tempdir().unwrap();
    // Simulate record_tool_step followed immediately by try_follow_up pushing a user entry.
    let history_with_follow_up = vec![
        json!({"role": "user", "parts": [{"text": "check status"}]}),
        json!({"role": "model", "parts": [{"functionCall": {"name": "read_file", "args": {"path": "a.txt"}}}]}),
        json!({"role": "user", "parts": [{"functionResponse": {"name": "read_file", "response": {"ok": true}}}]}),
        json!({"role": "user", "parts": [{"text": "also check b.txt"}]}),
    ];
    let body = build_request_body(
        "sys",
        &history_with_follow_up,
        &[],
        "gemini-2.5-pro",
        None,
        None,
    );
    let wire = body["contents"].as_array().unwrap();
    assert_eq!(wire.len(), 5);
    let roles: Vec<&str> = wire.iter().map(|e| e["role"].as_str().unwrap()).collect();
    assert_eq!(roles, vec!["user", "model", "user", "model", "user"]);
    assert_eq!(wire[3]["parts"][0]["text"], SYNTHETIC_MODEL_BRIDGE);
    assert_eq!(wire[4]["parts"][0]["text"], "also check b.txt");

    // Saving a session with adjacent user turns normalizes on load_session.
    save_session(dir.path(), "follow", &history_with_follow_up).unwrap();
    let loaded = load_session(dir.path(), "follow").unwrap();
    let loaded_roles: Vec<&str> = loaded.iter().map(|e| e["role"].as_str().unwrap()).collect();
    assert_eq!(loaded_roles, vec!["user", "model", "user", "model", "user"]);

    // Checkpointed tool step on disk followed by --resume pushing a new user prompt.
    let checkpointed = vec![
        json!({"role": "user", "parts": [{"text": "start"}]}),
        json!({"role": "model", "parts": [{"functionCall": {"name": "read_file", "args": {"path": "a.txt"}}}]}),
        json!({"role": "user", "parts": [{"functionResponse": {"name": "read_file", "response": {"ok": true}}}]}),
    ];
    save_session(dir.path(), "resume-tool", &checkpointed).unwrap();
    let mut resumed = load_session(dir.path(), "resume-tool").unwrap();
    resumed.push(json!({"role": "user", "parts": [{"text": "continue"}]}));
    let resumed_body = build_request_body("sys", &resumed, &[], "gemini-2.5-pro", None, None);
    let resumed_roles: Vec<&str> = resumed_body["contents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        resumed_roles,
        vec!["user", "model", "user", "model", "user"]
    );
}

#[test]
fn rejected_thinking_unwraps_gemini_array_error_payload() {
    let wrapped = json!([{
        "error": {
            "code": 400,
            "status": "INVALID_ARGUMENT",
            "message": "Invalid JSON payload received. Unknown name \"thinkingConfig\" at generationConfig."
        }
    }])
    .to_string();
    assert!(rejected_thinking(&wrapped));
}

#[tokio::test]
async fn premature_clean_eof_with_intermediate_usage_metadata_returns_interrupted_error() {
    use axum::{routing::post, Router};

    let workspace = tempfile::tempdir().unwrap();
    let sessions = tempfile::tempdir().unwrap();
    let app = Router::new().fallback(post(|| async {
        // Mid-stream chunk with partial text and usageMetadata, but no finishReason and no [DONE].
        let chunk = json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [{"text": "partial answer"}]
                }
            }],
            "usageMetadata": {"promptTokenCount": 12, "candidatesTokenCount": 4}
        });
        (
            [("content-type", "text/event-stream")],
            format!("data: {chunk}\n\n"),
        )
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cli = CliArgs {
        model: "gemini-2.5-pro".into(),
        vendor: VendorKind::Google,
        base_url: format!("http://{addr}"),
        access: Access::ReadOnly,
        offline_commands: true,
        effort: None,
        resume: None,
        lease: None,
        sessions_dir: sessions.path().to_path_buf(),
        key_file: None,
    };
    let mut emitted = Vec::new();
    let err = run_bridge(
        cli,
        "hi".into(),
        workspace.path().to_path_buf(),
        "gem-key".into(),
        None,
        &mut |v| {
            emitted.push(v.clone());
            Ok(())
        },
    )
    .await
    .unwrap_err();
    srv.abort();
    assert!(
        err.contains("incomplete model stream"),
        "expected incomplete stream error, got: {err}"
    );
}
