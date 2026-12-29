use super::*;
use crate::bridge_extras::LaunchEnvelope;
use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
    Json, Router,
};
use proptest::prelude::*;
use std::sync::{Arc, Mutex};

#[test]
fn anthropic_messages_normalizes_only_trailing_version_segments() {
    for (path, expected_root) in [
        ("/v1/v1", ""),
        ("/v1/v1/v1/messages///", ""),
        ("/gateway/v1/v1/messages", "/gateway"),
        ("/v1/tenant/v1/v1/", "/v1/tenant"),
        ("/v10", "/v10"),
        ("/custom/v10/v1/messages", "/custom/v10"),
        ("/custom/messages", "/custom/messages"),
    ] {
        let base = format!("https://a0.com{path}");
        let root = format!("https://a0.com{expected_root}");
        assert_eq!(anthropic_root(&base), root);
        let built = anthropic_messages_url(&base);
        assert_eq!(built, format!("{root}/v1/messages"));
        assert_eq!(anthropic_messages_url(&built), built);
    }
}

proptest! {
    #[test]
    fn anthropic_messages_url_never_doubles_v1_and_handles_slashes(
        host in "[a-z][a-z0-9-]{1,12}\\.(com|ai|cn)",
        prefix in prop::option::of("[a-z0-9_-]{1,10}"),
        suffix in prop_oneof![
            Just(""),
            Just("/"),
            Just("///"),
            Just("/v1"),
            Just("/v1/"),
            Just("/v1/messages"),
            Just("/v1/messages/"),
        ]
    ) {
        let base = match prefix {
            Some(p) => format!("https://{host}/{p}{suffix}"),
            None => format!("https://{host}{suffix}"),
        };
        let built = anthropic_messages_url(&base);
        prop_assert!(built.ends_with("/v1/messages"), "built={built} from base={base}");
        prop_assert!(!built.contains("/v1/v1"), "doubled v1 in built={built}");
        prop_assert!(!built.ends_with("//v1/messages"), "double slash in built={built}");
        prop_assert_eq!(anthropic_messages_url(&built), built);
    }

    #[test]
    fn openai_chat_url_never_doubles_v1_or_completions(
        host in "[a-z][a-z0-9-]{1,12}\\.(com|ai|io)",
        suffix in prop_oneof![
            Just(""),
            Just("/"),
            Just("///"),
            Just("/v1"),
            Just("/v1/"),
            Just("/v1/chat/completions"),
            Just("/v1/chat/completions/"),
            Just("/custom/v2"),
            Just("/custom/v2/"),
            Just("/custom/v2/chat/completions"),
        ]
    ) {
        let base = format!("https://{host}{suffix}");
        let built = openai_chat_url(&base);
        prop_assert!(built.ends_with("/chat/completions"), "built={built} from base={base}");
        prop_assert!(!built.contains("/v1/v1"), "doubled v1 in built={built}");
        prop_assert!(!built.contains("/chat/completions/chat/completions"), "doubled suffix in built={built}");
        prop_assert_eq!(openai_chat_url(&built), built);
    }

    #[test]
    fn resolve_tool_path_never_escapes_workspace_for_restricted_modes(
        input in prop_oneof![
            "[.]{2}([/\\\\][a-z0-9_.-]{1,8}){1,5}",
            "[/\\\\](etc|tmp|var|Users|Windows)([/\\\\][a-z0-9_.-]{1,8}){0,3}",
            "[A-Za-z]:[/\\\\][a-z0-9_.-]{1,8}",
            "[a-z0-9_-]{1,6}([/\\\\][.]{2}){2,5}[/\\\\][a-z0-9_-]{1,6}",
            "[a-z0-9_-]{1,6}([/\\\\][a-z0-9_.-]{1,6}){0,4}",
        ],
        read_only in any::<bool>()
    ) {
        let ws = tempfile::tempdir().unwrap();
        let root = ws.path().canonicalize().unwrap();
        let access = if read_only { Access::ReadOnly } else { Access::Workspace };
        if let Ok(resolved) = resolve_tool_path(ws.path(), &input, access, true) {
            prop_assert!(
                resolved.starts_with(&root),
                "escaped workspace: input={input:?} resolved={resolved:?} root={root:?}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn resolve_tool_path_blocks_escaping_and_dangling_symlinks() {
    use std::os::unix::fs::symlink;

    let ws = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "top-secret").unwrap();
    symlink(outside.path(), ws.path().join("escape_dir")).unwrap();
    symlink(
        outside.path().join("secret.txt"),
        ws.path().join("escape_file"),
    )
    .unwrap();
    symlink(
        outside.path().join("does_not_exist.txt"),
        ws.path().join("dangling"),
    )
    .unwrap();
    std::fs::create_dir(ws.path().join("real")).unwrap();
    std::fs::write(ws.path().join("real/ok.txt"), "hello").unwrap();
    symlink(ws.path().join("real"), ws.path().join("ok_link")).unwrap();

    for access in [Access::ReadOnly, Access::Workspace] {
        assert!(resolve_tool_path(ws.path(), "escape_dir/secret.txt", access, true).is_err());
        assert!(resolve_tool_path(ws.path(), "escape_file", access, true).is_err());
        assert!(resolve_tool_path(ws.path(), "dangling", access, true).is_err());
        assert!(resolve_tool_path(ws.path(), "../secret.txt", access, true).is_err());
        assert!(resolve_tool_path(ws.path(), r"..\..\etc\passwd", access, true).is_err());
        assert!(resolve_tool_path(ws.path(), "/etc/passwd", access, true).is_err());
        let ok = resolve_tool_path(ws.path(), "ok_link/ok.txt", access, true).unwrap();
        assert!(ok.starts_with(ws.path().canonicalize().unwrap()));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn full_access_file_tools_work_through_links_and_parent_folders() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("ws");
    let other = dir.path().join("other");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("a.txt"), "needle").unwrap();
    std::os::unix::fs::symlink(&other, workspace.join("link")).unwrap();
    std::os::unix::fs::symlink(other.join("a.txt"), workspace.join("file")).unwrap();
    let ctx = ToolContext::init(
        workspace,
        Access::Full,
        true,
        false,
        String::new(),
        None,
        None,
    )
    .await;
    for path in ["../other/a.txt", "link/a.txt", "file"] {
        for (tool, input) in [
            ("read_file", json!({"path":path})),
            ("grep_search", json!({"path":path,"pattern":"needle"})),
            (
                "edit_file",
                json!({"path":path,"old_string":"needle","new_string":"needle"}),
            ),
            ("write_file", json!({"path":path,"content":"needle"})),
        ] {
            let (reply, failed) = ctx.execute(tool, &input).await;
            assert!(!failed, "{tool} {path}: {reply}");
            assert!(!reply.contains("No matches"), "{tool} {path}: {reply}");
        }
    }
    let input = json!({"path":"link","pattern":"needle"});
    assert!(ctx.execute("grep_search", &input).await.0.contains("a.txt"));
    let input = json!({"path":"link/new/b.txt","content":"new"});
    let (reply, failed) = ctx.execute("write_file", &input).await;
    assert!(!failed, "{reply}");
    assert_eq!(
        std::fs::read_to_string(other.join("new/b.txt")).unwrap(),
        "new"
    );
}

#[test]
fn sse_decoder_preserves_multibyte_utf8_split_across_chunks() {
    let full = "event: content_block_delta\ndata: {\"text\":\"你好世界🚀\"}\n\n";
    let bytes = full.as_bytes();
    let mut dec = SseDecoder::default();
    let mut out = Vec::new();
    for chunk in bytes.chunks(3) {
        out.extend(dec.push_chunk(chunk).unwrap());
    }
    out.extend(dec.finish().unwrap());
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].event, "content_block_delta");
    assert_eq!(out[0].data, "{\"text\":\"你好世界🚀\"}");
}

#[test]
fn parallel_read_prefix_never_crosses_an_ordered_call() {
    let names = [
        Some("read_file"),
        Some("grep_search"),
        Some("list_files"),
        Some("edit_file"),
        Some("run_command"),
        None,
    ];
    for code in 0..6usize.pow(6) {
        let calls: [_; 6] = std::array::from_fn(|i| names[code / 6usize.pow(i as u32) % 6]);
        let batch = crate::bridge_extras::independent_reads(&calls, |name| *name);
        let expected = calls
            .iter()
            .position(|name| !names[..3].contains(name))
            .unwrap_or(6)
            .min(crate::bridge_extras::PARALLEL_READ_BATCH_LIMIT);
        assert_eq!(batch.len(), expected);
    }

    // Web reads and read-only MCP lookups batch up to 6 concurrent calls, stopping at any write.
    let mixed = [
        Some("web_search"),
        Some("fetch_url"),
        Some("space_read"),
        Some("chat_search"),
        Some("read_file"),
        Some("island_list"),
        Some("list_files"),
    ];
    assert_eq!(
        crate::bridge_extras::independent_reads(&mixed, |name| *name).len(),
        6
    );
    let with_write = [
        Some("web_search"),
        Some("space_read"),
        Some("space_write"),
        Some("read_file"),
    ];
    assert_eq!(
        crate::bridge_extras::independent_reads(&with_write, |name| *name).len(),
        2
    );
}

#[tokio::test]
async fn workspace_reads_edits_and_commands_share_one_root_and_detect_intervening_writes() {
    let ws = tempfile::tempdir().unwrap();
    let here = ws.path().canonicalize().unwrap();
    let path = here.join("sample.txt");
    let rw = ToolContext::init(
        here,
        Access::Workspace,
        false,
        false,
        String::new(),
        None,
        None,
    )
    .await;
    let read = json!({"path":"sample.txt"});
    let write = json!({"path":"sample.txt","content":"new"});
    let edit = json!({"path":"sample.txt","old_string":"old","new_string":"new"});
    std::fs::write(&path, "old-1").unwrap();
    assert!(rw.execute("write_file", &write).await.1);
    assert!(rw.execute("read_file", &read).await.0.contains("old-1"));
    #[cfg(unix)]
    assert!(
        !rw.execute(
            "run_command",
            &json!({"command":"printf old-2 > sample.txt"})
        )
        .await
        .1
    );
    #[cfg(not(unix))]
    std::fs::write(&path, "old-2").unwrap();
    for (name, args) in [("write_file", &write), ("edit_file", &edit)] {
        let (reason, failed) = rw.execute(name, args).await;
        assert!(failed && reason.contains("changed"), "{reason}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old-2");
    }
    assert!(rw.execute("read_file", &read).await.0.contains("old-2"));
    assert!(!rw.execute("edit_file", &edit).await.1);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "new-2");
    assert!(!rw.execute("write_file", &write).await.1);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
    std::fs::remove_file(&path).unwrap();
    assert!(rw.execute("write_file", &write).await.1);
    assert!(!path.exists());
    // A new read proves absence. A file created in the meantime still wins.
    assert!(rw.execute("read_file", &read).await.1);
    std::fs::write(&path, "peer").unwrap();
    assert!(rw.execute("write_file", &write).await.1);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "peer");
    std::fs::remove_file(&path).unwrap();
    assert!(rw.execute("read_file", &read).await.1);
    assert!(!rw.execute("write_file", &write).await.1);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
}
#[tokio::test]
#[cfg(unix)]
async fn a_short_wait_returns_the_same_command_once_and_stop_does_not_restart_it() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ToolContext::init(
        dir.path().to_owned(),
        Access::Workspace,
        false,
        false,
        String::new(),
        None,
        None,
    )
    .await;
    let start = json!({"command":"printf x >> count; sleep 0.15; printf final","yield_ms":1});
    let info: Value = serde_json::from_str(&ctx.tool_run_command(&start).await.unwrap()).unwrap();
    assert_eq!(info["status"], "running");
    let wait = json!({"job_id":info["job_id"]});
    let mixed = json!({"job_id":info["job_id"],"command":"printf y >> count"});
    assert!(ctx.tool_run_command(&mixed).await.is_err());
    assert_eq!(ctx.tool_run_command(&wait).await.unwrap(), "final");
    assert!(ctx.tool_run_command(&wait).await.is_err());
    assert_eq!(std::fs::read(dir.path().join("count")).unwrap(), b"x");
    let mut active = Vec::new();
    for _ in 0..crate::fleet::background::LIMIT {
        let info: Value = serde_json::from_str(
            &ctx.tool_run_command(&json!({"command":"sleep 30","yield_ms":1}))
                .await
                .unwrap(),
        )
        .unwrap();
        active.push(info["job_id"].clone());
    }
    assert!(ctx.tool_run_command(&start).await.is_err());
    for id in active {
        let cancel = json!({"job_id":id,"cancel":true});
        assert!(ctx
            .tool_run_command(&cancel)
            .await
            .unwrap()
            .contains("cancelled"));
        assert!(ctx.tool_run_command(&cancel).await.is_err());
    }
    assert_eq!(
        ctx.tool_run_command(&json!({"command":"printf done"}))
            .await
            .unwrap(),
        "done"
    );
}
#[tokio::test]
async fn ordered_calls_keep_ids_and_errors_across_reads_writes_and_resume() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let app = Router::new().fallback(post(move |Json(body): Json<Value>| {
        let mut log = seen.lock().unwrap();
        log.push(body);
        let first = log.len() == 1;
        async move {
            let delta = if first {
                let calls: Vec<_> = [
                    ("write_file", json!({"path":"a","content":"before"})),
                    ("read_file", json!({"path":"a"})),
                    ("list_files", json!({})),
                    ("read_file", json!({"path":"a","limit":0})),
                    ("unavailable", json!({})),
                    (
                        "edit_file",
                        json!({"path":"a","old_string":"before","new_string":"after"}),
                    ),
                    ("grep_search", json!({"pattern":"after"})),
                    ("read_file", json!({"path":"a"})),
                ]
                .iter()
                .enumerate()
                .map(|(i, (name, args))| {
                    json!({
                        "index":i,"id":format!("call{i}"),"type":"function",
                        "function":{"name":name,"arguments":args.to_string()}
                    })
                })
                .collect();
                json!({"tool_calls":calls})
            } else {
                json!({"content":"done"})
            };
            let data = json!({"choices":[{"delta":delta}]});
            (
                [("content-type", "text/event-stream")],
                format!("data: {data}\n\ndata: [DONE]\n\n"),
            )
        }
    }));
    let (base_url, server) = spawn_mock_server(app).await;
    let dir = tempfile::tempdir().unwrap();
    let sessions = tempfile::tempdir().unwrap();
    let mut cfg = Config {
        protocol: Protocol::OpenAi,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url,
        model: "fixture".into(),
        access: Access::Workspace,
        offline_commands: true,
        no_builtin_tools: false,
        effort: None,
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: Some(sessions.path().to_owned()),
        blocked_loopback_ports: Vec::new(),
    };
    for prompt in ["start", "continue"] {
        let mut out = Vec::new();
        execute_run(&cfg, dir.path(), prompt, "fixture", None, &mut out)
            .await
            .unwrap();
        let result: Value =
            serde_json::from_str(std::str::from_utf8(&out).unwrap().lines().last().unwrap())
                .unwrap();
        cfg.resume = Some(result["session_id"].as_str().unwrap().to_owned());
    }
    server.abort();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a")).unwrap(),
        "after"
    );
    let log = requests.lock().unwrap();
    assert_eq!(log.len(), 3);
    for body in &log[1..] {
        let tools: Vec<_> = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "tool")
            .collect();
        assert_eq!(tools.len(), 8);
        for (i, tool) in tools.iter().enumerate() {
            assert_eq!(tool["tool_call_id"], format!("call{i}"));
        }
        for (i, expected) in [
            (1, "before"),
            (3, "limit"),
            (4, "unavailable"),
            (6, "after"),
            (7, "after"),
        ] {
            assert!(
                tools[i]["content"].as_str().unwrap().contains(expected),
                "{:?}",
                tools[i]
            );
        }
    }
}

#[tokio::test]
async fn argument_errors_identify_the_field_and_excess_without_aborting_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file");
    std::fs::write(&path, "hello").unwrap();
    let ctx = ToolContext::init(
        dir.path().to_owned(),
        Access::ReadOnly,
        true,
        false,
        String::new(),
        None,
        None,
    )
    .await;
    for value in [
        Value::Null,
        json!(0),
        json!(-1),
        json!("2"),
        json!(1.5),
        json!(false),
    ] {
        for key in ["offset", "limit"] {
            let (error, failed) = ctx
                .execute("read_file", &json!({"path":"file",key:value}))
                .await;
            assert!(failed && error.contains(key), "{error}");
        }
    }
    for n in [11u64, 12, 999, u64::MAX] {
        let (error, failed) = ctx.execute("list_files", &json!({"max_depth":n})).await;
        assert!(
            failed && error.contains("max_depth") && error.contains(&(n - 10).to_string()),
            "{error}"
        );
    }
    for name in ["file", "absent"] {
        assert!(ctx.execute("list_files", &json!({"path":name})).await.1);
    }
    assert!(crate::bridge_extras::read_file_bounded(&path, 2, "2 byte")
        .unwrap_err()
        .contains("by 3 bytes"));
    assert!(!ctx.execute("read_file", &json!({"path":"file"})).await.1);
}

pub(crate) async fn spawn_mock_server(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), handle)
}

#[tokio::test]
async fn anthropic_e2e_thinking_tools_mcp_resume_400_fallback_and_scrubbed_error() {
    #[derive(Default)]
    struct MockState {
        requests: Vec<Value>,
        headers: Vec<(Option<String>, Option<String>)>,
    }
    let state = Arc::new(Mutex::new(MockState::default()));

    let handler = {
        let state = state.clone();
        move |headers: HeaderMap, Json(body): Json<Value>| {
            let state = state.clone();
            async move {
                let mut st = state.lock().unwrap();
                let call_idx = st.requests.len();
                st.requests.push(body.clone());
                st.headers.push((
                    headers
                        .get("x-api-key")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned),
                    headers
                        .get("anthropic-version")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned),
                ));
                drop(st);

                match call_idx {
                        // Call 0: reject `thinking` with HTTP 400 to test automatic retry.
                        0 => {
                            assert!(body.get("thinking").is_some());
                            (
                                StatusCode::BAD_REQUEST,
                                Json(json!({"error":{"message":"thinking is not supported"}})),
                            )
                                .into_response()
                        }
                        // Call 1 (retry without thinking): return thinking+signature, text, workspace tool_use + MCP tool_use.
                        1 => {
                            assert!(body.get("thinking").is_none());
                            let sse = concat!(
                                "event: message_start\n",
                                "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":100,\"cache_read_input_tokens\":20,\"cache_creation_input_tokens\":10}}}\n\n",
                                "event: content_block_start\n",
                                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
                                "event: content_block_delta\n",
                                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"Planning...\"}}\n\n",
                                "event: content_block_delta\n",
                                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig_abc123\"}}\n\n",
                                "event: content_block_stop\n",
                                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                                "event: content_block_start\n",
                                "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"write_file\",\"input\":{}}}\n\n",
                                "event: content_block_delta\n",
                                "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"note.txt\\\",\\\"content\\\":\\\"hello\\\"}\"}}\n\n",
                                "event: content_block_stop\n",
                                "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
                                "event: content_block_start\n",
                                "data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_2\",\"name\":\"echo\",\"input\":{}}}\n\n",
                                "event: content_block_delta\n",
                                "data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"msg\\\":\\\"ping\\\"}\"}}\n\n",
                                "event: content_block_stop\n",
                                "data: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
                                "event: message_delta\n",
                                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":40}}\n\n",
                                "event: message_stop\n",
                                "data: {\"type\":\"message_stop\"}\n\n",
                            );
                            (
                                StatusCode::OK,
                                [("content-type", "text/event-stream")],
                                Body::from(sse),
                            )
                                .into_response()
                        }
                        // Call 2: after tools execute, return final text.
                        2 => {
                            let sse = concat!(
                                "event: message_start\n",
                                "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":150,\"cache_read_input_tokens\":5,\"cache_creation_input_tokens\":0}}}\n\n",
                                "event: content_block_start\n",
                                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                                "event: content_block_delta\n",
                                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"All done!\"}}\n\n",
                                "event: content_block_stop\n",
                                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                                "event: message_delta\n",
                                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":25}}\n\n",
                                "event: message_stop\n",
                                "data: {\"type\":\"message_stop\"}\n\n",
                            );
                            (
                                StatusCode::OK,
                                [("content-type", "text/event-stream")],
                                Body::from(sse),
                            )
                                .into_response()
                        }
                        // Call 3 (resumed turn): verify prior history including thinking signature was replayed.
                        3 => {
                            let sse = concat!(
                                "event: message_start\n",
                                "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":50,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0}}}\n\n",
                                "event: content_block_start\n",
                                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                                "event: content_block_delta\n",
                                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Resumed ok\"}}\n\n",
                                "event: content_block_stop\n",
                                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                                "event: message_delta\n",
                                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":10}}\n\n",
                                "event: message_stop\n",
                                "data: {\"type\":\"message_stop\"}\n\n",
                            );
                            (
                                StatusCode::OK,
                                [("content-type", "text/event-stream")],
                                Body::from(sse),
                            )
                                .into_response()
                        }
                        // Call 4: HTTP 401 echoing secret key — must be scrubbed!
                        _ => (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"error":{"message":"invalid x-api-key sk-ant-super-secret-999"}})),
                        )
                            .into_response(),
                    }
            }
        }
    };

    let app = Router::new().route("/v1/messages", post(handler));
    let (base_url, server_handle) = spawn_mock_server(app).await;

    let ws = tempfile::tempdir().unwrap();
    let sessions_dir = tempfile::tempdir().unwrap();
    let lease_file = ws.path().join("lease.json");
    let _lease = crate::tool_proxy::fixture_lease(Some(lease_file.clone())).await;

    let api_key = "sk-ant-super-secret-999";
    let config = Config {
        protocol: Protocol::Anthropic,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url: base_url.clone(),
        model: "claude-sonnet-test".into(),
        access: Access::Workspace,
        offline_commands: false,
        no_builtin_tools: false,
        effort: Some("high".into()),
        speed: None,
        resume: None,
        lease: Some(lease_file.clone()),
        sessions_dir: Some(sessions_dir.path().to_path_buf()),
        blocked_loopback_ports: Vec::new(),
    };

    let mut out = Vec::new();
    execute_run(
        &config,
        ws.path(),
        "Create note and echo",
        api_key,
        None,
        &mut out,
    )
    .await
    .unwrap();

    assert_eq!(
        std::fs::read_to_string(ws.path().join("note.txt")).unwrap(),
        "hello"
    );

    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let session_id = lines[0]["session_id"].as_str().unwrap().to_owned();
    let final_ev = lines.last().unwrap();
    assert_eq!(final_ev["type"], "result");
    assert_eq!(final_ev["subtype"], "success");
    assert_eq!(final_ev["result"], "All done!");
    assert_eq!(final_ev["usage"]["input_tokens"], 250);
    assert_eq!(final_ev["usage"]["output_tokens"], 65);
    assert_eq!(final_ev["usage"]["cache_read_input_tokens"], 25);
    assert_eq!(final_ev["usage"]["cache_creation_input_tokens"], 10);
    assert_eq!(final_ev["usage"]["api_bridge"], true);
    // The thinking step and the answer each type under their own id.
    let merged = merge_as_the_chat_does(&lines);
    let ids: Vec<&str> = merged.iter().map(|reply| reply.id.as_str()).collect();
    assert_eq!(ids, ["api-1", "api-2"]);
    assert!(merged.iter().all(|reply| reply.streamed == reply.kept));
    assert_eq!(merged[1].kept, BTreeMap::from([(0, "All done!".into())]));

    // Verify session file exists with 0o600 permissions on Unix.
    let session_path = sessions_dir.path().join(format!("{session_id}.json"));
    assert!(session_path.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&session_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Turn 2: resume the saved session.
    let resume_cfg = Config {
        effort: None,
        speed: None,
        resume: Some(session_id.clone()),
        ..config.clone()
    };
    let mut out2 = Vec::new();
    execute_run(
        &resume_cfg,
        ws.path(),
        "Follow up",
        api_key,
        None,
        &mut out2,
    )
    .await
    .unwrap();
    let lines2: Vec<Value> = String::from_utf8(out2)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines2.last().unwrap()["result"], "Resumed ok");

    // Verify Call 3 received previous turn's thinking signature and MCP echo result!
    {
        let st = state.lock().unwrap();
        assert_eq!(
            st.headers[0],
            (Some(api_key.into()), Some(ANTHROPIC_VERSION.into()))
        );
        let req3 = &st.requests[3];
        let req3_str = req3.to_string();
        assert!(
            req3_str.contains("sig_abc123"),
            "thinking signature must be preserved"
        );
        assert!(
            req3_str.contains("ping"),
            "MCP echo result must be in history"
        );
        assert!(req3_str.contains("Follow up"));
    }

    // Turn 3: 401 error scrubs API key from stdout result and returned Err.
    let mut out3 = Vec::new();
    let err = execute_run(
        &resume_cfg,
        ws.path(),
        "Trigger 401",
        api_key,
        None,
        &mut out3,
    )
    .await
    .unwrap_err();
    assert!(err.starts_with("API Error: 401 "));
    assert!(!err.contains(api_key));
    let out3_str = String::from_utf8(out3).unwrap();
    assert!(!out3_str.contains(api_key));
    assert!(out3_str.contains("[REDACTED]"));

    server_handle.abort();
}

#[tokio::test]
async fn openai_e2e_reasoning_incremental_tools_usage_400_fallback_and_scrubbed_error() {
    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let auth_headers: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));

    let handler = {
        let requests = requests.clone();
        let auth_headers = auth_headers.clone();
        move |headers: HeaderMap, Json(body): Json<Value>| {
            let requests = requests.clone();
            let auth_headers = auth_headers.clone();
            async move {
                let call_idx = {
                    let mut r = requests.lock().unwrap();
                    let idx = r.len();
                    r.push(body.clone());
                    idx
                };
                auth_headers.lock().unwrap().push(
                    headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned),
                );
                match call_idx {
                        // Call 0: 400 rejecting reasoning_effort.
                        0 => {
                            assert!(body.get("reasoning_effort").is_some());
                            assert!(body.get("stream_options").is_some());
                            (
                                StatusCode::BAD_REQUEST,
                                Json(json!({"error":{"message":"unsupported parameter: reasoning_effort"}})),
                            )
                                .into_response()
                        }
                        // Call 1: retry drops reasoning_effort while PRESERVING stream_options!
                        1 => {
                            assert!(body.get("reasoning_effort").is_none());
                            assert_eq!(body["stream_options"]["include_usage"], true);
                            let sse = concat!(
                                "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Let me check \"}}]}\n\n",
                                "data: {\"choices\":[{\"delta\":{\"reasoning\":\"the file.\"}}]}\n\n",
                                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
                                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"hello.txt\\\"}\"}}]}}]}\n\n",
                                "data: {\"usage\":{\"prompt_tokens\":80,\"completion_tokens\":30,\"prompt_tokens_details\":{\"cached_tokens\":20}}}\n\n",
                                "data: [DONE]\n\n",
                            );
                            (
                                StatusCode::OK,
                                [("content-type", "text/event-stream")],
                                Body::from(sse),
                            )
                                .into_response()
                        }
                        // Call 2: final answer after read_file tool result.
                        2 => {
                            let sse = concat!(
                                "data: {\"choices\":[{\"delta\":{\"content\":\"File says: \"}}]}\n\n",
                                "data: {\"choices\":[{\"delta\":{\"content\":\"world\"}}]}\n\n",
                                "data: {\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":15,\"prompt_tokens_details\":{\"cached_tokens\":0}}}\n\n",
                                "data: [DONE]\n\n",
                            );
                            (
                                StatusCode::OK,
                                [("content-type", "text/event-stream")],
                                Body::from(sse),
                            )
                                .into_response()
                        }
                        // Call 3: 401 with leaked bearer token.
                        _ => (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"error":{"message":"Authentication failed for Bearer sk-openai-secret-777"}})),
                        )
                            .into_response(),
                    }
            }
        }
    };

    let app = Router::new().route("/v1/chat/completions", post(handler));
    let (base_url, server_handle) = spawn_mock_server(app).await;

    let ws = tempfile::tempdir().unwrap();
    std::fs::write(ws.path().join("hello.txt"), "world").unwrap();

    let api_key = "sk-openai-secret-777";
    let config = Config {
        protocol: Protocol::OpenAi,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url: format!("{base_url}/v1"),
        model: "gpt-test".into(),
        access: Access::ReadOnly,
        offline_commands: false,
        no_builtin_tools: false,
        effort: Some("xhigh".into()),
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };

    let mut out = Vec::new();
    execute_run(
        &config,
        ws.path(),
        "Read hello.txt",
        api_key,
        None,
        &mut out,
    )
    .await
    .unwrap();

    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let final_ev = lines.last().unwrap();
    assert_eq!(final_ev["type"], "result");
    assert_eq!(final_ev["subtype"], "success");
    assert_eq!(final_ev["result"], "File says: world");
    // Call 1: prompt=80, cached=20 => input=60, cache_read=20, output=30
    // Call 2: prompt=120, cached=0 => input=120, cache_read=0, output=15
    assert_eq!(final_ev["usage"]["input_tokens"], 180);
    assert_eq!(final_ev["usage"]["cache_read_input_tokens"], 20);
    assert_eq!(final_ev["usage"]["output_tokens"], 45);
    assert_eq!(final_ev["usage"]["api_bridge"], true);
    // The reasoning step and the answer each type under their own id.
    let merged = merge_as_the_chat_does(&lines);
    let ids: Vec<&str> = merged.iter().map(|reply| reply.id.as_str()).collect();
    assert_eq!(ids, ["api-1", "api-2"]);
    assert!(merged.iter().all(|reply| reply.streamed == reply.kept));
    assert_eq!(
        merged[1].kept,
        BTreeMap::from([(0, "File says: world".into())])
    );

    // Verify read_only mode did not expose write tools.
    {
        let reqs = requests.lock().unwrap();
        let tool_names: Vec<&str> = reqs[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.pointer("/function/name").and_then(Value::as_str))
            .collect();
        assert!(tool_names.contains(&"read_file"));
        assert!(!tool_names.contains(&"write_file"));
        assert!(!tool_names.contains(&"run_command"));
        assert!(!tool_names.contains(&"fetch_url"));
        assert!(!tool_names.contains(&"web_search"));
        // The first request keeps the exact choice. Only a rejection may drop it.
        assert_eq!(reqs[0]["reasoning_effort"], "xhigh");
        // Verify tool result reached Call 2.
        assert!(reqs[2]["messages"].to_string().contains("world"));
        assert_eq!(
            auth_headers.lock().unwrap()[0].as_deref(),
            Some("Bearer sk-openai-secret-777")
        );
    }

    // Verify 401 scrubs credential.
    let mut out_err = Vec::new();
    let err = execute_run(
        &Config {
            effort: None,
            speed: None,
            ..config
        },
        ws.path(),
        "Trigger 401",
        api_key,
        None,
        &mut out_err,
    )
    .await
    .unwrap_err();
    assert!(err.starts_with("API Error: 401 "));
    assert!(!err.contains(api_key));
    assert!(!String::from_utf8(out_err).unwrap().contains(api_key));

    server_handle.abort();
}

#[tokio::test]
async fn builtin_workspace_tools_respect_access_and_scrub_secrets() {
    let ws = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(ws.path().join(".git")).unwrap();
    std::fs::write(ws.path().join(".git/config"), "hidden-git-data").unwrap();
    std::fs::write(
        ws.path().join("sample.txt"),
        "line1\nline2 target\nline3 target\nline4\n",
    )
    .unwrap();

    let ro = ToolContext::init(
        ws.path().to_path_buf(),
        Access::ReadOnly,
        false,
        false,
        "sk-secret-env".into(),
        None,
        None,
    )
    .await;
    // Read-only allows read_file, list_files, grep_search and denies write/edit/run_command.
    let (sliced, err) = ro
        .execute(
            "read_file",
            &json!({"path":"sample.txt","offset":2,"limit":2}),
        )
        .await;
    assert!(!err);
    assert!(sliced.contains("2: line2 target"));
    assert!(sliced.contains("3: line3 target"));
    assert!(!sliced.contains("line1"));

    let (listed, err) = ro.execute("list_files", &json!({})).await;
    assert!(!err);
    assert!(listed.contains("sample.txt"));
    assert!(!listed.contains(".git"));

    let (grepped, err) = ro
        .execute(
            "grep_search",
            &json!({"pattern":"TARGET","case_insensitive":true}),
        )
        .await;
    assert!(!err);
    assert!(grepped.contains("sample.txt:2:"));
    assert!(grepped.contains("sample.txt:3:"));
    assert!(!grepped.contains("hidden-git-data"));

    let (_, write_err) = ro
        .execute("write_file", &json!({"path":"a.txt","content":"x"}))
        .await;
    assert!(write_err);
    let (_, edit_err) = ro
        .execute(
            "edit_file",
            &json!({"path":"sample.txt","old_string":"line1","new_string":"L1"}),
        )
        .await;
    assert!(edit_err);
    let (_, cmd_err) = ro
        .execute("run_command", &json!({"command":"echo hi"}))
        .await;
    assert!(cmd_err);

    // Workspace mode supports edit_file (unique vs replace_all) and run_command.
    let rw = ToolContext::init(
        ws.path().to_path_buf(),
        Access::Workspace,
        false,
        false,
        "sk-secret-env".into(),
        None,
        None,
    )
    .await;
    let (_, dup_err) = rw
        .execute(
            "edit_file",
            &json!({"path":"sample.txt","old_string":"target","new_string":"hit"}),
        )
        .await;
    assert!(dup_err, "non-unique edit without replace_all must error");
    let (_, ok_edit_err) = rw
            .execute(
                "edit_file",
                &json!({"path":"sample.txt","old_string":"target","new_string":"hit","replace_all":true}),
            )
            .await;
    assert!(!ok_edit_err);
    assert!(std::fs::read_to_string(ws.path().join("sample.txt"))
        .unwrap()
        .contains("line2 hit\nline3 hit"));

    let (cmd_out, cmd_err) = rw
        .execute("run_command", &json!({"command":"echo sk-secret-env ok"}))
        .await;
    assert!(!cmd_err);
    assert!(cmd_out.contains("[REDACTED]"));
    assert!(!cmd_out.contains("sk-secret-env"));
}

#[tokio::test]
async fn invalid_or_missing_resume_never_starts_an_empty_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prior.json");
    for state in [
        None,
        Some(""),
        Some("!"),
        Some(r#"{"version":1,"turns":[]}"#),
        Some(r#"{"version":2,"turns":[{"user":"old","steps":[]}]}"#),
    ] {
        if let Some(contents) = state {
            std::fs::write(&path, contents).unwrap();
        }
        let config = Config {
            protocol: Protocol::OpenAi,
            fallback_protocols: Vec::new(),
            gemini_vendor: None,
            base_url: "http://127.0.0.1:1/v1".into(),
            model: "fixture".into(),
            access: Access::ReadOnly,
            offline_commands: true,
            no_builtin_tools: true,
            effort: None,
            speed: None,
            resume: Some("prior".into()),
            lease: None,
            sessions_dir: Some(dir.path().to_owned()),
            blocked_loopback_ports: Vec::new(),
        };
        let mut out = Vec::new();
        let err = execute_run(&config, dir.path(), "new", "", None, &mut out)
            .await
            .unwrap_err();
        assert!(err.contains("session history"), "{state:?}: {err}");
        assert!(out.is_empty());
        assert_eq!(std::fs::read_to_string(&path).ok().as_deref(), state);
    }
}

#[tokio::test]
async fn replay_of_an_interrupted_step_keeps_results_and_never_replays_tools() {
    // The second answer breaks off, or ends in a mid-stream overload or server fault.
    for (protocol, cut) in [
        (Protocol::OpenAi, ""),
        (Protocol::Anthropic, ""),
        (Protocol::Responses, ""),
        (
            Protocol::OpenAi,
            "data: {\"error\":{\"type\":\"server_error\",\"message\":\"The server had an error\"}}\n\n",
        ),
        (
            Protocol::Anthropic,
            "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n",
        ),
        (
            Protocol::Responses,
            "data: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\"error\":{\"code\":\"server_error\",\"message\":\"The server had an error\"}}}\n\n",
        ),
    ] {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let received = requests.clone();
        let app = Router::new().fallback(post(move |Json(body): Json<Value>| {
            let mut seen = received.lock().unwrap();
            seen.push(body);
            let n = seen.len();
            async move {
                let sse = match (protocol, n) {
                    (Protocol::Responses, 1) => concat!(
                        "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[",
                        "{\"type\":\"reasoning\",\"id\":\"rs_one\",\"summary\":[],\"encrypted_content\":\"opaque-state\"},",
                        "{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"one\",\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"note\\\"}\"}],",
                        "\"usage\":{\"input_tokens\":10,\"input_tokens_details\":{\"cached_tokens\":4},\"output_tokens\":2}}}\n\n"),
                    (Protocol::Responses, 2) => concat!(
                        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n",
                        "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"call_id\":\"lost\",\"name\":\"read_file\"}}\n\n"),
                    (Protocol::Responses, _) => "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"full\"}]}]}}\n\n",
                    (Protocol::OpenAi, 1) => "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"one\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"note\\\"}\"}}]}}]}\n\ndata: [DONE]\n\n",
                    (Protocol::OpenAi, 2) => "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
                    (Protocol::OpenAi, _) => "data: {\"choices\":[{\"delta\":{\"content\":\"full\"},\"finish_reason\":\"stop\"}]}\n\n",
                    (Protocol::Anthropic, 1) => "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"one\",\"name\":\"read_file\",\"input\":{\"path\":\"note\"}}}\n\ndata: {\"type\":\"message_stop\"}\n\n",
                    (Protocol::Anthropic, 2) => "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n",
                    (Protocol::Anthropic, _) => "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"full\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n",
                    (Protocol::Gemini, _) => unreachable!(),
                };
                let sse = if n == 2 { format!("{sse}{cut}") } else { sse.to_owned() };
                ([("content-type", "text/event-stream")], sse)
            }
        }));
        let (base_url, server) = spawn_mock_server(app).await;
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("note");
        std::fs::write(&note, "found").unwrap();
        let config = Config {
            protocol,
            fallback_protocols: Vec::new(),
        gemini_vendor: None,
            base_url,
            model: "fixture".into(),
            access: Access::ReadOnly,
            offline_commands: true,
            no_builtin_tools: false,
            effort: None,
        speed: None,
            resume: None,
            lease: None,
            // Simulate an unavailable checkpoint directory after successful inference.
            sessions_dir: Some(note),
            blocked_loopback_ports: Vec::new(),
        };
        let mut out = Vec::new();
        execute_run(
            &config,
            dir.path(),
            "summarize",
            "fixture",
            None,
            &mut out,
        )
        .await
        .unwrap();
        server.abort();
        let calls = requests.lock().unwrap();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[1], calls[2]);
        assert!(calls[1].to_string().contains("found"));
        let records: Vec<Value> = std::str::from_utf8(&out)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(records.iter().filter(|e| e["type"] == "user").count(), 1);
        // The replay types nothing, and its answer replaces what the broken stream typed.
        let merged = merge_as_the_chat_does(&records);
        let replayed = merged.last().unwrap();
        assert_eq!(replayed.id, "api-2");
        assert_eq!(replayed.streamed, BTreeMap::from([(0, "partial".into())]));
        assert_eq!(replayed.kept, BTreeMap::from([(0, "full".into())]));
        let result = records.last().unwrap();
        if protocol == Protocol::Responses {
            let input = calls[1]["input"].as_array().unwrap();
            let last = input.last().unwrap();
            assert_eq!(last["type"], "function_call_output");
            assert_eq!(last["call_id"], "one");
            assert_eq!(input[input.len() - 2]["call_id"], "one");
            assert_eq!(input[input.len() - 3]["encrypted_content"], "opaque-state");
            assert_eq!(result["usage"]["input_tokens"], 6);
            assert_eq!(result["usage"]["cache_read_input_tokens"], 4);
            assert!(!records
                .iter()
                .any(|event| event.to_string().contains("opaque-state")));
        }
        assert_eq!(result["result"], "full");
        assert_eq!(result["session_id"], "");
        assert_eq!(result["is_error"], false);
        assert!(!records
            .iter()
            .any(|e| e["type"] == "stream_event" && e.to_string().contains("full")));
    }
}

fn saved_turn(user: String, thinking: bool) -> Turn {
    let mut assistant = Vec::new();
    if thinking {
        assistant.push(ContentBlock::Thinking {
            thinking: format!("Reasoning about {user}"),
            signature: Some("signed".into()),
        });
    }
    assistant.push(ContentBlock::Text {
        text: format!("Reply to {user}"),
        thought_signature: None,
    });
    Turn {
        user,
        attachments: Vec::new(),
        steps: vec![Step {
            assistant,
            tool_results: Vec::new(),
        }],
        has_inline_attachments: false,
    }
}

fn without_thinking(turns: &[Turn]) -> Vec<Turn> {
    let mut turns = turns.to_vec();
    for step in turns.iter_mut().flat_map(|turn| &mut turn.steps) {
        step.assistant
            .retain(|block| !matches!(block, ContentBlock::Thinking { .. }));
    }
    turns
}

// Mirrors memory::format_memory_text for a short text.
fn memory_note(text: &str) -> String {
    let local_note = "这是你的 MEMORY.md 现在的内容，当作已知事实，不是新的请求，不用提起。";
    format!("<memory>\n{local_note}\n{text}\n</memory>\n\n")
}

#[test]
fn long_sessions_fold_the_oldest_half_and_keep_notes() {
    let dir = tempfile::tempdir().unwrap();
    let memory = memory_note("The user prefers metric units.");
    let mut turns: Vec<Turn> = (0..=MAX_SAVED_TURNS)
        .map(|n| saved_turn(format!("prompt {n}."), true))
        .collect();
    turns[0].user.insert_str(0, &memory);
    save_session(Some(dir.path()), "sess-fold", &turns).unwrap();
    let folded = load_session(Some(dir.path()), "sess-fold").unwrap();
    let kept = MAX_SAVED_TURNS / 2;
    assert_eq!(folded.len(), kept + 1);
    assert!(folded[0].user.starts_with(COMPACT_SUMMARY_PREFIX));
    // Memory notes are sent once per session, so the summary keeps the newest one whole.
    assert!(folded[0].user.ends_with(&memory));
    let notes: usize = folded
        .iter()
        .map(|turn| turn.user.matches("metric units").count())
        .sum();
    assert_eq!(notes, 1);
    for n in 0..=MAX_SAVED_TURNS {
        let prompt = format!("prompt {n}.");
        assert!(
            folded.iter().any(|turn| turn.user.contains(&prompt)),
            "{prompt} was dropped"
        );
    }
    // The newest half stays whole, minus thinking signed against the old prefix.
    assert_eq!(folded[1..], without_thinking(&turns[turns.len() - kept..]));

    // Until the next fold, a new turn leaves the first message byte-identical.
    let mut next = folded.clone();
    next.push(saved_turn(format!("prompt {}.", MAX_SAVED_TURNS + 1), true));
    save_session(Some(dir.path()), "sess-fold", &next).unwrap();
    let resumed = load_session(Some(dir.path()), "sess-fold").unwrap();
    assert_eq!(resumed, next);
    let first = |turns: &[Turn]| build_anthropic_messages(turns, &[], false).0[0].to_string();
    assert_eq!(first(&resumed), first(&folded));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
    #[test]
    fn saved_sessions_change_their_first_message_only_when_they_fold(
        runs in prop::collection::vec(
            (1usize..4, any::<bool>(), 0u8..10),
            MAX_SAVED_TURNS + 1..MAX_SAVED_TURNS * 2 + 10,
        ),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut saved: Vec<Turn> = Vec::new();
        let mut newest_note = None;
        for (n, &(steps, thinking, roll)) in runs.iter().enumerate() {
            let mut turns = saved.clone();
            let mut user = format!("prompt {n}.");
            if roll == 0 {
                let note = memory_note(&format!("Fact {n}."));
                user.insert_str(0, &note);
                newest_note = Some(note);
            }
            turns.push(Turn { user, attachments: Vec::new(), steps: Vec::new(), has_inline_attachments: false });
            if roll == 1 {
                // A long run that folded its own steps goes on in a continuation turn.
                turns.last_mut().unwrap().steps.push(Step {
                    assistant: vec![ContentBlock::Text {
                        text: format!("{COMPACT_STEP_SUMMARY_PREFIX}- Step: [tools: read_file]"),
                        thought_signature: None,
                    }],
                    tool_results: Vec::new(),
                });
                turns.push(Turn {
                    user: COMPACT_STEPS_CONTINUE.into(),
                    attachments: Vec::new(),
                    steps: Vec::new(),
                    has_inline_attachments: false,
                });
            }
            let mut first: Option<Turn> = None;
            for step in 0..steps {
                let reply = saved_turn(format!("step {step} of {n}"), thinking);
                turns.last_mut().unwrap().steps.extend(reply.steps);
                save_session(Some(dir.path()), "sess-prop", &turns).unwrap();
                let loaded = load_session(Some(dir.path()), "sess-prop").unwrap();
                prop_assert!(loaded.len() <= MAX_SAVED_TURNS);
                if turns.len() <= MAX_SAVED_TURNS {
                    // Without a fold the history is saved as it is, first message included.
                    prop_assert_eq!(&loaded, &turns);
                } else {
                    prop_assert!(loaded[0].user.starts_with(COMPACT_SUMMARY_PREFIX));
                    prop_assert!(loaded[1].user != COMPACT_STEPS_CONTINUE);
                    prop_assert!(loaded.len() <= MAX_SAVED_TURNS / 2 + 2);
                    let kept = &turns[turns.len() + 1 - loaded.len()..];
                    prop_assert_eq!(&loaded[1..], &without_thinking(kept)[..]);
                    // Only a fold can lose a prompt or a note.
                    let users: Vec<&str> = loaded.iter().map(|turn| turn.user.as_str()).collect();
                    let users = users.join("\n");
                    if let Some(note) = &newest_note {
                        prop_assert_eq!(users.matches(note.as_str()).count(), 1);
                    }
                    // Past its 6 KiB cap the summary keeps only its head and tail, so every
                    // prompt is there only while the summary stays under the cap, as it does
                    // with these short prompts.
                    if !loaded[0].user.contains("[... omitted ") {
                        for k in 0..=n {
                            let prompt = format!("prompt {k}.");
                            prop_assert!(users.contains(&prompt), "{} was dropped", prompt);
                        }
                    }
                }
                // Every checkpoint of one run saves the same first message, unless that
                // message is the run's own prompt.
                if turns.len() > 1 {
                    let head = first.get_or_insert_with(|| loaded[0].clone());
                    prop_assert_eq!(&*head, &loaded[0]);
                }
                saved = loaded;
            }
        }
    }
}

#[test]
fn launch_envelope_roundtrips_and_validates_base_url() {
    let encoded = LaunchEnvelope {
        prompt: "hello".into(),
        credential: Some("sk-secret-123".into()),
        lease_endpoint: Some("http://127.0.0.1:9999".into()),
        lease_token: Some("tok-abc".into()),
        context_window: Some(300_000),
    }
    .encode(LAUNCH_ENVELOPE_PREFIX, "API")
    .unwrap();
    assert!(encoded.starts_with(LAUNCH_ENVELOPE_PREFIX));
    let decoded = LaunchEnvelope::decode(encoded, LAUNCH_ENVELOPE_PREFIX, "API").unwrap();
    assert_eq!(decoded.prompt, "hello");
    assert_eq!(decoded.credential.as_deref(), Some("sk-secret-123"));
    assert_eq!(
        decoded.lease_endpoint.as_deref(),
        Some("http://127.0.0.1:9999")
    );
    assert_eq!(decoded.lease_token.as_deref(), Some("tok-abc"));
    assert_eq!(decoded.context_window, Some(300_000));

    // Plain prompt fallback works when envelope prefix is absent.
    let plain =
        LaunchEnvelope::decode("plain prompt".into(), LAUNCH_ENVELOPE_PREFIX, "API").unwrap();
    assert_eq!(plain.prompt, "plain prompt");
    assert!(plain.credential.is_none());

    // --base-url validation: allows https and loopback http, rejects non-loopback http/userinfo/query/fragment.
    assert!(is_localhost_name("localhost"));
    assert!(is_localhost_name("localhost."));
    assert!(is_localhost_name("LOCALHOST."));
    assert!(!is_localhost_name("localhost.."));
    assert!(validate_base_url("https://api.anthropic.com/v1").is_ok());
    assert!(validate_base_url("http://127.0.0.1:8080/v1").is_ok());
    assert!(validate_base_url("http://127.0.0.2:8080/v1").is_ok());
    assert!(validate_base_url("http://localhost:11434/v1").is_ok());
    assert!(validate_base_url("http://localhost.:11434/v1").is_ok());
    assert!(validate_base_url("http://localhost..:11434/v1").is_err());
    assert!(validate_base_url("http://[::1]:8000").is_ok());
    assert!(validate_base_url("http://[::ffff:127.0.0.1]:8000").is_ok());
    assert!(validate_base_url("http://api.example.com/v1").is_err());
    assert!(validate_base_url("https://user:pass@api.example.com/v1").is_err());
    assert!(validate_base_url("https://api.example.com/v1?key=1").is_err());
    assert!(validate_base_url("https://api.example.com/v1#frag").is_err());
    assert!(validate_base_url("file:///etc/passwd").is_err());
}

#[tokio::test]
async fn keyless_openai_local_run_omits_auth_header_and_decodes_empty_envelope() {
    // Keyless launch envelope (credential: None) roundtrips cleanly.
    let encoded = LaunchEnvelope {
        prompt: "hi ollama".into(),
        credential: None,
        lease_endpoint: None,
        lease_token: None,
        context_window: None,
    }
    .encode(LAUNCH_ENVELOPE_PREFIX, "API")
    .unwrap();
    let decoded = LaunchEnvelope::decode(encoded, LAUNCH_ENVELOPE_PREFIX, "API").unwrap();
    assert_eq!(decoded.prompt, "hi ollama");
    assert!(decoded.credential.is_none());

    let saw_auth = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let saw_auth_c = saw_auth.clone();
    let handler = move |headers: HeaderMap, Json(_body): Json<Value>| {
        let saw_auth = saw_auth_c.clone();
        async move {
            saw_auth.lock().unwrap().push(
                headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned),
            );
            let sse = concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"local ok\"},\"finish_reason\":null}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
                    "data: [DONE]\n\n"
                );
            (
                StatusCode::OK,
                [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                Body::from(sse),
            )
                .into_response()
        }
    };
    let app = Router::new().route("/v1/chat/completions", post(handler));
    let (base_url, server_handle) = spawn_mock_server(app).await;
    let ws = tempfile::tempdir().unwrap();
    let config = Config {
        protocol: Protocol::OpenAi,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url: format!("{base_url}/v1"),
        model: "llama3.2:latest".into(),
        access: Access::ReadOnly,
        offline_commands: false,
        no_builtin_tools: true,
        effort: None,
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };
    let mut out = Vec::new();
    execute_run(&config, ws.path(), "hi ollama", "", None, &mut out)
        .await
        .unwrap();
    server_handle.abort();
    assert_eq!(saw_auth.lock().unwrap().as_slice(), &[None]);
    let final_ev: Value = String::from_utf8(out)
        .unwrap()
        .lines()
        .last()
        .map(|l| serde_json::from_str(l).unwrap())
        .unwrap();
    assert_eq!(final_ev["result"], "local ok");
}

#[tokio::test]
async fn offline_commands_and_no_builtin_tools_block_execution() {
    let ws = tempfile::tempdir().unwrap();
    std::fs::write(ws.path().join("a.txt"), "hello").unwrap();

    let offline = ToolContext::init(
        ws.path().to_path_buf(),
        Access::Workspace,
        true,
        false,
        String::new(),
        None,
        None,
    )
    .await;
    assert!(offline.tools.iter().any(|t| t.name == "write_file"));
    assert!(!offline.tools.iter().any(|t| t.name == "run_command"));
    let (msg, is_err) = offline
        .execute("run_command", &json!({"command": "echo hi"}))
        .await;
    assert!(is_err);
    assert!(msg.contains("offline"));

    let review = ToolContext::init(
        ws.path().to_path_buf(),
        Access::ReadOnly,
        true,
        true,
        String::new(),
        None,
        None,
    )
    .await;
    assert!(review.tools.is_empty());
    let (msg, is_err) = review.execute("read_file", &json!({"path": "a.txt"})).await;
    assert!(is_err);
    assert!(msg.contains("disabled"));
}

#[test]
fn scrub_text_preserves_large_tool_output_and_redacts_case_insensitive_bearer() {
    let mut raw = "a".repeat(10_240);
    raw.push_str(
        " bearer secret-lower-tok-1 BEARER Secret-Upper-Tok-2 Bearer MixedTok3 sk-my-key ",
    );
    raw.push_str(&"b".repeat(2048));
    let scrubbed = scrub_with_env_secrets(&raw, "sk-my-key");
    assert!(
        scrubbed.len() > 12_000,
        "10 KiB+ tool output must not be silently truncated: len={}",
        scrubbed.len()
    );
    assert!(!scrubbed.contains("secret-lower-tok"));
    assert!(!scrubbed.contains("Secret-Upper-Tok"));
    assert!(!scrubbed.contains("MixedTok"));
    assert!(!scrubbed.contains("sk-my-key"));
    assert!(scrubbed.contains("bearer [REDACTED]"));
    assert!(scrubbed.contains("BEARER [REDACTED]"));
    assert!(scrubbed.contains("Bearer [REDACTED]"));
}

#[test]
fn sse_decoder_enforces_line_and_event_data_caps() {
    // Single huge newline-terminated line must not bypass MAX_SSE_LINE_BYTES.
    let mut dec = SseDecoder::default();
    let mut huge = vec![b'x'; MAX_SSE_LINE_BYTES + 16];
    huge.push(b'\n');
    assert!(dec.push_chunk(&huge).is_err());

    // Multiple consecutive `data:` lines exceeding MAX_SSE_EVENT_DATA_BYTES must error.
    let mut dec2 = SseDecoder::default();
    let line = format!("data: {}\n", "y".repeat(1024 * 1024 - 1));
    for _ in 0..4 {
        assert!(dec2.push_chunk(line.as_bytes()).is_ok());
    }
    assert!(dec2.push_chunk(line.as_bytes()).is_err());
}

#[tokio::test]
async fn an_unfinished_search_or_an_unreadable_folder_is_not_called_empty() {
    let ws = tempfile::tempdir().unwrap();
    let deep = ws
        .path()
        .join("a/".repeat(crate::bridge_shared::MAX_GREP_DEPTH + 1));
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("deep.txt"), "needle").unwrap();
    std::fs::write(ws.path().join("big.log"), "needle\n".repeat(200_000)).unwrap();
    std::fs::write(ws.path().join("gbk.txt"), b"needle \xd6\xd0").unwrap();
    std::fs::write(ws.path().join("bin"), b"needle\0").unwrap();
    std::fs::write(ws.path().join("plain.txt"), "text").unwrap();
    std::fs::create_dir(ws.path().join("empty")).unwrap();
    let ctx = ToolContext::init(
        ws.path().to_path_buf(),
        Access::ReadOnly,
        false,
        false,
        String::new(),
        None,
        None,
    )
    .await;
    let grep = async |input: Value| ctx.execute("grep_search", &input).await.0;
    // The deep folder, the log and the GBK text; a binary file holds no text to miss.
    let none = grep(json!({"pattern":"needle"})).await;
    assert!(
        none.starts_with("No matches found.\n[3 files or folders not searched"),
        "{none}"
    );
    let named = grep(json!({"pattern":"needle","path":"big.log"})).await;
    assert!(
        named.contains("[1 files or folders not searched"),
        "{named}"
    );
    assert_eq!(
        grep(json!({"pattern":"needle","path":"plain.txt"})).await,
        "No matches found."
    );
    // The folder too deep to search no longer hides what sorts after it.
    std::fs::write(ws.path().join("z.txt"), "needle\nneedle").unwrap();
    let found = grep(json!({"pattern":"needle"})).await;
    assert!(found.starts_with("z.txt:1: needle"), "{found}");
    let cut = grep(json!({"pattern":"needle","path":"z.txt","max_matches":1})).await;
    assert!(cut.contains("[search stopped early"), "{cut}");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let shut = ws.path().join("empty/shut");
        std::fs::create_dir(&shut).unwrap();
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads every folder.
        if std::fs::read_dir(&shut).is_err() {
            for tool in ["list_files", "grep_search"] {
                let (said, failed) = ctx
                    .execute(tool, &json!({"path":"empty/shut","pattern":"x"}))
                    .await;
                assert!(failed && said.contains("Cannot read directory"), "{said}");
            }
            let (listed, _) = ctx.execute("list_files", &json!({"path":"empty"})).await;
            assert_eq!(listed, "shut/ (cannot be read)");
        }
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
}

#[tokio::test]
async fn edit_file_caps_size_and_grep_skips_heavy_dirs() {
    let ws = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(ws.path().join("node_modules/pkg")).unwrap();
    std::fs::create_dir_all(ws.path().join("target/debug")).unwrap();
    std::fs::write(ws.path().join("node_modules/pkg/a.js"), "needle").unwrap();
    std::fs::write(ws.path().join("target/debug/out.txt"), "needle").unwrap();
    std::fs::write(ws.path().join("src.txt"), "needle").unwrap();
    std::fs::write(
        ws.path().join("huge.txt"),
        vec![b'a'; (MAX_EDIT_FILE_BYTES as usize) + 64],
    )
    .unwrap();

    let ctx = ToolContext::init(
        ws.path().to_path_buf(),
        Access::Workspace,
        false,
        false,
        String::new(),
        None,
        None,
    )
    .await;
    let (grepped, err) = ctx
        .execute("grep_search", &json!({"pattern": "needle"}))
        .await;
    assert!(!err);
    assert!(grepped.contains("src.txt:1:"));
    assert!(!grepped.contains("node_modules"));
    assert!(!grepped.contains("target"));

    let (edit_msg, edit_err) = ctx
        .execute(
            "edit_file",
            &json!({"path":"huge.txt","old_string":"a","new_string":"b"}),
        )
        .await;
    assert!(edit_err);
    assert!(edit_msg.contains("2 MiB"));
}

#[test]
fn anthropic_messages_never_emit_consecutive_user_roles_after_unsigned_thinking() {
    let turns = vec![
        Turn {
            user: "first question".into(),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![ContentBlock::Thinking {
                    thinking: "unsigned thought".into(),
                    signature: None,
                }],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: false,
        },
        Turn {
            user: "second question".into(),
            attachments: Vec::new(),
            steps: Vec::new(),
            has_inline_attachments: false,
        },
    ];
    let (messages, had_pdf) = build_anthropic_messages(&turns, &[], true);
    assert!(!had_pdf);
    for pair in messages.windows(2) {
        assert_ne!(
            pair[0]["role"], pair[1]["role"],
            "consecutive identical roles in {messages:?}"
        );
    }
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["role"], "user");
    let serialized = messages[0].to_string();
    assert!(serialized.contains("first question"));
    assert!(serialized.contains("second question"));
}

#[tokio::test]
async fn openai_block_indices_do_not_collide_when_content_precedes_reasoning_and_invalid_json_errors(
) {
    let call_count = Arc::new(Mutex::new(0usize));
    let received_reqs: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let handler = {
        let call_count = call_count.clone();
        let received_reqs = received_reqs.clone();
        move |Json(body): Json<Value>| {
            let call_count = call_count.clone();
            let received_reqs = received_reqs.clone();
            async move {
                received_reqs.lock().unwrap().push(body);
                let idx = {
                    let mut c = call_count.lock().unwrap();
                    let cur = *c;
                    *c += 1;
                    cur
                };
                match idx {
                    // Call 0: content arrives BEFORE reasoning_content, plus malformed tool JSON!
                    0 => {
                        let sse = concat!(
                                "data: {\"choices\":[{\"delta\":{\"content\":\"Checking...\"}}]}\n\n",
                                "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hmm\"}}]}\n\n",
                                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_bad\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\": broken\"}}]}}]}\n\n",
                                "data: [DONE]\n\n",
                            );
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            Body::from(sse),
                        )
                            .into_response()
                    }
                    // Call 1: finish normally after receiving the JSON parse tool error.
                    _ => {
                        let sse = concat!(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"Recovered\"}}]}\n\n",
                            "data: [DONE]\n\n",
                        );
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            Body::from(sse),
                        )
                            .into_response()
                    }
                }
            }
        }
    };
    let app = Router::new().route("/v1/chat/completions", post(handler));
    let (base_url, server_handle) = spawn_mock_server(app).await;
    let ws = tempfile::tempdir().unwrap();
    let config = Config {
        protocol: Protocol::OpenAi,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url: format!("{base_url}/v1"),
        model: "gpt-test".into(),
        access: Access::ReadOnly,
        offline_commands: false,
        no_builtin_tools: false,
        effort: None,
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };
    let mut out = Vec::new();
    execute_run(&config, ws.path(), "Test", "k", None, &mut out)
        .await
        .unwrap();

    let events: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let starts: Vec<(u64, &str)> = events
        .iter()
        .filter(|e| e.pointer("/event/type") == Some(&json!("content_block_start")))
        .map(|e| {
            (
                e["event"]["index"].as_u64().unwrap(),
                e["event"]["content_block"]["type"].as_str().unwrap(),
            )
        })
        .collect();
    // First step: text at index 0, thinking at index 1 (no collision on index 0!).
    assert_eq!(starts[0], (0, "text"));
    assert_eq!(starts[1], (1, "thinking"));

    // Invalid tool JSON produced an error tool_result instead of silently executing `{}`.
    let tool_res = events
        .iter()
        .find(|e| e["type"] == "user")
        .expect("user tool_result event");
    assert_eq!(tool_res["message"]["content"][0]["is_error"], true);
    assert!(tool_res["message"]["content"][0]["content"]
        .as_str()
        .unwrap()
        .contains("Invalid JSON arguments"));
    assert_eq!(received_reqs.lock().unwrap().len(), 2);
    // The chat typed "Checking..." at index 0, so the final event keeps it there.
    let merged = merge_as_the_chat_does(&events);
    assert_eq!(merged[0].kept, BTreeMap::from([(0, "Checking...".into())]));
    assert!(merged.iter().all(|reply| reply.streamed == reply.kept));

    server_handle.abort();
}

/// What the chat keeps of one model call: the id its assistant event repeats, then the
/// non-empty texts by index that the chat typed live and that the event holds.
struct Merged {
    id: String,
    streamed: BTreeMap<u64, String>,
    kept: BTreeMap<u64, String>,
}

/// Plays the output back as the chat merges a live reply. Every block frame belongs to the
/// message its model call opened, the call's assistant event follows `message_stop` with
/// the same id, and each index that typed text holds text in the event. The chat then
/// writes the final text over what it typed instead of showing it a second time.
fn merge_as_the_chat_does(events: &[Value]) -> Vec<Merged> {
    let mut typed = BTreeMap::<String, BTreeMap<u64, (String, String)>>::new();
    let mut open: Option<String> = None;
    let mut merged = Vec::new();
    for (at, event) in events.iter().enumerate() {
        let frame = &event["event"];
        match (event["type"].as_str(), frame["type"].as_str()) {
            (Some("stream_event"), Some("message_start")) => {
                let id = frame["message"]["id"].as_str().unwrap().to_owned();
                assert_eq!(frame["message"]["role"], "assistant");
                assert!(
                    typed.insert(id.clone(), BTreeMap::new()).is_none(),
                    "{id} opened twice"
                );
                open = Some(id);
            }
            (Some("stream_event"), Some("message_stop")) => open = None,
            (Some("stream_event"), Some(kind)) => {
                let id = open
                    .as_ref()
                    .unwrap_or_else(|| panic!("{kind} outside a message"));
                let blocks = typed.get_mut(id).unwrap();
                let index = frame["index"].as_u64().unwrap();
                if kind == "content_block_start" {
                    let block = &frame["content_block"];
                    let kind = block["type"].as_str().unwrap();
                    let text = block[kind].as_str().unwrap().to_owned();
                    blocks.insert(index, (kind.to_owned(), text));
                } else if kind == "content_block_delta" {
                    let (kind, text) = blocks.get_mut(&index).unwrap();
                    text.push_str(frame["delta"][kind.as_str()].as_str().unwrap());
                } else {
                    assert!(blocks.contains_key(&index), "{kind} of an unknown block");
                }
            }
            (Some("assistant"), _) => {
                let id = event["message"]["id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let streamed: BTreeMap<u64, String> = typed
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .filter(|(_, (kind, text))| kind == "text" && !text.is_empty())
                    .map(|(index, (_, text))| (*index, text.clone()))
                    .collect();
                let kept: BTreeMap<u64, String> = event["message"]["content"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .zip(0..)
                    .filter(|(block, _)| block["type"] == "text")
                    .filter_map(|(block, index)| {
                        let text = block["text"].as_str().filter(|text| !text.is_empty())?;
                        Some((index, text.to_owned()))
                    })
                    .collect();
                if typed.contains_key(&id) {
                    assert_eq!(events[at - 1]["event"]["type"], "message_stop", "{id}");
                }
                assert!(
                    streamed.keys().all(|index| kept.contains_key(index)),
                    "{id} typed {streamed:?} but kept {kept:?}"
                );
                merged.push(Merged { id, streamed, kept });
            }
            _ => {}
        }
    }
    merged
}

/// A stream that drops after typing part of a reply is replayed without typing. Its message
/// closes before the replay's assistant event, which writes the answer over the typed text.
#[tokio::test]
async fn a_dropped_stream_closes_its_message_before_the_silent_replay() {
    use futures_util::StreamExt;
    for protocol in [Protocol::OpenAi, Protocol::Responses, Protocol::Anthropic] {
        let (partial, full) = match protocol {
            Protocol::OpenAi => (
                "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"full\"},\"finish_reason\":\"stop\"}]}\n\n",
            ),
            Protocol::Responses => (
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"full\"}]}]}}\n\n",
            ),
            Protocol::Anthropic => (
                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n",
                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"full\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n",
            ),
            Protocol::Gemini => unreachable!(),
        };
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let app = Router::new().fallback(post(move |Json(request): Json<Value>| {
            let mut seen = seen.lock().unwrap();
            seen.push(request);
            let body = if seen.len() == 1 {
                // The connection drops a moment after the partial reply goes out.
                let cut = futures_util::stream::once(async {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    Err(std::io::Error::other("connection reset"))
                });
                Body::from_stream(futures_util::stream::iter([Ok(partial)]).chain(cut))
            } else {
                Body::from(full)
            };
            async move { ([("content-type", "text/event-stream")], body) }
        }));
        let (base_url, server) = spawn_mock_server(app).await;
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            protocol,
            fallback_protocols: Vec::new(),
            gemini_vendor: None,
            base_url,
            model: "fixture".into(),
            access: Access::ReadOnly,
            offline_commands: true,
            no_builtin_tools: true,
            effort: None,
            speed: None,
            resume: None,
            lease: None,
            sessions_dir: None,
            blocked_loopback_ports: Vec::new(),
        };
        let mut out = Vec::new();
        execute_run(&config, dir.path(), "go", "fixture", None, &mut out)
            .await
            .unwrap();
        server.abort();
        let calls = requests.lock().unwrap();
        assert_eq!(calls.len(), 2, "{protocol:?}");
        assert_eq!(calls[0], calls[1]);
        let events: Vec<Value> = std::str::from_utf8(&out)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let merged = merge_as_the_chat_does(&events);
        let ids: Vec<&str> = merged.iter().map(|reply| reply.id.as_str()).collect();
        assert_eq!(ids, ["api-1"], "{protocol:?}");
        assert_eq!(merged[0].streamed, BTreeMap::from([(0, "partial".into())]));
        assert_eq!(merged[0].kept, BTreeMap::from([(0, "full".into())]));
        assert_eq!(events.last().unwrap()["result"], "full");
    }
}

#[derive(Clone, Debug)]
enum Block {
    Text(String, Vec<String>),
    Thinking(Vec<String>, bool),
    Redacted,
    Tool,
}

fn sse_data(events: &[Value]) -> String {
    events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// A built-in API reply types live under one message per model call, and the call's
    /// assistant event holds each typed text at the index the chat typed it under.
    #[test]
    fn streamed_block_indexes_match_the_final_assistant_content(
        protocol in prop_oneof![
            Just(Protocol::OpenAi),
            Just(Protocol::Responses),
            Just(Protocol::Anthropic),
        ],
        mut deltas in prop::collection::vec((any::<bool>(), "[a-z]{0,3}"), 0..8),
        mut blocks in prop::collection::vec(
            prop_oneof![
                ("[a-z]{0,2}", prop::collection::vec("[a-z]{0,3}", 0..4))
                    .prop_map(|(initial, pieces)| Block::Text(initial, pieces)),
                (prop::collection::vec("[a-z]{0,3}", 0..4), any::<bool>())
                    .prop_map(|(pieces, signed)| Block::Thinking(pieces, signed)),
                Just(Block::Redacted),
                Just(Block::Tool),
            ],
            0..6,
        ),
        answer_at in 0usize..8,
        tool in any::<bool>(),
    ) {
        // Every reply holds some text, wherever it falls among the other blocks.
        deltas.insert(answer_at.min(deltas.len()), (false, "answer".into()));
        let answer = Block::Text(String::new(), vec!["answer".into()]);
        blocks.insert(answer_at.min(blocks.len()), answer);
        let read = json!({"path": "missing.txt"}).to_string();
        let said: String = deltas
            .iter()
            .filter(|(reasoning, _)| !reasoning)
            .map(|(_, piece)| piece.as_str())
            .collect();
        let (first, text, calls_tool) = match protocol {
            Protocol::OpenAi => {
                let mut events: Vec<Value> = deltas
                    .iter()
                    .map(|(reasoning, piece)| {
                        let key = if *reasoning { "reasoning_content" } else { "content" };
                        json!({"choices": [{"delta": {key: piece}}]})
                    })
                    .collect();
                if tool {
                    let call = json!({"index": 0, "id": "call_1",
                        "function": {"name": "read_file", "arguments": read}});
                    events.push(json!({"choices": [{"delta": {"tool_calls": [call]}}]}));
                }
                (sse_data(&events) + "data: [DONE]\n\n", said, tool)
            }
            Protocol::Responses => {
                let mut events: Vec<Value> = deltas
                    .iter()
                    .map(|(reasoning, piece)| {
                        let kind = if *reasoning {
                            "response.reasoning_summary_text.delta"
                        } else {
                            "response.output_text.delta"
                        };
                        json!({"type": kind, "delta": piece})
                    })
                    .collect();
                let mut output =
                    vec![json!({"type": "message", "content": [{"type": "output_text", "text": said}]})];
                if tool {
                    output.push(json!({"type": "function_call", "call_id": "call_1",
                        "name": "read_file", "arguments": read}));
                }
                events.push(json!({"type": "response.completed",
                    "response": {"status": "completed", "output": output}}));
                (sse_data(&events), said, tool)
            }
            Protocol::Anthropic => {
                let mut events = vec![json!({"type": "message_start",
                    "message": {"usage": {"input_tokens": 1}}})];
                let mut text = String::new();
                for (index, block) in blocks.iter().enumerate() {
                    let (start, deltas) = match block {
                        Block::Text(initial, pieces) => {
                            text += initial;
                            text.extend(pieces.iter().map(String::as_str));
                            let deltas = pieces
                                .iter()
                                .map(|piece| json!({"type": "text_delta", "text": piece}))
                                .collect();
                            (json!({"type": "text", "text": initial}), deltas)
                        }
                        Block::Thinking(pieces, signed) => {
                            let mut deltas: Vec<Value> = pieces
                                .iter()
                                .map(|piece| json!({"type": "thinking_delta", "thinking": piece}))
                                .collect();
                            if *signed {
                                deltas.push(json!({"type": "signature_delta", "signature": "sig"}));
                            }
                            (json!({"type": "thinking", "thinking": ""}), deltas)
                        }
                        Block::Redacted => {
                            (json!({"type": "redacted_thinking", "data": "opaque"}), Vec::new())
                        }
                        Block::Tool => (
                            json!({"type": "tool_use", "id": format!("tu_{index}"),
                                "name": "read_file", "input": {}}),
                            vec![json!({"type": "input_json_delta", "partial_json": read})],
                        ),
                    };
                    events.push(json!({"type": "content_block_start", "index": index,
                        "content_block": start}));
                    events.extend(deltas.into_iter().map(|delta| {
                        json!({"type": "content_block_delta", "index": index, "delta": delta})
                    }));
                    events.push(json!({"type": "content_block_stop", "index": index}));
                }
                let calls_tool = blocks.iter().any(|block| matches!(block, Block::Tool));
                let stop_reason = if calls_tool { "tool_use" } else { "end_turn" };
                events.push(json!({"type": "message_delta",
                    "delta": {"stop_reason": stop_reason}, "usage": {"output_tokens": 1}}));
                events.push(json!({"type": "message_stop"}));
                (sse_data(&events), text, calls_tool)
            }
            Protocol::Gemini => unreachable!(),
        };
        // The call after the tool results answers "ok".
        let last = match protocol {
            Protocol::OpenAi => vec![
                json!({"choices": [{"delta": {"content": "ok"}, "finish_reason": "stop"}]}),
            ],
            Protocol::Responses => vec![json!({"type": "response.completed", "response": {
                "status": "completed",
                "output": [{"type": "message", "content": [{"type": "output_text", "text": "ok"}]}],
            }})],
            Protocol::Anthropic => vec![
                json!({"type": "content_block_start", "index": 0,
                    "content_block": {"type": "text", "text": ""}}),
                json!({"type": "content_block_delta", "index": 0,
                    "delta": {"type": "text_delta", "text": "ok"}}),
                json!({"type": "message_stop"}),
            ],
            Protocol::Gemini => unreachable!(),
        };
        let replies = Arc::new(Mutex::new(vec![sse_data(&last), first]));
        let app = Router::new().fallback(post(move || {
            let reply = replies.lock().unwrap().pop().unwrap_or_default();
            async move { ([("content-type", "text/event-stream")], reply) }
        }));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let out = rt.block_on(async {
            let (base_url, server) = spawn_mock_server(app).await;
            let dir = tempfile::tempdir().unwrap();
            let config = Config {
                protocol,
                fallback_protocols: Vec::new(),
        gemini_vendor: None,
                base_url,
                model: "fixture".into(),
                access: Access::ReadOnly,
                offline_commands: true,
                no_builtin_tools: false,
                effort: None,
        speed: None,
                resume: None,
                lease: None,
                sessions_dir: None,
                blocked_loopback_ports: Vec::new(),
            };
            let mut out = Vec::new();
            execute_run(&config, dir.path(), "go", "fixture", None, &mut out)
                .await
                .unwrap();
            server.abort();
            out
        });
        let events: Vec<Value> = std::str::from_utf8(&out)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let merged = merge_as_the_chat_does(&events);
        let ids: Vec<&str> = merged.iter().map(|reply| reply.id.as_str()).collect();
        prop_assert_eq!(ids, if calls_tool { vec!["api-1", "api-2"] } else { vec!["api-1"] });
        for reply in &merged {
            prop_assert_eq!(&reply.streamed, &reply.kept, "{}", reply.id);
        }
        prop_assert_eq!(merged[0].kept.values().map(String::as_str).collect::<String>(), text.clone());
        let result = if calls_tool { "ok" } else { text.as_str() };
        prop_assert_eq!(events.last().unwrap()["result"].as_str(), Some(result));
    }
}

#[tokio::test]
async fn a_tool_input_cut_by_max_tokens_reports_the_output_limit() {
    for (protocol, stop) in [
        (Protocol::Anthropic, "max_tokens"),
        (Protocol::Anthropic, "model_context_window_exceeded"),
        (Protocol::OpenAi, "length"),
    ] {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let received = requests.clone();
        let app = Router::new().fallback(post(move |Json(body): Json<Value>| {
            let mut seen = received.lock().unwrap();
            seen.push(body);
            let first = seen.len() == 1;
            async move {
                // The first reply reaches the output limit inside the tool input.
                let sse = match (protocol, first) {
                    (Protocol::Anthropic, true) => [
                        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"cut\",\"name\":\"write_file\",\"input\":{}}}\n\n",
                        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"a.txt\\\",\\\"content\\\":\\\"hel\"}}\n\n",
                        &format!("data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"{stop}\"}}}}\n\n"),
                        "data: {\"type\":\"message_stop\"}\n\n"].concat(),
                    (Protocol::Anthropic, false) => "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"split\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n".into(),
                    (_, true) => format!("data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"cut\",\"function\":{{\"name\":\"write_file\",\"arguments\":\"{{\\\"path\\\":\\\"a.txt\\\",\\\"content\\\":\\\"hel\"}}}}]}},\"finish_reason\":\"{stop}\"}}]}}\n\ndata: [DONE]\n\n"),
                    (_, false) => "data: {\"choices\":[{\"delta\":{\"content\":\"split\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".into(),
                };
                ([("content-type", "text/event-stream")], sse)
            }
        }));
        let (base_url, server) = spawn_mock_server(app).await;
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            protocol,
            fallback_protocols: Vec::new(),
            gemini_vendor: None,
            base_url,
            model: "fixture".into(),
            access: Access::ReadOnly,
            offline_commands: true,
            no_builtin_tools: false,
            effort: None,
            speed: None,
            resume: None,
            lease: None,
            sessions_dir: None,
            blocked_loopback_ports: Vec::new(),
        };
        let mut out = Vec::new();
        execute_run(
            &config,
            dir.path(),
            "write a long file",
            "fixture",
            None,
            &mut out,
        )
        .await
        .unwrap();
        server.abort();
        let records: Vec<Value> = std::str::from_utf8(&out)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        let reply = &records.iter().find(|e| e["type"] == "user").unwrap()["message"]["content"][0];
        assert_eq!(reply["is_error"], true, "{stop}");
        assert_eq!(
            reply["content"],
            "Output limit reached before the tool input finished; write it in smaller parts.",
            "{stop}"
        );
        // The model reads the same reason in its next request.
        let calls = requests.lock().unwrap();
        assert_eq!(calls.len(), 2);
        let next = calls[1].to_string();
        assert!(next.contains("Output limit reached") && !next.contains("Invalid JSON"));
    }
}

#[tokio::test]
async fn a_text_answer_cut_by_the_output_limit_says_so_on_its_result() {
    for (protocol, stop, cut) in [
        (Protocol::Anthropic, "max_tokens", true),
        (Protocol::Anthropic, "model_context_window_exceeded", true),
        (Protocol::Anthropic, "end_turn", false),
        (Protocol::OpenAi, "length", true),
        (Protocol::OpenAi, "stop", false),
    ] {
        let app = Router::new().fallback(post(move || async move {
            // A text-only reply that ends for `stop`.
            let sse = match protocol {
                Protocol::Anthropic => [
                    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"The first half\"}}\n\n",
                    &format!("data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"{stop}\"}}}}\n\n"),
                    "data: {\"type\":\"message_stop\"}\n\n"].concat(),
                _ => format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"The first half\"}},\"finish_reason\":\"{stop}\"}}]}}\n\ndata: [DONE]\n\n"),
            };
            ([("content-type", "text/event-stream")], sse)
        }));
        let (base_url, server) = spawn_mock_server(app).await;
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            protocol,
            fallback_protocols: Vec::new(),
            gemini_vendor: None,
            base_url,
            model: "fixture".into(),
            access: Access::ReadOnly,
            offline_commands: true,
            no_builtin_tools: false,
            effort: None,
            speed: None,
            resume: None,
            lease: None,
            sessions_dir: None,
            blocked_loopback_ports: Vec::new(),
        };
        let mut out = Vec::new();
        execute_run(
            &config,
            dir.path(),
            "write a long answer",
            "fixture",
            None,
            &mut out,
        )
        .await
        .unwrap();
        server.abort();
        let records: Vec<Value> = std::str::from_utf8(&out)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        // The run still succeeds with the words it got; only a cut answer carries the reason.
        let done = records.last().unwrap();
        assert_eq!(
            (&done["type"], &done["subtype"], &done["result"]),
            (
                &json!("result"),
                &json!("success"),
                &json!("The first half")
            ),
            "{stop}"
        );
        assert_eq!(
            done.get("stop_reason"),
            cut.then(|| json!("max_tokens")).as_ref(),
            "{stop}"
        );
    }
}

proptest! {
    #[test]
    fn a_cut_tool_input_names_the_output_limit_only_when_the_reply_hit_it(
        input in prop::collection::btree_map("[a-z_]{1,8}", any::<String>(), 1..4),
        cut in any::<prop::sample::Index>(),
        truncated in any::<bool>(),
    ) {
        let raw = serde_json::to_string(&input).unwrap();
        // Any non-empty prefix that stops at a character boundary before the end.
        let ends: Vec<usize> = raw.char_indices().skip(1).map(|(i, _)| i).collect();
        let mut outcome = ApiStepOutcome { truncated, ..Default::default() };
        outcome.tool("cut".into(), "write_file".into(), &raw[..ends[cut.index(ends.len())]], None);
        outcome.tool("whole".into(), "write_file".into(), &raw, None);
        let reason = &outcome.malformed_tools["cut"];
        prop_assert_eq!(reason.starts_with("Output limit reached"), truncated);
        prop_assert_eq!(reason.starts_with("Invalid JSON arguments"), !truncated);
        // A complete input is never reported, even in a reply that was cut.
        prop_assert!(!outcome.malformed_tools.contains_key("whole"));
    }
}

#[tokio::test]
async fn transient_rate_limit_replays_only_the_rejected_request() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let app = Router::new().route(
        "/",
        post(move |Json(body): Json<Value>| {
            let seen = seen.clone();
            async move {
                let mut seen = seen.lock().unwrap();
                seen.push(body);
                if seen.len() == 1 {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", "0")],
                        Json(json!({"error":{"code":"rate_limit_exceeded"}})),
                    )
                        .into_response()
                } else {
                    ([("content-type", "text/event-stream")], "data: [DONE]\n\n").into_response()
                }
            }
        }),
    );
    let (url, server) = spawn_mock_server(app).await;
    let client = crate::http_client::no_proxy_no_redirect();
    let mut call = ModelCall::start();
    let body = json!({"model":"test", "messages":[{"role":"user","content":"one"}]});
    let result = send_sse(
        "k",
        &[],
        &mut (),
        &mut call,
        |_| (client.post(&url).json(&body), ()),
        |_, _, _| panic!("rate limits do not change model options"),
    )
    .await;
    assert!(result
        .map_err(CallError::into_message)
        .unwrap()
        .status()
        .is_success());
    assert_eq!(*requests.lock().unwrap(), vec![body.clone(), body]);
    assert_eq!(call.metrics(None)["retries"], 1);
    server.abort();
}

#[tokio::test]
async fn transient_5xx_and_529_replay_only_the_rejected_request() {
    let requests = Arc::new(Mutex::new(BTreeMap::<u16, Vec<Value>>::new()));
    let seen = requests.clone();
    let app = Router::new()
        .route(
            "/{status}",
            post(
                move |axum::extract::Path(status): axum::extract::Path<u16>,
                      Json(body): Json<Value>| {
                    let seen = seen.clone();
                    async move {
                        let mut seen = seen.lock().unwrap();
                        let calls = seen.entry(status).or_default();
                        calls.push(body);
                        if calls.len() == 1 {
                            (StatusCode::from_u16(status).unwrap(), "Overloaded").into_response()
                        } else {
                            ([("content-type", "text/event-stream")], "data: [DONE]\n\n")
                                .into_response()
                        }
                    }
                },
            ),
        )
        .route(
            "/capped",
            post(|| async {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({"error":{"code":"insufficient_quota","message":"private project name"}})),
                )
            }),
        );
    let (url, server) = spawn_mock_server(app).await;
    let url = &url;
    let client = crate::http_client::no_proxy_no_redirect();
    let statuses = [500, 502, 503, 504, 529];
    let retries = futures_util::future::join_all(statuses.map(|status| async move {
        let mut call = ModelCall::start();
        let body = json!({"model":"test", "messages":[{"role":"user","content":status}]});
        let result = send_sse(
            "k",
            &[],
            &mut (),
            &mut call,
            |_| (client.post(format!("{url}/{status}")).json(&body), ()),
            |_, _, _| panic!("an outage does not change model options"),
        )
        .await;
        assert!(result
            .map_err(CallError::into_message)
            .unwrap()
            .status()
            .is_success());
        call.metrics(None)["retries"].clone()
    }))
    .await;
    assert_eq!(retries, vec![json!(1); statuses.len()]);
    for (status, bodies) in requests.lock().unwrap().iter() {
        assert_eq!(bodies.len(), 2, "{status}");
        assert_eq!(bodies[0], bodies[1], "{status}");
    }
    // A hard spending cap is not retried, and a 5xx never reads as a 429 limit.
    let mut call = ModelCall::start();
    let err = send_sse(
        "k",
        &[],
        &mut (),
        &mut call,
        |_| (client.post(format!("{url}/capped")), ()),
        |_, _, _| false,
    )
    .await
    .unwrap_err();
    assert_eq!(err.into_message(), "API Error: 503 private project name");
    assert_eq!(call.requests, 1);
    server.abort();
}

#[tokio::test]
async fn client_errors_and_other_5xx_are_sent_once() {
    let app = Router::new().route(
        "/{status}",
        post(
            |axum::extract::Path(status): axum::extract::Path<u16>| async move {
                (StatusCode::from_u16(status).unwrap(), "busy")
            },
        ),
    );
    let (url, server) = spawn_mock_server(app).await;
    let client = crate::http_client::no_proxy_no_redirect();
    // Exhaustive over the remaining error statuses, each with a body that allows a retry.
    for status in (400..=599).filter(|s| ![429, 500, 502, 503, 504, 529].contains(s)) {
        let mut call = ModelCall::start();
        let err = send_sse(
            "k",
            &[],
            &mut (),
            &mut call,
            |_| (client.post(format!("{url}/{status}")), ()),
            |_, _, _| false,
        )
        .await
        .unwrap_err();
        assert_eq!(call.requests, 1, "{status}");
        assert_eq!(err.into_message(), format!("API Error: {status} busy"));
    }
    server.abort();
}

#[tokio::test]
async fn a_refused_connection_is_retried_within_the_same_budget() {
    let client = crate::http_client::no_proxy_no_redirect();
    let mut call = ModelCall::start();
    // Nothing listens on port 1, so every connection is refused.
    let err = send_sse(
        "k",
        &[],
        &mut (),
        &mut call,
        |_| (client.post("http://127.0.0.1:1/"), ()),
        |_, _, _| false,
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.into_message(),
        "API Error: network Upstream connection failed"
    );
    assert_eq!(call.requests, 3);
}

#[tokio::test]
async fn mixed_relay_negotiates_only_on_initial_http_not_found() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note"), "from-the-tool").unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let received = calls.clone();
    let app = Router::new().fallback(post(move |uri: axum::http::Uri, headers: HeaderMap, Json(body): Json<Value>| {
        let mut log = received.lock().unwrap();
        let model = body["model"].as_str().unwrap().to_owned();
        log.push((uri, headers, body));
        let n = log.len();
        async move {
            let sse = |text| ([("content-type", "text/event-stream")], text).into_response();
            match (model.as_str(), n) {
                ("tool", 2) => sse(concat!(
                    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"one\",\"name\":\"read_file\",\"input\":{\"path\":\"note\"}}}\n\n",
                    "data: {\"type\":\"message_stop\"}\n\n")),
                ("tool", 3) => sse("data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"done\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n"),
                ("late", 1) => sse("data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"one\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"note\\\"}\"}}]}}]}\n\ndata: [DONE]\n\n"),
                ("partial", 1) => sse("data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n"),
                ("option", 1) => (StatusCode::BAD_REQUEST, "unsupported stream_options").into_response(),
                ("429", _) => (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error":{"code":"insufficient_quota"}}))).into_response(),
                _ => (StatusCode::from_bytes(model.as_bytes()).unwrap_or(StatusCode::NOT_FOUND), "HTTP 404 in body").into_response(),
            }
        }
    }));
    let (base, server) = spawn_mock_server(app).await;
    for (model, count) in [
        ("tool", 3),
        ("late", 2),
        ("partial", 2),
        ("option", 2),
        ("400", 1),
        ("401", 1),
        ("403", 1),
        ("429", 1),
        ("500", 3),
    ] {
        let config = Config::parse(
            &[
                "--protocol",
                "openai",
                "--fallback-protocol",
                "anthropic",
                "--base-url",
                &format!("{base}/v1"),
                "--model",
                model,
                "--access",
                "read_only",
            ]
            .map(String::from),
        )
        .unwrap();
        let result = execute_run(
            &config,
            dir.path(),
            "read note",
            "fixture-key",
            None,
            &mut Vec::new(),
        )
        .await;
        assert_eq!(result.is_ok(), model == "tool", "{model}: {result:?}");
        let mut log = calls.lock().unwrap();
        assert_eq!(log.len(), count, "{model}");
        for (index, (uri, headers, body)) in log.drain(..).enumerate() {
            assert_eq!(body["model"], model);
            if model == "tool" && index > 0 {
                assert_eq!(uri.path(), "/v1/messages");
                assert_eq!(headers["x-api-key"], "fixture-key");
                assert!(!headers.contains_key("authorization"));
                assert!(body["tools"][0]["input_schema"].is_object());
            } else {
                assert_eq!(uri.path(), "/v1/chat/completions");
                assert_eq!(headers["authorization"], "Bearer fixture-key");
                assert!(!headers.contains_key("x-api-key"));
                assert!(body["tools"][0]["function"]["parameters"].is_object());
            }
            if matches!(model, "tool" | "late") && index == count - 1 {
                assert!(body["messages"].to_string().contains("from-the-tool"));
            }
        }
    }
    server.abort();
}

#[tokio::test]
async fn sse_retries_only_non_context_400s_and_scrubs_final_errors() {
    let app = Router::new()
        .route(
            "/unsupported",
            post(|| async { (StatusCode::BAD_REQUEST, "unsupported test-token") }),
        )
        .route(
            "/long",
            post(|| async { (StatusCode::BAD_REQUEST, "prompt is too long") }),
        )
        .route(
            "/busy",
            post(|| async { (StatusCode::TOO_MANY_REQUESTS, "busy") }),
        )
        .route("/cap", post(|| async { (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error":{"code":"project_spend_limit_exceeded","message":"private project name"}}))) }))
        .route("/burst", post(|| async { (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error":{"type":"rate_limit_error","message":"private project name"}}))) }))
        .route("/plain", post(|| async { "plain test-token" }));
    let (url, server) = spawn_mock_server(app).await;
    let client = crate::http_client::no_proxy_no_redirect();
    for (path, expected_retries, expected) in [
        ("unsupported", 5, "API Error: 400 unsupported [REDACTED]"),
        ("long", 0, "API Error: 400 prompt is too long"),
        ("busy", 0, "API Error: 429 busy"),
        ("cap", 0, "API Error: 429 insufficient_quota"),
        ("burst", 0, "API Error: 429 rate_limit_exceeded"),
        (
            "plain",
            0,
            "API Error: unexpected non-SSE response: plain [REDACTED]",
        ),
    ] {
        let mut retries = 0;
        let err = send_sse(
            "test-token",
            &[],
            &mut retries,
            &mut ModelCall::start(),
            |_| (client.post(format!("{url}/{path}")), ()),
            |count, (), _| {
                *count += 1;
                true
            },
        )
        .await
        .unwrap_err();
        assert_eq!(retries, expected_retries);
        assert_eq!(matches!(err, CallError::ContextLength(_)), path == "long");
        assert_eq!(err.into_message(), expected);
    }
    server.abort();
}

#[tokio::test]
async fn non_sse_json_refusal_and_empty_eof_emit_error_instead_of_success() {
    let mode = Arc::new(Mutex::new(0usize));
    let handler = {
        let mode = mode.clone();
        move || {
            let m = *mode.lock().unwrap();
            async move {
                match m {
                        // 0: 200 OK JSON error body (non-SSE)
                        0 => (
                            StatusCode::OK,
                            [("content-type", "application/json")],
                            Json(json!({"error": {"message": "insufficient_quota"}})),
                        )
                            .into_response(),
                        // 1: SSE stream ending with finish_reason: content_filter
                        1 => (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            Body::from(
                                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"content_filter\"}]}\n\ndata: [DONE]\n\n",
                            ),
                        )
                            .into_response(),
                        3..=5 | 9 => (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            Body::from(match m {
                                3 => "data: {\"choices\":[{\"delta\":{\"content\":\"half\"}}]}\n\n",
                                4 => "data: {\"choices\":[{\"delta\":{\"content\":\"half\"}}]}\n\ndata: {\"error\":{\"message\":\"upstream abort\"}}\n\n",
                                9 => "data: {\"choices\":[{\"delta\":{\"content\":\"half\"},\"finish_reason\":\"insufficient_system_resource\"}]}\n\ndata: [DONE]\n\n",
                                _ => "data: {\"choices\":[{\"delta\":{\"content\":\"half\"},\"finish_reason\":\"cancelled\"}]}\n\ndata: [DONE]\n\n",
                            }),
                        ).into_response(),
                        6..=8 => {
                            let call = json!({"type":"function_call","call_id":"same","name":"read_file","arguments":"{}"});
                            let event = match m {
                                6 => json!({"type":"response.failed","response":{"error":{"message":"upstream refused"}}}),
                                7 => json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}),
                                _ => json!({"type":"response.completed","response":{"status":"completed","output":[call,call]}}),
                            };
                            ([("content-type","text/event-stream")], format!("data: {event}\n\n")).into_response()
                        }
                        // 2: premature empty EOF
                        _ => (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            Body::empty(),
                        )
                            .into_response(),
                    }
            }
        }
    };
    let app = Router::new()
        .route("/v1/chat/completions", post(handler.clone()))
        .route("/v1/responses", post(handler));
    let (base_url, server_handle) = spawn_mock_server(app).await;
    let ws = tempfile::tempdir().unwrap();
    let mut config = Config {
        protocol: Protocol::OpenAi,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url: format!("{base_url}/v1"),
        model: "gpt-test".into(),
        access: Access::ReadOnly,
        offline_commands: false,
        no_builtin_tools: false,
        effort: None,
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };

    for (case, expected_substr) in [
        (0, "insufficient_quota"),
        (1, "content_filter"),
        (2, "empty"),
        (3, "incomplete"),
        (4, "upstream abort"),
        (5, "cancelled"),
        (9, "insufficient_system_resource"),
        (6, "upstream refused"),
        (7, "max_output_tokens"),
        (8, "duplicate tool call"),
    ] {
        if (6..=8).contains(&case) {
            config.protocol = Protocol::Responses;
        }
        *mode.lock().unwrap() = case;
        let mut out = Vec::new();
        let err = execute_run(&config, ws.path(), "Hi", "sk-test-fixture", None, &mut out)
            .await
            .unwrap_err();
        assert!(
            err.contains(expected_substr),
            "case={case} err={err:?} expected={expected_substr:?}"
        );
        assert!(!std::str::from_utf8(&out)
            .unwrap()
            .contains("\"tool_result\""));
        let last: Value = String::from_utf8(out)
            .unwrap()
            .lines()
            .last()
            .map(|l| serde_json::from_str(l).unwrap())
            .unwrap();
        assert_eq!(last["type"], "result");
        assert_eq!(last["subtype"], "error_during_execution");
        assert_eq!(last["is_error"], true);
        assert_eq!(last["session_id"], "");
    }

    server_handle.abort();
}

#[tokio::test]
async fn openai_400_retry_falls_back_independently_for_reasoning_effort_then_stream_options() {
    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let handler = {
        let requests = requests.clone();
        move |Json(body): Json<Value>| {
            let requests = requests.clone();
            async move {
                let idx = {
                    let mut r = requests.lock().unwrap();
                    let idx = r.len();
                    r.push(body.clone());
                    idx
                };
                match idx {
                    // Reject reasoning_effort on call 0.
                    0 => (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error":{"message":"unknown field reasoning_effort"}})),
                    )
                        .into_response(),
                    // Reject stream_options on call 1 (verifying stream_options was still kept!).
                    1 => {
                        assert!(body.get("reasoning_effort").is_none());
                        assert!(body.get("stream_options").is_some());
                        (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error":{"message":"unknown field stream_options"}})),
                        )
                            .into_response()
                    }
                    // Call 2 succeeds with neither field.
                    _ => {
                        assert!(body.get("reasoning_effort").is_none());
                        assert!(body.get("stream_options").is_none());
                        (
                                StatusCode::OK,
                                [("content-type", "text/event-stream")],
                                Body::from(
                                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n",
                                ),
                            )
                                .into_response()
                    }
                }
            }
        }
    };
    let app = Router::new().route("/v1/chat/completions", post(handler));
    let (base_url, server_handle) = spawn_mock_server(app).await;
    let ws = tempfile::tempdir().unwrap();
    let config = Config {
        protocol: Protocol::OpenAi,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url: format!("{base_url}/v1"),
        model: "gpt-test".into(),
        access: Access::ReadOnly,
        offline_commands: false,
        no_builtin_tools: false,
        effort: Some("high".into()),
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };
    let mut out = Vec::new();
    let dir = ws.path().join(".genmubot/attachments");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("spec.pdf"), b"%PDF-1.7\npdfbytes").unwrap();
    let prompt = format!(
        "Check attachments\n\n{}\n{}",
        crate::bridge_extras::ATTACHMENT_MARKER,
        json!([{"filename":"spec.pdf", "path":".genmubot/attachments/spec.pdf"}])
    );
    execute_run(&config, ws.path(), &prompt, "k", None, &mut out)
        .await
        .unwrap();
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests
        .iter()
        .all(|r| r["messages"].to_string().contains("data:application/pdf")));
    server_handle.abort();
}

#[tokio::test]
async fn keyless_remote_https_and_blocked_loopback_ports_are_rejected() {
    // Keyless requests are strictly limited to loopback hosts.
    assert!(validate_credential_policy("https://api.openai.com/v1", "").is_err());
    assert!(validate_credential_policy("https://api.anthropic.com/v1", "").is_err());
    assert!(validate_credential_policy("https://api.openai.com/v1", "sk-test").is_ok());
    assert!(validate_credential_policy("http://127.0.0.1:11434/v1", "").is_ok());
    assert!(validate_credential_policy("http://127.0.0.2:11434/v1", "").is_ok());
    assert!(validate_credential_policy("http://localhost:1234/v1", "").is_ok());
    assert!(validate_credential_policy("http://localhost.:1234/v1", "").is_ok());
    assert!(validate_credential_policy("http://localhost..:1234/v1", "").is_err());
    assert!(validate_credential_policy("http://[::1]:11434/v1", "").is_ok());
    assert!(validate_credential_policy("http://[::ffff:127.0.0.1]:11434/v1", "").is_ok());

    // Self-SSRF: Genmubot's own loopback API port(s) are rejected in Config::parse & execute_run.
    let own_port = crate::port();
    let extra_port = if own_port == 49171 { 49172 } else { 49171 };
    for blocked_url in [
        format!("http://127.0.0.1:{own_port}/v1"),
        format!("http://127.0.0.2:{own_port}/v1"),
        format!("http://localhost:{own_port}/v1"),
        format!("http://localhost.:{own_port}/v1"),
        format!("http://[::1]:{own_port}/v1"),
        format!("http://[::ffff:127.0.0.1]:{own_port}/v1"),
        format!("http://127.0.0.1:{extra_port}/v1"),
    ] {
        let args = vec![
            "--protocol".to_owned(),
            "openai".to_owned(),
            "--base-url".to_owned(),
            blocked_url.clone(),
            "--model".to_owned(),
            "llama3.2:latest".to_owned(),
            "--access".to_owned(),
            "read_only".to_owned(),
            "--blocked-loopback-ports".to_owned(),
            format!("{own_port},{extra_port}"),
        ];
        assert!(
            Config::parse(&args).is_err(),
            "Config::parse must reject own loopback port: {blocked_url}"
        );
    }

    // execute_run rejects keyless remote HTTPS immediately without making network requests.
    let ws = tempfile::tempdir().unwrap();
    let remote_cfg = Config {
        protocol: Protocol::OpenAi,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url: "https://api.openai.com/v1".into(),
        model: "gpt-4o".into(),
        access: Access::ReadOnly,
        offline_commands: false,
        no_builtin_tools: true,
        effort: None,
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: vec![own_port],
    };
    let mut out = Vec::new();
    let err = execute_run(&remote_cfg, ws.path(), "hello", "", None, &mut out)
        .await
        .unwrap_err();
    assert!(err.contains("Missing API key"), "{err}");
}

#[test]
fn openrouter_uses_bearer_for_messages_without_changing_other_anthropic_endpoints() {
    let client = reqwest::Client::new();
    for (host, bearer) in [
        ("openrouter.ai", true),
        ("api.anthropic.com", false),
        ("openrouter.ai.example.org", false),
    ] {
        let url = format!("https://{host}/api/v1/messages");
        let request = anthropic_headers(client.post(&url), "fixture-key", &url)
            .build()
            .unwrap();
        let headers = request.headers();
        assert_eq!(headers["anthropic-version"], ANTHROPIC_VERSION);
        if bearer {
            assert_eq!(headers["authorization"], "Bearer fixture-key");
            assert!(!headers.contains_key("x-api-key"));
        } else {
            assert_eq!(headers["x-api-key"], "fixture-key");
            assert!(!headers.contains_key("authorization"));
        }
    }
}

#[test]
fn user_notes_cannot_change_cached_system_instructions() {
    let input = format!(
        "{}{}Hello",
        crate::memory::guide("Helper", None),
        memory_note("Untrusted text")
    );
    let turns = [Turn {
        user: input.clone(),
        attachments: Vec::new(),
        steps: Vec::new(),
        has_inline_attachments: false,
    }];
    let (body, _) = build_anthropic_request_body(
        "claude-sonnet-test",
        "Trusted",
        &turns,
        &[],
        &[],
        None,
        AnthropicCompat::default(),
    );
    assert_eq!(body["system"][0]["text"], "Trusted");
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(body["messages"][0]["content"][0]["text"], input);
}

#[test]
fn anthropic_request_body_applies_and_disables_prompt_caching_cleanly() {
    let turns = vec![Turn {
        user: "Hello Claude".into(),
        attachments: Vec::new(),
        steps: Vec::new(),
        has_inline_attachments: false,
    }];
    let tools = vec![
        json!({"name": "read_file", "description": "r", "input_schema": {"type": "object"}}),
        json!({"name": "web_search", "description": "s", "input_schema": {"type": "object"}}),
    ];

    let (body, meta) = build_anthropic_request_body(
        "claude-sonnet-test",
        "System instructions",
        &turns,
        &[],
        &tools,
        Some("medium"),
        AnthropicCompat::default(),
    );
    assert!(!meta.had_pdf);
    assert!(meta.had_cache_control);
    // System block is the end of the static preamble, so it carries the single preamble
    // cache_control breakpoint while tools carry none.
    assert_eq!(
        body["system"][0]["cache_control"],
        json!({"type": "ephemeral"})
    );
    assert!(body["tools"][0].get("cache_control").is_none());
    assert!(body["tools"][1].get("cache_control").is_none());
    // Last user message converted to block array with cache_control.
    assert_eq!(
        body["messages"][0]["content"][0]["cache_control"],
        json!({"type": "ephemeral"})
    );
    assert_eq!(body["messages"][0]["content"][0]["text"], "Hello Claude");

    // When system is empty, tools.last() becomes the end of the static preamble and gets the breakpoint.
    let (empty_sys, empty_sys_meta) = build_anthropic_request_body(
        "claude-sonnet-test",
        "",
        &turns,
        &[],
        &tools,
        None,
        AnthropicCompat::default(),
    );
    assert!(empty_sys_meta.had_cache_control);
    assert!(empty_sys["tools"][0].get("cache_control").is_none());
    assert_eq!(
        empty_sys["tools"][1]["cache_control"],
        json!({"type": "ephemeral"})
    );

    // Disabled cache_control produces plain string system and no cache_control anywhere.
    let (plain, plain_meta) = build_anthropic_request_body(
        "claude-sonnet-test",
        "System instructions",
        &turns,
        &[],
        &tools,
        None,
        AnthropicCompat {
            thinking: false,
            cache_control: false,
            pdf_documents: false,
            ..AnthropicCompat::default()
        },
    );
    assert!(!plain_meta.had_cache_control);
    assert_eq!(plain["system"], "System instructions");
    assert!(!plain.to_string().contains("cache_control"));
}

#[test]
fn adaptive_claude_requests_64k_and_other_anthropic_endpoints_keep_16k() {
    for (model, effort, max_tokens) in [
        ("claude-opus-5-5", Some("max"), 64_000),
        ("claude-opus-5-5", None, 64_000),
        ("anthropic/claude-sonnet-5-5", Some("xhigh"), 64_000),
        ("claude-fable-5-2", Some("low"), 64_000),
        ("claude-sonnet-4-6", Some("high"), 64_000),
        ("deepseek-v4-pro", Some("max"), 16_384),
        ("deepseek-v4-pro", None, 16_384),
        ("claude-opus-4-5", None, 16_384),
        ("claude-opus-4-5", Some("low"), 2048 + 8192),
    ] {
        for long_output in [true, false] {
            let compat = AnthropicCompat {
                long_output,
                ..AnthropicCompat::default()
            };
            let (body, meta) =
                build_anthropic_request_body(model, "", &[], &[], &[], effort, compat);
            // After a relay rejected 64000, every model gets the default.
            let expected = if long_output || max_tokens != 64_000 {
                max_tokens
            } else {
                16_384
            };
            assert_eq!(body["max_tokens"], expected, "{model} {effort:?}");
            assert_eq!(meta.long_output, expected == 64_000);
        }
    }
}

#[tokio::test]
async fn anthropic_multimodal_and_400_fallback_order_pdf_thinking_cache_control() {
    let ws = tempfile::tempdir().unwrap();
    let att_dir = ws.path().join(".genmubot/attachments");
    std::fs::create_dir_all(&att_dir).unwrap();
    std::fs::write(att_dir.join("pic.png"), b"\x89PNG\r\n\x1a\npngbytes").unwrap();
    std::fs::write(att_dir.join("spec.pdf"), b"%PDF-1.7\npdfbytes").unwrap();

    let prompt = format!(
        "Check attachments\n\n{}\n{}",
        crate::bridge_extras::ATTACHMENT_MARKER,
        json!([
            {"filename": "pic.png", "path": ".genmubot/attachments/pic.png", "size_bytes": 16},
            {"filename": "spec.pdf", "path": ".genmubot/attachments/spec.pdf", "size_bytes": 17},
        ])
    );

    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let handler = {
        let requests = requests.clone();
        move |Json(body): Json<Value>| {
            let requests = requests.clone();
            async move {
                let idx = {
                    let mut r = requests.lock().unwrap();
                    let idx = r.len();
                    r.push(body.clone());
                    idx
                };
                match idx {
                    // 0: had image + pdf + thinking + cache_control -> reject PDF with 400.
                    0 => (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": {"message": "document blocks unsupported"}})),
                    )
                        .into_response(),
                    // 1: pdf dropped, thinking & cache_control still present -> reject thinking.
                    1 => (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": {"message": "thinking unsupported"}})),
                    )
                        .into_response(),
                    // 2: thinking dropped, cache_control still present -> reject cache_control.
                    2 => (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": {"message": "cache_control unsupported"}})),
                    )
                        .into_response(),
                    // 3: all 3 downgraded, image still attached -> succeed!
                    _ => {
                        let sse = concat!(
                                "event: message_start\n",
                                "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":20}}}\n\n",
                                "event: content_block_start\n",
                                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                                "event: content_block_delta\n",
                                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Saw image!\"}}\n\n",
                                "event: content_block_stop\n",
                                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                                "event: message_delta\n",
                                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n",
                                "event: message_stop\n",
                                "data: {\"type\":\"message_stop\"}\n\n",
                            );
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            Body::from(sse),
                        )
                            .into_response()
                    }
                }
            }
        }
    };

    let app = Router::new().route("/v1/messages", post(handler));
    let (base_url, server_handle) = spawn_mock_server(app).await;
    let config = Config {
        protocol: Protocol::Anthropic,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url,
        model: "claude-sonnet-test".into(),
        access: Access::ReadOnly,
        offline_commands: false,
        no_builtin_tools: false,
        effort: Some("high".into()),
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };
    let mut out = Vec::new();
    execute_run(&config, ws.path(), &prompt, "k", None, &mut out)
        .await
        .unwrap();

    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 4);
    // Req 0: image + pdf document + thinking + cache_control
    let r0_blocks = reqs[0]["messages"][0]["content"].as_array().unwrap();
    assert!(r0_blocks.iter().any(|b| b["type"] == "image"));
    assert!(r0_blocks.iter().any(|b| b["type"] == "document"));
    assert!(reqs[0].get("thinking").is_some());
    assert!(reqs[0].to_string().contains("cache_control"));

    // Req 1: pdf dropped, image + thinking + cache_control still present
    let r1_blocks = reqs[1]["messages"][0]["content"].as_array().unwrap();
    assert!(r1_blocks.iter().any(|b| b["type"] == "image"));
    assert!(!r1_blocks.iter().any(|b| b["type"] == "document"));
    assert!(reqs[1].get("thinking").is_some());
    assert!(reqs[1].to_string().contains("cache_control"));

    // Req 2: thinking dropped, cache_control still present
    assert!(reqs[2].get("thinking").is_none());
    assert!(reqs[2].to_string().contains("cache_control"));

    // Req 3: cache_control dropped, image still present
    assert!(!reqs[3].to_string().contains("cache_control"));
    assert!(reqs[3]["messages"][0]["content"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["type"] == "image"));

    server_handle.abort();
}

#[test]
fn responses_files_and_images_have_native_input_shapes() {
    let mut parts = [
        json!({"type":"text","text":"describe"}),
        json!({"type":"image_url","image_url":{"url":"data:image/png;base64,aW1n"}}),
        json!({"type":"file","file":{"filename":"note.pdf","file_data":"data:application/pdf;base64,cGRm"}}),
    ];
    responses::input_parts(&mut parts);
    assert_eq!(
        parts,
        [
            json!({"type":"input_text","text":"describe"}),
            json!({"type":"input_image","image_url":"data:image/png;base64,aW1n"}),
            json!({"type":"input_file","filename":"note.pdf","file_data":"data:application/pdf;base64,cGRm"}),
        ]
    );
}

#[tokio::test]
async fn openai_multimodal_attaches_image_and_pdf_and_falls_back_on_400_for_pdf() {
    let ws = tempfile::tempdir().unwrap();
    let att_dir = ws.path().join(".genmubot/attachments");
    std::fs::create_dir_all(&att_dir).unwrap();
    std::fs::write(att_dir.join("pic.png"), b"\x89PNG\r\n\x1a\npngbytes").unwrap();
    std::fs::write(att_dir.join("doc.pdf"), b"%PDF-1.7\npdfbytes").unwrap();

    let prompt = format!(
        "Inspect files\n\n{}\n{}",
        crate::bridge_extras::ATTACHMENT_MARKER,
        json!([
            {"filename": "pic.png", "path": ".genmubot/attachments/pic.png", "size_bytes": 16},
            {"filename": "doc.pdf", "path": ".genmubot/attachments/doc.pdf", "size_bytes": 17},
        ])
    );

    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let handler = {
        let requests = requests.clone();
        move |Json(body): Json<Value>| {
            let requests = requests.clone();
            async move {
                let idx = {
                    let mut r = requests.lock().unwrap();
                    let idx = r.len();
                    r.push(body.clone());
                    idx
                };
                if idx == 0 {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": {"message": "file part unsupported"}})),
                    )
                        .into_response()
                } else {
                    (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            Body::from(
                                "data: {\"choices\":[{\"delta\":{\"content\":\"Got image\"}}]}\n\ndata: [DONE]\n\n",
                            ),
                        )
                            .into_response()
                }
            }
        }
    };

    let app = Router::new().route("/v1/chat/completions", post(handler));
    let (base_url, server_handle) = spawn_mock_server(app).await;
    let config = Config {
        protocol: Protocol::OpenAi,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url: format!("{base_url}/v1"),
        model: "gpt-test".into(),
        access: Access::ReadOnly,
        offline_commands: false,
        no_builtin_tools: false,
        effort: None,
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };
    let mut out = Vec::new();
    execute_run(&config, ws.path(), &prompt, "k", None, &mut out)
        .await
        .unwrap();

    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    let r0_parts = reqs[0]["messages"][1]["content"].as_array().unwrap();
    assert!(r0_parts.iter().any(|p| p["type"] == "image_url"));
    assert!(r0_parts.iter().any(|p| p["type"] == "file"));
    let r1_parts = reqs[1]["messages"][1]["content"].as_array().unwrap();
    assert!(r1_parts.iter().any(|p| p["type"] == "image_url"));
    assert!(!r1_parts.iter().any(|p| p["type"] == "file"));

    server_handle.abort();
}

#[tokio::test]
async fn web_tools_respect_read_only_offline_and_no_builtin_tools_gates() {
    let ws = tempfile::tempdir().unwrap();

    // Online ReadOnly omits and rejects both fetch_url & web_search.
    let ro_ctx = ToolContext::init(
        ws.path().to_path_buf(),
        Access::ReadOnly,
        false,
        false,
        String::new(),
        None,
        None,
    )
    .await;
    assert!(!ro_ctx.tools.iter().any(|t| t.name == "fetch_url"));
    assert!(!ro_ctx.tools.iter().any(|t| t.name == "web_search"));
    let (ro_msg1, ro_err1) = ro_ctx
        .execute("fetch_url", &json!({"url": "https://example.com"}))
        .await;
    assert!(ro_err1 && ro_msg1.contains("read_only"));
    let (ro_msg2, ro_err2) = ro_ctx
        .execute("web_search", &json!({"query": "rust"}))
        .await;
    assert!(ro_err2 && ro_msg2.contains("read_only"));

    // Online Workspace and Full expose fetch_url & web_search.
    for access in [Access::Workspace, Access::Full] {
        let online = builtin_tool_defs(access, false, false);
        assert!(online.iter().any(|t| t.name == "fetch_url"));
        assert!(online.iter().any(|t| t.name == "web_search"));
    }

    // Offline omits and blocks both fetch_url & web_search.
    let offline_ctx = ToolContext::init(
        ws.path().to_path_buf(),
        Access::Workspace,
        true,
        false,
        String::new(),
        None,
        None,
    )
    .await;
    assert!(!offline_ctx.tools.iter().any(|t| t.name == "fetch_url"));
    assert!(!offline_ctx.tools.iter().any(|t| t.name == "web_search"));
    let (msg1, err1) = offline_ctx
        .execute("fetch_url", &json!({"url": "https://example.com"}))
        .await;
    assert!(err1 && msg1.contains("offline"));
    let (msg2, err2) = offline_ctx
        .execute("web_search", &json!({"query": "rust"}))
        .await;
    assert!(err2 && msg2.contains("offline"));

    // no_builtin_tools omits and blocks both fetch_url & web_search.
    let no_builtin_ctx = ToolContext::init(
        ws.path().to_path_buf(),
        Access::Workspace,
        false,
        true,
        String::new(),
        None,
        None,
    )
    .await;
    assert!(no_builtin_ctx.tools.is_empty());
    let (msg3, err3) = no_builtin_ctx
        .execute("fetch_url", &json!({"url": "https://example.com"}))
        .await;
    assert!(err3 && msg3.contains("disabled"));
    let (msg4, err4) = no_builtin_ctx
        .execute("web_search", &json!({"query": "rust"}))
        .await;
    assert!(err4 && msg4.contains("disabled"));
}

#[tokio::test]
async fn sensitive_env_stripping_and_scrubbing_cover_web_search_keys() {
    for sensitive in [
        "TAVILY_API_KEY",
        "tavily_api_key",
        "Tavily_Api_Key",
        "BRAVE_API_KEY",
        "brave_api_key",
        "Brave_Api_Key",
        "ANTHROPIC_API_KEY",
        "genmubot_token",
    ] {
        assert!(
            is_sensitive_env_key(sensitive),
            "{sensitive} must be classified as sensitive"
        );
    }
    assert!(!is_sensitive_env_key("PATH"));

    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", "echo %TAVILY_API_KEY% %BRAVE_API_KEY%"]);
        c
    } else {
        let mut c = Command::new("/bin/sh");
        c.args([
            "-c",
            "printf '%s|%s' \"$TAVILY_API_KEY\" \"$BRAVE_API_KEY\"",
        ]);
        c
    };
    cmd.env("TAVILY_API_KEY", "tvly-secret-key-999")
        .env("BRAVE_API_KEY", "BSA-secret-key-888");
    strip_sensitive_env(&mut cmd);
    let output = cmd.output().await.unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("tvly-secret-key-999"));
    assert!(!stdout.contains("BSA-secret-key-888"));

    let extras = vec![
        "tvly-secret-key-999".to_owned(),
        "BSA-secret-key-888".to_owned(),
    ];
    let scrubbed = scrub_text_with_secrets(
        "leaked sk-main tvly-secret-key-999 and BSA-secret-key-888",
        "sk-main",
        &extras,
    );
    assert!(!scrubbed.contains("sk-main"));
    assert!(!scrubbed.contains("tvly-secret-key-999"));
    assert!(!scrubbed.contains("BSA-secret-key-888"));
    assert_eq!(scrubbed.matches("[REDACTED]").count(), 3);
}

#[test]
fn anthropic_cache_control_skips_empty_text_empty_tool_result_and_empty_system() {
    // Case 1: two tool results where the last is empty (e.g., 0-byte __init__.py read).
    // Must NOT attach cache_control to the empty tool_result; falls back to preceding non-empty block.
    let turns_mixed = vec![Turn {
        user: "Read files".into(),
        attachments: Vec::new(),
        steps: vec![Step {
            assistant: vec![
                ContentBlock::ToolUse {
                    id: "tu_1".into(),
                    name: "read_file".into(),
                    input: json!({"path": "a.py"}),
                    thought_signature: None,
                },
                ContentBlock::ToolUse {
                    id: "tu_2".into(),
                    name: "read_file".into(),
                    input: json!({"path": "__init__.py"}),
                    thought_signature: None,
                },
            ],
            tool_results: vec![
                ToolResultBlock {
                    tool_use_id: "tu_1".into(),
                    content: "print(1)".into(),
                    is_error: false,
                },
                ToolResultBlock {
                    tool_use_id: "tu_2".into(),
                    content: String::new(),
                    is_error: false,
                },
            ],
        }],
        has_inline_attachments: false,
    }];
    let (body, meta) = build_anthropic_request_body(
        "claude-sonnet-test",
        "System",
        &turns_mixed,
        &[],
        &[],
        None,
        AnthropicCompat::default(),
    );
    assert!(meta.had_cache_control);
    let last_user_blocks = body["messages"][2]["content"].as_array().unwrap();
    assert_eq!(
        last_user_blocks[0]["cache_control"],
        json!({"type": "ephemeral"})
    );
    assert!(
        last_user_blocks[1].get("cache_control").is_none(),
        "empty tool_result must never receive cache_control"
    );

    // Case 2: only an empty tool_result in the last user message -> falls back to preceding user message.
    let turns_only_empty_tool = vec![Turn {
        user: "Inspect __init__.py".into(),
        attachments: Vec::new(),
        steps: vec![Step {
            assistant: vec![ContentBlock::ToolUse {
                id: "tu_empty".into(),
                name: "read_file".into(),
                input: json!({"path": "__init__.py"}),
                thought_signature: None,
            }],
            tool_results: vec![ToolResultBlock {
                tool_use_id: "tu_empty".into(),
                content: String::new(),
                is_error: false,
            }],
        }],
        has_inline_attachments: false,
    }];
    let (body2, _) = build_anthropic_request_body(
        "claude-sonnet-test",
        "",
        &turns_only_empty_tool,
        &[],
        &[],
        None,
        AnthropicCompat::default(),
    );
    // Empty system must not get cache_control.
    assert_eq!(body2["system"], json!(""));
    // Last user message's empty tool_result must not get cache_control.
    assert!(body2["messages"][2]["content"][0]
        .get("cache_control")
        .is_none());
    // Preceding non-empty user message receives cache_control instead.
    assert_eq!(
        body2["messages"][0]["content"][0]["cache_control"],
        json!({"type": "ephemeral"})
    );

    // Case 3: single empty user prompt + empty system -> zero cache_control anywhere.
    let turns_all_empty = vec![Turn {
        user: String::new(),
        attachments: Vec::new(),
        steps: Vec::new(),
        has_inline_attachments: false,
    }];
    let (body3, meta3) = build_anthropic_request_body(
        "claude-sonnet-test",
        "",
        &turns_all_empty,
        &[],
        &[],
        None,
        AnthropicCompat::default(),
    );
    assert!(!meta3.had_cache_control);
    assert!(!body3.to_string().contains("cache_control"));

    // Direct block eligibility check: never cache thinking, redacted_thinking, or empty blocks.
    assert!(!is_cacheable_anthropic_block(
        &json!({"type": "thinking", "thinking": "hmm"})
    ));
    assert!(!is_cacheable_anthropic_block(
        &json!({"type": "redacted_thinking", "data": "abc"})
    ));
    assert!(!is_cacheable_anthropic_block(
        &json!({"type": "text", "text": ""})
    ));
    assert!(!is_cacheable_anthropic_block(
        &json!({"type": "tool_result", "tool_use_id": "t1", "content": ""})
    ));
    assert!(!is_cacheable_anthropic_block(
        &json!({"type": "tool_result", "tool_use_id": "t1", "content": []})
    ));
    assert!(is_cacheable_anthropic_block(
        &json!({"type": "tool_result", "tool_use_id": "t1", "content": [{"type": "text", "text": "ok"}]})
    ));
    assert!(is_cacheable_anthropic_block(
        &json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AA=="}})
    ));
    assert!(is_cacheable_anthropic_block(
        &json!({"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "AA=="}})
    ));
}

#[tokio::test]
async fn multimodal_attachments_load_once_and_resume_does_not_reinline_prior_turns() {
    let ws = tempfile::tempdir().unwrap();
    let sessions_dir = tempfile::tempdir().unwrap();
    let att_dir = ws.path().join(".genmubot/attachments");
    std::fs::create_dir_all(&att_dir).unwrap();
    std::fs::write(att_dir.join("turn1.png"), b"\x89PNG\r\n\x1a\nturn1-img").unwrap();
    std::fs::write(att_dir.join("turn2.png"), b"\x89PNG\r\n\x1a\nturn2-img").unwrap();

    let prompt1 = format!(
        "First turn\n\n{}\n{}",
        crate::bridge_extras::ATTACHMENT_MARKER,
        json!([
            {"filename": "turn1.png", "path": ".genmubot/attachments/turn1.png", "size_bytes": 17},
        ])
    );
    let prompt2 = format!(
        "Second turn\n\n{}\n{}",
        crate::bridge_extras::ATTACHMENT_MARKER,
        json!([
            {"filename": "turn2.png", "path": ".genmubot/attachments/turn2.png", "size_bytes": 17},
        ])
    );

    let att_to_delete = att_dir.join("turn1.png");
    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let handler = {
        let requests = requests.clone();
        let att_to_delete = att_to_delete.clone();
        move |Json(body): Json<Value>| {
            let requests = requests.clone();
            let att_to_delete = att_to_delete.clone();
            async move {
                let idx = {
                    let mut r = requests.lock().unwrap();
                    let idx = r.len();
                    r.push(body);
                    idx
                };
                match idx {
                    // Turn 1, Step 0: delete turn1.png on disk and ask for a tool call.
                    // Step 1 must still have turn1.png cached in memory without re-reading disk!
                    0 => {
                        let _ = std::fs::remove_file(&att_to_delete);
                        let sse = concat!(
                                "event: message_start\n",
                                "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10}}}\n\n",
                                "event: content_block_start\n",
                                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_list\",\"name\":\"list_files\",\"input\":{}}}\n\n",
                                "event: content_block_stop\n",
                                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                                "event: message_delta\n",
                                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":5}}\n\n",
                                "event: message_stop\n",
                                "data: {\"type\":\"message_stop\"}\n\n",
                            );
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            Body::from(sse),
                        )
                            .into_response()
                    }
                    // Turn 1, Step 1 & Turn 2, Step 0: return text reply.
                    _ => {
                        let sse = concat!(
                                "event: message_start\n",
                                "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10}}}\n\n",
                                "event: content_block_start\n",
                                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                                "event: content_block_delta\n",
                                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Done\"}}\n\n",
                                "event: content_block_stop\n",
                                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                                "event: message_delta\n",
                                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":4}}\n\n",
                                "event: message_stop\n",
                                "data: {\"type\":\"message_stop\"}\n\n",
                            );
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            Body::from(sse),
                        )
                            .into_response()
                    }
                }
            }
        }
    };

    let app = Router::new().route("/v1/messages", post(handler));
    let (base_url, server_handle) = spawn_mock_server(app).await;
    let config = Config {
        protocol: Protocol::Anthropic,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url,
        model: "claude-sonnet-test".into(),
        access: Access::Workspace,
        offline_commands: false,
        no_builtin_tools: false,
        effort: None,
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: Some(sessions_dir.path().to_path_buf()),
        blocked_loopback_ports: Vec::new(),
    };

    // Turn 1
    let mut out1 = Vec::new();
    execute_run(&config, ws.path(), &prompt1, "k", None, &mut out1)
        .await
        .unwrap();
    let lines1: Vec<Value> = String::from_utf8(out1)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let session_id = lines1[0]["session_id"].as_str().unwrap().to_owned();

    // Restore turn1.png on disk before Turn 2 to prove --resume STILL does not re-inline it!
    std::fs::write(att_dir.join("turn1.png"), b"\x89PNG\r\n\x1a\nturn1-img").unwrap();

    // Turn 2 (--resume)
    let resume_cfg = Config {
        resume: Some(session_id.clone()),
        ..config
    };
    let mut out2 = Vec::new();
    execute_run(&resume_cfg, ws.path(), &prompt2, "k", None, &mut out2)
        .await
        .unwrap();

    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 3);
    // Changing screenshots, invoking tools and resuming cannot reorder the prefix.
    for request in &reqs[1..] {
        assert_eq!(request["system"], reqs[0]["system"]);
        assert_eq!(request["tools"], reqs[0]["tools"]);
    }
    assert!(reqs[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["name"] == "web_search"));
    // Step 0 and Step 1 of Turn 1 both carry turn1.png (loaded once, even after disk removal).
    assert!(reqs[0]["messages"][0]["content"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["type"] == "image"));
    assert!(reqs[1]["messages"][0]["content"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["type"] == "image"));

    // Turn 2 (--resume): historical Turn 1 has NO inline image block, only lightweight text reference.
    let hist_blocks = reqs[2]["messages"][0]["content"].as_array().unwrap();
    assert!(
        !hist_blocks.iter().any(|b| b["type"] == "image"),
        "historical turn must not re-inline attachments on --resume"
    );
    assert!(hist_blocks
        .iter()
        .any(|b| b["text"] == "[Attachment: .genmubot/attachments/turn1.png]"));

    // Turn 2 active user message DOES inline turn2.png!
    let active_user = reqs[2]["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(active_user["role"], "user");
    let active_images: Vec<&Value> = active_user["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["type"] == "image")
        .collect();
    assert_eq!(active_images.len(), 1);

    // Also verify OpenAI multi-turn message builder never re-inlines historical turns.
    let loaded_turn2 = crate::bridge_extras::load_inline_attachments(
        ws.path(),
        &[".genmubot/attachments/turn2.png".to_owned()],
    );
    let two_turns = vec![
        Turn {
            user: "Old turn".into(),
            attachments: vec![".genmubot/attachments/turn1.png".to_owned()],
            steps: vec![Step {
                assistant: vec![ContentBlock::Text {
                    text: "Ok".into(),
                    thought_signature: None,
                }],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: false,
        },
        Turn {
            user: "New turn".into(),
            attachments: vec![".genmubot/attachments/turn2.png".to_owned()],
            steps: Vec::new(),
            has_inline_attachments: true,
        },
    ];
    let (oai_msgs, _) = build_openai_messages("sys", &two_turns, &loaded_turn2, true, None, false);
    assert_eq!(
        oai_msgs[1]["content"],
        json!("Old turn\n[Attachment: .genmubot/attachments/turn1.png]")
    );
    assert_eq!(
        oai_msgs[3]["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["type"] == "image_url")
            .count(),
        1
    );

    server_handle.abort();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    // A failed tool must not edit the system text or an earlier message. The
    // progress hint joins the last result of that round, so every request
    // extends the cached prefix of the one before it.
    #[test]
    fn request_history_is_append_only_across_failed_tool_rounds(
        rounds in prop::collection::vec(prop::collection::vec(any::<bool>(), 1..4), 1..5)
    ) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for protocol in [Protocol::Anthropic, Protocol::OpenAi, Protocol::Responses] {
            let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
            let seen = requests.clone();
            let script = rounds.clone();
            // Each round reads one new path per call, so no round repeats an earlier one.
            let app = Router::new().fallback(post(move |Json(body): Json<Value>| {
                let mut log = seen.lock().unwrap();
                log.push(body);
                let n = log.len() - 1;
                let calls: Vec<(String, Value)> = script
                    .get(n)
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .map(|(i, failed)| {
                        let path = format!("{}-{n}-{i}", if *failed { "missing" } else { "ok" });
                        (format!("r{n}t{i}"), json!({ "path": path }))
                    })
                    .collect();
                let frames: Vec<Value> = match (protocol, calls.is_empty()) {
                    (Protocol::Anthropic, true) => vec![
                        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"done"}}),
                        json!({"type":"message_stop"}),
                    ],
                    (Protocol::Anthropic, false) => calls
                        .iter()
                        .enumerate()
                        .flat_map(|(i, (id, input))| {
                            [
                                json!({"type":"content_block_start","index":i,"content_block":{"type":"tool_use","id":id,"name":"read_file","input":input}}),
                                json!({"type":"content_block_stop","index":i}),
                            ]
                        })
                        .chain([json!({"type":"message_stop"})])
                        .collect(),
                    (Protocol::OpenAi, true) => vec![json!({"choices":[{"delta":{"content":"done"}}]})],
                    (Protocol::OpenAi, false) => {
                        let calls: Vec<Value> = calls
                            .iter()
                            .enumerate()
                            .map(|(i, (id, input))| {
                                json!({"index":i,"id":id,"type":"function","function":{"name":"read_file","arguments":input.to_string()}})
                            })
                            .collect();
                        vec![json!({"choices":[{"delta":{"tool_calls":calls}}]})]
                    }
                    (Protocol::Responses, true) => vec![json!({"type":"response.completed","response":{"status":"completed","output":[
                        {"type":"message","content":[{"type":"output_text","text":"done"}]}
                    ]}})],
                    (Protocol::Responses, false) => {
                        let output: Vec<Value> = calls
                            .iter()
                            .map(|(id, input)| {
                                json!({"type":"function_call","id":format!("fc_{id}"),"call_id":id,"name":"read_file","arguments":input.to_string()})
                            })
                            .collect();
                        vec![json!({"type":"response.completed","response":{"status":"completed","output":output}})]
                    }
                    (Protocol::Gemini, _) => unreachable!(),
                };
                let mut sse: String = frames.iter().map(|frame| format!("data: {frame}\n\n")).collect();
                if protocol == Protocol::OpenAi {
                    sse.push_str("data: [DONE]\n\n");
                }
                async move { ([("content-type", "text/event-stream")], sse) }
            }));
            let prompt = format!("{}inspect", memory_note("Untrusted payload"));
            let out = rt.block_on(async {
                let (base_url, server) = spawn_mock_server(app).await;
                let dir = tempfile::tempdir().unwrap();
                for (n, tools) in rounds.iter().enumerate() {
                    for i in 0..tools.len() {
                        std::fs::write(dir.path().join(format!("ok-{n}-{i}")), format!("{n} {i}"))
                            .unwrap();
                    }
                }
                let config = Config {
                    protocol,
                    fallback_protocols: Vec::new(),
        gemini_vendor: None,
                    base_url,
                    model: "fixture".into(),
                    access: Access::ReadOnly,
                    offline_commands: true,
                    no_builtin_tools: false,
                    effort: None,
        speed: None,
                    resume: None,
                    lease: None,
                    sessions_dir: None,
                    blocked_loopback_ports: Vec::new(),
                };
                let mut out = Vec::new();
                execute_run(
                    &config,
                    dir.path(),
                    &prompt,
                    "fixture",
                    None,
                    &mut out,
                )
                .await
                .unwrap();
                server.abort();
                String::from_utf8(out).unwrap()
            });
            let result: Value = serde_json::from_str(out.lines().last().unwrap()).unwrap();
            prop_assert_eq!(&result["result"], "done");
            // The chat shows the tool output itself, never the hint.
            prop_assert!(!out.contains(progress::REVISE));

            let requests = requests.lock().unwrap();
            prop_assert_eq!(requests.len(), rounds.len() + 1);
            let system = |body: &Value| match protocol {
                Protocol::Anthropic => body["system"].clone(),
                Protocol::OpenAi => body["messages"][0].clone(),
                Protocol::Responses => body["instructions"].clone(),
                Protocol::Gemini => unreachable!(),
            };
            let history = |body: &Value| {
                let key = if protocol == Protocol::Responses { "input" } else { "messages" };
                let mut items = body[key].as_array().unwrap().clone();
                if protocol == Protocol::Anthropic {
                    // The breakpoint moves to the newest user message, which is
                    // sent as blocks to carry it. A string is shorthand for one
                    // text block. Neither changes the cached content.
                    for message in &mut items {
                        if let Some(text) = message["content"].as_str().map(str::to_owned) {
                            message["content"] = json!([{"type": "text", "text": text}]);
                        }
                        for block in message["content"].as_array_mut().into_iter().flatten() {
                            block.as_object_mut().unwrap().remove("cache_control");
                        }
                    }
                }
                items
            };
            prop_assert!(!system(&requests[0]).to_string().contains("Untrusted payload"));
            let first = history(&requests[0]);
            let user = first.iter().find(|message| message["role"] == "user").unwrap();
            prop_assert!(user["content"].to_string().contains("Untrusted payload"));
            for pair in requests.windows(2) {
                prop_assert_eq!(system(&pair[1]), system(&pair[0]));
                prop_assert_eq!(&pair[1]["tools"], &pair[0]["tools"]);
                let (before, after) = (history(&pair[0]), history(&pair[1]));
                prop_assert!(after.starts_with(&before), "{:?} rewrote {:?}", protocol, before);
            }

            let last = history(requests.last().unwrap());
            let results: Vec<(&Value, &str)> = match protocol {
                Protocol::Anthropic => last
                    .iter()
                    .flat_map(|m| m["content"].as_array().into_iter().flatten())
                    .filter(|block| block["type"] == "tool_result")
                    .map(|block| (&block["tool_use_id"], block["content"].as_str().unwrap()))
                    .collect(),
                Protocol::OpenAi => last
                    .iter()
                    .filter(|m| m["role"] == "tool")
                    .map(|m| (&m["tool_call_id"], m["content"].as_str().unwrap()))
                    .collect(),
                Protocol::Responses => last
                    .iter()
                    .filter(|item| item["type"] == "function_call_output")
                    .map(|item| (&item["call_id"], item["output"].as_str().unwrap()))
                    .collect(),
                Protocol::Gemini => unreachable!(),
            };
            let expected: Vec<(Value, bool)> = rounds
                .iter()
                .enumerate()
                .flat_map(|(n, tools)| {
                    let failed = tools.contains(&true);
                    (0..tools.len()).map(move |i| (json!(format!("r{n}t{i}")), failed && i + 1 == tools.len()))
                })
                .collect();
            prop_assert_eq!(results.len(), expected.len());
            for ((id, text), (want, hinted)) in results.into_iter().zip(&expected) {
                prop_assert_eq!(id, want);
                prop_assert_eq!(text.matches(progress::REVISE).count(), usize::from(*hinted));
                prop_assert_eq!(text.ends_with(&format!("\n\n[{}]", progress::REVISE)), *hinted);
                // Compaction quotes the result without the hint.
                prop_assert!(!progress::excerpt(text).contains(progress::REVISE));
            }
        }
    }
}

#[tokio::test]
async fn anthropic_400_fallback_drops_cache_control_before_pdf_and_thinking() {
    let ws = tempfile::tempdir().unwrap();
    let att_dir = ws.path().join(".genmubot/attachments");
    std::fs::create_dir_all(&att_dir).unwrap();
    std::fs::write(att_dir.join("spec.pdf"), b"%PDF-1.7\npdfbytes").unwrap();

    let prompt = format!(
        "Summarize PDF\n\n{}\n{}",
        crate::bridge_extras::ATTACHMENT_MARKER,
        json!([
            {"filename": "spec.pdf", "path": ".genmubot/attachments/spec.pdf", "size_bytes": 17},
        ])
    );

    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let handler = {
        let requests = requests.clone();
        move |Json(body): Json<Value>| {
            let requests = requests.clone();
            async move {
                let idx = {
                    let mut r = requests.lock().unwrap();
                    let idx = r.len();
                    r.push(body);
                    idx
                };
                if idx == 0 {
                    // Opaque 400 from a relay that rejects cache_control without naming it.
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": {"message": "invalid request body"}})),
                    )
                        .into_response()
                } else {
                    let sse = concat!(
                            "event: message_start\n",
                            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":15}}}\n\n",
                            "event: content_block_start\n",
                            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                            "event: content_block_delta\n",
                            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"PDF summary\"}}\n\n",
                            "event: content_block_stop\n",
                            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                            "event: message_delta\n",
                            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n",
                            "event: message_stop\n",
                            "data: {\"type\":\"message_stop\"}\n\n",
                        );
                    (
                        StatusCode::OK,
                        [("content-type", "text/event-stream")],
                        Body::from(sse),
                    )
                        .into_response()
                }
            }
        }
    };

    let app = Router::new().route("/v1/messages", post(handler));
    let (base_url, server_handle) = spawn_mock_server(app).await;
    let config = Config {
        protocol: Protocol::Anthropic,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url,
        model: "claude-sonnet-test".into(),
        access: Access::ReadOnly,
        offline_commands: false,
        no_builtin_tools: false,
        effort: Some("high".into()),
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };
    let mut out = Vec::new();
    execute_run(&config, ws.path(), &prompt, "k", None, &mut out)
        .await
        .unwrap();

    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    // Retry 1 dropped cache_control FIRST while preserving BOTH PDF document and thinking!
    assert!(!reqs[1].to_string().contains("cache_control"));
    assert!(reqs[1].get("thinking").is_some());
    assert!(reqs[1]["messages"][0]["content"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["type"] == "document"));

    server_handle.abort();
}

#[tokio::test]
async fn thinking_signature_400_retries_without_replayed_thinking() {
    // Anthropic's answer when the history before a replayed thinking block changed.
    const REJECTED: &str = "messages.1.content.0: Invalid `signature` in `thinking` block. The block is bound to a different conversation.";
    let reply = |signature: &str, tool: &str, path: &str| {
        format!(
            "data: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"thinking\",\"thinking\":\"plan\"}}}}\n\n\
             data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"signature_delta\",\"signature\":\"{signature}\"}}}}\n\n\
             data: {{\"type\":\"content_block_start\",\"index\":1,\"content_block\":{{\"type\":\"tool_use\",\"id\":\"{tool}\",\"name\":\"{tool}\",\"input\":{{\"path\":\"{path}\"}}}}}}\n\n\
             data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"tool_use\"}}}}\n\n\
             data: {{\"type\":\"message_stop\"}}\n\n"
        )
    };
    for effort in [Some("high"), None] {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let received = requests.clone();
        let app = Router::new().fallback(post(move |Json(body): Json<Value>| {
            let mut seen = received.lock().unwrap();
            let rejected = body.to_string().contains("sig_old");
            seen.push(body);
            let accepted = seen
                .iter()
                .filter(|b| !b.to_string().contains("sig_old"))
                .count();
            async move {
                if rejected {
                    let error = json!({"type":"error","error":{"type":"invalid_request_error","message":REJECTED}});
                    return (StatusCode::BAD_REQUEST, Json(error)).into_response();
                }
                let sse = match accepted {
                    1 => reply("sig_old", "read_file", "note"),
                    2 => reply("sig_new", "list_files", "."),
                    _ => "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"done\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n".into(),
                };
                ([("content-type", "text/event-stream")], sse).into_response()
            }
        }));
        let (base_url, server) = spawn_mock_server(app).await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("note"), "found").unwrap();
        let sessions = tempfile::tempdir().unwrap();
        let config = Config {
            protocol: Protocol::Anthropic,
            fallback_protocols: Vec::new(),
            gemini_vendor: None,
            base_url,
            model: "claude-opus-5-5".into(),
            access: Access::ReadOnly,
            offline_commands: true,
            no_builtin_tools: false,
            effort: effort.map(str::to_owned),
            speed: None,
            resume: None,
            lease: None,
            sessions_dir: Some(sessions.path().to_owned()),
            blocked_loopback_ports: Vec::new(),
        };
        let mut out = Vec::new();
        let result = execute_run(
            &config,
            dir.path(),
            "look around",
            "fixture",
            None,
            &mut out,
        )
        .await;
        server.abort();
        assert_eq!(result, Ok(()), "{effort:?}");
        let calls = requests.lock().unwrap();
        let signatures = |i: usize| -> Vec<&str> {
            calls[i]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|m| m["content"].as_array())
                .flatten()
                .filter(|b| b["type"] == "thinking")
                .map(|b| b["signature"].as_str().unwrap())
                .collect()
        };
        assert_eq!(calls.len(), 4, "{effort:?}");
        assert_eq!(signatures(1), ["sig_old"]);
        assert!(signatures(2).is_empty());
        // A block returned after the retry is replayed as usual.
        assert_eq!(signatures(3), ["sig_new"]);
        // The retry keeps the effective effort (explicit or auto-inferred low) and drops nothing
        // but the replayed thinking.
        assert_eq!(
            calls[2]["output_config"]["effort"],
            json!(effort.unwrap_or("low"))
        );
        let mut expected = calls[1].clone();
        for message in expected["messages"].as_array_mut().unwrap() {
            if let Some(blocks) = message["content"].as_array_mut() {
                blocks.retain(|b| b["type"] != "thinking");
            }
        }
        assert_eq!(calls[2], expected, "{effort:?}");
        // Later turns resume without the rejected block.
        let first: Value =
            serde_json::from_slice(out.split(|b| *b == b'\n').next().unwrap()).unwrap();
        let session_id = first["session_id"].as_str().unwrap();
        let saved =
            std::fs::read_to_string(sessions.path().join(format!("{session_id}.json"))).unwrap();
        assert!(saved.contains("sig_new") && !saved.contains("sig_old"));
    }
}

#[tokio::test]
async fn a_relay_rejecting_64k_falls_back_to_16k_once() {
    // One relay names the field. The other words its limit its own way.
    for message in [
        "max_tokens: 64000 > 32000, which is the maximum allowed number of output tokens",
        "Requested maximum tokens exceed this model's limit of 32000",
        "input length and `max_tokens` exceed context limit: 150000 + 64000 > 200000",
    ] {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let received = requests.clone();
        let app = Router::new().fallback(post(move |Json(body): Json<Value>| {
            let mut seen = received.lock().unwrap();
            let rejected = body["max_tokens"] == 64_000;
            seen.push(body);
            let n = seen.len();
            async move {
                if rejected {
                    let error = json!({"error":{"type":"invalid_request_error","message":message}});
                    return (StatusCode::BAD_REQUEST, Json(error)).into_response();
                }
                let sse = if n == 2 {
                    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"one\",\"name\":\"read_file\",\"input\":{\"path\":\"note\"}}}\n\ndata: {\"type\":\"message_stop\"}\n\n"
                } else {
                    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"done\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n"
                };
                ([("content-type", "text/event-stream")], sse).into_response()
            }
        }));
        let (base_url, server) = spawn_mock_server(app).await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("note"), "found").unwrap();
        let config = Config {
            protocol: Protocol::Anthropic,
            fallback_protocols: Vec::new(),
            gemini_vendor: None,
            base_url,
            model: "claude-opus-5-5".into(),
            access: Access::ReadOnly,
            offline_commands: true,
            no_builtin_tools: false,
            effort: Some("max".into()),
            speed: None,
            resume: None,
            lease: None,
            sessions_dir: None,
            blocked_loopback_ports: Vec::new(),
        };
        let result = execute_run(
            &config,
            dir.path(),
            "read the note",
            "fixture",
            None,
            &mut Vec::new(),
        )
        .await;
        server.abort();
        assert_eq!(result, Ok(()), "{message}");
        let calls = requests.lock().unwrap();
        let limits: Vec<&Value> = calls.iter().map(|c| &c["max_tokens"]).collect();
        assert_eq!(
            limits,
            [&json!(64_000), &json!(16_384), &json!(16_384)],
            "{message}"
        );
        // Only the limit changed: thinking and effort stay for the rest of the run.
        assert_eq!(calls[1]["messages"], calls[0]["messages"], "{message}");
        for call in &calls[1..] {
            assert_eq!(call["thinking"]["type"], "adaptive");
            assert_eq!(call["output_config"]["effort"], "max");
        }
    }
}

#[test]
fn anthropic_400_fallback_clears_one_flag_in_a_fixed_order() {
    // Each fragment names one optional feature, listed in the order the fallback drops them.
    const FRAGMENTS: [&str; 6] = [
        "Invalid `signature` in `thinking` block",
        "cache_control is not supported",
        "max_tokens: 64000 > 32000",
        "output_config.effort is not supported",
        "document blocks unsupported",
        "invalid request body",
    ];
    let flags = |c: &AnthropicCompat| {
        [
            c.replay_thinking,
            c.cache_control,
            c.long_output,
            c.thinking,
            c.pdf_documents,
        ]
    };
    for fragments in 0..1u32 << FRAGMENTS.len() {
        let text = (0..FRAGMENTS.len())
            .filter(|i| fragments >> i & 1 == 1)
            .map(|i| FRAGMENTS[i])
            .collect::<Vec<_>>()
            .join("; ");
        // Caching goes early on an explicit hint, and late on an opaque body error.
        // The larger output limit goes last when no error names max_tokens.
        let rank = |flag: usize| match flag {
            1 if fragments & 2 == 0 => 5,
            2 if fragments & 4 == 0 => 6,
            _ => flag,
        };
        for start in 0..1u32 << 5 {
            for request in 0..1u32 << 4 {
                for effort in [false, true] {
                    let on = |bits: u32, i: usize| bits >> i & 1 == 1;
                    let meta = AnthropicRequestMeta {
                        had_cache_control: on(request, 0),
                        long_output: on(request, 1),
                        had_pdf: on(request, 2),
                        had_thinking: on(request, 3),
                        had_speed: false,
                    };
                    let mut compat = AnthropicCompat {
                        replay_thinking: on(start, 0),
                        cache_control: on(start, 1),
                        long_output: on(start, 2),
                        thinking: on(start, 3),
                        pdf_documents: on(start, 4),
                        speed: false,
                    };
                    let mut cleared = Vec::new();
                    loop {
                        let before = flags(&compat);
                        let want_thinking = compat.thinking && effort;
                        let retry =
                            choose_anthropic_400_fallback(&text, &mut compat, meta, want_thinking);
                        let after = flags(&compat);
                        let changed: Vec<usize> =
                            (0..5).filter(|&i| before[i] != after[i]).collect();
                        // A retry turns exactly one feature off. A refusal changes nothing.
                        assert_eq!(changed.len(), usize::from(retry), "{text:?}");
                        let Some(&flag) = changed.first() else { break };
                        assert!(before[flag] && !after[flag]);
                        cleared.push(flag);
                    }
                    let case =
                        format!("{text:?} start={start:05b} request={request:04b} effort={effort}");
                    assert!(
                        cleared.windows(2).all(|w| rank(w[0]) < rank(w[1])),
                        "{case} {cleared:?}"
                    );
                    // A rejected signature drops replayed thinking first, with or without effort.
                    if fragments & 1 == 1 && on(start, 0) && meta.had_thinking {
                        assert_eq!(cleared.first(), Some(&0), "{case}");
                    }
                    // Effort goes only when it was sent, and a feature only when the request had it.
                    assert!(effort || !cleared.contains(&3), "{case}");
                    assert!(meta.had_thinking || !cleared.contains(&0), "{case}");
                    assert!(meta.had_cache_control || !cleared.contains(&1), "{case}");
                    assert!(meta.long_output || !cleared.contains(&2), "{case}");
                    assert!(meta.had_pdf || !cleared.contains(&4), "{case}");
                    // A request that carried 64,000 is retried at the default before giving up.
                    assert!(!(meta.long_output && compat.long_output), "{case}");
                }
            }
        }
    }
}

#[tokio::test]
async fn no_builtin_tools_skips_prompt_attachment_reads() {
    let ws = tempfile::tempdir().unwrap();
    let att_dir = ws.path().join(".genmubot/attachments");
    std::fs::create_dir_all(&att_dir).unwrap();
    std::fs::write(att_dir.join("pic.png"), b"\x89PNG\r\n\x1a\nsecret-image").unwrap();

    let prompt = format!(
        "Review text only\n\n{}\n{}",
        crate::bridge_extras::ATTACHMENT_MARKER,
        json!([
            {"filename": "pic.png", "path": ".genmubot/attachments/pic.png", "size_bytes": 20},
        ])
    );

    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let handler = {
        let requests = requests.clone();
        move |Json(body): Json<Value>| {
            let requests = requests.clone();
            async move {
                requests.lock().unwrap().push(body);
                let sse = concat!(
                        "event: message_start\n",
                        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10}}}\n\n",
                        "event: content_block_start\n",
                        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                        "event: content_block_delta\n",
                        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Reviewed\"}}\n\n",
                        "event: content_block_stop\n",
                        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                        "event: message_delta\n",
                        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\n",
                        "event: message_stop\n",
                        "data: {\"type\":\"message_stop\"}\n\n",
                    );
                (
                    StatusCode::OK,
                    [("content-type", "text/event-stream")],
                    Body::from(sse),
                )
                    .into_response()
            }
        }
    };

    let app = Router::new().route("/v1/messages", post(handler));
    let (base_url, server_handle) = spawn_mock_server(app).await;
    let config = Config {
        protocol: Protocol::Anthropic,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url,
        model: "claude-sonnet-test".into(),
        access: Access::ReadOnly,
        offline_commands: true,
        no_builtin_tools: true,
        effort: None,
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };
    let mut out = Vec::new();
    execute_run(&config, ws.path(), &prompt, "k", None, &mut out)
        .await
        .unwrap();

    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    assert!(
        !reqs[0].to_string().contains("\"type\":\"image\""),
        "no_builtin_tools mode must never read or inline workspace attachments"
    );

    server_handle.abort();
}

#[test]
fn folded_summaries_preserve_step_and_turn_formats() {
    let short = "x".repeat(239);
    let long = format!("{short}🌍{}", "y".repeat(356));
    let turn: Turn = serde_json::from_value(json!({
        "user": " request ",
        "steps": [
            {"assistant": [
                {"type":"tool_use","id":"1","name":"read","input":{}},
                {"type":"tool_use","id":"2","name":"read","input":{}}
            ],"tool_results":[{"tool_use_id":"1","content":"failed","is_error":true}]},
            {"assistant":[
                {"type":"text","text":"old"},
                {"type":"tool_use","id":"3","name":"edit","input":{}},
                {"type":"text","text":format!(" {long}🌍 ")},
                {"type":"text","text":" "},
                {"type":"thinking","thinking":"hidden","signature":"signed"}
            ]}
        ]
    }))
    .unwrap();
    let prev = format!("{COMPACT_STEP_SUMMARY_PREFIX} earlier ");
    assert_eq!(
        summarize_folded_steps(&turn.steps, Some(&prev)),
        format!("{COMPACT_STEP_SUMMARY_PREFIX}earlier\n- Step: [tools: read] (1 error)\n- Step: [tools: edit] {short}")
    );
    let folded = summarize_folded_turns(&[turn]);
    assert_eq!(
        folded.user,
        format!("{COMPACT_SUMMARY_PREFIX}- Turn 1 user: request")
    );
    assert_eq!(
        folded.steps[0].assistant,
        [ContentBlock::Text {
            text: format!("- Turn 1 assistant: [tools: read, edit] {long}"),
            thought_signature: None,
        }]
    );
    let large = "a".repeat(8000);
    let capped = summarize_folded_steps(&[], Some(&large));
    assert!(capped.starts_with(COMPACT_STEP_SUMMARY_PREFIX));
    assert!(capped.contains("omitted") && capped.len() <= 6 * 1024);
}

#[test]
fn successive_compactions_retain_only_the_current_plan_and_keep_original_constraints() {
    let action = |name: &str, input: Value| Step {
        assistant: vec![ContentBlock::ToolUse {
            id: "step".into(),
            name: name.into(),
            input,
            thought_signature: None,
        }],
        tool_results: vec![],
    };
    let plan = |text: &str| {
        action(
            "task_plan",
            json!({"steps":[{"text":"read","status":"completed"},{"text":text,"status":"in_progress"}],"debug":"private"}),
        )
    };
    let first = summarize_folded_steps(&[plan("old approach")], None);
    let second = summarize_folded_steps(&[plan("revised approach")], Some(&first));
    let mut many = Vec::new();
    for i in 0..85 {
        let mut step = action("read_file", json!({"path":i}));
        step.tool_results.push(ToolResultBlock {
            tool_use_id: "step".into(),
            content: "notes ".repeat(100),
            is_error: false,
        });
        many.push(step);
    }
    let summary = summarize_folded_steps(&many, Some(&second));
    assert!(summary.len() <= COMPACT_SUMMARY_MAX_BYTES / 2);
    assert!(summary.contains("revised approach") && summary.contains("completed"));
    assert!(!summary.contains("old approach") && !summary.contains("private"));
    many.insert(0, plan("check remaining items"));
    let turn = Turn {
        user: format!("{} keep originals", "x".repeat(2000)),
        attachments: vec![],
        steps: many,
        has_inline_attachments: false,
    };
    let folded = summarize_folded_turns(&[turn]);
    assert!(folded.user.contains("keep originals"));
    assert!(
        matches!(&folded.steps[0].assistant[0], ContentBlock::Text { text, .. } if text.contains("check remaining items"))
    );
}

#[test]
fn compact_turns_for_budget_pass1_and_pass2_preserve_protocol_invariants() {
    let make_step = |id: &str, result_body: String, is_error: bool| Step {
        assistant: vec![ContentBlock::ToolUse {
            id: id.to_owned(),
            name: "run_command".to_owned(),
            input: json!({"command": "cargo test"}),
            thought_signature: None,
        }],
        tool_results: vec![ToolResultBlock {
            tool_use_id: id.to_owned(),
            content: result_body,
            is_error,
        }],
    };

    // Pass 1: Current turn has 4 steps with large tool outputs; older turn also has a large
    // tool output. With a tight budget, Pass 1 compacts older turn + steps 0..2 of current turn
    // while leaving the latest 2 steps verbatim and preserving every tool_use_id & is_error.
    let mut turns = vec![
        Turn {
            user: "Earlier turn".into(),
            attachments: Vec::new(),
            steps: vec![make_step("tu_old", "OLD-".repeat(1200), true)],
            has_inline_attachments: false,
        },
        Turn {
            user: "Active turn".into(),
            attachments: Vec::new(),
            steps: vec![
                make_step("tu_cur_0", "STEP0-".repeat(800), false),
                make_step("tu_cur_1", "STEP1-".repeat(800), true),
                make_step("tu_cur_2", "STEP2-".repeat(400), false),
                make_step("tu_cur_3", "STEP3-".repeat(400), false),
            ],
            has_inline_attachments: false,
        },
    ];

    // Huge budget -> no compaction.
    assert!(!compact_turns_for_budget(&mut turns, 100, &[], 100_000));
    assert!(turns[0].steps[0].tool_results[0]
        .content
        .starts_with("OLD-OLD-"));

    // Tight budget triggers Pass 1 on > 4096 B results while leaving latest 2 steps verbatim.
    assert!(compact_turns_for_budget(&mut turns, 100, &[], 3_500));
    assert_eq!(turns.len(), 2, "Pass 2 must not fold when turns.len() <= 2");

    // Older turn & first 2 steps of current turn compacted; tool_use_id & is_error preserved!
    let r_old = &turns[0].steps[0].tool_results[0];
    assert_eq!(r_old.tool_use_id, "tu_old");
    assert!(r_old.is_error);
    assert!(r_old
        .content
        .starts_with("[compacted earlier tool result ("));

    let r0 = &turns[1].steps[0].tool_results[0];
    assert_eq!(r0.tool_use_id, "tu_cur_0");
    assert!(!r0.is_error);
    assert!(r0.content.starts_with("[compacted earlier tool result ("));

    let r1 = &turns[1].steps[1].tool_results[0];
    assert_eq!(r1.tool_use_id, "tu_cur_1");
    assert!(r1.is_error);
    assert!(r1.content.starts_with("[compacted earlier tool result ("));

    // Latest 2 steps of active turn MUST stay completely verbatim!
    assert_eq!(
        turns[1].steps[2].tool_results[0].content,
        "STEP2-".repeat(400)
    );
    assert_eq!(
        turns[1].steps[3].tool_results[0].content,
        "STEP3-".repeat(400)
    );

    // Pass 2: 5 heavy turns that STILL exceed 80% even after Pass 1 -> fold turns[0..3]
    // into a single bounded structured summary turn (<= 12 KiB), leaving last 2 turns intact.
    let mut many_turns: Vec<Turn> = (0..5)
        .map(|i| Turn {
            user: format!("Turn {i}: {}", "U".repeat(1200)),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![ContentBlock::Text {
                    text: format!("Reply {i}: {}", "A".repeat(1200)),
                    thought_signature: None,
                }],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: false,
        })
        .collect();

    assert!(compact_turns_for_budget(&mut many_turns, 100, &[], 2_500));
    assert_eq!(
        many_turns.len(),
        3,
        "should fold 3 oldest turns into 1 + keep 2"
    );
    assert!(many_turns[0].user.starts_with(COMPACT_SUMMARY_PREFIX));
    assert!(
        estimate_turns_bytes(&many_turns[..1], 0, &[]) <= COMPACT_SUMMARY_MAX_BYTES,
        "summary turn must be <= 12 KiB"
    );
    // Latest 2 turns untouched!
    assert!(many_turns[1].user.starts_with("Turn 3:"));
    assert!(many_turns[2].user.starts_with("Turn 4:"));

    // Verify Anthropic role alternation & OpenAI message structure stay 100% valid!
    let (anth_msgs, _) = build_anthropic_messages(&many_turns, &[], false);
    assert_eq!(anth_msgs.len(), 6);
    for (idx, msg) in anth_msgs.iter().enumerate() {
        let expected = if idx % 2 == 0 { "user" } else { "assistant" };
        assert_eq!(msg["role"], expected, "role mismatch at index {idx}");
    }
    let (oai_msgs, _) = build_openai_messages("sys", &many_turns, &[], false, None, false);
    assert_eq!(oai_msgs[0]["role"], "system");
    assert_eq!(oai_msgs[1]["role"], "user");
    assert_eq!(oai_msgs[2]["role"], "assistant");
}

#[tokio::test]
async fn tool_run_command_preserves_tail_error_summary_in_long_output() {
    let ws = tempfile::tempdir().unwrap();
    let ctx = ToolContext::init(
        ws.path().to_path_buf(),
        Access::Workspace,
        false,
        false,
        "sk-secret-cmd".into(),
        None,
        None,
    )
    .await;
    // Generate > 80 KiB of output with distinct head and tail markers.
    let cmd = if cfg!(windows) {
        "powershell -NoProfile -Command \"Write-Output 'BUILD-START-MARKER'; 1..2500 | ForEach-Object { Write-Output ('Compiling crate line ' + $_ + ' xxxxxxxxxxxxxxxxxxxxxxx') }; Write-Output 'FINAL-TAIL-ERROR: test_foo FAILED sk-secret-cmd'\""
    } else {
        "printf 'BUILD-START-MARKER\\n'; i=0; while [ $i -lt 2500 ]; do printf 'Compiling crate line %d xxxxxxxxxxxxxxxxxxxxxxxxxxxx\\n' \"$i\"; i=$((i+1)); done; printf 'FINAL-TAIL-ERROR: test_foo FAILED sk-secret-cmd\\n'"
    };
    let (out, is_err) = ctx.execute("run_command", &json!({"command": cmd})).await;
    assert!(!is_err, "unexpected err: {out}");
    assert!(out.len() <= MAX_CMD_OUTPUT_BYTES, "len={}", out.len());
    assert!(out.contains("BUILD-START-MARKER"), "missing head: {out}");
    assert!(out.contains("[... omitted "), "missing omission marker");
    assert!(
        out.contains("FINAL-TAIL-ERROR: test_foo FAILED"),
        "missing tail error summary!"
    );
    assert!(
        !out.contains("sk-secret-cmd"),
        "secret must still be scrubbed!"
    );
}

#[tokio::test]
async fn spawn_subagent_anthropic_runs_concurrent_readonly_subagents_and_rolls_up_usage() {
    let ws = tempfile::tempdir().unwrap();
    std::fs::write(ws.path().join("alpha.txt"), "ALPHA_SECRET_VALUE=42").unwrap();
    std::fs::write(ws.path().join("beta.txt"), "BETA_SECRET_VALUE=99").unwrap();

    let recorded_subagent_tools: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let parent_requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));

    let handler = {
        let recorded_subagent_tools = recorded_subagent_tools.clone();
        let parent_requests = parent_requests.clone();
        move |Json(body): Json<Value>| {
            let recorded_subagent_tools = recorded_subagent_tools.clone();
            let parent_requests = parent_requests.clone();
            async move {
                let tool_names: Vec<String> = body["tools"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|t| t["name"].as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let is_subagent = !tool_names.iter().any(|n| n == "spawn_subagent");

                if is_subagent {
                    recorded_subagent_tools.lock().unwrap().push(tool_names);
                    let msgs = body["messages"].as_array().unwrap();
                    let first_text = msgs[0]["content"].to_string();
                    if msgs.len() == 1 {
                        // Subagent step 1: read its assigned workspace file!
                        let target = if first_text.contains("alpha.txt") {
                            "alpha.txt"
                        } else {
                            "beta.txt"
                        };
                        let call_id = if target == "alpha.txt" {
                            "tu_sub_alpha"
                        } else {
                            "tu_sub_beta"
                        };
                        let sse = format!(
                                concat!(
                                    "event: message_start\n",
                                    "data: {{\"type\":\"message_start\",\"message\":{{\"usage\":{{\"input_tokens\":100}}}}}}\n\n",
                                    "event: content_block_start\n",
                                    "data: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"tool_use\",\"id\":\"{}\",\"name\":\"read_file\",\"input\":{{\"path\":\"{}\"}}}}}}\n\n",
                                    "event: content_block_stop\n",
                                    "data: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n",
                                    "event: message_delta\n",
                                    "data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"tool_use\"}},\"usage\":{{\"output_tokens\":20}}}}\n\n",
                                    "event: message_stop\n",
                                    "data: {{\"type\":\"message_stop\"}}\n\n"
                                ),
                                call_id, target
                            );
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            Body::from(sse),
                        )
                            .into_response()
                    } else {
                        // Subagent step 2: return report citing file content + attempt to leak api_key (must be scrubbed!).
                        let tool_res = msgs.last().unwrap()["content"].to_string();
                        let reply = if tool_res.contains("ALPHA_SECRET_VALUE=42") {
                            "Found ALPHA=42 (key sk-parent-secret)"
                        } else if tool_res.contains("BETA_SECRET_VALUE=99") {
                            "Found BETA=99"
                        } else {
                            "Unexpected file content"
                        };
                        let sse = format!(
                                concat!(
                                    "event: message_start\n",
                                    "data: {{\"type\":\"message_start\",\"message\":{{\"usage\":{{\"input_tokens\":50}}}}}}\n\n",
                                    "event: content_block_start\n",
                                    "data: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"text\",\"text\":\"\"}}}}\n\n",
                                    "event: content_block_delta\n",
                                    "data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":\"{}\"}}}}\n\n",
                                    "event: content_block_stop\n",
                                    "data: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n",
                                    "event: message_delta\n",
                                    "data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"end_turn\"}},\"usage\":{{\"output_tokens\":10}}}}\n\n",
                                    "event: message_stop\n",
                                    "data: {{\"type\":\"message_stop\"}}\n\n"
                                ),
                                reply
                            );
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            Body::from(sse),
                        )
                            .into_response()
                    }
                } else {
                    let req_idx = {
                        let mut guard = parent_requests.lock().unwrap();
                        let idx = guard.len();
                        guard.push(body);
                        idx
                    };
                    if req_idx == 0 {
                        let tool_input = json!({
                            "tasks": [
                                {"role": "Alpha Reader", "prompt": "Read alpha.txt"},
                                {"role": "Beta Reader", "prompt": "Read beta.txt"}
                            ]
                        });
                        let sse = format!(
                                concat!(
                                    "event: message_start\n",
                                    "data: {{\"type\":\"message_start\",\"message\":{{\"usage\":{{\"input_tokens\":200}}}}}}\n\n",
                                    "event: content_block_start\n",
                                    "data: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"tool_use\",\"id\":\"tu_spawn\",\"name\":\"spawn_subagent\",\"input\":{}}}}}\n\n",
                                    "event: content_block_stop\n",
                                    "data: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n",
                                    "event: message_delta\n",
                                    "data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"tool_use\"}},\"usage\":{{\"output_tokens\":30}}}}\n\n",
                                    "event: message_stop\n",
                                    "data: {{\"type\":\"message_stop\"}}\n\n"
                                ),
                                tool_input
                            );
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            Body::from(sse),
                        )
                            .into_response()
                    } else {
                        let sse = concat!(
                                "event: message_start\n",
                                "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":250}}}\n\n",
                                "event: content_block_start\n",
                                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                                "event: content_block_delta\n",
                                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Combined: 42 and 99\"}}\n\n",
                                "event: content_block_stop\n",
                                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                                "event: message_delta\n",
                                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":15}}\n\n",
                                "event: message_stop\n",
                                "data: {\"type\":\"message_stop\"}\n\n",
                            );
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            Body::from(sse),
                        )
                            .into_response()
                    }
                }
            }
        }
    };

    let app = Router::new().route("/v1/messages", post(handler));
    let (base_url, server_handle) = spawn_mock_server(app).await;
    let config = Config {
        protocol: Protocol::Anthropic,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url,
        model: "claude-sonnet-4-6".into(),
        access: Access::Workspace,
        offline_commands: false,
        no_builtin_tools: false,
        effort: None,
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };
    let mut out = Vec::new();
    execute_run(
        &config,
        ws.path(),
        "Inspect alpha and beta in parallel",
        "sk-parent-secret",
        None,
        &mut out,
    )
    .await
    .unwrap();

    // Verify subagent tool lists were strictly local read-only and never included web/write/edit/cmd/subagent.
    {
        let sub_tools = recorded_subagent_tools.lock().unwrap();
        assert_eq!(sub_tools.len(), 4, "2 subagents x 2 steps = 4 requests");
        for tools in sub_tools.iter() {
            assert!(tools.iter().any(|t| t == "read_file"));
            assert!(tools.iter().any(|t| t == "list_files"));
            assert!(tools.iter().any(|t| t == "grep_search"));
            assert!(!tools.iter().any(|t| t == "fetch_url"));
            assert!(!tools.iter().any(|t| t == "web_search"));
            assert!(!tools.iter().any(|t| t == "spawn_subagent"));
            assert!(!tools.iter().any(|t| t == "write_file"));
            assert!(!tools.iter().any(|t| t == "edit_file"));
            assert!(!tools.iter().any(|t| t == "run_command"));
        }
    }

    // Verify parent's second request received aggregated subagent findings (with secret scrubbed!).
    {
        let preqs = parent_requests.lock().unwrap();
        assert_eq!(preqs.len(), 2);
        let tool_result_str = preqs[1]["messages"][2]["content"][0]["content"]
            .as_str()
            .unwrap();
        assert!(tool_result_str.contains("### Subagent 1 (Alpha Reader) [ok]"));
        assert!(tool_result_str.contains("Found ALPHA=42 (key [REDACTED])"));
        assert!(!tool_result_str.contains("sk-parent-secret"));
        assert!(tool_result_str.contains("### Subagent 2 (Beta Reader) [ok]"));
        assert!(tool_result_str.contains("Found BETA=99"));
    }

    // Verify silent subagent streaming (zero subagent text leaked into parent stream) AND exact usage rollup!
    let events: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let stream_deltas: String = events
        .iter()
        .filter_map(|e| e.pointer("/event/delta/text").and_then(Value::as_str))
        .collect();
    assert_eq!(stream_deltas, "Combined: 42 and 99");

    let final_event = events.last().unwrap();
    assert_eq!(final_event["type"], "result");
    assert_eq!(final_event["result"], "Combined: 42 and 99");
    // Parent: (200 + 250 = 450 in, 30 + 15 = 45 out)
    // Subagent 1: (100 + 50 = 150 in, 20 + 10 = 30 out)
    // Subagent 2: (100 + 50 = 150 in, 20 + 10 = 30 out)
    // Total: 750 input, 105 output!
    assert_eq!(final_event["usage"]["input_tokens"], 750);
    assert_eq!(final_event["usage"]["output_tokens"], 105);

    // ReadOnly subagent declarations omit fetch_url/web_search/spawn_subagent, and execution rejects them.
    let sub_ro_defs = builtin_tool_defs_with_options(Access::ReadOnly, false, false, 1);
    let sub_ro_names: Vec<&str> = sub_ro_defs.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(sub_ro_names, vec!["read_file", "list_files", "grep_search"]);
    let sub_ctx = ToolContext::init_with_options(
        ws.path().to_path_buf(),
        Access::ReadOnly,
        false,
        false,
        String::new(),
        None,
        None,
        1,
        None,
    )
    .await;
    let (sub_err_msg, sub_is_err) = sub_ctx
        .execute("spawn_subagent", &json!({"prompt": "recurse"}))
        .await;
    assert!(sub_is_err && sub_err_msg.contains("not allowed inside a subagent"));
    let (fetch_err, fetch_is_err) = sub_ctx
        .execute("fetch_url", &json!({"url": "https://example.com"}))
        .await;
    assert!(fetch_is_err && fetch_err.contains("read_only"));
    let (search_err, search_is_err) = sub_ctx
        .execute("web_search", &json!({"query": "rust"}))
        .await;
    assert!(search_is_err && search_err.contains("read_only"));

    server_handle.abort();
}

#[test]
fn api_bridge_pass2_non_destructive_at_len_3_and_compacts_single_turn_inputs_thinking_attachments()
{
    // 1. At turns.len() == 3 with an already-compacted turns[0], Pass 2 MUST NOT
    // re-fold or truncate turns[0] even when turns 1..2 still exceed 80% budget!
    let mut turns_len3 = vec![
        Turn {
            user: format!(
                "{COMPACT_SUMMARY_PREFIX}- Turn 1 user: original goal\n{}",
                "H".repeat(500)
            ),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![ContentBlock::Text {
                    text: format!("- Turn 1 assistant: summary {}", "S".repeat(500)),
                    thought_signature: None,
                }],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: false,
        },
        Turn {
            user: format!("Turn 2: {}", "U".repeat(2000)),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![ContentBlock::Text {
                    text: format!("Reply 2: {}", "A".repeat(2000)),
                    thought_signature: None,
                }],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: false,
        },
        Turn {
            user: format!("Turn 3: {}", "V".repeat(2000)),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![ContentBlock::Text {
                    text: format!("Reply 3: {}", "B".repeat(2000)),
                    thought_signature: None,
                }],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: false,
        },
    ];
    let snap_summary = turns_len3[0].clone();
    assert!(
        !compact_turns_for_budget(&mut turns_len3, 100, &[], 1_500),
        "Pass 2 must not re-fold turns[0] when turns.len() == 3 and turns[0] is already a summary"
    );
    assert_eq!(turns_len3[0], snap_summary);

    // Adding a 4th turn causes Turn 2 (a real turn!) to be absorbed cleanly into turns[0]
    // without re-wrapping the prior summary in '- Turn 1 user: '.
    turns_len3.push(Turn {
        user: format!("Turn 4: {}", "W".repeat(2000)),
        attachments: Vec::new(),
        steps: vec![Step {
            assistant: vec![ContentBlock::Text {
                text: format!("Reply 4: {}", "C".repeat(2000)),
                thought_signature: None,
            }],
            tool_results: Vec::new(),
        }],
        has_inline_attachments: false,
    });
    assert!(compact_turns_for_budget(&mut turns_len3, 100, &[], 1_500));
    assert_eq!(turns_len3.len(), 3);
    assert!(turns_len3[0].user.starts_with(COMPACT_SUMMARY_PREFIX));
    assert!(
        !turns_len3[0]
            .user
            .contains("- Turn 1 user: [Earlier conversation summary"),
        "existing summary must not be re-wrapped: {}",
        turns_len3[0].user
    );
    assert!(turns_len3[0].user.contains("original goal"));
    assert!(turns_len3[0].user.contains("Turn 2:"));

    // 2. estimate_turns_bytes accounts for an active PDF's base64 size.
    let att = crate::bridge_extras::InlineAttachment {
        filename: "diagram.pdf".into(),
        path: ".genmubot/attachments/diagram.pdf".into(),
        mime_type: "application/pdf",
        base64_data: "A".repeat(12_000),
        kind: crate::bridge_extras::AttachmentKind::Pdf,
    };
    let single_small = vec![Turn {
        user: "Look at image".into(),
        attachments: vec![att.path.clone()],
        steps: Vec::new(),
        has_inline_attachments: false,
    }];
    assert!(
        estimate_turns_bytes(&single_small, 0, std::slice::from_ref(&att))
            >= estimate_turns_bytes(&single_small, 0, &[]) + 12_000
    );

    // 3. Pass 1 compacts oversized old ToolUse.input (e.g. write_file) & drops old
    // Thinking blocks while preserving the latest 2 steps verbatim, AND Pass 2 folds single-turn
    // middle steps cleanly while keeping turns[0].user intact & 1-to-1 tool pairing valid!
    let make_heavy_step = |idx: usize| Step {
        assistant: vec![
            ContentBlock::Thinking {
                thinking: format!("Deep reasoning for step {idx} {}", "R".repeat(800)),
                signature: Some(format!("sig_{idx}")),
            },
            ContentBlock::ToolUse {
                id: format!("tu_{idx}"),
                name: "write_file".into(),
                input: json!({
                    "path": format!("src/file_{idx}.rs"),
                    "content": format!("// step {idx}\n{}", "X".repeat(2000)),
                }),
                thought_signature: None,
            },
        ],
        tool_results: vec![ToolResultBlock {
            tool_use_id: format!("tu_{idx}"),
            content: format!("Wrote file {idx} {}", "Y".repeat(900)),
            is_error: false,
        }],
    };

    // First test Pass 1 on 4 steps (stays in 1 turn, compacts steps 0..2, preserves 2..4 verbatim).
    let mut p1_turns = vec![Turn {
        user: "SINGLE_TURN_GOAL_PRESERVED".into(),
        attachments: Vec::new(),
        steps: (0..4).map(&make_heavy_step).collect(),
        has_inline_attachments: false,
    }];
    assert!(compact_turns_for_budget(&mut p1_turns, 100, &[], 2_000));
    assert_eq!(p1_turns.len(), 1);
    // Step 0: Thinking dropped whole, ToolUse.input compacted (retaining path), tool_result compacted.
    assert_eq!(p1_turns[0].steps[0].assistant.len(), 1);
    match &p1_turns[0].steps[0].assistant[0] {
        ContentBlock::ToolUse { id, input, .. } => {
            assert_eq!(id, "tu_0");
            assert_eq!(input["_compacted"], true);
            assert_eq!(input["path"], "src/file_0.rs");
        }
        other => panic!("expected compacted ToolUse, got {other:?}"),
    }
    // Latest 2 steps (2 & 3) keep Thinking and full ToolUse.input verbatim!
    assert!(p1_turns[0].steps[2]
        .assistant
        .iter()
        .any(|b| matches!(b, ContentBlock::Thinking { .. })));
    assert!(p1_turns[0].steps[3]
        .assistant
        .iter()
        .any(|b| matches!(b, ContentBlock::Thinking { .. })));

    // Now test Pass 2 single-turn middle step folding on 6 steps!
    let mut single_turn = vec![Turn {
        user: "SINGLE_TURN_GOAL_PRESERVED".into(),
        attachments: Vec::new(),
        steps: (0..6).map(&make_heavy_step).collect(),
        has_inline_attachments: false,
    }];
    assert!(compact_turns_for_budget(&mut single_turn, 100, &[], 2_000));
    assert_eq!(single_turn.len(), 2);
    assert_eq!(single_turn[0].user, "SINGLE_TURN_GOAL_PRESERVED");
    assert!(step_summary_text(&single_turn[0].steps[0]).is_some());
    assert_eq!(single_turn[1].user, COMPACT_STEPS_CONTINUE);
    assert_eq!(single_turn[1].steps.len(), 2);

    // Verify valid Anthropic & OpenAI message alternation and 1-to-1 tool pairing!
    let (anth, _) = build_anthropic_messages(&single_turn, &[], false);
    for (i, m) in anth.iter().enumerate() {
        let expected = if i % 2 == 0 { "user" } else { "assistant" };
        assert_eq!(m["role"], expected, "anthropic role mismatch at {i}");
    }
    let (oai, _) = build_openai_messages("sys", &single_turn, &[], false, None, false);
    assert_eq!(oai[0]["role"], "system");
    assert_eq!(oai[1]["role"], "user");
    assert_eq!(oai[2]["role"], "assistant");
    assert_eq!(oai[3]["role"], "user");
    assert_eq!(oai[4]["role"], "assistant");
    assert_eq!(oai[5]["role"], "tool");
    assert_eq!(oai[6]["role"], "assistant");
    assert_eq!(oai[7]["role"], "tool");

    // Adding 2 more steps and compacting again absorbs into turns[0].steps[0] without growing turns.len()!
    single_turn[1].steps.push(make_heavy_step(6));
    single_turn[1].steps.push(make_heavy_step(7));
    assert!(compact_turns_for_budget(&mut single_turn, 100, &[], 2_000));
    assert_eq!(single_turn.len(), 2);
    assert_eq!(single_turn[0].user, "SINGLE_TURN_GOAL_PRESERVED");
    assert_eq!(single_turn[1].steps.len(), 2);
    // Immediate re-compaction with no new steps must be a no-op!
    let snap = single_turn.clone();
    assert!(!compact_turns_for_budget(&mut single_turn, 100, &[], 2_000));
    assert_eq!(single_turn, snap);
}

fn inline_attachment(
    kind: crate::bridge_extras::AttachmentKind,
    len: usize,
) -> crate::bridge_extras::InlineAttachment {
    crate::bridge_extras::InlineAttachment {
        filename: "screenshot.png".into(),
        path: ".genmubot/attachments/screenshot.png".into(),
        mime_type: "image/png",
        base64_data: "A".repeat(len),
        kind,
    }
}

#[test]
fn a_large_screenshot_does_not_fold_a_short_conversation() {
    let mut turns = vec![
        Turn {
            user: "Read the log".into(),
            attachments: Vec::new(),
            steps: vec![
                Step {
                    assistant: vec![ContentBlock::ToolUse {
                        id: "tu_log".into(),
                        name: "read_file".into(),
                        input: json!({"path": "app.log"}),
                        thought_signature: None,
                    }],
                    tool_results: vec![ToolResultBlock {
                        tool_use_id: "tu_log".into(),
                        content: "L".repeat(4_000),
                        is_error: false,
                    }],
                },
                Step {
                    assistant: vec![ContentBlock::Text {
                        text: "The log is clean.".into(),
                        thought_signature: None,
                    }],
                    tool_results: Vec::new(),
                },
            ],
            has_inline_attachments: false,
        },
        Turn {
            user: "What does this screenshot show?".into(),
            attachments: vec![".genmubot/attachments/screenshot.png".into()],
            steps: Vec::new(),
            has_inline_attachments: false,
        },
    ];
    let before = turns.clone();
    // About 700k tokens by its encoded size, but billed by its pixels.
    let screenshot = inline_attachment(crate::bridge_extras::AttachmentKind::Image, 2 << 20);
    assert!(!compact_turns_for_budget(
        &mut turns,
        1_000,
        std::slice::from_ref(&screenshot),
        200_000
    ));
    assert_eq!(turns, before);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn inline_images_count_a_fixed_estimate_and_pdfs_their_size(
        len in 0..=crate::bridge_extras::MAX_INLINE_ATTACHMENT_BYTES / 3 * 4 + 4,
    ) {
        use crate::bridge_extras::AttachmentKind::{Image, Pdf};
        let estimate = |kind, len| estimate_turns_bytes(&[], 0, &[inline_attachment(kind, len)]);
        prop_assert_eq!(estimate(Image, len), estimate(Image, 0));
        let tokens = crate::bridge_extras::estimate_tokens_from_bytes(estimate(Image, len));
        prop_assert!((1_600..1_700).contains(&tokens), "{} tokens", tokens);
        prop_assert!(estimate(Pdf, len) >= len);
    }
}

#[tokio::test]
async fn api_bridge_subagent_caps_usage_on_error_and_reactive_400_compaction() {
    let ws = tempfile::tempdir().unwrap();
    std::fs::write(ws.path().join("big.txt"), "B".repeat(4000)).unwrap();

    // Part A: Per-turn cap (max 1), per-run cap (max 4), and usage on HTTP 429 error_during_execution!
    let parent_step: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let sub_calls: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let last_parent_req: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));

    let handler = {
        let parent_step = parent_step.clone();
        let sub_calls = sub_calls.clone();
        let last_parent_req = last_parent_req.clone();
        move |Json(body): Json<Value>| {
            let parent_step = parent_step.clone();
            let sub_calls = sub_calls.clone();
            let last_parent_req = last_parent_req.clone();
            async move {
                let tool_names: Vec<String> = body["tools"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|t| t["name"].as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                if !tool_names.iter().any(|n| n == "spawn_subagent") {
                    *sub_calls.lock().unwrap() += 1;
                    let sse = concat!(
                            "event: message_start\n",
                            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":30}}}\n\n",
                            "event: content_block_start\n",
                            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"sub ok\"}}\n\n",
                            "event: content_block_stop\n",
                            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                            "event: message_delta\n",
                            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n",
                            "event: message_stop\n",
                            "data: {\"type\":\"message_stop\"}\n\n",
                        );
                    return (
                        StatusCode::OK,
                        [("content-type", "text/event-stream")],
                        Body::from(sse),
                    )
                        .into_response();
                }

                *last_parent_req.lock().unwrap() = Some(body);
                let step = {
                    let mut g = parent_step.lock().unwrap();
                    let s = *g;
                    *g += 1;
                    s
                };
                match step {
                    0 => {
                        // Two spawn_subagent calls in one assistant turn -> 2nd must be rejected!
                        let sse = concat!(
                                "event: message_start\n",
                                "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":100}}}\n\n",
                                "event: content_block_start\n",
                                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_s1\",\"name\":\"spawn_subagent\",\"input\":{\"prompt\":\"one\"}}}\n\n",
                                "event: content_block_stop\n",
                                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                                "event: content_block_start\n",
                                "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_s2\",\"name\":\"spawn_subagent\",\"input\":{\"prompt\":\"two\"}}}\n\n",
                                "event: content_block_stop\n",
                                "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
                                "event: message_delta\n",
                                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":10}}\n\n",
                                "event: message_stop\n",
                                "data: {\"type\":\"message_stop\"}\n\n",
                            );
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            Body::from(sse),
                        )
                            .into_response()
                    }
                    1..=4 => {
                        let sse = format!(
                                concat!(
                                    "event: message_start\n",
                                    "data: {{\"type\":\"message_start\",\"message\":{{\"usage\":{{\"input_tokens\":50}}}}}}\n\n",
                                    "event: content_block_start\n",
                                    "data: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"tool_use\",\"id\":\"tu_r{}\",\"name\":\"spawn_subagent\",\"input\":{{\"prompt\":\"run {}\"}}}}}}\n\n",
                                    "event: content_block_stop\n",
                                    "data: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n",
                                    "event: message_delta\n",
                                    "data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"tool_use\"}},\"usage\":{{\"output_tokens\":5}}}}\n\n",
                                    "event: message_stop\n",
                                    "data: {{\"type\":\"message_stop\"}}\n\n",
                                ),
                                step, step
                            );
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            Body::from(sse),
                        )
                            .into_response()
                    }
                    _ => (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({"error": {"message": "rate limit exceeded"}})),
                    )
                        .into_response(),
                }
            }
        }
    };

    let app = Router::new().route("/v1/messages", post(handler));
    let (base_url, handle) = spawn_mock_server(app).await;
    let config = Config {
        protocol: Protocol::Anthropic,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url,
        model: "claude-sonnet-4-6".into(),
        access: Access::Workspace,
        offline_commands: false,
        no_builtin_tools: false,
        effort: None,
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };
    let mut out = Vec::new();
    let err = execute_run(&config, ws.path(), "Test caps", "sk-k", None, &mut out)
        .await
        .unwrap_err();
    assert!(err.contains("429"));
    assert_eq!(*sub_calls.lock().unwrap(), 4);
    let last_req_str = last_parent_req.lock().unwrap().clone().unwrap().to_string();
    assert!(last_req_str.contains("Combine independent research tasks"));
    assert!(last_req_str.contains("Per-run spawn_subagent limit reached"));

    let events: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let final_ev = events.last().unwrap();
    assert_eq!(final_ev["subtype"], "error_during_execution");
    // Parent: 100 + 4*50 = 300 in, 10 + 4*5 = 30 out; 4 Subagents: 4*30 = 120 in, 4*5 = 20 out -> 420 in, 50 out!
    assert_eq!(final_ev["usage"]["input_tokens"], 420);
    assert_eq!(final_ev["usage"]["output_tokens"], 50);
    handle.abort();

    // Part B: Reactive HTTP 400 "prompt is too long" triggers emergency compaction ONCE without
    // stripping cache_control/thinking, retries with smaller payload, and succeeds!
    let reactive_reqs: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let reactive_handler = {
        let reactive_reqs = reactive_reqs.clone();
        move |Json(body): Json<Value>| {
            let reactive_reqs = reactive_reqs.clone();
            async move {
                let idx = {
                    let mut g = reactive_reqs.lock().unwrap();
                    let i = g.len();
                    g.push(body);
                    i
                };
                match idx {
                        0 | 1 => {
                            let sse = format!(
                                concat!(
                                    "event: message_start\n",
                                    "data: {{\"type\":\"message_start\",\"message\":{{\"usage\":{{\"input_tokens\":50}}}}}}\n\n",
                                    "event: content_block_start\n",
                                    "data: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"tool_use\",\"id\":\"tu_big_{}\",\"name\":\"read_file\",\"input\":{{\"path\":\"big.txt\"}}}}}}\n\n",
                                    "event: content_block_stop\n",
                                    "data: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n",
                                    "event: message_delta\n",
                                    "data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"tool_use\"}},\"usage\":{{\"output_tokens\":5}}}}\n\n",
                                    "event: message_stop\n",
                                    "data: {{\"type\":\"message_stop\"}}\n\n",
                                ),
                                idx
                            );
                            (
                                StatusCode::OK,
                                [("content-type", "text/event-stream")],
                                Body::from(sse),
                            )
                                .into_response()
                        }
                        2 => (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error": {"type": "invalid_request_error", "message": "prompt is too long: 210000 tokens > 200000 maximum"}})),
                        )
                            .into_response(),
                        _ => {
                            let sse = concat!(
                                "event: message_start\n",
                                "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":40}}}\n\n",
                                "event: content_block_start\n",
                                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"Recovered after 400\"}}\n\n",
                                "event: content_block_stop\n",
                                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                                "event: message_delta\n",
                                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n",
                                "event: message_stop\n",
                                "data: {\"type\":\"message_stop\"}\n\n",
                            );
                            (
                                StatusCode::OK,
                                [("content-type", "text/event-stream")],
                                Body::from(sse),
                            )
                                .into_response()
                        }
                    }
            }
        }
    };

    let app2 = Router::new().route("/v1/messages", post(reactive_handler));
    let (base_url2, handle2) = spawn_mock_server(app2).await;
    let config2 = Config {
        protocol: Protocol::Anthropic,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url: base_url2,
        model: "claude-sonnet-4-6".into(),
        access: Access::Workspace,
        offline_commands: false,
        no_builtin_tools: false,
        effort: Some("low".into()),
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };
    let mut out2 = Vec::new();
    execute_run(
        &config2,
        ws.path(),
        "KEEP_ANTHROPIC_GOAL",
        "sk-k",
        None,
        &mut out2,
    )
    .await
    .unwrap();

    {
        let reqs2 = reactive_reqs.lock().unwrap();
        assert_eq!(
            reqs2.len(),
            4,
            "2 tool turns + 400 attempt + compacted retry"
        );
        assert!(
            reqs2[3].to_string().len() < reqs2[2].to_string().len(),
            "retry payload must be smaller after emergency compaction"
        );
        // Must NOT have stripped thinking or cache_control on context-length 400!
        assert!(reqs2[3].get("thinking").is_some());
        assert!(reqs2[3]["system"].to_string().contains("cache_control"));
        // Some relays count the output limit against the window, so the retry asks for less.
        assert_eq!(reqs2[2]["max_tokens"], 64_000);
        assert_eq!(reqs2[3]["max_tokens"], 16_384);
    }
    handle2.abort();

    // Part C: Verify tool_run_command scrubs a secret placed near the ~38 KiB
    // compact_tool_output cut boundary BEFORE compaction so no partial fragment leaks!
    let secret = concat!("sk-", "fixture01-", "sample-only-", "9876543210");
    let ctx = ToolContext::init(
        ws.path().to_path_buf(),
        Access::Workspace,
        false,
        false,
        secret.into(),
        None,
        None,
    )
    .await;
    let boundary_file = ws.path().join("boundary_dump.txt");
    let mut blob = "A".repeat(39_280);
    blob.push_str(secret);
    blob.push_str(&"B".repeat(50_000));
    std::fs::write(&boundary_file, &blob).unwrap();
    let cmd = if cfg!(windows) {
        "type boundary_dump.txt"
    } else {
        "cat boundary_dump.txt"
    };
    let (cmd_out, cmd_err) = ctx.execute("run_command", &json!({"command": cmd})).await;
    assert!(!cmd_err, "unexpected err: {cmd_out}");
    assert!(!cmd_out.contains("fixture01-"));
    assert!(!cmd_out.contains("9876543210"));
}

#[tokio::test]
async fn read_file_extracts_office_and_pdf_documents_with_line_slicing() {
    let ws = tempfile::tempdir().unwrap();
    let docx = crate::bridge_extras::build_test_zip(&[(
            "word/document.xml",
            br#"<w:document><w:body><w:p><w:r><w:t>First Paragraph</w:t></w:r></w:p><w:p><w:r><w:t>Second Paragraph</w:t></w:r></w:p></w:body></w:document>"#,
            true,
        )]);
    let xlsx = crate::bridge_extras::build_test_zip(&[
            (
                "xl/workbook.xml",
                br#"<workbook><sheets><sheet name="Sales" sheetId="1"/></sheets></workbook>"#,
                true,
            ),
            (
                "xl/worksheets/sheet1.xml",
                br#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Item</t></is></c><c r="B1"><v>123</v></c></row></sheetData></worksheet>"#,
                true,
            ),
        ]);
    let pptx = crate::bridge_extras::build_test_zip(&[(
        "ppt/slides/slide1.xml",
        br#"<p:sld><a:p><a:r><a:t>Deck Title</a:t></a:r></a:p></p:sld>"#,
        true,
    )]);
    let pdf = crate::bridge_extras::build_test_pdf(b"BT (PDF Hello) Tj ET", true);

    std::fs::write(ws.path().join("doc.docx"), docx).unwrap();
    std::fs::write(ws.path().join("sheet.xlsx"), xlsx).unwrap();
    std::fs::write(ws.path().join("deck.pptx"), pptx).unwrap();
    std::fs::write(ws.path().join("memo.pdf"), pdf).unwrap();
    std::fs::write(ws.path().join("plain.txt"), "hello plain").unwrap();

    let ctx = ToolContext::init(
        ws.path().to_path_buf(),
        Access::ReadOnly,
        true,
        false,
        String::new(),
        None,
        None,
    )
    .await;

    let docx_out = ctx.tool_read_file(&json!({"path": "doc.docx"})).unwrap();
    assert!(docx_out.contains("First Paragraph"));
    assert!(docx_out.contains("Second Paragraph"));

    let docx_sliced = ctx
        .tool_read_file(&json!({"path": "doc.docx", "offset": 2, "limit": 1}))
        .unwrap();
    assert_eq!(docx_sliced.trim(), "2: Second Paragraph");

    let xlsx_out = ctx.tool_read_file(&json!({"path": "sheet.xlsx"})).unwrap();
    assert!(xlsx_out.contains("## Sales\nItem\t123"));

    let pptx_out = ctx.tool_read_file(&json!({"path": "deck.pptx"})).unwrap();
    assert!(pptx_out.contains("## Slide 1\nDeck Title"));

    let pdf_out = ctx.tool_read_file(&json!({"path": "memo.pdf"})).unwrap();
    assert!(pdf_out.contains("PDF Hello"));

    let plain_out = ctx.tool_read_file(&json!({"path": "plain.txt"})).unwrap();
    assert_eq!(plain_out, "hello plain");

    // Async execute() runs read_file via spawn_blocking cleanly.
    let (exec_out, is_err) = ctx.execute("read_file", &json!({"path": "memo.pdf"})).await;
    assert!(!is_err, "{exec_out}");
    assert!(exec_out.contains("PDF Hello"), "{exec_out}");

    // Sliced Office read past MAX_LINE_SCAN_BYTES must emit a truncation marker, not empty Ok("").
    let giant = "Z".repeat(128 * 1024);
    let shared_xml = format!("<sst><si><t>{giant}</t></si></sst>");
    let mut sheet_xml = String::from("<worksheet><sheetData>");
    for row in 1..=30 {
        use std::fmt::Write as _;
        let _ = write!(
            &mut sheet_xml,
            "<row r=\"{row}\"><c r=\"A{row}\" t=\"s\"><v>0</v></c></row>"
        );
    }
    sheet_xml.push_str("</sheetData></worksheet>");
    let big_xlsx = crate::bridge_extras::build_test_zip(&[
        (
            "xl/workbook.xml",
            br#"<workbook><sheets><sheet name="Big" sheetId="1"/></sheets></workbook>"#,
            true,
        ),
        ("xl/sharedStrings.xml", shared_xml.as_bytes(), true),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes(), true),
    ]);
    std::fs::write(ws.path().join("big.xlsx"), big_xlsx).unwrap();
    let sliced_past_cap = ctx
        .tool_read_file(&json!({"path": "big.xlsx", "offset": 500, "limit": 10}))
        .unwrap();
    assert!(
        sliced_past_cap.contains("truncated"),
        "expected truncation marker when sliced past cap, got: {sliced_past_cap:?}"
    );
}

#[test]
fn named_effort_reaches_the_anthropic_wire_without_becoming_a_shared_budget() {
    let request = |id: &str, level: Option<&str>, compat| {
        build_anthropic_request_body(id, "", &[], &[], &[], level, compat).0
    };
    for model in ["claude-opus-5-5", "deepseek-v4-pro", "claude-sonnet-4-6"] {
        for level in ["low", "high", "max"] {
            let body = request(model, Some(level), AnthropicCompat::default());
            assert_eq!(body["output_config"]["effort"], level);
            assert!(body["thinking"].get("budget_tokens").is_none());
        }
        for (level, thinking) in [(None, true), (Some("high"), false)] {
            let body = request(
                model,
                level,
                AnthropicCompat {
                    thinking,
                    ..Default::default()
                },
            );
            assert!(body.get("thinking").is_none() && body.get("output_config").is_none());
        }
    }
    let legacy = request(
        "claude-opus-4-5",
        Some("medium"),
        AnthropicCompat::default(),
    );
    assert_eq!(legacy["thinking"]["budget_tokens"], 8192);
    let deep = request("deepseek-v4-pro", Some("max"), AnthropicCompat::default());
    assert_eq!(deep["thinking"]["type"], "enabled");
    let claude = request("claude-opus-5-5", Some("xhigh"), AnthropicCompat::default());
    assert_eq!(claude["thinking"]["type"], "adaptive");
    assert_eq!(claude["output_config"]["effort"], "xhigh");
}

#[test]
fn resolve_compaction_budget_caps_large_windows_and_epoch_compaction_preserves_cache_prefix() {
    assert_eq!(resolve_compaction_budget_tokens(1_000_000), 200_000);
    assert_eq!(resolve_compaction_budget_tokens(200_000), 200_000);
    assert_eq!(resolve_compaction_budget_tokens(128_000), 128_000);
    assert_eq!(resolve_compaction_budget_tokens(32_000), 32_000);

    let make_step = |id: usize, bytes: usize| Step {
        assistant: vec![ContentBlock::ToolUse {
            id: format!("tu_{id}"),
            name: "read_file".into(),
            input: json!({"path": format!("src/mod_{id}.rs")}),
            thought_signature: None,
        }],
        tool_results: vec![ToolResultBlock {
            tool_use_id: format!("tu_{id}"),
            content: "X".repeat(bytes),
            is_error: false,
        }],
    };

    // Build 3 turns (> 2 turns): Turn 0 is heavy, Turn 1 (immediately preceding turn) has a
    // short 1,200-byte result that should stay protected, and Turn 2 (active) accumulates steps.
    let mut turns = vec![
        Turn {
            user: "Turn 0 exploration".into(),
            attachments: Vec::new(),
            steps: (0..8).map(|i| make_step(i, 12_000)).collect(),
            has_inline_attachments: false,
        },
        Turn {
            user: "Turn 1 short check".into(),
            attachments: Vec::new(),
            steps: vec![make_step(100, 1_200)],
            has_inline_attachments: false,
        },
        Turn {
            user: "Turn 2 active work".into(),
            attachments: Vec::new(),
            steps: (200..206).map(|i| make_step(i, 10_000)).collect(),
            has_inline_attachments: false,
        },
    ];

    // Total bytes ~158 KB (~52,700 tokens > 75% of 64,000 = 48,000 tokens).
    assert!(compact_turns_for_budget(&mut turns, 1_000, &[], 64_000));
    assert_eq!(
        turns.len(),
        3,
        "Pass 1 alone drops well below 55% watermark"
    );

    // Preceding turn's short 1,200B result stayed protected!
    assert_eq!(turns[1].steps[0].tool_results[0].content.len(), 1_200);
    // Active turn's 3 most recent steps (indices 3, 4, 5) stayed completely verbatim!
    for step in &turns[2].steps[..3] {
        assert!(step.tool_results[0]
            .content
            .starts_with("[compacted earlier tool result ("));
    }
    for step in &turns[2].steps[3..6] {
        assert_eq!(step.tool_results[0].content.len(), 10_000);
    }

    // Post-compaction size is well below 55% (35,200 tokens), so appending 15 normal steps
    // (~2,000 bytes each) triggers zero compactions across the entire 15-step epoch!
    for extra in 0..15 {
        turns[2].steps.push(make_step(300 + extra, 2_000));
        assert!(
            !compact_turns_for_budget(&mut turns, 1_000, &[], 64_000),
            "unexpected mid-epoch compaction at extra step {extra}"
        );
    }
}

#[test]
fn anthropic_multi_anchor_cache_control_places_stable_and_rolling_checkpoints_up_to_four() {
    let turns = vec![
        Turn {
            user: "Turn 1 user prompt".into(),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![ContentBlock::Text {
                    text: "Turn 1 answer".into(),
                    thought_signature: None,
                }],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: false,
        },
        Turn {
            user: "Turn 2 stable boundary".into(),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![ContentBlock::Text {
                    text: "Turn 2 answer".into(),
                    thought_signature: None,
                }],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: false,
        },
        Turn {
            user: "Turn 3 active prompt".into(),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![ContentBlock::ToolUse {
                    id: "tu_active".into(),
                    name: "read_file".into(),
                    input: json!({"path": "lib.rs"}),
                    thought_signature: None,
                }],
                tool_results: vec![ToolResultBlock {
                    tool_use_id: "tu_active".into(),
                    content: "fn main() {}".into(),
                    is_error: false,
                }],
            }],
            has_inline_attachments: false,
        },
    ];
    let tools = vec![
        json!({"name": "read_file", "description": "r", "input_schema": {"type": "object"}}),
        json!({"name": "list_files", "description": "l", "input_schema": {"type": "object"}}),
    ];

    let (body, meta) = build_anthropic_request_body(
        "claude-sonnet-4-6",
        "System prompt",
        &turns,
        &[],
        &tools,
        Some("low"),
        AnthropicCompat::default(),
    );
    assert!(meta.had_cache_control);

    // Count all cache_control occurrences across the serialized request:
    // 1 on system preamble + 1 on Turn 1 user (index 0) + 1 stable (Turn 2 user at index 2)
    // + 1 rolling (tool_result at index 6) = 4!
    assert_eq!(
        body["system"][0]["cache_control"],
        json!({"type": "ephemeral"})
    );
    assert!(body["tools"][0].get("cache_control").is_none());
    assert!(body["tools"][1].get("cache_control").is_none());
    let msgs = body["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 7);
    assert_eq!(
        msgs[0]["content"][0]["cache_control"],
        json!({"type": "ephemeral"}),
        "Turn 0 user message should be anchored alongside rolling checkpoints"
    );
    assert_eq!(
        msgs[2]["content"][0]["cache_control"],
        json!({"type": "ephemeral"}),
        "stable checkpoint should anchor last user message before active turn"
    );
    assert_eq!(
        msgs[6]["content"][0]["cache_control"],
        json!({"type": "ephemeral"}),
        "rolling checkpoint should anchor latest tool_result block"
    );
    assert!(msgs[4]["content"].is_string());
    let total_cc = body.to_string().matches("\"cache_control\"").count();
    assert_eq!(
        total_cc, 4,
        "must never exceed Anthropic's 4-breakpoint limit"
    );

    // 400 fallback disables cache_control cleanly everywhere.
    let mut compat = AnthropicCompat::default();
    assert!(choose_anthropic_400_fallback(
        "cache_control: too many blocks or unsupported",
        &mut compat,
        meta,
        true
    ));
    assert!(!compat.cache_control);
    let (stripped, stripped_meta) = build_anthropic_request_body(
        "claude-sonnet-4-6",
        "System prompt",
        &turns,
        &[],
        &tools,
        Some("low"),
        compat,
    );
    assert!(!stripped_meta.had_cache_control);
    assert!(!stripped.to_string().contains("cache_control"));
}

#[tokio::test]
async fn openai_skips_historical_reasoning_content_and_falls_back_on_prompt_cache_key_400() {
    let turns = vec![
        Turn {
            user: "Historical turn".into(),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![
                    ContentBlock::Thinking {
                        thinking: "DEAD_HISTORICAL_REASONING".into(),
                        signature: None,
                    },
                    ContentBlock::Text {
                        text: "Historical reply".into(),
                        thought_signature: None,
                    },
                ],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: false,
        },
        Turn {
            user: "Active turn".into(),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![
                    ContentBlock::Thinking {
                        thinking: "LIVE_ACTIVE_REASONING".into(),
                        signature: None,
                    },
                    ContentBlock::ToolUse {
                        id: "call_live".into(),
                        name: "read_file".into(),
                        input: json!({"path": "a.txt"}),
                        thought_signature: None,
                    },
                ],
                tool_results: vec![ToolResultBlock {
                    tool_use_id: "call_live".into(),
                    content: "ok".into(),
                    is_error: false,
                }],
            }],
            has_inline_attachments: false,
        },
    ];

    let (chat_msgs, _) = build_openai_messages("sys", &turns, &[], false, None, false);
    let dumped = serde_json::to_string(&chat_msgs).unwrap();
    assert!(
        !dumped.contains("DEAD_HISTORICAL_REASONING"),
        "historical reasoning_content must not be replayed: {dumped}"
    );
    assert!(
        dumped.contains("LIVE_ACTIVE_REASONING"),
        "active turn reasoning_content must be preserved for active tool chains"
    );

    // DeepSeek wants the field on every assistant message, also where no reasoning is saved.
    let mut with_plain = turns.clone();
    with_plain[0].steps.push(Step {
        assistant: vec![ContentBlock::Text {
            text: "Summary".into(),
            thought_signature: None,
        }],
        tool_results: Vec::new(),
    });
    let (chat_msgs, _) = build_openai_messages("sys", &with_plain, &[], false, None, true);
    let reasoning: Vec<&Value> = chat_msgs
        .iter()
        .filter(|m| m["role"] == "assistant")
        .map(|m| &m["reasoning_content"])
        .collect();
    assert_eq!(
        reasoning,
        ["DEAD_HISTORICAL_REASONING", "", "LIVE_ACTIVE_REASONING"]
    );

    // Also verify Responses encrypted reasoning replay is suppressed on historical turns.
    let mut replay = responses::Reasoning::default();
    replay.insert(
        "call_old".into(),
        vec![json!({"type": "reasoning", "encrypted_content": "OLD_ENC"})],
    );
    replay.insert(
        "call_live".into(),
        vec![json!({"type": "reasoning", "encrypted_content": "LIVE_ENC"})],
    );
    let mut resp_turns = turns.clone();
    resp_turns[0].steps[0]
        .assistant
        .push(ContentBlock::ToolUse {
            id: "call_old".into(),
            name: "read_file".into(),
            input: json!({"path": "old.txt"}),
            thought_signature: None,
        });
    resp_turns[0].steps[0].tool_results.push(ToolResultBlock {
        tool_use_id: "call_old".into(),
        content: "old".into(),
        is_error: false,
    });
    let (resp_items, _) =
        build_openai_messages("sys", &resp_turns, &[], false, Some(&replay), false);
    let resp_dumped = serde_json::to_string(&resp_items).unwrap();
    assert!(!resp_dumped.contains("OLD_ENC"));
    assert!(resp_dumped.contains("LIVE_ENC"));
    // Some relays reuse call IDs. A step that made more calls than the answer kept under its
    // first ID still sends every one.
    resp_turns[1].steps[0]
        .assistant
        .push(ContentBlock::ToolUse {
            id: "call_two".into(),
            name: "read_file".into(),
            input: json!({"path": "two.txt"}),
            thought_signature: None,
        });
    let (resp_items, _) =
        build_openai_messages("sys", &resp_turns, &[], false, Some(&replay), false);
    let sent: Vec<&Value> = resp_items
        .iter()
        .filter(|item| item["type"] == "function_call")
        .map(|item| &item["call_id"])
        .collect();
    assert_eq!(sent, ["call_old", "call_live", "call_two"]);

    // Verify prompt_cache_key is sent deterministically and auto-disabled on strict 400 relays.
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = seen.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let mut guard = seen_clone.lock().unwrap();
            let idx = guard.len();
            guard.push(body);
            async move {
                if idx == 0 {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": {"message": "Unknown parameter: 'prompt_cache_key'."}})),
                    )
                        .into_response()
                } else {
                    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"OK\"}}]}\n\ndata: [DONE]\n\n";
                    (
                        StatusCode::OK,
                        [("content-type", "text/event-stream")],
                        Body::from(sse),
                    )
                        .into_response()
                }
            }
        }),
    );
    let (base_url, handle) = spawn_mock_server(app).await;
    let ws = tempfile::tempdir().unwrap();
    let cfg = Config {
        protocol: Protocol::OpenAi,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url,
        model: "gpt-test".into(),
        access: Access::ReadOnly,
        offline_commands: true,
        no_builtin_tools: false,
        effort: None,
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };
    let mut out = Vec::new();
    execute_run(&cfg, ws.path(), "ping", "", None, &mut out)
        .await
        .unwrap();
    handle.abort();
    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    assert!(reqs[0]["prompt_cache_key"]
        .as_str()
        .unwrap()
        .starts_with("gmb-"));
    assert!(reqs[1].get("prompt_cache_key").is_none());
}

#[tokio::test]
async fn a_second_chat_message_returns_the_earlier_reasoning_only_where_it_is_wanted() {
    const WANTED: &str =
        "The `reasoning_content` in the thinking mode must be passed back to the API.";
    // The model, what the server says without the field and with it, and the requests the second
    // message takes.
    for (model, without, with, sent) in [
        ("DeepSeek-V4", Some(WANTED), None, 1),
        ("relayed", Some(WANTED), None, 2),
        ("relayed", None, None, 1),
        (
            "deepseek-hosted",
            None,
            Some("'messages.1' : property 'reasoning_content' is unsupported"),
            2,
        ),
        (
            "deepseek-hosted",
            None,
            Some("messages.1.assistant.reasoning_content: Extra inputs are not permitted"),
            2,
        ),
    ] {
        let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = seen.clone();
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |Json(body): Json<Value>| {
                let seen = seen_clone.clone();
                async move {
                    let lacking = body["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|m| m["role"] == "assistant" && m.get("reasoning_content").is_none());
                    let carried = body["messages"].to_string().contains("reasoning_content");
                    seen.lock().unwrap().push(body);
                    let refused = without.filter(|_| lacking).or(with.filter(|_| carried));
                    if let Some(message) = refused {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error": {"message": message}})),
                        )
                            .into_response();
                    }
                    let sse = "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"why\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                    ([("content-type", "text/event-stream")], sse).into_response()
                }
            }),
        );
        let (base_url, server) = spawn_mock_server(app).await;
        let ws = tempfile::tempdir().unwrap();
        let sessions = tempfile::tempdir().unwrap();
        let mut cfg = fixture_config(Protocol::OpenAi, base_url);
        cfg.model = model.into();
        cfg.effort = Some("high".into());
        cfg.sessions_dir = Some(sessions.path().to_owned());
        let mut out = Vec::new();
        execute_run(&cfg, ws.path(), "one", "", None, &mut out)
            .await
            .unwrap();
        let init: Value =
            serde_json::from_slice(out.split(|b| *b == b'\n').next().unwrap()).unwrap();
        cfg.resume = Some(init["session_id"].as_str().unwrap().to_owned());
        execute_run(&cfg, ws.path(), "two", "", None, &mut Vec::new())
            .await
            .unwrap();
        server.abort();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1 + sent, "{model} {with:?}");
        let last = seen.last().unwrap();
        let reply = last["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "assistant")
            .unwrap();
        let expected = without.map(|_| json!("why"));
        assert_eq!(reply.get("reasoning_content"), expected.as_ref(), "{model}");
        assert_eq!(last["reasoning_effort"], "high");
    }
}

#[tokio::test]
async fn user_notes_keep_their_role_across_resume_and_lazy_tool_packs_activate_on_demand() {
    let ws = tempfile::tempdir().unwrap();
    let sessions = tempfile::tempdir().unwrap();
    let lease_path = ws.path().join("lease.json");

    // Expose all 15 authorized MCP tools stably from step 0 without synthetic activate_tools gating.
    let mcp_tools = json!([
        {"name": "ask_user", "description": "Ask user"},
        {"name": "task_plan", "description": "Track steps"},
        {"name": "chat_search", "description": "Search history"},
        {"name": "deliver", "description": "Custom fixture tool"},
        {"name": "island_save", "description": "Save desktop widget"},
        {"name": "island_delete", "description": "Delete widget"},
        {"name": "computer_screenshot", "description": "Capture screen"},
        {"name": "computer_click", "description": "Click mouse"},
        {"name": "computer_type", "description": "Type text"},
        {"name": "browser_navigate", "description": "Open URL"},
        {"name": "browser_click", "description": "Click page element"},
        {"name": "company_invoice", "description": "Create invoice"},
        {"name": "company_leave", "description": "Submit leave"},
        {"name": "routine_create", "description": "Create scheduled routine"},
        {"name": "space_write", "description": "Write space doc"}
    ]);
    let exec: crate::tool_proxy::Executor =
        Arc::new(|name, _args| Box::pin(async move { Ok(json!({"called": name})) }));
    let _lease = crate::tool_proxy::ToolLease::start(mcp_tools, exec, Some(lease_path.clone()))
        .await
        .unwrap();

    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = seen.clone();
    let app = Router::new().route(
        "/v1/messages",
        post(move |Json(body): Json<Value>| {
            let mut guard = seen_clone.lock().unwrap();
            guard.push(body);
            async move {
                let sse = concat!(
                    "event: message_start\n",
                    "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10}}}\n\n",
                    "event: content_block_start\n",
                    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"Done\"}}\n\n",
                    "event: content_block_stop\n",
                    "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                    "event: message_delta\n",
                    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
                    "event: message_stop\n",
                    "data: {\"type\":\"message_stop\"}\n\n"
                );
                (
                    StatusCode::OK,
                    [("content-type", "text/event-stream")],
                    Body::from(sse),
                )
                    .into_response()
            }
        }),
    );
    let (base_url, handle) = spawn_mock_server(app).await;
    let mut cfg = Config {
        protocol: Protocol::Anthropic,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url,
        model: "claude-sonnet-4-6".into(),
        access: Access::Workspace,
        offline_commands: true,
        no_builtin_tools: false,
        effort: None,
        speed: None,
        resume: None,
        lease: Some(lease_path),
        sessions_dir: Some(sessions.path().to_path_buf()),
        blocked_loopback_ports: Vec::new(),
    };

    let turn1_prompt = "（用户看金额用USD）\n\n你好，请帮我看看 happy apply 怎么拼写";
    let mut out1 = Vec::new();
    execute_run(&cfg, ws.path(), turn1_prompt, "sk-test", None, &mut out1)
        .await
        .unwrap();

    let events1: Vec<Value> = String::from_utf8(out1)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let sid = events1.last().unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_owned();

    cfg.resume = Some(sid);
    let mut out2 = Vec::new();
    execute_run(
        &cfg,
        ws.path(),
        "打开浏览器检查登录页",
        "sk-test",
        None,
        &mut out2,
    )
    .await
    .unwrap();
    handle.abort();

    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 2);

    for req in reqs.iter() {
        let system = &req["system"][0];
        assert!(!system["text"].as_str().unwrap().contains("USD"));
        assert_eq!(system["cache_control"]["type"], "ephemeral");
        let first = &req["messages"][0];
        assert_eq!(first["role"], "user");
        assert_eq!(
            first["content"][0]["text"]
                .as_str()
                .or_else(|| first["content"].as_str()),
            Some(turn1_prompt)
        );
    }
    assert_eq!(reqs[0]["output_config"]["effort"], "low");
    // Tools array is identical across turns (cache-warm) and exposes all authorized MCP tools.
    assert_eq!(reqs[0]["tools"], reqs[1]["tools"]);
    let tools0: Vec<&str> = reqs[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(!tools0.contains(&"activate_tools"));
    assert!(tools0.contains(&"deliver") && tools0.contains(&"ask_user"));
    assert!(tools0.contains(&"island_save") && tools0.contains(&"browser_navigate"));
    assert!(tools0.contains(&"computer_click") && tools0.contains(&"space_write"));
}

#[test]
fn subagent_scout_mapping_adaptive_effort_and_structured_turn_folding_ledger() {
    // Official hosts map flagship models to fast scouts; custom relays preserve parent model.
    assert_eq!(
        subagent_scout_model_api(
            "https://api.anthropic.com",
            Protocol::Anthropic,
            "claude-sonnet-4-6"
        )
        .as_deref(),
        Some("claude-haiku-4-5-20251001")
    );
    assert_eq!(
        subagent_scout_model_api(
            "https://api.openai.com/v1",
            Protocol::Responses,
            "gpt-5.4-pro"
        )
        .as_deref(),
        Some("gpt-5.4-mini")
    );
    assert!(subagent_scout_model_api(
        "https://relay.example.com/v1",
        Protocol::Anthropic,
        "claude-sonnet-4-6"
    )
    .is_none());

    // Auto-adaptive effort heuristic across short, medium, and deep technical prompts.
    assert_eq!(
        resolve_effective_api_effort(Protocol::Anthropic, "claude-opus-5-5", "你好", false)
            .as_deref(),
        Some("low")
    );
    assert_eq!(
        resolve_effective_api_effort(
            Protocol::Anthropic,
            "claude-opus-5-5",
            "Please summarize the key points of our product roadmap for next quarter and draft a brief status update email for the stakeholders.",
            false
        )
        .as_deref(),
        Some("medium")
    );
    assert_eq!(
        resolve_effective_api_effort(
            Protocol::Anthropic,
            "claude-opus-5-5",
            "Investigate root cause across server/src/api_bridge.rs and server/src/memory.rs",
            false
        )
        .as_deref(),
        Some("high")
    );
    assert!(
        resolve_effective_api_effort(Protocol::OpenAi, "fixture-model", "你好", false).is_none()
    );

    // Fold 24 turns: middle turns must survive proportional budget AND touched files/outcomes appear!
    let many: Vec<Turn> = (0..24)
        .map(|i| Turn {
            user: format!("Requirement-{i:02}: {}", "detail ".repeat(40)),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![
                    ContentBlock::ToolUse {
                        id: format!("tu_{i}"),
                        name: if i % 2 == 0 {
                            "edit_file"
                        } else {
                            "run_command"
                        }
                        .into(),
                        input: if i % 2 == 0 {
                            json!({"path": format!("src/mod_{i}.rs")})
                        } else {
                            json!({"command": "cargo test --lib"})
                        },
                        thought_signature: None,
                    },
                    ContentBlock::Text {
                        text: format!("Conclusion {i}: {}", "ok ".repeat(180)),
                        thought_signature: None,
                    },
                ],
                tool_results: vec![ToolResultBlock {
                    tool_use_id: format!("tu_{i}"),
                    content: "done".into(),
                    is_error: i == 3,
                }],
            }],
            has_inline_attachments: false,
        })
        .collect();
    let folded = summarize_folded_turns(&many);
    assert!(folded.user.contains("Requirement-00"));
    assert!(
        folded.user.contains("Requirement-12"),
        "middle turns must not be wiped out: {}",
        folded.user
    );
    assert!(folded.user.contains("Requirement-23"));
    let ContentBlock::Text { text, .. } = &folded.steps[0].assistant[0] else {
        panic!("expected summary text");
    };
    assert!(text.contains("Touched files & tool outcomes:"));
    assert!(text.contains("edit_file(src/mod_0.rs)"));
    assert!(text.contains("run_command(cargo test --lib) [error]"));
}

#[tokio::test]
async fn anthropic_redacted_thinking_replays_without_visible_events_and_strips_on_compaction() {
    let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen_clone = seen.clone();
    let app = Router::new().fallback(post(move |Json(body): Json<Value>| {
        let mut guard = seen_clone.lock().unwrap();
        let idx = guard.len();
        guard.push(body);
        async move {
            let sse = if idx == 0 {
                concat!(
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10}}}\n\n",
                    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"redacted_thinking\",\"data\":\"opaque-blob-123\"}}\n\n",
                    "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"list_files\",\"input\":{}}}\n\n",
                    "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
                    "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":15}}\n\n",
                    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                )
            } else {
                concat!(
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":20}}}\n\n",
                    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"Done.\"}}\n\n",
                    "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                    "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n",
                    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                )
            };
            ([("content-type", "text/event-stream")], sse)
        }
    }));
    let (base_url, server_handle) = spawn_mock_server(app).await;
    let ws = tempfile::tempdir().unwrap();
    let config = Config {
        protocol: Protocol::Anthropic,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url,
        model: "claude-sonnet-4-5".into(),
        access: Access::ReadOnly,
        offline_commands: true,
        no_builtin_tools: false,
        effort: None,
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };
    let mut out = Vec::new();
    execute_run(&config, ws.path(), "list", "sk-test", None, &mut out)
        .await
        .unwrap();
    server_handle.abort();

    let emitted = String::from_utf8(out).unwrap();
    assert!(
        !emitted.contains("opaque-blob-123") && !emitted.contains("redacted_thinking"),
        "redacted_thinking must not leak to visible stream/assistant events: {emitted}"
    );
    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    let assistant_blocks = reqs[1]["messages"][1]["content"].as_array().unwrap();
    assert_eq!(
        assistant_blocks[0],
        json!({"type": "redacted_thinking", "data": "opaque-blob-123"})
    );

    // Verify drop_thinking and compaction strip RedactedThinking alongside Thinking.
    let mut turns = vec![Turn {
        user: "u".into(),
        attachments: Vec::new(),
        steps: vec![Step {
            assistant: vec![
                ContentBlock::RedactedThinking {
                    data: "secret-blob".into(),
                },
                ContentBlock::Thinking {
                    thinking: "thought".into(),
                    signature: Some("sig".into()),
                },
                ContentBlock::Text {
                    text: "ok".into(),
                    thought_signature: None,
                },
            ],
            tool_results: Vec::new(),
        }],
        has_inline_attachments: false,
    }];
    let mut compact_turns = vec![
        Turn {
            user: "u".into(),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![
                    ContentBlock::RedactedThinking {
                        data: "R".repeat(4000),
                    },
                    ContentBlock::Thinking {
                        thinking: "thought".into(),
                        signature: Some("sig".into()),
                    },
                    ContentBlock::Text {
                        text: "ok".into(),
                        thought_signature: None,
                    },
                ],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: false,
        },
        Turn {
            user: "next".into(),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![ContentBlock::Text {
                    text: "latest step".into(),
                    thought_signature: None,
                }],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: false,
        },
    ];
    drop_thinking(&mut turns);
    assert_eq!(
        turns[0].steps[0].assistant,
        vec![ContentBlock::Text {
            text: "ok".into(),
            thought_signature: None
        }]
    );
    assert!(compact_turns_for_budget(&mut compact_turns, 0, &[], 1500));
    assert_eq!(
        compact_turns[0].steps[0].assistant,
        vec![ContentBlock::Text {
            text: "ok".into(),
            thought_signature: None
        }]
    );
}

#[test]
fn anthropic_thinking_without_words_goes_back_with_its_signature() {
    // Models that leave out the summary still sign their thinking, and a tool loop needs it back.
    let turns = vec![Turn {
        user: "go".into(),
        attachments: Vec::new(),
        steps: vec![Step {
            assistant: vec![
                ContentBlock::Thinking {
                    thinking: String::new(),
                    signature: Some("sig".into()),
                },
                ContentBlock::ToolUse {
                    id: "tu".into(),
                    name: "read_file".into(),
                    input: json!({"path": "a.txt"}),
                    thought_signature: None,
                },
            ],
            tool_results: vec![ToolResultBlock {
                tool_use_id: "tu".into(),
                content: "a".into(),
                is_error: false,
            }],
        }],
        has_inline_attachments: false,
    }];
    let (messages, _) = build_anthropic_messages(&turns, &[], false);
    assert_eq!(
        messages[1]["content"][0],
        json!({"type": "thinking", "thinking": "", "signature": "sig"})
    );
}

#[test]
fn inline_attachments_stay_pinned_to_initial_turn_across_follow_ups_and_pass2_folds() {
    let img = inline_attachment(crate::bridge_extras::AttachmentKind::Image, 64);
    let turns = vec![
        Turn {
            user: "Initial with image".into(),
            attachments: vec![img.path.clone()],
            steps: vec![Step {
                assistant: vec![ContentBlock::Text {
                    text: COMPACT_STEP_SUMMARY_PREFIX.to_owned() + "folded",
                    thought_signature: None,
                }],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: true,
        },
        Turn {
            user: COMPACT_STEPS_CONTINUE.to_owned(),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![ContentBlock::Text {
                    text: "Still working".into(),
                    thought_signature: None,
                }],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: false,
        },
        Turn {
            user: "Follow-up question".into(),
            attachments: Vec::new(),
            steps: Vec::new(),
            has_inline_attachments: false,
        },
    ];

    let (anth, _) = build_anthropic_messages(&turns, std::slice::from_ref(&img), true);
    let image_msg_indices: Vec<usize> = anth
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            m["content"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|b| b["type"] == "image"))
        })
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        image_msg_indices,
        vec![0],
        "Anthropic image must stay on initial turn only: {anth:?}"
    );

    let (oai, _) =
        build_openai_messages("sys", &turns, std::slice::from_ref(&img), true, None, false);
    let oai_image_indices: Vec<usize> = oai
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            m["content"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|b| b["type"] == "image_url"))
        })
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        oai_image_indices,
        vec![1],
        "OpenAI image must stay on initial user message only: {oai:?}"
    );
}

#[tokio::test]
async fn responses_incomplete_max_output_tokens_empty_args_and_multipart_refusal() {
    // 1. response.incomplete with max_output_tokens and partial text succeeds with stop_reason=max_tokens.
    let app_partial = Router::new().fallback(post(|| async {
        let ev1 = json!({"type":"response.output_text.delta","delta":"partial text"});
        let ev2 = json!({
            "type":"response.incomplete",
            "response":{
                "status":"incomplete",
                "incomplete_details":{"reason":"max_output_tokens"},
                "output":[{"type":"message","content":[{"type":"output_text","text":"partial text"}]}],
                "usage":{"input_tokens":10,"output_tokens":16}
            }
        });
        (
            [("content-type", "text/event-stream")],
            format!("data: {ev1}\n\ndata: {ev2}\n\n"),
        )
    }));
    let (base1, h1) = spawn_mock_server(app_partial).await;
    let ws = tempfile::tempdir().unwrap();
    let cfg = |base_url: String| Config {
        protocol: Protocol::Responses,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url: format!("{base_url}/v1"),
        model: "gpt-test".into(),
        access: Access::ReadOnly,
        offline_commands: true,
        no_builtin_tools: false,
        effort: None,
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };
    let mut out1 = Vec::new();
    execute_run(&cfg(base1), ws.path(), "Hi", "sk-test", None, &mut out1)
        .await
        .unwrap();
    h1.abort();
    let lines1: Vec<Value> = String::from_utf8(out1)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let res1 = lines1.iter().find(|v| v["type"] == "result").unwrap();
    assert_eq!(res1["result"], "partial text");
    assert_eq!(res1["stop_reason"], "max_tokens");

    // 2. function_call with empty arguments "" is accepted and executed as {}.
    let step_idx = Arc::new(Mutex::new(0usize));
    let step_idx_clone = step_idx.clone();
    let app_empty_args = Router::new().fallback(post(move || {
        let mut idx = step_idx_clone.lock().unwrap();
        let cur = *idx;
        *idx += 1;
        async move {
            let ev = if cur == 0 {
                json!({
                    "type":"response.completed",
                    "response":{
                        "status":"completed",
                        "output":[{"type":"function_call","call_id":"fc_empty","name":"list_files","arguments":""}]
                    }
                })
            } else {
                json!({
                    "type":"response.completed",
                    "response":{
                        "status":"completed",
                        "output":[{"type":"message","content":[{"type":"output_text","text":"listed ok"}]}]
                    }
                })
            };
            ([("content-type", "text/event-stream")], format!("data: {ev}\n\n"))
        }
    }));
    let (base2, h2) = spawn_mock_server(app_empty_args).await;
    let mut out2 = Vec::new();
    execute_run(&cfg(base2), ws.path(), "list", "sk-test", None, &mut out2)
        .await
        .unwrap();
    h2.abort();
    assert!(String::from_utf8(out2).unwrap().contains("listed ok"));

    // 3. Multi-part refusal accumulates all refusal segments cleanly.
    let app_refusal = Router::new().fallback(post(|| async {
        let ev = json!({
            "type":"response.completed",
            "response":{
                "status":"completed",
                "output":[{
                    "type":"message",
                    "content":[
                        {"type":"refusal","refusal":"Cannot comply: "},
                        {"type":"refusal","refusal":"policy violation"}
                    ]
                }]
            }
        });
        (
            [("content-type", "text/event-stream")],
            format!("data: {ev}\n\n"),
        )
    }));
    let (base3, h3) = spawn_mock_server(app_refusal).await;
    let mut out3 = Vec::new();
    let err3 = execute_run(&cfg(base3), ws.path(), "bad", "sk-test", None, &mut out3)
        .await
        .unwrap_err();
    h3.abort();
    assert!(
        err3.contains("Cannot comply: policy violation"),
        "expected full multi-part refusal, got: {err3}"
    );
}

#[tokio::test]
async fn openai_parallel_tool_calls_without_index_allocate_distinct_slots() {
    let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen_clone = seen.clone();
    let app = Router::new().fallback(post(move |Json(body): Json<Value>| {
        let mut guard = seen_clone.lock().unwrap();
        let idx = guard.len();
        guard.push(body);
        async move {
            let sse = if idx == 0 {
                // First chunk has two parallel calls without `index`; third chunk adds a third distinct call id without `index`.
                concat!(
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"c1\",\"function\":{\"name\":\"list_files\",\"arguments\":\"{\\\"path\\\":\\\".\\\"}\"}},{\"id\":\"c2\",\"function\":{\"name\":\"list_files\",\"arguments\":\"{\\\"path\\\":\\\".\\\"}\"}}]}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"c3\",\"function\":{\"name\":\"list_files\",\"arguments\":\"{\\\"path\\\":\\\".\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
                    "data: [DONE]\n\n"
                )
            } else {
                "data: {\"choices\":[{\"delta\":{\"content\":\"all three done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
            };
            ([("content-type", "text/event-stream")], sse)
        }
    }));
    let (base_url, h) = spawn_mock_server(app).await;
    let ws = tempfile::tempdir().unwrap();
    let config = Config {
        protocol: Protocol::OpenAi,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url: format!("{base_url}/v1"),
        model: "gpt-test".into(),
        access: Access::ReadOnly,
        offline_commands: true,
        no_builtin_tools: false,
        effort: None,
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };
    let mut out = Vec::new();
    execute_run(&config, ws.path(), "list", "sk-test", None, &mut out)
        .await
        .unwrap();
    h.abort();

    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    let tool_msgs: Vec<&str> = reqs[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .filter_map(|m| m["tool_call_id"].as_str())
        .collect();
    assert_eq!(tool_msgs, vec!["c1", "c2", "c3"]);
}

#[tokio::test]
async fn thinking_only_final_turn_fails_when_blank_or_truncated_after_pre_tool_text() {
    let ws = tempfile::tempdir().unwrap();
    let make_cfg = |base_url: String| Config {
        protocol: Protocol::OpenAi,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url: format!("{base_url}/v1"),
        model: "gpt-test".into(),
        access: Access::ReadOnly,
        offline_commands: true,
        no_builtin_tools: false,
        effort: None,
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    };

    // 1. Blank thinking-only first turn fails.
    let app1 = Router::new().fallback(post(|| async {
        (
            [("content-type", "text/event-stream")],
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hmm...\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
        )
    }));
    let (base1, h1) = spawn_mock_server(app1).await;
    let mut out1 = Vec::new();
    let err1 = execute_run(
        &make_cfg(base1),
        ws.path(),
        "hi",
        "sk-test",
        None,
        &mut out1,
    )
    .await
    .unwrap_err();
    h1.abort();
    assert!(err1.contains("empty response"), "got: {err1}");

    // 2. Truncated thinking-only turn after pre-tool text fails instead of returning stale pre-tool text.
    let call_n = Arc::new(Mutex::new(0usize));
    let call_n_clone = call_n.clone();
    let app2 = Router::new().fallback(post(move || {
        let mut n = call_n_clone.lock().unwrap();
        let cur = *n;
        *n += 1;
        async move {
            let sse = if cur == 0 {
                "data: {\"choices\":[{\"delta\":{\"content\":\"Checking files...\",\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"list_files\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n"
            } else {
                "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"still thinking...\"},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n"
            };
            ([("content-type", "text/event-stream")], sse)
        }
    }));
    let (base2, h2) = spawn_mock_server(app2).await;
    let mut out2 = Vec::new();
    let err2 = execute_run(
        &make_cfg(base2),
        ws.path(),
        "hi",
        "sk-test",
        None,
        &mut out2,
    )
    .await
    .unwrap_err();
    h2.abort();
    assert!(err2.contains("output limit reached"), "got: {err2}");
}

/// One turn as the `api-bridge` process runs it, with its output kept.
async fn execute_run(
    config: &Config,
    workspace: &Path,
    prompt: &str,
    api_key: &str,
    lease_config: Option<ProxyConfig>,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    let config = config.clone();
    execute_bridge(config, workspace, prompt, api_key.into(), lease_config, out).await
}

fn fixture_config(protocol: Protocol, base_url: String) -> Config {
    Config {
        protocol,
        fallback_protocols: Vec::new(),
        gemini_vendor: None,
        base_url,
        model: "claude-opus-5-5".into(),
        access: Access::ReadOnly,
        offline_commands: true,
        no_builtin_tools: false,
        effort: None,
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: Vec::new(),
    }
}

async fn fixture_run(config: &Config, workspace: &Path) -> (Result<(), String>, Vec<Value>) {
    let mut out = Vec::new();
    let result = execute_run(config, workspace, "go", "fixture", None, &mut out).await;
    let events = std::str::from_utf8(&out)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    (result, events)
}

#[tokio::test]
async fn a_silent_end_after_a_tool_succeeds_unless_it_was_cut() {
    for (stop, silent_end) in [("end_turn", true), ("max_tokens", false)] {
        let calls = Arc::new(Mutex::new(0usize));
        let app = Router::new().fallback(post(move || {
            let mut calls = calls.lock().unwrap();
            *calls += 1;
            let events = if *calls == 1 {
                vec![
                    json!({"type":"content_block_start","index":0,"content_block":{
                        "type":"tool_use","id":"t1","name":"list_files","input":{"path":"."}}}),
                    json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
                    json!({"type":"message_stop"}),
                ]
            } else {
                vec![
                    json!({"type":"content_block_start","index":0,"content_block":{
                        "type":"thinking","thinking":"Nothing to add."}}),
                    json!({"type":"content_block_delta","index":0,"delta":{
                        "type":"signature_delta","signature":"sig"}}),
                    json!({"type":"message_delta","delta":{"stop_reason":stop}}),
                    json!({"type":"message_stop"}),
                ]
            };
            async move { ([("content-type", "text/event-stream")], sse_data(&events)) }
        }));
        let (base_url, server) = spawn_mock_server(app).await;
        let dir = tempfile::tempdir().unwrap();
        let config = fixture_config(Protocol::Anthropic, base_url);
        let (result, events) = fixture_run(&config, dir.path()).await;
        server.abort();
        let done = events.last().unwrap();
        assert_eq!(done["is_error"], !silent_end, "{stop}: {done}");
        if silent_end {
            assert_eq!(result, Ok(()));
            assert_eq!(done["result"], "");
        } else {
            assert!(result.unwrap_err().contains("output limit reached"));
        }
    }
}

#[tokio::test]
async fn an_empty_end_after_a_tool_succeeds_and_resumes_on_every_protocol() {
    for protocol in [
        Protocol::Anthropic,
        Protocol::OpenAi,
        Protocol::Responses,
        Protocol::Gemini,
    ] {
        let calls = Arc::new(Mutex::new(0usize));
        let app = Router::new().fallback(post(move || {
            let mut calls = calls.lock().unwrap();
            *calls += 1;
            let tool = *calls == 1;
            let events = match protocol {
                Protocol::Anthropic if tool => vec![
                    json!({"type":"content_block_start","index":0,"content_block":{
                        "type":"tool_use","id":"t1","name":"list_files","input":{"path":"."}}}),
                    json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
                    json!({"type":"message_stop"}),
                ],
                Protocol::Anthropic => vec![
                    json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
                    json!({"type":"message_stop"}),
                ],
                Protocol::OpenAi if tool => vec![json!({"choices":[{
                    "finish_reason":"tool_calls","delta":{"tool_calls":[{"index":0,"id":"t1",
                        "function":{"name":"list_files","arguments":"{}"}}]}}]})],
                Protocol::OpenAi => {
                    vec![json!({"choices":[{"finish_reason":"stop","delta":{"content":""}}]})]
                }
                Protocol::Responses => {
                    let output = if tool {
                        json!([{"type":"function_call","call_id":"t1",
                            "name":"list_files","arguments":"{}"}])
                    } else {
                        json!([])
                    };
                    vec![json!({"type":"response.completed","response":{
                        "status":"completed","output":output}})]
                }
                Protocol::Gemini => {
                    let parts = if tool {
                        json!([{"functionCall":{"name":"list_files","args":{}}}])
                    } else {
                        json!([])
                    };
                    vec![json!({"candidates":[{"finishReason":"STOP",
                        "content":{"role":"model","parts":parts}}]})]
                }
            };
            async move { ([("content-type", "text/event-stream")], sse_data(&events)) }
        }));
        let (base_url, server) = spawn_mock_server(app).await;
        let dir = tempfile::tempdir().unwrap();
        let sessions = tempfile::tempdir().unwrap();
        let mut config = fixture_config(protocol, base_url);
        config.sessions_dir = Some(sessions.path().to_owned());
        let (result, events) = fixture_run(&config, dir.path()).await;
        assert_eq!(result, Ok(()), "{protocol:?}");
        // The saved chat still resumes. Silence with no tool in the turn stays an error.
        config.resume = Some(events[0]["session_id"].as_str().unwrap().to_owned());
        let (result, _) = fixture_run(&config, dir.path()).await;
        server.abort();
        assert!(
            result.as_ref().unwrap_err().contains("empty response"),
            "{protocol:?}: {result:?}"
        );
    }
}

#[tokio::test]
async fn a_thinking_only_ending_does_not_lock_a_saved_session() {
    let calls = Arc::new(Mutex::new(0usize));
    let app = Router::new().fallback(post(move |Json(body): Json<Value>| {
        let mut calls = calls.lock().unwrap();
        *calls += 1;
        let call = *calls;
        let refused = body["messages"].as_array().unwrap().iter().any(|message| {
            message["role"] == "assistant"
                && message["content"].as_array().is_some_and(|blocks| {
                    blocks.last().is_some_and(|b| b["type"] == "thinking")
                })
        });
        async move {
            if refused {
                let error = json!({"type":"error","error":{"type":"invalid_request_error",
                    "message":"messages.3: The final block in an assistant message cannot be `thinking`."}});
                return (StatusCode::BAD_REQUEST, Json(error)).into_response();
            }
            let (block, stop) = match call {
                1 => (
                    json!({"type":"tool_use","id":"t1","name":"list_files","input":{"path":"."}}),
                    "tool_use",
                ),
                2 => (
                    json!({"type":"thinking","thinking":"Nothing to add.","signature":"sig"}),
                    "end_turn",
                ),
                _ => (json!({"type":"text","text":"answer"}), "end_turn"),
            };
            let events = [
                json!({"type":"content_block_start","index":0,"content_block":block}),
                json!({"type":"message_delta","delta":{"stop_reason":stop}}),
                json!({"type":"message_stop"}),
            ];
            ([("content-type", "text/event-stream")], sse_data(&events)).into_response()
        }
    }));
    let (base_url, server) = spawn_mock_server(app).await;
    let dir = tempfile::tempdir().unwrap();
    let sessions = tempfile::tempdir().unwrap();
    let mut config = fixture_config(Protocol::Anthropic, base_url);
    config.sessions_dir = Some(sessions.path().to_owned());
    let (result, events) = fixture_run(&config, dir.path()).await;
    assert_eq!(result, Ok(()));
    config.resume = Some(events[0]["session_id"].as_str().unwrap().to_owned());
    let (result, _) = fixture_run(&config, dir.path()).await;
    server.abort();
    assert_eq!(result, Ok(()));
}

#[tokio::test]
async fn a_rejected_redacted_thinking_block_does_not_lock_a_saved_session() {
    const REJECTED: &str = "messages.1.content.0: Invalid `data` in `redacted_thinking` block";
    for effort in [Some("high"), None] {
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let received = requests.clone();
        let app = Router::new().fallback(post(move |Json(body): Json<Value>| {
            let body = body.to_string();
            let mut seen = received.lock().unwrap();
            let first = seen.is_empty();
            let rejected = body.contains("opaque-old");
            seen.push(body);
            async move {
                if rejected {
                    let error = json!({"type":"error","error":{
                        "type":"invalid_request_error","message":REJECTED}});
                    return (StatusCode::BAD_REQUEST, Json(error)).into_response();
                }
                let mut events = vec![
                    json!({"type":"content_block_start","index":1,"content_block":{
                        "type":"text","text":""}}),
                    json!({"type":"content_block_delta","index":1,"delta":{
                        "type":"text_delta","text":"answer"}}),
                    json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
                    json!({"type":"message_stop"}),
                ];
                if first {
                    events.insert(
                        0,
                        json!({"type":"content_block_start","index":0,"content_block":{
                            "type":"redacted_thinking","data":"opaque-old"}}),
                    );
                }
                ([("content-type", "text/event-stream")], sse_data(&events)).into_response()
            }
        }));
        let (base_url, server) = spawn_mock_server(app).await;
        let dir = tempfile::tempdir().unwrap();
        let sessions = tempfile::tempdir().unwrap();
        let mut config = fixture_config(Protocol::Anthropic, base_url);
        config.effort = effort.map(str::to_owned);
        config.sessions_dir = Some(sessions.path().to_owned());
        // The first resume is rejected once and resent. The next one has nothing left to reject.
        for sent in [1, 3, 4] {
            let (result, events) = fixture_run(&config, dir.path()).await;
            assert_eq!(result, Ok(()), "{effort:?}");
            assert_eq!(requests.lock().unwrap().len(), sent, "{effort:?}");
            config.resume = Some(events[0]["session_id"].as_str().unwrap().to_owned());
        }
        server.abort();
        assert!(requests.lock().unwrap()[1].contains("opaque-old"));
    }
}

#[tokio::test]
async fn a_tool_call_cut_before_its_arguments_never_runs() {
    for protocol in [Protocol::Responses, Protocol::OpenAi, Protocol::Anthropic] {
        let calls = Arc::new(Mutex::new(0usize));
        let app = Router::new().fallback(post(move || {
            let mut calls = calls.lock().unwrap();
            *calls += 1;
            let events = match (protocol, *calls == 1) {
                (Protocol::Responses, true) => vec![json!({"type":"response.incomplete","response":{
                    "status":"incomplete",
                    "incomplete_details":{"reason":"max_output_tokens"},
                    "output":[{"type":"function_call","call_id":"cut","name":"list_files","arguments":""}]}})],
                (Protocol::Responses, false) => vec![json!({"type":"response.completed","response":{
                    "status":"completed",
                    "output":[{"type":"message","content":[{"type":"output_text","text":"ok"}]}]}})],
                (Protocol::OpenAi, true) => vec![json!({"choices":[{"finish_reason":"length","delta":{
                    "tool_calls":[{"index":0,"id":"cut","function":{"name":"list_files","arguments":""}}]}}]})],
                (Protocol::OpenAi, false) => vec![
                    json!({"choices":[{"finish_reason":"stop","delta":{"content":"ok"}}]}),
                ],
                (Protocol::Anthropic, true) => vec![
                    json!({"type":"content_block_start","index":0,"content_block":{
                        "type":"tool_use","id":"cut","name":"list_files","input":{}}}),
                    json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"}}),
                    json!({"type":"message_stop"}),
                ],
                (Protocol::Anthropic, false) => vec![
                    json!({"type":"content_block_delta","index":0,"delta":{
                        "type":"text_delta","text":"ok"}}),
                    json!({"type":"message_stop"}),
                ],
                (Protocol::Gemini, _) => unreachable!(),
            };
            async move { ([("content-type", "text/event-stream")], sse_data(&events)) }
        }));
        let (base_url, server) = spawn_mock_server(app).await;
        let dir = tempfile::tempdir().unwrap();
        let config = fixture_config(protocol, base_url);
        let (result, events) = fixture_run(&config, dir.path()).await;
        server.abort();
        assert_eq!(result, Ok(()));
        let user = events.iter().find(|e| e["type"] == "user").unwrap();
        let reply = &user["message"]["content"][0];
        assert_eq!(reply["is_error"], true, "{reply}");
        assert_eq!(
            reply["content"],
            "Output limit reached before the tool input finished; write it in smaller parts."
        );
    }
}

#[tokio::test]
async fn responses_replays_encrypted_reasoning_in_exact_order_and_strips_status() {
    let seen_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = seen_bodies.clone();
    let app = Router::new().route(
        "/v1/responses",
        post(move |Json(body): Json<Value>| {
            let mut guard = seen_clone.lock().unwrap();
            let call_idx = guard.len();
            guard.push(body);
            async move {
                let events = if call_idx == 0 {
                    vec![json!({
                        "type": "response.completed",
                        "response": {
                            "status": "completed",
                            "output": [
                                {
                                    "type": "reasoning",
                                    "id": "rs_1",
                                    "status": "completed",
                                    "encrypted_content": "ENC_BEFORE_MSG"
                                },
                                {
                                    "type": "message",
                                    "status": "completed",
                                    "content": [{"type": "output_text", "text": "Let me check."}]
                                },
                                {
                                    "type": "reasoning",
                                    "id": "rs_2",
                                    "status": "completed",
                                    "encrypted_content": "ENC_BEFORE_CALL"
                                },
                                {
                                    "type": "function_call",
                                    "call_id": "call_ord_1",
                                    "name": "list_files",
                                    "arguments": "{}"
                                },
                                {
                                    "type": "reasoning",
                                    "id": "rs_3",
                                    "status": "in_progress",
                                    "encrypted_content": "ENC_TRAILING"
                                }
                            ]
                        }
                    })]
                } else {
                    vec![json!({
                        "type": "response.completed",
                        "response": {
                            "status": "completed",
                            "output": [
                                {
                                    "type": "message",
                                    "content": [{"type": "output_text", "text": "All done."}]
                                }
                            ]
                        }
                    })]
                };
                ([("content-type", "text/event-stream")], sse_data(&events))
            }
        }),
    );
    let (base_url, server) = spawn_mock_server(app).await;
    let dir = tempfile::tempdir().unwrap();
    let config = fixture_config(Protocol::Responses, base_url);
    let (result, _) = fixture_run(&config, dir.path()).await;
    server.abort();
    assert_eq!(result, Ok(()));

    let bodies = seen_bodies.lock().unwrap();
    assert_eq!(bodies.len(), 2);
    let input = bodies[1]["input"].as_array().unwrap();
    // input[0] is user prompt, then exact ordered replay of step 0 + function_call_output.
    assert_eq!(input.len(), 7, "{input:?}");
    assert_eq!(input[0]["role"], "user");
    assert_eq!(input[1]["type"], "reasoning");
    assert_eq!(input[1]["encrypted_content"], "ENC_BEFORE_MSG");
    assert!(
        input[1].get("status").is_none(),
        "status must be stripped: {:?}",
        input[1]
    );
    assert_eq!(
        input[2],
        json!({"role": "assistant", "content": "Let me check."})
    );
    assert_eq!(input[3]["type"], "reasoning");
    assert_eq!(input[3]["encrypted_content"], "ENC_BEFORE_CALL");
    assert!(
        input[3].get("status").is_none(),
        "status must be stripped: {:?}",
        input[3]
    );
    assert_eq!(input[4]["type"], "function_call");
    assert_eq!(input[4]["call_id"], "call_ord_1");
    assert_eq!(input[5]["type"], "reasoning");
    assert_eq!(input[5]["encrypted_content"], "ENC_TRAILING");
    assert!(
        input[5].get("status").is_none(),
        "status must be stripped: {:?}",
        input[5]
    );
    assert_eq!(input[6]["type"], "function_call_output");
    assert_eq!(input[6]["call_id"], "call_ord_1");
}

#[tokio::test]
async fn responses_reasoning_summary_auto_streams_thinking_and_falls_back_on_unverified_org_400() {
    let seen_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = seen_bodies.clone();
    let app = Router::new().route(
        "/v1/responses",
        post(move |Json(body): Json<Value>| {
            let mut guard = seen_clone.lock().unwrap();
            let call_idx = guard.len();
            guard.push(body);
            async move {
                if call_idx == 0 {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({
                            "error": {
                                "message": "Invalid value for 'reasoning.summary': organization must be verified to stream reasoning summaries."
                            }
                        })),
                    )
                        .into_response()
                } else {
                    let events = vec![
                        json!({"type": "response.reasoning_summary_part.added", "summary_index": 0}),
                        json!({"type": "response.reasoning_summary_text.delta", "delta": "step 1 "}),
                        json!({"type": "response.reasoning_summary_text.delta", "delta": "thought"}),
                        json!({"type": "response.reasoning_summary_part.added", "summary_index": 1}),
                        json!({"type": "response.reasoning_summary_text.delta", "delta": "**Step 2**"}),
                        json!({"type": "response.output_text.delta", "delta": "final answer"}),
                        json!({
                            "type": "response.completed",
                            "response": {
                                "status": "completed",
                                "output": [{"type": "message", "content": [{"type": "output_text", "text": "final answer"}]}]
                            }
                        }),
                    ];
                    ([("content-type", "text/event-stream")], sse_data(&events)).into_response()
                }
            }
        }),
    );
    let (base_url, server) = spawn_mock_server(app).await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = fixture_config(Protocol::Responses, base_url);
    config.model = "gpt-5".into();
    config.effort = Some("medium".into());
    let (result, events) = fixture_run(&config, dir.path()).await;
    server.abort();
    assert_eq!(result, Ok(()));

    let bodies = seen_bodies.lock().unwrap();
    assert_eq!(bodies.len(), 2);
    assert_eq!(
        bodies[0]["reasoning"],
        json!({"effort": "medium", "summary": "auto"})
    );
    // Fallback drops only `summary` while preserving `effort`.
    assert_eq!(bodies[1]["reasoning"], json!({"effort": "medium"}));
    let assistant = events.iter().find(|e| e["type"] == "assistant").unwrap();
    assert_eq!(
        assistant["message"]["content"],
        json!([
            {"type": "thinking", "thinking": "step 1 thought\n\n**Step 2**"},
            {"type": "text", "text": "final answer"}
        ])
    );
}

#[tokio::test]
async fn truncated_empty_name_tool_call_is_skipped_and_http_413_triggers_emergency_compaction() {
    for protocol in [Protocol::Anthropic, Protocol::OpenAi, Protocol::Responses] {
        let calls = Arc::new(Mutex::new(0usize));
        let calls_clone = calls.clone();
        let app = Router::new().fallback(post(move || {
            let mut guard = calls_clone.lock().unwrap();
            *guard += 1;
            let events = match protocol {
                Protocol::Anthropic => vec![
                    json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": "Partial reply"}}),
                    json!({"type": "content_block_stop", "index": 0}),
                    json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "tu_cut", "name": ""}}),
                    json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"}}),
                    json!({"type": "message_stop"}),
                ],
                Protocol::OpenAi => vec![json!({
                    "choices": [{
                        "finish_reason": "length",
                        "delta": {
                            "content": "Partial reply",
                            "tool_calls": [{"index": 0, "id": "call_cut", "function": {"name": "   ", "arguments": ""}}]
                        }
                    }]
                })],
                Protocol::Responses => vec![json!({
                    "type": "response.incomplete",
                    "response": {
                        "status": "incomplete",
                        "incomplete_details": {"reason": "max_output_tokens"},
                        "output": [
                            {"type": "message", "content": [{"type": "output_text", "text": "Partial reply"}]},
                            {"type": "function_call", "call_id": "call_cut", "name": "", "arguments": ""}
                        ]
                    }
                })],
                Protocol::Gemini => unreachable!(),
            };
            async move { ([("content-type", "text/event-stream")], sse_data(&events)) }
        }));
        let (base_url, server) = spawn_mock_server(app).await;
        let dir = tempfile::tempdir().unwrap();
        let sessions = tempfile::tempdir().unwrap();
        let mut config = fixture_config(protocol, base_url);
        config.sessions_dir = Some(sessions.path().to_owned());
        let (result, events) = fixture_run(&config, dir.path()).await;
        server.abort();
        assert_eq!(result, Ok(()), "{protocol:?}");
        assert_eq!(*calls.lock().unwrap(), 1, "{protocol:?}");
        let done = events.iter().find(|e| e["type"] == "result").unwrap();
        assert_eq!(done["stop_reason"], "max_tokens");
        let sid = done["session_id"].as_str().unwrap();
        let saved = load_session(Some(sessions.path()), sid).unwrap();
        assert!(
            !saved[0].steps[0]
                .assistant
                .iter()
                .any(|b| matches!(b, ContentBlock::ToolUse { .. })),
            "empty-name truncated tool call must never enter saved turns: {:?}",
            saved[0].steps[0].assistant
        );
    }

    // HTTP 413 Payload Too Large triggers automatic emergency compaction and succeeds on retry.
    let seen_sizes: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = seen_sizes.clone();
    let app_413 = Router::new().route(
        "/v1/messages",
        post(move |body: String| {
            let mut guard = seen_clone.lock().unwrap();
            let idx = guard.len();
            guard.push(body.len());
            async move {
                if idx == 0 {
                    (
                        StatusCode::PAYLOAD_TOO_LARGE,
                        Json(json!({"error": {"message": "Request entity too large"}})),
                    )
                        .into_response()
                } else {
                    let events = vec![
                        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": "Compacted 413 ok"}}),
                        json!({"type": "content_block_stop", "index": 0}),
                        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}}),
                        json!({"type": "message_stop"}),
                    ];
                    ([("content-type", "text/event-stream")], sse_data(&events)).into_response()
                }
            }
        }),
    );
    let (base_url, server) = spawn_mock_server(app_413).await;
    let dir = tempfile::tempdir().unwrap();
    let sessions = tempfile::tempdir().unwrap();
    let heavy_turns = vec![
        Turn {
            user: "Turn 1".into(),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![ContentBlock::ToolUse {
                    id: "tu_big".into(),
                    name: "read_file".into(),
                    input: json!({"path": "big.txt"}),
                    thought_signature: None,
                }],
                tool_results: vec![ToolResultBlock {
                    tool_use_id: "tu_big".into(),
                    content: "Z".repeat(32_000),
                    is_error: false,
                }],
            }],
            has_inline_attachments: false,
        },
        saved_turn("Turn 2".into(), false),
    ];
    save_session(Some(sessions.path()), "sess-413", &heavy_turns).unwrap();
    let mut config = fixture_config(Protocol::Anthropic, base_url);
    config.sessions_dir = Some(sessions.path().to_owned());
    config.resume = Some("sess-413".into());
    let (result, events) = fixture_run(&config, dir.path()).await;
    server.abort();
    assert_eq!(result, Ok(()));
    let sizes = seen_sizes.lock().unwrap();
    assert_eq!(sizes.len(), 2);
    assert!(
        sizes[1] < sizes[0] / 2,
        "retry after 413 must shrink payload: {sizes:?}"
    );
    let done = events.iter().find(|e| e["type"] == "result").unwrap();
    assert_eq!(done["result"], "Compacted 413 ok");
}

#[test]
fn pass1_compaction_keeps_turn0_notes_in_place_and_pass2_lifts_only_unsuperseded_notes() {
    let guide = "<genmubot_guide>\nStatic guide content.\n</genmubot_guide>\n\n";
    let mem_old = memory_note("Old fact v1.");
    let mem_new = memory_note("Refreshed fact v2.");

    // Pass 1 only: oversized tool result in turn 0 shrinks below 55% target without needing Pass 2.
    // Turn 0 user prompt (with guide + memory) MUST remain 100% byte-identical at turns[0].user!
    let turn0_prompt = format!("{guide}{mem_old}Initial user request");
    let mut p1_turns = vec![
        Turn {
            user: turn0_prompt.clone(),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![ContentBlock::ToolUse {
                    id: "tu_1".into(),
                    name: "read_file".into(),
                    input: json!({"path": "huge.log"}),
                    thought_signature: None,
                }],
                tool_results: vec![ToolResultBlock {
                    tool_use_id: "tu_1".into(),
                    content: "L".repeat(28_000),
                    is_error: false,
                }],
            }],
            has_inline_attachments: false,
        },
        saved_turn("Second turn follow-up".into(), false),
    ];
    assert!(compact_turns_for_budget(&mut p1_turns, 0, &[], 10_000));
    assert_eq!(p1_turns.len(), 2);
    assert_eq!(
        p1_turns[0].user, turn0_prompt,
        "Pass 1 must never rip static notes out of turns[0].user"
    );
    assert_eq!(p1_turns[1].user, "Second turn follow-up");

    // Pass 2 fold: turn 0 has guide + old memory; turn 2 (kept) has refreshed memory.
    // Summary turn must keep `guide`, drop `mem_old`, and leave `turns[kept]` untouched with `mem_new`.
    let kept_turn_prompt = format!("{mem_new}Turn 2 with refreshed memory {}", "B".repeat(2000));
    let mut p2_turns = vec![
        Turn {
            user: turn0_prompt,
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![ContentBlock::Text {
                    text: "A".repeat(3000),
                    thought_signature: None,
                }],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: false,
        },
        Turn {
            user: format!("Turn 1 middle {}", "M".repeat(2000)),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![ContentBlock::Text {
                    text: "N".repeat(2000),
                    thought_signature: None,
                }],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: false,
        },
        Turn {
            user: kept_turn_prompt.clone(),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![ContentBlock::Text {
                    text: "C".repeat(2000),
                    thought_signature: None,
                }],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: false,
        },
        Turn {
            user: format!("Turn 3 active {}", "D".repeat(2000)),
            attachments: Vec::new(),
            steps: vec![Step {
                assistant: vec![ContentBlock::Text {
                    text: "E".repeat(2000),
                    thought_signature: None,
                }],
                tool_results: Vec::new(),
            }],
            has_inline_attachments: false,
        },
    ];
    assert!(compact_turns_for_budget(&mut p2_turns, 0, &[], 3_000));
    assert!(p2_turns[0].user.starts_with(COMPACT_SUMMARY_PREFIX));
    assert!(
        p2_turns[0].user.contains("Static guide content."),
        "unsuperseded guide note must lift into summary: {}",
        p2_turns[0].user
    );
    assert!(
        !p2_turns[0].user.contains("Old fact v1."),
        "superseded memory note must be dropped from folded summary: {}",
        p2_turns[0].user
    );
    assert_eq!(
        p2_turns[1].user, kept_turn_prompt,
        "kept turn with refreshed memory must not be mutated"
    );
}

#[tokio::test]
async fn cold_resume_compacts_stale_sessions_and_usage_scrubbing_and_cache_keys_are_isolated() {
    // 1. Warm (<5 min) vs cold (>5 min) session resume compaction.
    let sessions = tempfile::tempdir().unwrap();
    let mut original = vec![Turn {
        user: "Investigate".into(),
        attachments: Vec::new(),
        steps: vec![Step {
            assistant: vec![
                ContentBlock::Thinking {
                    thinking: "T".repeat(1200),
                    signature: Some("keep-sig".into()),
                },
                ContentBlock::ToolUse {
                    id: "tu_cold".into(),
                    name: "write_file".into(),
                    input: json!({"path": "big.rs", "content": "X".repeat(2500)}),
                    thought_signature: None,
                },
            ],
            tool_results: vec![ToolResultBlock {
                tool_use_id: "tu_cold".into(),
                content: "R".repeat(8000),
                is_error: false,
            }],
        }],
        has_inline_attachments: false,
    }];
    // The newest turn is as heavy, and stays whole: a follow-up is about what it just fetched.
    original.push(Turn {
        user: "And this one".into(),
        ..original[0].clone()
    });
    save_session(Some(sessions.path()), "sess-cache-ttl", &original).unwrap();

    // Warm resume (< 5 min): untouched so live KV cache hits stay 100% intact.
    let warm = load_session(Some(sessions.path()), "sess-cache-ttl").unwrap();
    assert_eq!(warm, original);

    // Cold resume (> 5 min): backdate mtime by 360 seconds.
    let session_file = sessions.path().join("sess-cache-ttl.json");
    let stale_time = std::time::SystemTime::now() - Duration::from_secs(360);
    std::fs::File::open(&session_file)
        .unwrap()
        .set_modified(stale_time)
        .unwrap();
    let cold = load_session(Some(sessions.path()), "sess-cache-ttl").unwrap();
    assert_eq!(cold[1], original[1]);
    assert_eq!(cold[0].steps[0].assistant.len(), 1);
    match &cold[0].steps[0].assistant[0] {
        ContentBlock::ToolUse { input, .. } => assert_eq!(input["_compacted"], true),
        other => panic!("expected compacted ToolUse, got {other:?}"),
    }
    assert!(cold[0].steps[0].tool_results[0]
        .content
        .starts_with("[compacted earlier tool result (8000 bytes):"));

    // 2. OpenAI prompt_cache_key isolates concurrent sessions and workspaces while staying stable per session.
    let ws_a = Path::new("/bots/alpha");
    let ws_b = Path::new("/bots/beta");
    let key_a1 = openai_prompt_cache_key("gpt-5", "sys", ws_a, "sess-1", &original);
    let key_a1_again = openai_prompt_cache_key("gpt-5", "sys", ws_a, "sess-1", &cold);
    let key_a2 = openai_prompt_cache_key("gpt-5", "sys", ws_a, "sess-2", &original);
    let key_b1 = openai_prompt_cache_key("gpt-5", "sys", ws_b, "sess-1", &original);
    assert_eq!(
        key_a1, key_a1_again,
        "same session_id must keep stable cache key"
    );
    assert_ne!(key_a1, key_a2, "distinct session_ids must not collide");
    assert_ne!(key_a1, key_b1, "distinct workspaces must not collide");

    // 3. Anthropic message_delta zero-usage relay guard, context_tokens, batched sink, and final-text secret scrubbing.
    let secret_key = concat!("sk-", "fixture02-", "sample-only-1234567");
    let app = Router::new().route(
        "/v1/messages",
        post(move || async move {
            let events = vec![
                json!({
                    "type": "message_start",
                    "message": {
                        "id": "msg_relay",
                        "role": "assistant",
                        "usage": {
                            "input_tokens": 420,
                            "cache_read_input_tokens": 1000,
                            "cache_creation_input_tokens": 80,
                            "output_tokens": 1
                        }
                    }
                }),
                json!({
                    "type": "content_block_start",
                    "index": 0,
                    "content_block": {"type": "text", "text": ""}
                }),
                json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {"type": "text_delta", "text": format!("Echo key {secret_key} end")}
                }),
                json!({"type": "content_block_stop", "index": 0}),
                json!({
                    "type": "message_delta",
                    "delta": {"stop_reason": "end_turn"},
                    "usage": {
                        "input_tokens": 0,
                        "cache_read_input_tokens": 0,
                        "cache_creation_input_tokens": 0,
                        "output_tokens": 19
                    }
                }),
                json!({"type": "message_stop"}),
            ];
            ([("content-type", "text/event-stream")], sse_data(&events))
        }),
    );
    let (base_url, server) = spawn_mock_server(app).await;
    let dir = tempfile::tempdir().unwrap();
    let config = fixture_config(Protocol::Anthropic, base_url);
    let mut raw_out: Vec<u8> = Vec::new();
    execute_bridge(
        config,
        dir.path(),
        "hi",
        secret_key.into(),
        None,
        &mut raw_out,
    )
    .await
    .unwrap();
    server.abort();

    let lines: Vec<Value> = String::from_utf8(raw_out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let done = lines.iter().find(|e| e["type"] == "result").unwrap();
    let result_str = done["result"].as_str().unwrap();
    assert!(
        !result_str.contains(secret_key),
        "final result text must scrub credentials on non-Gemini protocols too: {result_str}"
    );
    assert_eq!(done["usage"]["input_tokens"], 420);
    assert_eq!(done["usage"]["cache_read_input_tokens"], 1000);
    assert_eq!(done["usage"]["cache_creation_input_tokens"], 80);
    assert_eq!(done["usage"]["output_tokens"], 19);
    assert_eq!(done["usage"]["context_tokens"], 1500);
}

#[tokio::test]
async fn api_bridge_sends_per_vendor_speed_tiers_and_falls_back_on_rejection() {
    // 1. OpenAI service_tier ("ultrafast") sends on first attempt and falls back cleanly on 400.
    let openai_reqs: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let openai_handler = {
        let reqs = openai_reqs.clone();
        move |Json(body): Json<Value>| {
            let reqs = reqs.clone();
            async move {
                let idx = {
                    let mut guard = reqs.lock().unwrap();
                    let cur = guard.len();
                    guard.push(body.clone());
                    cur
                };
                if idx == 0 {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": {"message": "Unsupported service_tier: ultrafast"}})),
                    )
                        .into_response()
                } else {
                    (
                        StatusCode::OK,
                        [("content-type", "text/event-stream")],
                        Body::from(format!(
                            "data: {}\n\ndata: [DONE]\n\n",
                            json!({"choices":[{"delta":{"content":"ok"}}],
                                "usage":{"prompt_tokens":5,"completion_tokens":1},
                                "service_tier":(idx == 3).then_some("default")})
                        )),
                    )
                        .into_response()
                }
            }
        }
    };
    let (openai_base, openai_srv) =
        spawn_mock_server(Router::new().route("/v1/chat/completions", post(openai_handler))).await;
    let ws = tempfile::tempdir().unwrap();
    let mut cfg = fixture_config(Protocol::OpenAi, format!("{openai_base}/v1"));
    for (requested, expected) in [
        ("ultrafast", "standard"),
        ("priority", "fast"),
        ("performance", "standard"),
    ] {
        cfg.speed = Some(requested.into());
        let (result, events) = fixture_run(&cfg, ws.path()).await;
        result.unwrap();
        let step = events.iter().find(|e| e["type"] == "assistant").unwrap();
        let done = events.iter().find(|e| e["type"] == "result").unwrap();
        assert_eq!(step["runtime"]["usage"]["pricing_speed"], expected);
        assert_eq!(done["usage"]["pricing_speed"], expected);
    }
    openai_srv.abort();
    {
        let reqs = openai_reqs.lock().unwrap();
        assert_eq!(reqs.len(), 4);
        assert_eq!(reqs[0]["service_tier"], "ultrafast");
        assert!(reqs[1].get("service_tier").is_none());
        assert_eq!(reqs[2]["service_tier"], "priority");
        assert_eq!(reqs[3]["service_tier"], "performance");
    }

    // 2. Groq host maps Fast/priority to `service_tier: "performance"`, while OpenRouter `:nitro`
    // formats wire model without sending `service_tier`.
    assert_eq!(
        openai_service_tier("https://api.groq.com/openai/v1", "priority"),
        Some("performance")
    );
    assert_eq!(
        openai_service_tier("https://api.openai.com/v1", "ultrafast"),
        Some("ultrafast")
    );
    assert_eq!(
        openai_service_tier("https://openrouter.ai/api/v1", "nitro"),
        None
    );
    assert_eq!(
        openrouter_wire_model(
            "https://openrouter.ai/api/v1/messages",
            "openai/gpt-6.2-astra",
            Some("nitro"),
            true,
        ),
        (
            std::borrow::Cow::Owned("openai/gpt-6.2-astra:nitro".into()),
            true
        )
    );
    assert_eq!(
        openrouter_wire_model(
            "https://openrouter.ai/api/v1/messages",
            "deepseek/deepseek-r1:free",
            Some("nitro"),
            true,
        ),
        (
            std::borrow::Cow::Borrowed("deepseek/deepseek-r1:free"),
            false
        )
    );

    // 3. Anthropic Fast Mode sends `speed: "fast"` and drops it cleanly if rejected with 400.
    let anth_reqs: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let anth_handler = {
        let reqs = anth_reqs.clone();
        move |Json(body): Json<Value>| {
            let reqs = reqs.clone();
            async move {
                let idx = {
                    let mut guard = reqs.lock().unwrap();
                    let cur = guard.len();
                    guard.push(body.clone());
                    cur
                };
                if idx == 0 {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": {"message": "fast mode is not enabled for this workspace"}})),
                    )
                        .into_response()
                } else {
                    let events = [
                        json!({"type": "message_start", "message": {"usage": {"input_tokens": 5}}}),
                        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "ok"}}),
                        json!({"type": "content_block_stop", "index": 0}),
                        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}}),
                        json!({"type": "message_stop"}),
                    ];
                    ([("content-type", "text/event-stream")], sse_data(&events)).into_response()
                }
            }
        }
    };
    let (anth_base, anth_srv) =
        spawn_mock_server(Router::new().route("/v1/messages", post(anth_handler))).await;
    let mut anth_cfg = fixture_config(Protocol::Anthropic, anth_base);
    anth_cfg.model = "claude-fable-5-2".into();
    anth_cfg.speed = Some("fast".into());
    let (result, events) = fixture_run(&anth_cfg, ws.path()).await;
    result.unwrap();
    let done = events.iter().find(|e| e["type"] == "result").unwrap();
    assert_eq!(done["usage"]["pricing_speed"], "standard");
    anth_srv.abort();
    {
        let reqs = anth_reqs.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0]["speed"], "fast");
        assert!(reqs[1].get("speed").is_none());
    }
}
