use super::*;

/// SQLite counts its memory use under one process-wide lock. Hundreds of tests fill in-memory
/// databases at once, and most of their processor time went into waiting for that lock. Nothing
/// reads the count. SQLite only takes the setting before its first use, so this runs before `main`.
/// Known limit: on any other platform the count stays on and the tests are slower.
#[used]
#[cfg_attr(target_vendor = "apple", link_section = "__DATA,__mod_init_func")]
#[cfg_attr(target_os = "linux", link_section = ".init_array")]
#[cfg_attr(windows, link_section = ".CRT$XCU")]
static WITHOUT_SQLITE_MEMORY_COUNT: extern "C" fn() = {
    extern "C" fn configure() {
        use rusqlite::ffi;
        // SAFETY: no other thread is running and SQLite is not in use yet.
        unsafe { ffi::sqlite3_config(ffi::SQLITE_CONFIG_MEMSTATUS, 0) };
    }
    configure
};

#[tokio::test]
async fn refusals_the_client_acts_on_carry_a_code_beside_their_words() {
    let body = |error: ApiError| async move {
        let bytes = error.into_response().into_body().collect().await.unwrap();
        serde_json::from_slice::<Value>(&bytes.to_bytes()).unwrap()
    };
    let out = body(ApiError(
        StatusCode::UNAUTHORIZED,
        "请先登录团队账号".into(),
    ))
    .await;
    assert_eq!(
        out,
        json!({"error":"请先登录团队账号","code":"team_signed_out"})
    );
    let refused = body(ApiError(
        StatusCode::FORBIDDEN,
        "没有权限打开这个工作台".into(),
    ))
    .await;
    assert_eq!(refused["code"], "workbench_refused");
    assert_eq!(body(bad("x")).await, json!({"error":"x"}));
}
#[tokio::test]
async fn a_hosted_connector_sign_in_is_turned_around_to_the_guarded_callback() {
    use tower::ServiceExt;
    for desktop in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut a = test_app();
        a.desktop = desktop;
        let app = service_router(a, dir.path()).unwrap();
        for (uri, expected_location) in [
            (
                "/oauth/callback?code=abc&state=xyz",
                "/api/oauth/callback?code=abc&state=xyz",
            ),
            ("/oauth/callback", "/api/oauth/callback"),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(uri)
                        .header("host", "localhost:4317")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            assert_eq!(response.headers()["location"], expected_location);
            assert_eq!(response.headers()["cache-control"], "no-store");
            assert_eq!(response.headers()["referrer-policy"], "no-referrer");
        }
    }
}
#[cfg(windows)]
#[tokio::test]
async fn the_desktop_listener_refuses_existing_owners_and_forced_port_reuse() {
    use crate::bootstrap::bind_listener;

    let foreign = bind_listener(false, 0).await.unwrap();
    assert!(bind_listener(true, foreign.local_addr().unwrap().port())
        .await
        .is_err());

    let desktop = bind_listener(true, 0).await.unwrap();
    let replacement = tokio::net::TcpSocket::new_v4().unwrap();
    replacement.set_reuseaddr(true).unwrap();
    assert!(replacement.bind(desktop.local_addr().unwrap()).is_err());
}

#[test]
fn a_backup_hears_what_the_spent_engine_already_did() {
    assert_eq!(done_so_far(&[]), Ok(None));
    // A sandboxed run's lines come bundled: what they did is handed over all the same.
    let call = json!({"type":"item.completed","item":{"id":"t","type":"mcp_tool_call","tool":"send_mail","status":"completed","result":"sent"}});
    let lines = json!({"stream":"output","n":1,"events":[["output",call],["output",{"type":"stream_event"}]]});
    assert_eq!(
        handed_over(runner::LINES, &lines),
        std::slice::from_ref(&call)
    );
    assert_eq!(handed_over("output", &call), std::slice::from_ref(&call));
    // A quick reply reads every event of the bundle, deltas too.
    assert_eq!(
        unbundled(runner::LINES, &lines)[0],
        ("output".into(), call.clone())
    );
    assert_eq!(unbundled(runner::LINES, &lines).len(), 2);
    assert!(done_so_far(&handed_over(runner::LINES, &lines))
        .unwrap()
        .unwrap()
        .contains("send_mail"));
    let done = done_so_far(&[
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"先发邮件"},{"type":"tool_use","id":"send-1","name":"mcp__genmubot__gmail_send","input":{"to":"a@b.c"}}]}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"send-1","content":"{\"message_id\":\"mail-123\"}","is_error":false}]}}),
            json!({"type":"item.completed","item":{"id":"1","type":"reasoning","text":"想一想"}}),
            json!({"type":"item.started","item":{"id":"2","type":"mcp_tool_call","server":"genmubot","tool":"create_routine","arguments":{"at":"9:00"},"status":"in_progress"}}),
            json!({"type":"item.completed","item":{"id":"2","type":"mcp_tool_call","status":"completed","result":{"id":"routine-42"}}}),
            json!({"type":"item.completed","item":{"id":"3","type":"command_execution","command":"ls","aggregated_output":"a\nb","exit_code":0}}),
            json!({"type":"item.completed","item":{"id":"4","type":"agent_message","text":"邮件发好了"}}),
        ])
        .unwrap()
        .unwrap();
    for said in [
        "说：先发邮件",
        "成功 调用 mcp__genmubot__gmail_send",
        "a@b.c",
        "mail-123",
        "create_routine",
        "routine-42",
        "\"command\":\"ls\"",
        "说：邮件发好了",
        "不要再做一遍",
    ] {
        assert!(done.contains(said), "{said} missing from {done}");
    }
    assert!(!done.contains("想一想"));
    assert!(done.contains("aggregated_output"));
    assert_eq!(done.matches("routine-42").count(), 1);
    // A Claude subscription run reports its rate-limit state, and Codex republishes its plan.
    // Neither is an operation, so neither stops the backup.
    let claude = done_so_far(&[
        json!({"type":"system","subtype":"init","session_id":"s"}),
        json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour"}}),
        json!({"type":"assistant","message":{"content":[{"type":"text","text":"found the bug"}]}}),
    ]);
    assert!(claude.unwrap().unwrap().contains("found the bug"));
    // Claude's notice that the request failed is not progress either.
    assert_eq!(
        done_so_far(&[
            json!({"type":"system","subtype":"init","session_id":"s"}),
            json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected"}}),
            json!({"type":"assistant","error":"rate_limit","message":{"content":[{"type":"text","text":"You've hit your limit · resets 3pm"}]}}),
        ]),
        Ok(None)
    );
    let codex = done_so_far(&[
        json!({"type":"item.updated","item":{"id":"turn","type":"todo_list","items":[{"text":"build","status":"in_progress"}]}}),
        json!({"type":"item.completed","item":{"id":"5","type":"command_execution","command":"make","exit_code":0}}),
    ]);
    assert!(codex.unwrap().unwrap().contains("\"command\":\"make\""));
}
proptest::proptest! {
    #[test]
    fn status_notices_never_change_what_a_backup_hears(
        record in proptest::collection::vec(0..5usize, 0..8),
        notices in proptest::collection::vec((0..4usize, proptest::num::usize::ANY), 0..6),
        unknown in proptest::option::of((
            proptest::sample::select(vec![
                json!({"type":"unknown_tool_event"}),
                json!({"type":"item.updated","item":{"id":"x","type":"command_execution"}}),
            ]),
            proptest::num::usize::ANY,
        )),
    ) {
        let record: Vec<Value> = record
            .into_iter()
            .enumerate()
            .map(|(i, kind)| match kind {
                0 => json!({"type":"system","subtype":"init","session_id":"s"}),
                1 => json!({"type":"assistant","message":{"content":[{"type":"text","text":format!("step {i}")}]}}),
                2 => json!({"type":"item.completed","item":{"id":i.to_string(),"type":"command_execution","command":"make","exit_code":0}}),
                3 => json!({"type":"item.started","item":{"id":i.to_string(),"type":"mcp_tool_call","status":"in_progress"}}),
                _ => json!({"type":"result","is_error":true}),
            })
            .collect();
        let mut noisy = record.clone();
        for (kind, at) in notices {
            let notice = match kind {
                0 => json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed"}}),
                1 => json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected"}}),
                2 => json!({"type":"assistant","error":"rate_limit","message":{"content":[{"type":"text","text":"You've hit your limit"}]}}),
                _ => json!({"type":"item.updated","item":{"id":"plan","type":"todo_list","items":[]}}),
            };
            noisy.insert(at % (noisy.len() + 1), notice);
        }
        proptest::prop_assert_eq!(done_so_far(&noisy), done_so_far(&record));
        // Any event the handoff cannot read still refuses it, an update of a real operation too.
        if let Some((event, at)) = unknown {
            noisy.insert(at % (noisy.len() + 1), event);
            proptest::prop_assert_eq!(done_so_far(&noisy), Err(UNSAFE_FALLBACK.to_owned()));
        }
    }
}
#[test]
fn fallback_keeps_late_success_and_full_return_ids_ahead_of_old_prose() {
    let mut seen = vec![
        json!({"type":"assistant","message":{"content":[{"type":"text","text":"旧进展".repeat(700)}]}});
        40
    ];
    seen.extend([
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"send","name":"send_mail","input":{"to":"recipient@example.test"}}]}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"send","content":format!("{} message_id=mail-at-the-end", "details ".repeat(150)),"is_error":false}]}}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"最新进展"}]}}),
        ]);
    let done = done_so_far(&seen).unwrap().unwrap();
    assert!(done.contains("成功 调用 send_mail") && done.contains("mail-at-the-end"));
    assert!(done.find("send_mail") < done.find("最新进展"));
    assert!(done.find("最新进展") < done.find("旧进展"));
    assert!(done.len() < 9000);
}
#[test]
fn fallback_distinguishes_failed_tools_from_successful_actions() {
    let done = done_so_far(&[
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"failed","name":"send_mail","input":{}}]}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"failed","is_error":true,"content":"transport failed"}]}}),
            json!({"type":"item.completed","item":{"id":"cmd","type":"command_execution","command":"send","exit_code":1,"aggregated_output":"request-id-9"}}),
            json!({"type":"item.completed","item":{"id":"mcp","type":"mcp_tool_call","tool":"create","status":"completed","result":{"content":[{"type":"text","text":"{\"isError\":true,\"status\":503}"}]}}}),
        ]).unwrap().unwrap();
    assert!(done.contains("失败 调用 send_mail"));
    assert!(!done.contains("成功 调用 send_mail"));
    assert_eq!(done.matches("失败：").count(), 2);
    assert!(done.contains("request-id-9") && done.contains("transport failed"));
    assert!(done.contains("失败不代表没有副作用"));
}
#[test]
fn fallback_stops_for_unconfirmed_or_missing_results() {
    let call = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"pending","name":"send_mail","input":{}}]}});
    for seen in [
        vec![call.clone()],
        vec![
            json!({"type":"item.started","item":{"id":"pending","type":"mcp_tool_call","status":"in_progress"}}),
        ],
        vec![
            call,
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"pending","content":[{"type":"text","text":"{\"status\":\"pending_approval\",\"action_id\":\"action-1\"}"}],"is_error":false}]}}),
        ],
        vec![
            json!({"type":"item.completed","item":{"id":"pending","type":"mcp_tool_call","status":"completed","result":{"content":[{"type":"text","text":"{\"status\":\"asked\",\"action_id\":\"question-1\"}"}]}}}),
        ],
        vec![
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"missing","content":"done"}]}}),
        ],
        vec![
            json!({"type":"item.completed","item":{"id":"unknown","type":"command_execution","command":"send","exit_code":null}}),
        ],
    ] {
        assert_eq!(done_so_far(&seen).unwrap_err(), UNSAFE_FALLBACK);
    }
    assert_eq!(
        tool_outcome(&json!({"status":"pending_approval"})),
        "待确认"
    );
}
#[test]
fn fallback_refuses_replay_when_operation_history_does_not_fit() {
    let seen: Vec<_> = (0..20).map(|id| json!({"type":"item.completed","item":{"id":format!("tool-{id}"),"type":"mcp_tool_call","tool":"send_mail","status":"completed","result":{"message_id":format!("mail-{id}"),"details":"x".repeat(600)}}})).collect();
    assert_eq!(done_so_far(&seen).unwrap_err(), UNSAFE_FALLBACK);
    // Even one result must never be cut to fit: its return ID may be at the end.
    assert!(done_so_far(&[json!({"type":"item.completed","item":{"id":"one","type":"command_execution","exit_code":0,"aggregated_output":"x".repeat(8000)}})]).is_err());
}
#[test]
fn fallback_stops_when_the_output_stream_lost_records() {
    for lost in [
        json!({"text":"partial tool call", "truncated":true}),
        json!({"text":"Output limit reached; remaining output is drained but not saved"}),
        json!({"type":"unknown_tool_event","result":"unrecognized operation format"}),
    ] {
        assert!(done_so_far(&[lost]).is_err());
    }
}
use http_body_util::BodyExt;
use tower::ServiceExt;
fn test_app() -> App {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    app(c)
}
pub fn with_bot() -> (App, tempfile::TempDir) {
    let a = test_app();
    let d = tempfile::tempdir().unwrap();
    a.db.lock()
        .unwrap()
        .execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex',?1)",
            [d.path().to_str().unwrap()],
        )
        .unwrap();
    (a, d)
}
fn get_request(uri: &str) -> Request {
    Request::builder()
        .uri(uri)
        .header("host", "localhost:4317")
        .body(axum::body::Body::empty())
        .unwrap()
}
#[tokio::test]
async fn the_page_reads_a_chat_from_its_end_by_query_string() {
    let (a, _d) = with_bot();
    for uri in [
        "/api/bots/b/chat?latest=true",
        "/api/bots/b/chat?before=5",
        "/api/bots/b/chat?after=0",
    ] {
        let response = router(a.clone()).oneshot(get_request(uri)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
    }
}
#[test]
fn only_a_finished_picture_goes_in_the_chat() {
    let done = json!({"type":"item.completed","item":{"type":"image_generation","saved_path":"images/a.png"}});
    assert_eq!(picture("output", &done).as_deref(), Some("images/a.png"));
    let started = json!({"type":"item.started","item":{"type":"image_generation","saved_path":"images/a.png"}});
    assert_eq!(picture("output", &started), None);
    assert_eq!(picture("stderr", &done), None);
}
#[tokio::test]
async fn the_backend_retires_only_while_nothing_runs_and_then_takes_no_work() {
    let retire = |a: App| async move {
        // Through the guard: it is this computer's own answer.
        let desktop = workbench_router(a.clone(), desktop_setup::routes());
        let response = desktop
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(RETIRE)
                    .header("host", "localhost:4317")
                    .header("x-csrf-token", &a.csrf)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice::<Value>(&body).unwrap()["retired"].clone()
    };
    let enqueue = |a: &App, request: &str| {
        bot_workbench::enqueue(
            a,
            &mut a.db.lock().unwrap(),
            "b",
            request,
            "hi",
            "hi",
            "routine",
        )
    };
    // Signed out, the database has no workbench in it yet: nothing can run.
    let (mut bare, _d) = with_bot();
    bare.set_db(Connection::open_in_memory().unwrap());
    assert_eq!(retire(bare.clone()).await, true);
    assert!(bare.shutting_down.load(Ordering::SeqCst));

    let (a, _d) = with_bot();
    for status in ["queued", "running"] {
        a.db.lock().unwrap().execute(
                "INSERT OR REPLACE INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','hello',?1,'t')",
                [status],
            ).unwrap();
        assert_eq!(retire(a.clone()).await, false, "{status}");
    }
    a.db.lock()
        .unwrap()
        .execute("UPDATE tasks SET status='completed'", [])
        .unwrap();
    // A CLI being installed or signed in is this backend's child too. Refused, the
    // backend keeps working as before.
    let (busy, _d) = with_bot();
    busy.cli.begin("claude", "signing_in").unwrap();
    assert_eq!(retire(busy.clone()).await, false);
    assert!(!busy.shutting_down.load(Ordering::SeqCst));
    enqueue(&busy, "before").unwrap();

    assert_eq!(retire(a.clone()).await, true);
    // From here to the restart nothing is admitted, whoever asks: a message the server
    // queues itself, a CLI setup, any other request. Asking again is still answered.
    assert!(enqueue(&a, "after").is_err());
    assert!(a.cli.begin("claude", "signing_in").is_err());
    let refused = router(a.clone())
        .oneshot(get_request("/api/bots"))
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retire(a.clone()).await, true);
    let queued: i64 =
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM tasks WHERE status IN ('queued','running')",
                [],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(queued, 0);
}
#[tokio::test]
async fn backend_retirement_requires_direct_local_csrf() {
    let mut a = test_app();
    a.desktop = true;
    a.desktop_origin = Some("http://127.0.0.1:49171".into());
    let desktop = workbench_router(a.clone(), desktop_setup::routes());

    let local = Request::builder()
        .method("POST")
        .uri(RETIRE)
        .header("host", "127.0.0.1:49171")
        .body(axum::body::Body::empty())
        .unwrap();
    let response = desktop.clone().oneshot(local).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(!a.shutting_down.load(Ordering::SeqCst));

    for (uri, retired) in [
        (format!("{RETIRE}?status_only=true"), false),
        (RETIRE.to_owned(), true),
        (format!("{RETIRE}?status_only=true"), true),
    ] {
        let local = Request::builder()
            .method("POST")
            .uri(uri)
            .header("host", "127.0.0.1:49171")
            .header("x-csrf-token", &a.csrf)
            .body(axum::body::Body::empty())
            .unwrap();
        let response = desktop.clone().oneshot(local).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["retired"],
            retired
        );
        assert_eq!(a.shutting_down.load(Ordering::SeqCst), retired);
    }
}
#[tokio::test]
async fn failed_terminal_save_pauses_work_and_reports_storage_error() {
    let (a, _d) = with_bot();
    {
        let c = a.db.lock().unwrap();
        c.execute_batch("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','hello','queued','t');
                INSERT INTO task_execution_prompts(task_id,prompt) VALUES('t','hello');
                CREATE TRIGGER fail_terminal BEFORE INSERT ON events WHEN NEW.kind='failed'
                BEGIN SELECT RAISE(ABORT,'injected terminal write failure'); END;").unwrap();
    }
    launch(a.clone(), "t".into());
    wait_workers(&a).await;
    // The state and its terminal event must commit together. A failed save must
    // be visible to the app, even when the database cannot record the error.
    let response = router(a.clone())
        .oneshot(get_request("/api/bots"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body: Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        body["error"],
        "任务结果无法保存。工作已暂停；请检查磁盘空间和权限，然后重启 Genmubot。"
    );
    let c = a.db.lock().unwrap();
    let terminal: i64 = c
        .query_row(
            "SELECT count(*) FROM tasks WHERE id='t' AND status IN ('completed','failed')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(terminal, 0);
    assert!(a.shutting_down.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_failed_terminal_write_cannot_publish_a_memory_receipt() {
    let (a, _d) = with_bot();
    a.db().execute_batch(
        "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','hello','running','t');
         INSERT INTO turn_memory_baselines(task_id,memory_hash,memory_text,skills_json) VALUES('t','','','{}');
         CREATE TRIGGER fail_last BEFORE INSERT ON events WHEN NEW.kind='completed'
         BEGIN SELECT RAISE(ABORT,'terminal write failure'); END;",
    ).unwrap();
    settings::set(&a.db(), "memory_shared:t", "changed").unwrap();
    crate::turn_engine::settle_turn(
        &a,
        "t",
        "b",
        "codex",
        Ok(()),
        true,
        tokio::spawn(async { Ok(()) }),
    )
    .await;
    let c = a.db();
    // Shutdown interrupts the turn and deliberately clears all interrupted baselines.
    // A receipt from the rolled-back reply must not survive that interruption.
    assert_eq!(task(&c, "t").unwrap()["status"], "interrupted");
    assert!(!c
        .prepare("SELECT 1 FROM turn_memory_receipts WHERE task_id='t'")
        .unwrap()
        .exists([])
        .unwrap());
    assert!(a.shutting_down.load(Ordering::SeqCst));
}

#[tokio::test]
async fn optional_trim_failure_keeps_both_the_reply_and_the_stream_entry() {
    let (a, _d) = with_bot();
    a.db().execute_batch(
        r#"INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','hello','running','t');
           INSERT INTO turn_memory_baselines(task_id,memory_hash,memory_text,skills_json) VALUES('t','','','{}');
           INSERT INTO events(id,task_id,kind,data) VALUES(33,'t','output','{"type":"stream_event","event":{"type":"content_block_delta"}}');
           INSERT INTO bot_chat_entries(bot_id,task_id,source_key,kind,event_id,created_at)
           VALUES('b','t','output:33','event',33,'2026-01-01T00:00:00Z');
           CREATE TRIGGER fail_trim BEFORE DELETE ON events WHEN OLD.id=33
           BEGIN SELECT RAISE(ABORT,'trim failure'); END;"#,
    ).unwrap();
    crate::turn_engine::settle_turn(
        &a,
        "t",
        "b",
        "codex",
        Ok(()),
        true,
        tokio::spawn(async { Ok(()) }),
    )
    .await;
    let c = a.db();
    assert_eq!(task(&c, "t").unwrap()["status"], "completed");
    assert!(!a.shutting_down.load(Ordering::SeqCst));
    assert!(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_chat_entries JOIN events ON events.id=event_id WHERE event_id=33)
            AND NOT EXISTS(SELECT 1 FROM turn_memory_baselines WHERE task_id='t')",
        [], |r| r.get::<_, bool>(0)
    ).unwrap());
}

#[tokio::test]
async fn output_write_failure_rolls_back_the_batch_and_fails_the_task() {
    let (a, _d) = with_bot();
    {
        let c = a.db.lock().unwrap();
        c.execute_batch("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','hello','running','t');
                CREATE TRIGGER fail_output BEFORE INSERT ON events WHEN NEW.kind='output'
                BEGIN SELECT RAISE(ABORT,'injected output write failure'); END;").unwrap();
    }
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    tx.send(("warning".into(), json!({"text":"before the failed write"})))
        .await
        .unwrap();
    tx.send(("output".into(), json!({"text":"unsaved result"})))
        .await
        .unwrap();
    drop(tx);
    let error = persist_output(&a, "t", rx).await.unwrap_err();
    let c = a.db.lock().unwrap();
    assert_eq!(
        c.query_row("SELECT count(*) FROM events", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        finish_task(&a, &c, "t", Err(error.to_string())).unwrap(),
        Some(("failed", None))
    );
    assert_eq!(task(&c, "t").unwrap()["status"], "failed");
    assert_eq!(
        c.query_row("SELECT kind FROM events WHERE task_id='t'", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "failed"
    );
}
#[test]
fn completion_and_its_event_are_atomic_and_never_overwrite_stop() {
    let (a, _d) = with_bot();
    let c = a.db.lock().unwrap();
    c.execute_batch("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','hello','running','t');
            CREATE TRIGGER fail_complete BEFORE INSERT ON events WHEN NEW.kind='completed'
            BEGIN SELECT RAISE(ABORT,'injected completion write failure'); END;").unwrap();
    assert!(finish_task(&a, &c, "t", Ok(())).is_err());
    assert_eq!(task(&c, "t").unwrap()["status"], "running");
    c.execute_batch("DROP TRIGGER fail_complete;").unwrap();
    assert_eq!(
        finish_task(&a, &c, "t", Ok(())).unwrap(),
        Some(("completed", None))
    );
    assert_eq!(task(&c, "t").unwrap()["status"], "completed");
    // A worker may retry its terminal receipt after losing the acknowledgement.
    for receipt in [Ok(()), Err("late error".to_owned())] {
        assert_eq!(finish_task(&a, &c, "t", receipt).unwrap(), None);
        assert_eq!(task(&c, "t").unwrap()["status"], "completed");
    }
    c.execute("UPDATE tasks SET status='stopped' WHERE id='t'", [])
        .unwrap();
    assert_eq!(finish_task(&a, &c, "t", Ok(())).unwrap(), None);
    assert_eq!(task(&c, "t").unwrap()["status"], "stopped");
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM events WHERE kind='completed'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}
#[tokio::test]
async fn the_sweep_expires_actions_without_a_decision() {
    let (a, _d) = with_bot();
    {
        let c = a.db.lock().unwrap();
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','prompt','completed','key')",[]).unwrap();
        let request = serde_json::from_value(
            json!({"connector":"gmail","method":"POST","path":"/users/me/messages/send"}),
        )
        .unwrap();
        approvals::create(&a, &c, "b", "t", &request).unwrap();
        c.execute("UPDATE connector_actions SET expires_at=0", [])
            .unwrap();
    }
    approvals::sweep_app(&a).unwrap();
    // The Bot is told and answers; once it has, nothing is left holding it.
    wait_workers(&a).await;
    let response = router(a.clone())
        .oneshot(get_request("/api/bots/b/chat?after=99999"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let data: Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(data["actions"][0]["status"], "expired");
    assert_eq!(data["bot"]["can_change_provider"], true);
    assert!(a.stops.lock().unwrap().is_empty());
}
async fn currency_trace(a: &mut App, trace: Router) -> tokio::task::JoinHandle<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    a.currency_trace_url = Some(format!("http://{}/trace", listener.local_addr().unwrap()));
    tokio::spawn(async move { axum::serve(listener, trace).await.unwrap() })
}

async fn bootstrap_currency(a: &App) -> Value {
    let response = router(a.clone())
        .oneshot(get_request("/api/bootstrap"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice::<Value>(&bytes).unwrap()["currency"].clone()
}

fn saved_currency(a: &App) -> Option<String> {
    a.db.lock()
        .unwrap()
        .query_row(
            "SELECT value FROM app_settings WHERE key='currency'",
            [],
            |r| r.get(0),
        )
        .optional()
        .unwrap()
}

#[tokio::test]
async fn first_bootstrap_uses_the_currency_from_the_trace() {
    for (loc, expected) in [("JP", "JPY"), ("CN", "CNY"), ("US", "USD")] {
        let mut a = test_app();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = calls.clone();
        let trace = currency_trace(
            &mut a,
            Router::new().route(
                "/trace",
                get(move || {
                    seen.fetch_add(1, Ordering::Relaxed);
                    async move { format!("loc={loc}\n") }
                }),
            ),
        )
        .await;
        let (first, concurrent) = tokio::join!(bootstrap_currency(&a), bootstrap_currency(&a));
        assert_eq!(first, expected);
        assert_eq!(concurrent, expected);
        assert_eq!(saved_currency(&a).as_deref(), Some(expected));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        trace.abort();
    }
}

#[tokio::test]
async fn bootstrap_falls_back_without_saving_when_currency_location_fails() {
    for (status, content_type, body) in [
        (StatusCode::OK, "text/html", "<html>\nloc=JP\n</html>"),
        (StatusCode::OK, "text/plain", "loc=XX\n"),
        (StatusCode::OK, "text/plain", "fl=1\n"),
        (StatusCode::SERVICE_UNAVAILABLE, "text/plain", "loc=JP\n"),
    ] {
        let mut a = test_app();
        let trace = currency_trace(
            &mut a,
            Router::new().route(
                "/trace",
                get(move || async move {
                    (
                        status,
                        [(reqwest::header::CONTENT_TYPE, content_type)],
                        body,
                    )
                }),
            ),
        )
        .await;
        assert_eq!(bootstrap_currency(&a).await, "USD");
        assert_eq!(saved_currency(&a), None, "{status}: {body}");
        trace.abort();
    }
}

#[tokio::test]
async fn bootstrap_times_out_location_and_leaves_currency_unset() {
    let mut a = test_app();
    let trace = currency_trace(
        &mut a,
        Router::new().route(
            "/trace",
            get(|| async { std::future::pending::<&'static str>().await }),
        ),
    )
    .await;
    let result = tokio::time::timeout(std::time::Duration::from_secs(3), bootstrap_currency(&a))
        .await
        .unwrap();
    assert_eq!(result, "USD");
    assert_eq!(bootstrap_currency(&a).await, "USD");
    assert_eq!(saved_currency(&a), None);
    trace.abort();
}

#[tokio::test]
async fn a_manual_currency_wins_even_during_first_bootstrap() {
    let mut a = test_app();
    let trace_started = Arc::new(tokio::sync::Notify::new());
    let allow_reply = Arc::new(tokio::sync::Notify::new());
    let started = trace_started.clone();
    let reply = allow_reply.clone();
    let trace = currency_trace(
        &mut a,
        Router::new().route(
            "/trace",
            get(move || async move {
                started.notify_one();
                reply.notified().await;
                "loc=JP\n"
            }),
        ),
    )
    .await;
    let first = tokio::spawn({
        let a = a.clone();
        async move { bootstrap_currency(&a).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), trace_started.notified())
        .await
        .unwrap();
    let response = router(a.clone())
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/api/settings")
                .header("host", "localhost:4317")
                .header("x-csrf-token", &a.csrf)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(r#"{"currency":"CNY"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(bootstrap_currency(&a).await, "CNY");
    allow_reply.notify_one();
    assert_eq!(first.await.unwrap(), "CNY");
    assert_eq!(saved_currency(&a).as_deref(), Some("CNY"));
    trace.abort();
}

#[tokio::test]
async fn bootstrap_omits_all_bot_and_task_content() {
    let a = test_app();
    {
        let c = a.db.lock().unwrap();
        settings::set(&c, "keep_awake", "1").unwrap();
        c.execute("INSERT INTO bots(id,name,provider,project) VALUES('hidden-bot','hidden-name','codex','/private/project')", []).unwrap();
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('hidden-task','hidden-bot','hidden-prompt','failed','key')", []).unwrap();
    }
    let response = router(a)
        .oneshot(get_request("/api/bootstrap"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let data: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(data.as_object().unwrap().len(), 15);
    assert!(data["node_capabilities"].is_object());
    assert_eq!(data["node_capabilities"]["terminal"], cfg!(unix));
    assert_eq!(data["node_capabilities"]["time_zones"], true);
    assert_eq!(data["keep_awake"], true);
    assert_eq!(
        data["stay_online"], true,
        "a primary stays reachable unless turned off"
    );
    assert_eq!(data["platform"], std::env::consts::OS);
    assert!(data["requires_full"].is_boolean());
    assert_eq!(data["entitlements"]["items"], json!([]));
    assert!(data["csrf_token"].is_string());
    assert!(data["owner_avatar"].is_null());
    assert_eq!(data["currency"], "USD");
    assert_eq!(data["rates"]["JPY"], 155);
    assert!(data["redirect_uris"][0]
        .as_str()
        .unwrap()
        .ends_with("/api/oauth/callback"));
    assert!(data["connectors"].is_array());
    assert!(data["runners"].is_array());
    assert!(!String::from_utf8_lossy(&bytes).contains("hidden-"));
    assert!(data.get("tasks").is_none());
    assert!(data.get("bots").is_none());
}
#[tokio::test]
async fn rejects_dns_rebinding() {
    let r = router(test_app())
        .oneshot(
            Request::builder()
                .uri("/api/bots")
                .header("host", "evil.test")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
}
#[tokio::test]
async fn rejects_cross_origin() {
    let r = router(test_app())
        .oneshot(
            Request::builder()
                .uri("/api/bots")
                .header("host", "localhost:4317")
                .header("origin", "https://evil.test")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
}
#[tokio::test]
async fn rejects_missing_csrf() {
    let r = router(test_app())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/bots")
                .header("host", "localhost:4317")
                .header("content-type", "application/json")
                .body(axum::body::Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
}
#[tokio::test]
async fn long_notion_pages_and_connector_configs_reach_their_handlers() {
    let a = test_app();
    let long = "字".repeat(60_000);
    let mut replies = Vec::new();
    for (uri, body) in [
        (
            "/api/connector-widgets/notion/page",
            json!({"grant_id":Uuid::new_v4(),"title":"t","content":long}),
        ),
        ("/api/connectors/import", json!({"raw":long})),
    ] {
        let r = router(a.clone())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("host", "localhost:4317")
                    .header("content-type", "application/json")
                    .header("x-csrf-token", a.csrf.as_str())
                    .body(axum::body::Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        replies.push(r.status());
    }
    // The handlers' own refusals: no Notion here, and no configuration in the text.
    assert_eq!(replies, [StatusCode::BAD_REQUEST; 2]);
}
#[tokio::test]
async fn only_the_app_that_started_the_backend_gets_the_session() {
    let mut a = test_app();
    a.launch = Some("launch".into());
    let desktop = workbench_router(a.clone(), desktop_setup::routes());
    for (token, status) in [
        (None, StatusCode::FORBIDDEN),
        (Some("guess"), StatusCode::FORBIDDEN),
        (Some("launch"), StatusCode::OK),
    ] {
        let mut request = Request::builder()
            .uri("/api/desktop-setup/session")
            .header("host", "localhost:4317");
        if let Some(token) = token {
            request = request.header("x-genmubot-launch", token);
        }
        let response = desktop
            .clone()
            .oneshot(request.body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{token:?}");
    }
}

#[tokio::test]
async fn the_owners_avatar_is_an_allowed_emoji_or_none() {
    let a = test_app();
    let set = |emoji: &str| {
        let a = a.clone();
        let changes = serde_json::from_value(json!({ "owner_avatar": emoji })).unwrap();
        async move { settings::patch(State(a), Json(changes)).await.is_ok() }
    };
    let read = || settings::owner_avatar(&a.db.lock().unwrap());
    assert_eq!(read(), None);
    assert!(set("🦊").await);
    assert_eq!(read().as_deref(), Some("🦊"));
    assert!(!set("<b>").await);
    assert_eq!(read().as_deref(), Some("🦊"));
    assert!(set("").await);
    assert_eq!(read(), None);
}
#[tokio::test]
async fn another_launch_cannot_replace_the_registered_worker() {
    let (a, _d) = with_bot();
    a.db().execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','prompt','queued','key')",[]).unwrap();
    let (cancel, rx) = watch::channel(false);
    a.stops.lock().unwrap().insert("t".into(), cancel);
    for _ in 0..4 {
        assert!(!launch(a.clone(), "t".into()));
    }
    a.stops
        .lock()
        .unwrap()
        .remove("t")
        .unwrap()
        .send(true)
        .unwrap();
    assert!(*rx.borrow());
}
/// A workbench whose plan can lapse: it then takes no new work.
#[derive(Default)]
struct Plan {
    lapsed: std::sync::atomic::AtomicBool,
}
impl hooks::ExecutionHooks for Plan {
    fn export_only_reason(&self, _a: &App) -> Option<&'static str> {
        self.lapsed.load(Ordering::SeqCst).then_some("lapsed")
    }
}
impl hooks::ServerHooks for Plan {
    fn execution(&self) -> &dyn hooks::ExecutionHooks {
        self
    }
}
#[tokio::test]
async fn a_registered_turn_stays_queued_while_the_workbench_takes_no_work() {
    let (mut a, dir) = with_bot();
    let plan = Arc::new(Plan::default());
    a.hooks = plan.clone();
    a.db()
        .execute_batch(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','hello','queued','t');
             INSERT INTO task_execution_prompts(task_id,prompt) VALUES('t','hello');",
        )
        .unwrap();
    let ended = || async {
        tokio::time::timeout(std::time::Duration::from_secs(5), wait_workers(&a))
            .await
            .unwrap();
        a.db()
            .query_row(
                "SELECT status<>'queued',(SELECT count(*) FROM events WHERE task_id='t' AND kind='running') FROM tasks WHERE id='t'",
                [],
                |r| Ok((r.get::<_, bool>(0)?, r.get::<_, i64>(1)?)),
            )
            .unwrap()
    };
    // It lapses while the turn waits for the project.
    let held = hold_queue_project(&a, dir.path());
    assert!(launch(a.clone(), "t".into()));
    tokio::task::yield_now().await;
    plan.lapsed.store(true, Ordering::SeqCst);
    drop(held);
    assert_eq!(ended().await, (false, 0));
    // Or while the turn gets ready to be claimed.
    let mut meta = load_worker_task_meta(&a, "t", "b").unwrap();
    let (_stop, rx) = watch::channel(false);
    assert!(claim_and_plan_turn(&a, "t", "b", &mut meta, &rx).is_none());
    assert_eq!(ended().await, (false, 0));

    plan.lapsed.store(false, Ordering::SeqCst);
    bot_workbench::resume_waiting(&a).unwrap();
    assert_eq!(ended().await, (true, 1));
}
#[tokio::test]
async fn a_turn_survives_a_panic_that_held_the_database_lock() {
    let (a, _d) = with_bot();
    a.db()
        .execute_batch(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','hello','queued','t');
             INSERT INTO task_execution_prompts(task_id,prompt) VALUES('t','hello');",
        )
        .unwrap();
    let poison = || {
        let a = a.clone();
        let panicked = std::thread::spawn(move || {
            let _held = a.db();
            panic!("fixture panic with the lock held");
        });
        assert!(panicked.join().is_err());
    };
    let mut meta = load_worker_task_meta(&a, "t", "b").unwrap();
    let (_stop, rx) = watch::channel(false);
    poison();
    assert!(launch(a.clone(), "t".into()));
    // This test plays the worker's part, so the real one stops before it claims the turn.
    let _ = a.stops.lock().unwrap()["t"].send(true);
    poison();
    assert!(claim_and_plan_turn(&a, "t", "b", &mut meta, &rx).is_some());
    wait_workers(&a).await;

    poison();
    let (output, writer) = spawn_writer(&a, "t");
    output
        .send(("output".into(), json!({"type":"result","result":"done"})))
        .await
        .unwrap();
    drop(output);
    settle_turn(&a, "t", "b", "codex", Ok(()), false, writer).await;
    let ended: (String, i64) = a
        .db()
        .query_row(
            "SELECT status,(SELECT count(*) FROM events WHERE task_id='t' AND kind='output') FROM tasks WHERE id='t'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(ended, ("completed".into(), 1));
}
#[tokio::test]
async fn a_worker_that_panics_leaves_its_bot_free() {
    let a = test_app();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp')",
            [],
        )
        .unwrap();
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','p','running','key')",[]).unwrap();
    }
    let app = a.clone();
    let run = tokio::spawn(async move {
        let _registration = WorkerRegistration {
            app,
            id: "t".into(),
            bot: "b".into(),
        };
        panic!("the worker broke");
    });
    assert!(run.await.is_err());
    assert_eq!(
        task(&a.db.lock().unwrap(), "t").unwrap()["status"],
        "failed"
    );
}
#[tokio::test]
async fn only_page_visits_and_the_vendor_return_may_arrive_cross_site() {
    let site = |uri: &str, dest: &str| {
        Request::builder()
            .uri(uri)
            .header("host", "localhost:4317")
            .header("sec-fetch-site", "cross-site")
            .header("sec-fetch-dest", dest)
            .header("accept-language", "zh-CN")
            .body(axum::body::Body::empty())
            .unwrap()
    };
    // Exercise the real guard with a stand-in HTML page; no built page is needed.
    let app = workbench_router(
        test_app(),
        Router::new().route("/", get(|| async { axum::response::Html("test app") })),
    );
    for (uri, dest) in [
        ("/api/bots", "empty"),
        ("/api/bots", "document"),
        ("/", "iframe"),
        ("/", "empty"),
        ("/api/bootstrap", "iframe"),
        ("/api/islands/gone/page", "iframe"),
    ] {
        let r = app.clone().oneshot(site(uri, dest)).await.unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "{uri} {dest}");
    }
    let r = app
        .clone()
        .oneshot(site("/api/oauth/callback?code=x&state=forged", "document"))
        .await
        .unwrap();
    // Not a sign-in this machine started: the page says so, and nothing else happens.
    assert_eq!(r.status(), StatusCode::OK);
    let page = axum::body::to_bytes(r.into_body(), 64 * 1024)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&page).contains("连接未完成"));
    // Opening the app itself still counts as cross-site and lands on it.
    let r = app.oneshot(site("/", "document")).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert!(!r.headers().contains_key("content-security-policy"));
}
#[tokio::test]
async fn a_saved_github_installation_callback_keeps_its_landing_page() {
    for desktop in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut a = test_app();
        a.desktop = desktop;
        let app = service_router(a, dir.path()).unwrap();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/oauth/github/installed?installation_id=123&setup_action=install")
                    .header("host", "localhost:4317")
                    .header("sec-fetch-site", "cross-site")
                    .header("sec-fetch-dest", "document")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        if desktop {
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["cache-control"], "no-store");
            let body = axum::body::to_bytes(response.into_body(), 1 << 16)
                .await
                .unwrap();
            // In the browser's language, whose words are packed only because a source names them.
            assert!(std::str::from_utf8(&body)
                .unwrap()
                .contains("genmubot://open\">Return to Genmubot</a>"));
        } else {
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            assert_eq!(response.headers()["location"], "/?connected=github");
        }
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/oauth/github/installed")
                    .header("host", "untrusted.invalid")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/oauth/github/installed")
                    .header("host", "localhost:4317")
                    .header("origin", "https://untrusted.invalid")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let response = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/oauth/github/installed")
                    .header("host", "localhost:4317")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(!response.status().is_success());
        assert!(!response.status().is_redirection());
    }
}
#[tokio::test]
async fn a_reply_opened_in_a_browser_cannot_run_as_the_app() {
    let r = router(test_app())
        .oneshot(
            Request::builder()
                .uri("/api/bootstrap")
                .header("host", "localhost:4317")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.headers()["content-security-policy"], "sandbox");
}
#[cfg(unix)]
#[tokio::test]
async fn gemini_keeps_the_selected_api_source_and_resolves_a_tab_without_a_model() {
    let (a, _dir) = with_bot();
    let add_google = || {
        a.db().execute(
            "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('google','Google','gemini','https://generativelanguage.googleapis.com/v1beta',?1)",
            [json!([{"id":"gemini-hidden"},{"id":"gemini-chat"}]).to_string()],
        ).unwrap();
        a.db()
            .execute(
                "INSERT INTO provider_choices(id,hidden) VALUES('google','[\"gemini-hidden\"]')",
                [],
            )
            .unwrap();
        a.connectors
            .store
            .update("vendor:google", |entry| {
                entry.fields.insert("api_key".into(), "fixture-key".into());
            })
            .unwrap();
    };
    add_google();
    let patch = |body| bot_config::patch(State(a.clone()), Path("b".into()), Json(body));
    let _ = patch(json!({"provider":"gemini","vendor":"google","model":"gemini-chat"}))
        .await
        .unwrap();
    let (running, failed) = worker_launch_events(&a, "", "selected").await;
    assert_eq!(running["vendor"], "google");
    assert!(
        failed
            .to_string()
            .contains("Engines never start in unit tests"),
        "{failed}"
    );
    let _ = providers::delete_vendor(State(a.clone()), Path("google".into()))
        .await
        .unwrap();
    assert!(providers::launch_vendor(&a, "google").await.is_err());
    let (running, failed) = worker_launch_events(&a, "", "removed").await;
    assert_eq!(running["vendor"], "google");
    assert_eq!(failed["message"], providers::GEMINI_SOURCE_REQUIRED);
    add_google();
    let (running, failed) = worker_launch_events(&a, "", "reconnected").await;
    assert_eq!(running["vendor"], "google");
    assert_eq!(running["model"], "gemini-chat");
    assert!(
        failed
            .to_string()
            .contains("Engines never start in unit tests"),
        "{failed}"
    );
    let _ = bot_workbench::pick_thread_model(
        State(a.clone()),
        Path(("b".into(), "tab".into())),
        Json(json!({"model":null})),
    )
    .await
    .unwrap();
    let (running, _) = worker_launch_events(&a, "tab", "default").await;
    assert_eq!(running["vendor"], "google");
    assert_eq!(running["model"], "gemini-chat");

    // A previous version cleared both fields even after the same key was saved again.
    a.db()
        .execute(
            "UPDATE bot_metadata SET vendor=NULL,model=NULL WHERE bot_id='b'",
            [],
        )
        .unwrap();
    a.db().execute("INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('vertex','Vertex','gemini','https://aiplatform.googleapis.com','[]')", []).unwrap();
    let (running, failed) = worker_launch_events(&a, "", "ambiguous").await;
    assert!(running["vendor"].is_null());
    assert_eq!(failed["message"], providers::GEMINI_SOURCE_REQUIRED);
    a.db()
        .execute("DELETE FROM model_vendors WHERE id='vertex'", [])
        .unwrap();
    let (running, failed) = worker_launch_events(&a, "", "restore").await;
    assert_eq!(running["vendor"], "google");
    assert_eq!(running["model"], "gemini-chat");
    assert!(
        failed
            .to_string()
            .contains("Engines never start in unit tests"),
        "{failed}"
    );
    assert_eq!(
        bot_config::model_choice(&a.db(), "b").vendor.as_deref(),
        Some("google")
    );
}

#[tokio::test]
async fn gemini_is_not_a_standalone_cli() {
    let (mut a, dir) = with_bot();
    a.workspace_root = Arc::new(dir.path().join("bot-workspaces"));
    let patch = |body| bot_config::patch(State(a.clone()), Path("b".into()), Json(body));
    assert_eq!(
        patch(json!({"provider":"gemini"})).await.unwrap_err().1,
        providers::GEMINI_SOURCE_REQUIRED
    );
    assert!(patch(json!({"backups":["gemini"]})).await.is_err());
    let new_bot = serde_json::from_value(json!({"name":"Test","provider":"gemini"})).unwrap();
    assert_eq!(
        bot_config::create(a.clone(), new_bot).await.unwrap_err().1,
        providers::GEMINI_SOURCE_REQUIRED
    );
    a.db()
        .execute(
            "INSERT OR REPLACE INTO app_settings(key,value) VALUES('default_provider','gemini')",
            [],
        )
        .unwrap();
    let inherited = serde_json::from_value(json!({"name":"Inherit"})).unwrap();
    let Json(created) = bot_config::create(a, inherited).await.unwrap();
    assert_eq!(created["provider"], "codex");
}

#[cfg(unix)]
// Exercise the worker's model and engine selection. The runner never starts a real CLI in tests.
pub(crate) async fn worker_launch_events(a: &App, thread: &str, request: &str) -> (Value, Value) {
    let id = {
        let c = a.db.lock().unwrap();
        let message =
            bot_workbench::enqueue_in(a, &c, "b", request, "fixture", "fixture", "user", None)
                .unwrap();
        let id: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE id=?1",
                [message],
                |r| r.get(0),
            )
            .unwrap();
        if !thread.is_empty() {
            c.execute(
                "INSERT INTO thread_tasks(task_id,thread_id) VALUES(?1,?2)",
                params![id, thread],
            )
            .unwrap();
        }
        id
    };
    run_worker_launch_events(a, &id).await
}

#[cfg(unix)]
async fn run_worker_launch_events(a: &App, id: &str) -> (Value, Value) {
    let (_stop, rx) = watch::channel(false);
    worker(a, id, "b", rx).await;
    let c = a.db.lock().unwrap();
    let running: String = c
        .query_row(
            "SELECT data FROM events WHERE task_id=?1 AND kind='running'",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    let failed: String = c
        .query_row(
            "SELECT data FROM events WHERE task_id=?1 AND kind='failed'",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    (
        serde_json::from_str(&running).unwrap(),
        serde_json::from_str(&failed).unwrap(),
    )
}

#[test]
fn only_a_spent_engine_hands_over_and_the_takeover_names_the_key_it_left() {
    let spent = Err(runner::LIMITED.to_owned());
    let backup = |to: &str| (to.to_owned(), bot_config::ModelChoice::default());
    let mut reserve = vec![backup("claude"), backup("cursor")].into_iter();
    // Another failure, a refused key, a finished turn or a stop: the turn ends where it is.
    assert!(next_backup(&Err("boom".into()), false, &mut reserve).is_none());
    assert!(next_backup(&Err(runner::KEY_REFUSED.into()), false, &mut reserve).is_none());
    assert!(next_backup(&Ok(()), false, &mut reserve).is_none());
    assert!(next_backup(&spent, true, &mut reserve).is_none());
    assert_eq!(reserve.len(), 2);
    // Spent: the owner's next backup, which is on no vendor's key.
    let (to, choice) = next_backup(&spent, false, &mut reserve).unwrap();
    assert_eq!(
        fallback_event("codex", Some("DeepSeek"), &to, None, &choice, "limited"),
        json!({"from":"codex","from_vendor":"DeepSeek","to":"claude","to_vendor":null,"provider":"claude","model":null,"vendor":null,"reason":"limited"})
    );
    // A turn that was on the CLI's own sign-in names none.
    assert!(fallback_event("codex", None, &to, None, &choice, "limited")["from_vendor"].is_null());
    // Each one spent in turn, until the owner's list runs out.
    assert_eq!(
        next_backup(&spent, false, &mut reserve).unwrap().0,
        "cursor"
    );
    assert!(next_backup(&spent, false, &mut reserve).is_none());
}

/// A forked run's model has answered once it streams its first frame, writes a reply that is not
/// an error the CLI made up, or ends in success. Nothing the CLI says before that counts.
#[test]
fn the_model_has_answered_only_after_its_first_frame_reply_or_success() {
    let reply = json!({"role":"assistant","content":[{"type":"text","text":"hi"}]});
    for line in [
        json!({"type":"stream_event","event":{"type":"message_start"}}),
        json!({"type":"assistant","uuid":"u","message":reply}),
        json!({"type":"result","subtype":"success","result":"hi"}),
        json!({"type":"result","subtype":"success","is_error":false,"result":"hi"}),
    ] {
        assert!(runner::answered(&line), "{line}");
    }
    for line in [
        json!({"type":"system","subtype":"init","session_id":"s"}),
        json!({"type":"system","subtype":"status","status":"compacting"}),
        json!({"type":"system","subtype":"compact_boundary"}),
        json!({"type":"user","isReplay":true,"message":{"role":"user","content":"again"}}),
        json!({"type":"assistant","error":"invalid_request","message":reply}),
        json!({"type":"result","subtype":"success","is_error":true,"result":"Prompt is too long"}),
        json!({"type":"result","subtype":"error_during_execution","is_error":true}),
        json!({"text":"{\"type\":\"stream_event\"","truncated":true}),
        json!("No conversation found with session ID: s"),
        json!({}),
    ] {
        assert!(!runner::answered(&line), "{line}");
    }
}

/// A fork the CLI or the API refuses before the model answers leaves none of its lines and goes
/// again as a handoff in the same turn. A stop (the owner's, or for a change of the company's
/// policy), a refused key or a spent engine is handled as on any run, and so is everything once
/// the model has answered or the hold is full.
#[test]
fn a_refused_cut_is_retried_as_a_handoff_only_before_the_model_answers() {
    use turn_engine::{Held, HOLD_LINES};
    let silent = |n: usize| {
        (
            "output".to_owned(),
            json!({"type":"system","subtype":"status","n":n}),
        )
    };
    let answer = (
        "output".to_owned(),
        json!({"type":"stream_event","event":{"type":"message_start"}}),
    );
    // How a run ends, and whether a fork that ended so goes again.
    let results: [(Result<(), crate::turn_engine::AttemptError>, bool); 11] = [
        (Ok(()), false),
        (Err(runner::LIMITED.into()), false),
        (Err(runner::UPSTREAM_ERROR.into()), false),
        (Err("API Error: 529 overloaded_error".into()), false),
        (Err(runner::KEY_REFUSED.into()), false),
        (Err(runner::STOPPED.into()), false),
        (Err(crate::hooks::TEAM_POLICY_CHANGED.into()), false),
        (Err("API Error: 400 prompt is too long".into()), true),
        (Err("No conversation found with session ID: s".into()), true),
        (Err("No message found with message.uuid of: x".into()), true),
        (Err(runner::FORK_REFUSED.into()), true),
    ];
    for (result, refused) in &results {
        for stopped in [false, true] {
            for (lines, answered) in [(0, false), (3, false), (HOLD_LINES + 1, false), (3, true)] {
                let case = format!("{result:?} stopped={stopped} lines={lines} {answered}");
                let mut sent: Vec<_> = (0..lines).map(silent).collect();
                if answered {
                    sent.push(answer.clone());
                }
                let mut held = Held::new(true);
                let mut passed = Vec::new();
                for line in sent.clone() {
                    passed.extend(held.pass(line));
                }
                let early = answered || lines > HOLD_LINES;
                assert_eq!(passed.len(), if early { sent.len() } else { 0 }, "{case}");
                let retry = held.retry(result, stopped);
                assert_eq!(retry, *refused && !stopped && !early, "{case}");
                if !retry {
                    passed.extend(held.rest());
                    assert_eq!(passed, sent, "{case}");
                }
            }
        }
    }
    // A run that is no fork passes each line on as it comes and never goes again.
    let mut plain = Held::new(false);
    assert_eq!(plain.pass(silent(0)), vec![silent(0)]);
    assert!(!plain.retry(&Err(runner::FORK_REFUSED.into()), false));
    assert!(plain.rest().is_empty());
}

/// Only this computer's own CLI, outside a sandbox, is handed a cut. Anywhere else the fork is
/// refused before anything starts.
#[tokio::test]
async fn a_cut_runs_only_on_this_computers_cli() {
    use crate::api_bridge::Protocol;
    use runner::Route;
    let nodes = [
        node::Node::Here,
        node::Node::Sandbox("run".into(), None),
        node::Node::Desktop("desk".into(), None, None),
    ];
    let routes = [
        Some(Route::Cli),
        Some(Route::Api(Protocol::Anthropic)),
        Some(Route::Api(Protocol::OpenAi)),
        Some(Route::Api(Protocol::Responses)),
        Some(Route::Gemini),
        None,
    ];
    for route in routes {
        for node in &nodes {
            let dispatch = match route {
                Some(route) => node::Dispatch::Local(route),
                None => node::Dispatch::Desktop("desk", None, None),
            };
            assert_eq!(
                turn_engine::cut_runs_here(&dispatch, node),
                route == Some(Route::Cli) && node.sandbox().is_none(),
                "{route:?} {}",
                node.sandbox().is_some()
            );
        }
    }

    let a = crate::solo_app();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let choice = bot_config::ModelChoice::default();
    let session = "5d0e3b52-4c55-4a37-9a4a-1f1b5a4b6c7d";
    let fork = Some((
        "0f5e6c1a-2b3d-4e8f-9a0b-1c2d3e4f5a6b",
        "7a8b9c0d-1e2f-4a3b-8c4d-5e6f7a8b9c0d",
    ));
    let launch = |provider, resume_id| runner::Launch {
        app: &a,
        bot_id: Some("b"),
        provider,
        project: project.to_str().unwrap(),
        prompt: "ask",
        connector_directory: None,
        resume_id,
        access: runner::Access::Full,
        choice: &choice,
        vendor: None,
        lease: None,
        redact: Vec::new(),
        vault_keys: Default::default(),
        managed_project: Some(&project),
        review: false,
        keep_awake: false,
        workspaces: dir.path(),
        data: &data,
        origins: &[],
        profile: &a.profile,
        run: None,
        scoped_desktop_profile: None,
        team_desktop: false,
        plan_mode: false,
        compact_mode: false,
    };
    // The turn engine plans a fork again as a handoff before it sends it to a desktop or a
    // sandbox; an ordinary resume goes there as it is.
    crate::init_db(&a.db()).unwrap();
    for (i, node) in nodes.iter().enumerate() {
        for cut in [None, fork] {
            let turn = turn_engine::ClaimedTurn {
                plan: bot_workbench::RunPlan {
                    resume_id: Some(session.into()),
                    fork: cut.map(|(at, id)| (at.into(), id.into())),
                    ..Default::default()
                },
                asked: String::new(),
                in_room: false,
                access: runner::Access::Full,
                bot_access: runner::Access::Full,
                connectors: None,
                computer_use: false,
                managed: None,
                choice: bot_config::ModelChoice::default(),
                blocked: None,
                company: false,
                plan_mode: false,
                compact_mode: false,
                keep_awake: false,
                backup: Vec::new(),
                isolated_desktop: false,
                computer: None,
                desktop_owner: None,
                team_author: None,
                language: "en",
            };
            let mut fresh = None;
            let here = launch("claude", Some(session));
            assert!(turn
                .dispatch("t", "b", node, &here, false, &mut fresh)
                .is_ok());
            let case = format!("node {i}, fork {}", cut.is_some());
            assert_eq!(
                fresh.is_some(),
                cut.is_some() && !matches!(node, node::Node::Here),
                "{case}"
            );
            if let Some(plan) = fresh {
                assert!(plan.resume_id.is_none() && plan.fork.is_none(), "{case}");
            }
        }
    }

    let execute: tool_proxy::Executor = Arc::new(|_, _| Box::pin(async { Ok(json!({})) }));
    let (tx, _said) = tokio::sync::mpsc::channel(8);
    let (_stop, stop) = watch::channel(false);
    let refused = Err(runner::FORK_REFUSED.to_owned());
    let desktop = node::Dispatch::Desktop("desk", None, None);
    assert_eq!(
        desktop
            .run(
                "t",
                "b",
                launch("claude", Some(session)),
                None,
                false,
                fork,
                "en",
                &execute,
                stop.clone(),
                tx.clone(),
            )
            .await,
        refused
    );
    // Neither another engine, a run with no session to cut, Claude Code's HTTP route, a team's
    // sandbox nor a review. This computer's CLI goes on to start (which no unit test does).
    for (provider, resume, route, run, review) in [
        ("codex", Some(session), Route::Cli, None, false),
        ("claude", None, Route::Cli, None, false),
        (
            "claude",
            Some(session),
            Route::Api(Protocol::Anthropic),
            None,
            false,
        ),
        ("claude", Some(session), Route::Cli, Some("run"), false),
        ("claude", Some(session), Route::Cli, None, true),
        ("claude", Some(session), Route::Cli, None, false),
    ] {
        let here = run.is_none() && !review && resume.is_some() && provider == "claude";
        let result = runner::run_local(
            runner::Launch {
                run,
                review,
                ..launch(provider, resume)
            },
            route,
            None,
            fork,
            stop.clone(),
            tx.clone(),
        )
        .await;
        let case = format!("{provider} {route:?} {run:?} {review}");
        if here && route == Route::Cli {
            assert_eq!(
                result,
                Err("Engines never start in unit tests".into()),
                "{case}"
            );
        } else {
            assert_eq!(result, refused, "{case}");
        }
    }
    // Nor a team's run on this computer's own sign-in, which never resumes the owner's sessions.
    assert_eq!(
        runner::run_local(
            runner::Launch {
                scoped_desktop_profile: Some(runner::ScopedDesktopProfile::Machine {
                    profile: &a.profile,
                    codex_auth_store: None,
                }),
                team_desktop: true,
                ..launch("claude", Some(session))
            },
            Route::Cli,
            None,
            fork,
            stop.clone(),
            tx.clone(),
        )
        .await,
        refused
    );
    // Nor Codex's warm app server.
    let tools = json!([]);
    let warm = runner::WarmTurn {
        bot_id: "b",
        task: "t",
        tools: &tools,
        execute: &execute,
    };
    assert_eq!(
        runner::run_local(
            launch("codex", Some(session)),
            Route::Cli,
            Some(warm),
            fork,
            stop.clone(),
            tx.clone()
        )
        .await,
        refused
    );
}

#[test]
fn failover_error_classifier_covers_transient_and_rejects_permanent_errors() {
    // Rate-limited / quota cases -> "limited"
    for err in [
        runner::LIMITED,
        "API Error: 429 rate limit exceeded",
        "HTTP 429 Too Many Requests",
        "status: 429",
        "status 429",
        "error 429",
        "upstream rate_limit_error occurred",
        "Too Many Requests from upstream",
    ] {
        assert!(is_failover_eligible_error(err), "expected eligible: {err}");
        assert_eq!(failover_reason(err), Some("limited"), "err={err}");
    }
    // Transient upstream 5xx / overload / network timeout -> "upstream_error"
    for err in [
        "API Error: 500 internal error",
        "API Error: 502 bad gateway",
        "API Error: 503 service unavailable",
        "API Error: 504 gateway timeout",
        "API Error: 529 overloaded",
        "HTTP 502",
        "status 503",
        "status: 504",
        "error 500",
        "upstream server_error",
        "overloaded_error: please retry",
        "502 Bad Gateway",
        "503 Service Unavailable",
        "504 Gateway Timeout",
        "API Error: stream timed out",
        "API Error: network Upstream request timed out",
        "API Error: stream api_error: Internal server error",
        "API Error: incomplete model stream",
        "API Error: response stopped by upstream (insufficient_system_resource)",
        "API Error: stream Upstream response stream interrupted",
        "API Error: stream Upstream connection failed",
        "API Error: stream Upstream request timed out",
    ] {
        assert!(is_failover_eligible_error(err), "expected eligible: {err}");
        assert_eq!(failover_reason(err), Some("upstream_error"), "err={err}");
    }
    // Permanent / client / auth / stop / generic errors -> None
    for err in [
        runner::STOPPED,
        runner::KEY_REFUSED,
        "API Error: 400 bad request",
        "API Error: 401 unauthorized",
        "API Error: 403 forbidden",
        "API Error: 404 model not found",
        "HTTP 400 invalid input",
        "invalid_api_key: check your key",
        "authentication_error: bad token",
        "permission_error: denied",
        "context_length_exceeded",
        "This model's maximum context length is 128000 tokens",
        "broken",
        "boom",
        "line 502 column 429",
        "error 5000 custom code",
        "status 5021 unknown",
        "myerror 502",
    ] {
        assert!(
            !is_failover_eligible_error(err),
            "expected NOT eligible: {err}"
        );
        assert_eq!(failover_reason(err), None, "err={err}");
    }
}

proptest::proptest! {
    #[test]
    fn failover_error_classifier_proptest_transient_and_non_transient(
        prefix in proptest::sample::select(vec![
            "API Error: ", "HTTP ", "status ", "status: ", "error "
        ]),
        transient_code in proptest::sample::select(vec!["429", "500", "502", "503", "504", "529"]),
        permanent_code in proptest::sample::select(vec!["400", "401", "403", "404"]),
        benign in "[a-zA-Z ]{0,24}",
        unrelated_num in 1000u32..9999u32,
    ) {
        let transient_msg = format!("{prefix}{transient_code} {benign}");
        let expected_reason = if transient_code == "429" {
            "limited"
        } else {
            "upstream_error"
        };
        proptest::prop_assert!(is_failover_eligible_error(&transient_msg));
        proptest::prop_assert_eq!(failover_reason(&transient_msg), Some(expected_reason));

        let permanent_msg = format!("{prefix}{permanent_code} {benign}");
        proptest::prop_assert!(!is_failover_eligible_error(&permanent_msg));

        let non_matching_num = format!("record {unrelated_num} {benign}");
        proptest::prop_assert!(!is_failover_eligible_error(&non_matching_num));
    }

    #[test]
    fn failover_reason_never_triggers_on_auth_safety_or_non_transient_http_statuses(
        status in 100u16..=599u16,
        exclusion in proptest::sample::select(vec![
            "content_filter",
            "response refused",
            "safety",
            "invalid_api_key",
            "unauthorized",
            "context_length",
        ]),
    ) {
        let msg = format!("HTTP {status} provider error");
        let expected = match status {
            429 => Some("limited"),
            500 | 502 | 503 | 504 | 529 => Some("upstream_error"),
            _ => None,
        };
        proptest::prop_assert_eq!(failover_reason(&msg), expected, "msg={:?}", msg);
        // Any permanent/safety/auth marker overrides even a 5xx status code.
        let mixed = format!("API Error: 503 {exclusion}");
        proptest::prop_assert_eq!(failover_reason(&mixed), None, "mixed={:?}", mixed);
    }

    #[test]
    fn done_so_far_for_refuses_handoff_whenever_redacted_capability_appears(
        prefix in "[a-z0-9 ]{0,16}",
        suffix in "[a-z0-9 ]{0,16}",
        in_input in proptest::bool::ANY,
    ) {
        let events = if in_input {
            vec![json!({
                "type": "assistant",
                "message": {
                    "content": [{
                        "type": "tool_use",
                        "id": "u1",
                        "name": "Bash",
                        "input": {"command": format!("{prefix}[REDACTED_CAPABILITY]{suffix}")}
                    }]
                }
            })]
        } else {
            vec![
                json!({
                    "type": "assistant",
                    "message": {
                        "content": [{
                            "type": "tool_use",
                            "id": "u1",
                            "name": "Bash",
                            "input": {"command": "ls"}
                        }]
                    }
                }),
                json!({
                    "type": "user",
                    "message": {
                        "content": [{
                            "type": "tool_result",
                            "tool_use_id": "u1",
                            "content": format!("{prefix}[REDACTED_CAPABILITY]{suffix}")
                        }]
                    }
                }),
            ]
        };
        proptest::prop_assert!(done_so_far_for(&events, "backup").is_err());
    }
}

#[tokio::test]
async fn antigravity_always_acquires_exclusive_project_write_lock_across_all_80_states() {
    let (a, d) = with_bot();
    let project = d.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let project_str = project.to_string_lossy().into_owned();
    let providers = ["claude", "codex", "opencode", "cursor", "antigravity"];
    for provider in providers {
        for agy_backup in [false, true] {
            for background in [false, true] {
                for parallel_chat in [false, true] {
                    for personal_parallel in [false, true] {
                        let meta = WorkerTaskMeta {
                            provider: provider.to_owned(),
                            project: project_str.clone(),
                            parallel_chat,
                            personal_parallel,
                            background,
                            backup_order: if agy_backup {
                                vec!["antigravity".to_owned()]
                            } else {
                                vec!["codex".to_owned()]
                            },
                        };
                        let (_tx, mut stop_rx) = watch::channel(false);
                        let guard = acquire_project_lock(&a, &meta, &mut stop_rx)
                            .await
                            .expect("lock must be acquired");
                        let expects_write = provider == "antigravity"
                            || agy_backup
                            || (!background && !parallel_chat && !personal_parallel);
                        let expects_none = !(provider == "antigravity" || agy_backup) && background;
                        match guard {
                                ProjectLockGuard::Write(_) => assert!(
                                    expects_write,
                                    "unexpected Write for provider={provider} agy_backup={agy_backup} bg={background} pc={parallel_chat} pp={personal_parallel}"
                                ),
                                ProjectLockGuard::None => assert!(
                                    expects_none,
                                    "unexpected None for provider={provider} agy_backup={agy_backup} bg={background} pc={parallel_chat} pp={personal_parallel}"
                                ),
                                ProjectLockGuard::Read(_) => assert!(
                                    !expects_write && !expects_none,
                                    "unexpected Read for provider={provider} agy_backup={agy_backup} bg={background} pc={parallel_chat} pp={personal_parallel}"
                                ),
                            }
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn unused_backups_never_consume_a_turns_feedback_or_memory() {
    for backups in [0, 1, 2] {
        let (mut a, _d) = with_bot();
        a.catalog_override = Some(json!([
            {"id":"codex","enabled":true,"installed":true},
            {"id":"claude","enabled":true,"installed":true},
            {"id":"opencode","enabled":true,"installed":true}
        ]));
        {
            let c = a.db();
            c.execute_batch(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES
                     ('prior','b','hello','completed','old'),('t','b','continue','queued','new');
                 INSERT INTO task_execution_prompts(task_id,prompt) VALUES('t','continue');
                 INSERT INTO bot_chat_entries(id,bot_id,task_id,source_key,kind,created_at)
                     VALUES(77,'b','prior','source','task_event','now');
                 INSERT INTO message_reactions(entry_id,who,bot_id,emoji,quoted)
                     VALUES(77,'user','b','👍','helpful detail');",
            )
            .unwrap();
            memory::set_shared(&c, "new team note", "fixture").unwrap();
            for (n, engine) in ["claude", "opencode"].into_iter().take(backups).enumerate() {
                c.execute(
                    "INSERT INTO bot_backups(bot_id,rank,provider) VALUES('b',?1,?2)",
                    params![n as i64, engine],
                )
                .unwrap();
            }
        }
        let mut meta = load_worker_task_meta(&a, "t", "b").unwrap();
        let (_stop, rx) = watch::channel(false);
        let mut claimed = claim_and_plan_turn(&a, "t", "b", &mut meta, &rx).unwrap();
        claimed.plan.resume_id = Some("session".into());
        let ready = prepare_turn_launch(&a, "b", &meta.provider, claimed)
            .await
            .unwrap();
        let mut input = TurnInput::capture(&a, &a.db(), "b", "t", ready.disk, true);
        let prompt = input.render(&ready.claimed.asked, None);
        assert!(
            prompt.contains("helpful detail"),
            "missing reaction with {backups} backups"
        );
        assert!(
            prompt.contains("new team note"),
            "missing updated memory with {backups} backups"
        );
        if backups > 0 {
            input.read_notes(&a, &a.db(), "b", "t", false);
            let takeover = input.render("continue", Some("history"));
            assert_eq!(takeover.matches("helpful detail").count(), 1);
            assert!(takeover.contains("new team note"));
            assert!(takeover.ends_with("historycontinue"));
        }
        let next = turn_prompt(&a, &a.db(), "t", "codex", "later", None, true, false);
        assert!(!next.contains("helpful detail") && !next.contains("new team note"));
    }
}

/// A Bot on a folder Genmubot made, so a session is given the guide and MEMORY.md.
fn bot_with_memory() -> (App, tempfile::TempDir) {
    let (a, d) = with_bot();
    a.db()
        .execute(
            "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b',?1)",
            [d.path().to_str().unwrap()],
        )
        .unwrap();
    std::fs::write(d.path().join("MEMORY.md"), "The owner keeps bees.").unwrap();
    (a, d)
}

/// Engines a turn runs on: the engine, whether it resumes a built-in HTTP runner's session, and
/// whether it reports a compaction.
const RUNS: [(&str, bool, bool); 8] = [
    ("claude", false, true),
    ("codex", false, true),
    ("claude", true, true),
    ("codex", true, true),
    ("gemini", false, true),
    ("cursor", false, false),
    ("opencode", false, false),
    ("antigravity", false, false),
];

/// One turn of the Bot's first tab on `engine`, taken the way the run loop takes it: whether it
/// is told the guide and MEMORY.md, and whether it is handed the connector directory. `api` marks
/// a built-in HTTP runner's session. Its run prints `output`.
fn told_on_turn(
    a: &App,
    id: &str,
    (engine, api): (&str, bool),
    resumed: bool,
    output: &[(&str, Value)],
) -> (bool, bool) {
    a.db()
        .execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,'b','hi','completed',?1)",
            [id],
        )
        .unwrap();
    let directory = bot_tools::connector_prompt(a, "b", id, None);
    let c = a.db();
    let disk = memory::NoteDiskPaths::from_conn(a, &c, "b").unwrap().load();
    let input = TurnInput::capture(a, &c, "b", id, Some(disk), resumed);
    let notes = input.render("hi", None);
    let connectors = input
        .connector_directory(&c, "b", id, engine, api, Some(&directory))
        .is_some();
    event(&c, id, "running", json!({})).unwrap();
    for (kind, data) in output {
        event(&c, id, kind, data.clone()).unwrap();
    }
    (
        notes.contains("<genmubot_guide>") && notes.contains("The owner keeps bees."),
        connectors,
    )
}

#[test]
fn notes_return_after_the_cli_compacts_the_session() {
    let (a, _d) = bot_with_memory();
    let notes = |id: &str, resumed: bool, output: &[(&str, Value)]| {
        told_on_turn(&a, id, ("claude", false), resumed, output).0
    };
    let claude = json!({"type":"system","subtype":"compact_boundary","session_id":"s",
        "compact_metadata":{"trigger":"auto","pre_tokens":170000}});
    let codex = json!({"type":"item.completed","item":{"type":"context_compaction","id":"c"}});
    let unfinished = json!({"type":"item.started","item":{"type":"context_compaction","id":"d"}});
    assert!(notes("t1", false, &[]));
    // A resumed session still holds them, until the engine compacts it in a turn.
    assert!(!notes("t2", true, &[("output", claude)]));
    assert!(notes("t3", true, &[]));
    assert!(!notes("t4", true, &[("output", codex)]));
    assert!(notes("t5", true, &[("output", unfinished)]));
    // A compaction that never finished left the session as it was.
    assert!(!notes("t6", true, &[]));
}

#[test]
fn the_connector_note_rides_once_per_session_and_again_when_it_changes() {
    let (a, _d) = with_bot();
    let told = |id: &str, resumed: bool, output: &[(&str, Value)]| {
        told_on_turn(&a, id, ("claude", false), resumed, output).1
    };
    // A session that began before the note was counted hears it once more.
    assert!(told("t1", true, &[]));
    assert!(!told("t2", true, &[]));
    a.connectors
        .store
        .update("github", |entry| {
            entry.fields.insert("access_token".into(), "fixture".into());
            entry.verified_at = Some("verified".into());
        })
        .unwrap();
    assert!(bot_tools::connector_prompt(&a, "b", "t2", None).contains("github"));
    let compacted = json!({"type":"system","subtype":"compact_boundary"});
    assert!(told("t3", true, &[("output", compacted)]));
    assert!(told("t4", true, &[]));
    assert!(!told("t5", true, &[]));
    // A new session is told.
    assert!(told("t6", false, &[]));
    // Claude Code, Codex, and the built-in HTTP/Gemini runners persist session notes across turns.
    // External black-box CLIs are handed the connector directory every turn so it is never lost.
    for (n, (engine, api, reports)) in RUNS.into_iter().enumerate() {
        let id = format!("e{n}");
        assert_eq!(
            told_on_turn(&a, &id, (engine, api), true, &[]).1,
            !reports,
            "{engine} {api}"
        );
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(128))]
    /// Whatever else the turn before printed, a resumed session is told its notes again exactly
    /// when that turn finished a compaction, and the connector directory also when it changed or
    /// when its engine reports no compaction.
    #[test]
    fn a_resumed_session_is_told_again_only_after_a_finished_compaction(
        printed in proptest::collection::vec(0usize..8, 0..6),
        connected in proptest::bool::ANY,
        (engine, api, reports) in proptest::sample::select(RUNS.to_vec()),
    ) {
        let lines = [
            ("output", json!({"type":"system","subtype":"compact_boundary"}), true),
            ("output", json!({"type":"item.completed","item":{"type":"context_compaction","id":"c"}}), true),
            ("output", json!({"type":"system","subtype":"microcompact_boundary"}), false),
            ("output", json!({"type":"item.started","item":{"type":"context_compaction","id":"c"}}), false),
            ("output", json!({"type":"item.completed","item":{"type":"agent_message","text":"context_compaction"}}), false),
            ("output", json!({"type":"result","subtype":"success","result":"compact_boundary"}), false),
            ("stderr", json!({"text":"{\"type\":\"system\",\"subtype\":\"compact_boundary\"}"}), false),
            ("warning", json!({"type":"system","subtype":"compact_boundary"}), false),
        ];
        let (a, _d) = bot_with_memory();
        let output: Vec<(&str, Value)> =
            printed.iter().map(|&i| (lines[i].0, lines[i].1.clone())).collect();
        let compacted = printed.iter().any(|&i| lines[i].2);
        proptest::prop_assert_eq!(
            told_on_turn(&a, "t1", (engine, api), false, &output),
            (true, true)
        );
        if connected {
            a.connectors
                .store
                .update("github", |entry| {
                    entry.fields.insert("access_token".into(), "fixture".into());
                    entry.verified_at = Some("verified".into());
                })
                .unwrap();
        }
        proptest::prop_assert_eq!(
            told_on_turn(&a, "t2", (engine, api), true, &[]),
            (compacted, compacted || connected || !reports)
        );
    }
}

#[tokio::test]
async fn an_explicit_http_turn_is_independent_of_an_upgrading_cli() {
    let (mut a, _d) = with_bot();
    a.catalog_override = Some(json!([{"id":"codex","enabled":true,"installed":true}]));
    a.connectors
        .store
        .update("vendor:relay", |entry| {
            entry.fields.insert("api_key".into(), "fixture-key".into());
        })
        .unwrap();
    a.db().execute_batch(
        "INSERT INTO model_vendors(id,name,engine,base_url,models)
             VALUES('relay','Relay','codex','https://gateway.example/v1/chat/completions','[{\"id\":\"chat\"}]');
         INSERT OR REPLACE INTO bot_metadata(bot_id,access,vendor) VALUES('b','full','relay');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','hi','queued','new');
         INSERT INTO task_execution_prompts(task_id,prompt) VALUES('t','hi');"
    ).unwrap();
    a.cli.begin("codex", "upgrading").unwrap();
    let mut meta = load_worker_task_meta(&a, "t", "b").unwrap();
    let (_stop, rx) = watch::channel(false);
    let claimed = claim_and_plan_turn(&a, "t", "b", &mut meta, &rx).unwrap();
    let ready = prepare_turn_launch(&a, "b", &meta.provider, claimed)
        .await
        .unwrap();
    assert_eq!(ready.vendor.unwrap().id, "relay");
}

#[test]
fn isolated_machine_backups_choose_the_subscription_model_on_the_node() {
    let (a, _d) = with_bot();
    let c = a.db();
    c.execute(
        "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','reply','running','t')",
        [],
    ).unwrap();
    for cli in ["antigravity", "codex", "claude"] {
        c.execute(
            "INSERT INTO computer_provider_choices(computer,id,preferred) VALUES('studio',?1,'old')",
            [cli],
        ).unwrap();
        for isolated in [true, false] {
            let target =
                backup_target(&a, &c, "opencode", None, Some(("studio", isolated)), cli).unwrap();
            assert_eq!(
                target.choice.model.as_deref(),
                (!isolated).then_some("old"),
                "{cli}, isolated={isolated}"
            );
        }
    }
}

#[test]
fn backup_run_resolves_vendor_targets_skips_self_and_carries_to_vendor_and_reason() {
    let (mut a, _d) = with_bot();
    a.catalog_override = Some(json!([
        {"id": "codex", "enabled": runner::enabled("codex"), "installed": true}
    ]));
    a.connectors = Arc::new(connectors::Hub::new(credentials::Store::memory()));
    a.connectors
        .store
        .update("vendor:deepseek", |entry| {
            entry.fields.insert("api_key".into(), "sk-ds-backup".into());
        })
        .unwrap();
    let c = a.db.lock().unwrap();
    c.execute_batch(
            "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES
             ('v-custom','My Relay','codex','https://relay.example/v1','[{\"id\":\"relay-1\"}]'),
             ('deepseek','DeepSeek','claude','https://api.deepseek.com/anthropic','[{\"id\":\"deepseek-chat\"},{\"id\":\"deepseek-reasoner\"}]'),
             ('ollama','Ollama','codex','http://127.0.0.1:11434/v1','[{\"id\":\"llama3.2:latest\"}]');
             INSERT INTO provider_choices(id,preferred) VALUES('deepseek','deepseek-reasoner');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','reply','running','t');
             INSERT INTO bot_backups(bot_id,rank,provider) VALUES
             ('b',0,'vendor:v-custom'),
             ('b',1,'vendor:deepseek'),
             ('b',2,'vendor:ollama'),
             ('b',3,'codex');",
        )
        .unwrap();

    let targets: Vec<_> = bot_config::backups(&c, "b")
        .iter()
        .filter_map(|entry| backup_target(&a, &c, "codex", Some("v-custom"), None, entry))
        .collect();
    // Self-vendor `vendor:v-custom` is skipped; vendor backups + personal CLI codex remain.
    let expected_cli = usize::from(runner::enabled("codex"));
    assert_eq!(targets.len(), 2 + expected_cli);

    // Hop 1: DeepSeek API vendor with preferred model and resolved key.
    assert_eq!(targets[0].provider, "claude");
    assert_eq!(targets[0].choice.vendor.as_deref(), Some("deepseek"));
    assert_eq!(
        targets[0].choice.model.as_deref(),
        Some("deepseek-reasoner")
    );
    assert_eq!(targets[0].name(), Some("DeepSeek"));
    let v0 = targets[0]
        .vendor
        .as_ref()
        .expect("deepseek vendor attached");
    assert_eq!(v0.id, "deepseek");
    assert_eq!(v0.key, "sk-ds-backup");

    // Hop 2: Keyless Ollama local vendor.
    assert_eq!(targets[1].provider, "codex");
    assert_eq!(targets[1].choice.vendor.as_deref(), Some("ollama"));
    assert_eq!(targets[1].choice.model.as_deref(), Some("llama3.2:latest"));
    assert_eq!(targets[1].name(), Some("Ollama"));
    let v1 = targets[1].vendor.as_ref().expect("ollama vendor attached");
    assert_eq!(v1.id, "ollama");
    assert_eq!(v1.key, "");

    // Hop 3 (when codex CLI is enabled): personal CLI subscription is NOT skipped when primary was a vendor.
    if expected_cli == 1 {
        assert_eq!(targets[2].provider, "codex");
        assert!(targets[2].choice.vendor.is_none());
        assert!(targets[2].vendor.is_none());
        assert!(targets[2].name().is_none());
    }

    // Verify next_backup + fallback_event across two failover hops (502 upstream_error -> 429 limited).
    let mut reserve = targets.into_iter();
    let err_502 = Err("API Error: 502 bad gateway".to_owned());
    let hop1 = next_backup(&err_502, false, &mut reserve).unwrap();
    let ev1 = fallback_event(
        "codex",
        Some("My Relay"),
        &hop1.provider,
        hop1.name(),
        &hop1.choice,
        failover_reason(err_502.as_ref().unwrap_err()).unwrap(),
    );
    assert_eq!(
        ev1,
        json!({
            "from": "codex",
            "from_vendor": "My Relay",
            "to": "claude",
            "to_vendor": "DeepSeek",
            "provider": "claude",
            "model": "deepseek-reasoner",
            "vendor": "deepseek",
            "reason": "upstream_error"
        })
    );

    let err_429 = Err("API Error: 429 rate_limit_error".to_owned());
    let hop2 = next_backup(&err_429, false, &mut reserve).unwrap();
    let ev2 = fallback_event(
        &hop1.provider,
        hop1.name(),
        &hop2.provider,
        hop2.name(),
        &hop2.choice,
        failover_reason(err_429.as_ref().unwrap_err()).unwrap(),
    );
    assert_eq!(
        ev2,
        json!({
            "from": "claude",
            "from_vendor": "DeepSeek",
            "to": "codex",
            "to_vendor": "Ollama",
            "provider": "codex",
            "model": "llama3.2:latest",
            "vendor": "ollama",
            "reason": "limited"
        })
    );

    // Zero-CLI machine: uninstalled personal CLI (`claude`) in `["claude", "vendor:ollama"]`
    // is skipped so failover reaches `vendor:ollama` instead of aborting on NotFound.
    let mut zero_cli = a.clone();
    zero_cli.catalog_override = Some(json!([
        {"id": "claude", "enabled": true, "installed": false},
        {"id": "codex", "enabled": true, "installed": false}
    ]));
    let skipped: Vec<_> = ["claude", "vendor:ollama"]
        .into_iter()
        .filter_map(|entry| backup_target(&zero_cli, &c, "codex", Some("v-custom"), None, entry))
        .collect();
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0].choice.vendor.as_deref(), Some("ollama"));
}

#[test]
fn done_so_far_scopes_tool_ids_per_hop_and_adapts_upstream_error_wording() {
    // Two separate failover hops both emit deterministic local-model tool ID `call_0`.
    let seen = vec![
        json!({"type": "system", "subtype": "init", "session_id": "hop-0"}),
        json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "call_0", "name": "send_mail", "input": {"to": "a@example.test"}}]}}),
        json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "call_0", "content": "mail-hop-0", "is_error": false}]}}),
        json!({"type": "fallback"}),
        json!({"type": "system", "subtype": "init", "session_id": "hop-1"}),
        json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "call_0", "name": "create_note", "input": {"title": "hop1"}}]}}),
        json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "call_0", "content": "note-hop-1", "is_error": false}]}}),
    ];
    let done = done_so_far_for(&seen, "upstream_error").unwrap().unwrap();
    assert!(done.contains("上游临时故障"), "{done}");
    assert!(!done.contains("额度用完了"), "{done}");
    assert!(
        done.contains("send_mail") && done.contains("mail-hop-0"),
        "{done}"
    );
    assert!(
        done.contains("create_note") && done.contains("note-hop-1"),
        "{done}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn tab_model_requests_merge_and_cli_default_reaches_the_worker() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("workspace.sqlite3");
    let c = Connection::open(&path).unwrap();
    init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex',?1)",
        [d.path().to_str().unwrap()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO bot_metadata(bot_id,model,effort) VALUES('b','bot-model','low')",
        [],
    )
    .unwrap();
    c.execute("INSERT INTO provider_choices(id,preferred,added) VALUES('codex','preferred-model','[\"bot-model\",\"other-bot-model\",\"preferred-model\"]')", []).unwrap();
    let mut a = app(c);
    a.workspace_root = Arc::new(d.path().join("workspaces"));
    let patch = |body: Value| {
        router(a.clone()).oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/api/bots/b/threads/tab")
                .header("host", "localhost:4317")
                .header("x-csrf-token", &a.csrf)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap(),
        )
    };
    // The requests carry no other fields from the UI snapshot. Either commit order must keep both.
    let (high, fast) = tokio::join!(
        patch(json!({"effort":"high"})),
        patch(json!({"speed":"fast"}))
    );
    assert_eq!(high.unwrap().status(), StatusCode::OK);
    assert_eq!(fast.unwrap().status(), StatusCode::OK);
    {
        let c = a.db.lock().unwrap();
        let choice = bot_workbench::thread_choice(&a, &c, "b", "tab");
        assert_eq!(
            (
                choice.model.as_deref(),
                choice.effort.as_deref(),
                choice.speed.as_deref()
            ),
            (Some("bot-model"), Some("high"), Some("fast"))
        );
    }
    assert_eq!(
        patch(json!({"model":null,"effort":null,"speed":null}))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    // Reopen the actual database: an explicit CLI default is a saved row, not inheritance.
    {
        let c =
            Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_eq!(c.query_row("SELECT count(*) FROM thread_models WHERE thread_id='tab' AND model IS NULL AND effort IS NULL AND speed IS NULL", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        assert_eq!(
            bot_workbench::thread_choice(&a, &c, "b", "")
                .model
                .as_deref(),
            Some("bot-model")
        );
        assert!(bot_workbench::thread_choice(&a, &c, "b", "tab")
            .model
            .is_none());
    }
    a.db.lock()
        .unwrap()
        .execute(
            "UPDATE bot_metadata SET model='other-bot-model' WHERE bot_id='b'",
            [],
        )
        .unwrap();
    async fn run_choice(a: &App, thread: &str, request: &str) -> Value {
        let (running, failed) = worker_launch_events(a, thread, request).await;
        assert_eq!(running["execution_node"], node::SERVER, "{request}");
        assert!(
            failed
                .to_string()
                .contains("Engines never start in unit tests"),
            "{failed}"
        );
        running
    }
    assert_eq!(
        run_choice(&a, "tab", "default-run").await["model"],
        "preferred-model"
    );
    assert_eq!(
        run_choice(&a, "", "main-run").await["model"],
        "other-bot-model"
    );
    // An empty PATCH explicitly resumes following the bot; null settings never do that.
    assert_eq!(patch(json!({})).await.unwrap().status(), StatusCode::OK);
    assert_eq!(
        run_choice(&a, "tab", "inherited-run").await["model"],
        "other-bot-model"
    );
    assert_eq!(
        a.db.lock()
            .unwrap()
            .query_row("SELECT count(*) FROM thread_models", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}
#[tokio::test]
async fn the_app_says_which_language_it_shows() {
    let a = test_app();
    let send = |method: &str, language: &str| {
        Request::builder()
            .method(method)
            .uri("/api/settings")
            .header("host", "localhost:4317")
            .header("x-csrf-token", &a.csrf)
            .header("x-genmubot-language", language)
            .header("content-type", "application/json")
            .body(axum::body::Body::from("{}"))
            .unwrap()
    };
    let language = |a: &App| settings::language(&a.db.lock().unwrap()).map(|(c, _)| c);
    assert_eq!(language(&a), None);
    router(a.clone())
        .oneshot(send("PATCH", "ja"))
        .await
        .unwrap();
    assert_eq!(language(&a), Some("ja"));
    // Only the app's own languages.
    router(a.clone())
        .oneshot(send("PATCH", "sv"))
        .await
        .unwrap();
    assert_eq!(language(&a), Some("ja"));
    // A switch reaches the server even when the page only polls bootstrap afterwards.
    router(a.clone()).oneshot(send("GET", "en")).await.unwrap();
    assert_eq!(language(&a), Some("en"));
}
#[tokio::test]
async fn uploads_get_their_own_limit_and_everything_else_stays_small() {
    let (a, _d) = with_bot();
    let post = |uri: &str, size: usize| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("host", "localhost:4317")
            .header("x-csrf-token", &a.csrf)
            .body(axum::body::Body::from(vec![0u8; size]))
            .unwrap()
    };
    let ok = router(a.clone())
        .oneshot(post(
            "/api/bots/b/attachments?filename=big.bin",
            2 * 1024 * 1024,
        ))
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let big = router(a.clone())
        .oneshot(post(
            "/api/bots/b/attachments?filename=big.bin",
            attachments::FILE_LIMIT + 1,
        ))
        .await
        .unwrap();
    assert_eq!(big.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let message = router(a.clone())
        .oneshot(post("/api/bots/b/messages", 65 * 1024))
        .await
        .unwrap();
    assert_ne!(message.status(), StatusCode::OK);
}
#[test]
fn restart_recovers() {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','b','codex','/tmp')",
        [],
    )
    .unwrap();
    c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','p','running','k'),('w','b','p','queued','l')",[]).unwrap();
    init_db(&c).unwrap();
    assert_eq!(task(&c, "t").unwrap()["status"], "interrupted");
    assert_eq!(task(&c, "w").unwrap()["status"], "interrupted");
    let recorded: i64 = c.query_row("SELECT count(*) FROM bot_chat_entries ce JOIN events e ON e.id=ce.event_id WHERE e.kind='interrupted'", [], |r| r.get(0)).unwrap();
    assert_eq!(recorded, 2);
    init_db(&c).unwrap();

    assert_eq!(
        c.query_row("SELECT count(*) FROM events", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
}
fn project_queue_app(dir: &std::path::Path) -> App {
    let c = Connection::open(dir.join("queue.sqlite")).unwrap();
    init_db(&c).unwrap();
    let mut a = app(c);
    a.workspace_root = Arc::new(dir.join("workspaces"));
    a.space = Arc::new(space::Hub::new(dir.join("space"), dir.join("files")));
    a
}
async fn queue_api(a: &App, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let response = router(a.clone())
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("host", "localhost:4317")
                .header("x-csrf-token", &a.csrf)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap())
}
async fn queue_project_pair(a: &App, project: &std::path::Path) -> [String; 2] {
    a.db().execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('first','First','codex',?1),('second','Second','codex',?1)",
            [project.to_str().unwrap()],
        ).unwrap();
    let mut tasks = Vec::new();
    for bot in ["first", "second"] {
        let (status, sent) = queue_api(
            a,
            "POST",
            &format!("/api/bots/{bot}/messages"),
            json!({"request_id":bot,"content":"initial text","queue":true}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{sent}");
        assert_eq!(sent["task"]["status"], "queued");
        let id = sent["task"]["id"].as_str().unwrap().to_owned();
        assert!(a.stops.lock().unwrap().contains_key(&id));
        tasks.push(id);
    }
    tasks.try_into().unwrap()
}
fn hold_queue_project(
    a: &App,
    project: &std::path::Path,
) -> tokio::sync::OwnedRwLockWriteGuard<()> {
    let lock = Arc::new(tokio::sync::RwLock::new(()));
    let held = lock.clone().try_write_owned().unwrap();
    a.projects
        .lock()
        .unwrap()
        .insert(project_lock_key(project, &a.workspace_root), lock);
    held
}
#[tokio::test]
async fn project_queue_recovers_an_edited_message_and_freezes_it_on_start() {
    let dir = tempfile::tempdir().unwrap();
    let a = project_queue_app(dir.path());
    let held = hold_queue_project(&a, dir.path());
    let [first, second] = queue_project_pair(&a, dir.path()).await;
    tokio::task::yield_now().await;
    let (_, chat) = queue_api(&a, "GET", "/api/bots/second/chat", Value::Null).await;
    assert_eq!(
        chat["queued"],
        json!([{"task":second,"text":"initial text","has_attachments":false}])
    );
    let uri = format!("/api/bots/second/queued/{second}");
    let edit = json!({"expected":"initial text","content":"edited text"});
    assert_eq!(queue_api(&a, "PATCH", &uri, edit).await.0, StatusCode::OK);
    begin_shutdown(&a);
    tokio::time::timeout(std::time::Duration::from_secs(5), wait_workers(&a))
        .await
        .unwrap();
    drop(held);
    drop(a);

    let restarted = project_queue_app(dir.path());
    {
        let c = restarted.db();
        for id in [&first, &second] {
            assert_eq!(task(&c, id).unwrap()["status"], "queued");
        }
        assert!(!c
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM task_execution_prompts WHERE task_id=?1)",
                [&second],
                |row| row.get::<_, bool>(0),
            )
            .unwrap());
    }
    bot_workbench::resume_waiting(&restarted).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), wait_workers(&restarted))
        .await
        .unwrap();
    let c = restarted.db();
    let (prompt, starts): (String, i64) = c.query_row(
            "SELECT p.prompt,(SELECT count(*) FROM events WHERE task_id=p.task_id AND kind='running')
             FROM task_execution_prompts p WHERE p.task_id=?1",
            [&second], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
    assert_eq!((prompt.as_str(), starts), ("edited text", 1));
}
#[tokio::test]
async fn project_queue_withdraws_a_registered_message_while_it_waits() {
    let dir = tempfile::tempdir().unwrap();
    let a = project_queue_app(dir.path());
    let held = hold_queue_project(&a, dir.path());
    let [first, second] = queue_project_pair(&a, dir.path()).await;
    tokio::task::yield_now().await;
    let uri = format!("/api/bots/second/queued/{second}");
    let (_, chat) = queue_api(&a, "GET", "/api/bots/second/chat", Value::Null).await;
    assert_eq!(chat["queued"][0]["task"], second);
    assert_eq!(
        queue_api(&a, "DELETE", &uri, json!({"expected":"initial text"}))
            .await
            .0,
        StatusCode::OK
    );
    let (_, chat) = queue_api(&a, "GET", "/api/bots/second/chat", Value::Null).await;
    assert_eq!(chat["queued"], json!([]));
    drop(held);
    tokio::time::timeout(std::time::Duration::from_secs(5), wait_workers(&a))
        .await
        .unwrap();
    let c = a.db();
    assert_eq!(task(&c, &second).unwrap()["status"], "stopped");
    let starts = |id: &str| {
        c.query_row(
            "SELECT count(*) FROM events WHERE task_id=?1 AND kind='running'",
            [id],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
    };
    assert_eq!(starts(&first), 1);
    assert_eq!(starts(&second), 0);
    assert!(!c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM task_execution_prompts WHERE task_id=?1)",
            [&second],
            |row| row.get::<_, bool>(0),
        )
        .unwrap());
}
#[test]
fn fresh_database_records_current_format_and_reopens() {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    init_db(&c).unwrap();
    assert_eq!(
        c.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        schema::CURRENT
    );
    let columns: Vec<String> = c
        .prepare("SELECT name FROM pragma_table_info('islands')")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for name in ["code", "manifest", "granted"] {
        assert!(columns.iter().any(|column| column == name));
    }
    let columns: Vec<String> = c
        .prepare("SELECT name FROM pragma_table_info('thread_models')")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        columns,
        [
            "thread_id",
            "provider",
            "vendor",
            "model",
            "effort",
            "speed"
        ]
    );
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name='bot_backups'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap(),
        1
    );
}
#[test]
fn single_backup_workspace_is_refused_without_changing_the_file() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("schema2.sqlite3");
    let structure = |c: &Connection| {
        c.prepare("SELECT type,name,tbl_name,sql FROM sqlite_schema ORDER BY type,name")
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let original_structure = {
        let c = Connection::open(&path).unwrap();
        c.execute_batch(
                r#"PRAGMA user_version=2;
CREATE TABLE bots(id TEXT PRIMARY KEY,name TEXT NOT NULL,provider TEXT NOT NULL,project TEXT NOT NULL,created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')));
INSERT INTO bots(id,name,provider,project) VALUES('fixture','Fixture','codex','/tmp');
CREATE TABLE tasks(id TEXT PRIMARY KEY,bot_id TEXT NOT NULL REFERENCES bots(id),prompt TEXT NOT NULL,status TEXT NOT NULL,idempotency_key TEXT NOT NULL UNIQUE,created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')));
INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('task','fixture','fixture prompt','running','fixture');
CREATE TABLE bot_backup(bot_id TEXT PRIMARY KEY REFERENCES bots(id),provider TEXT NOT NULL);
INSERT INTO bot_backup VALUES('fixture','claude');
CREATE TABLE islands(id TEXT PRIMARY KEY,bot_id TEXT NOT NULL REFERENCES bots(id),name TEXT NOT NULL,code TEXT NOT NULL,version TEXT NOT NULL,created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),data TEXT,emoji TEXT,pinned INTEGER NOT NULL DEFAULT 0,kind TEXT,manifest TEXT,granted TEXT);
INSERT INTO islands(id,bot_id,name,code,version,data) VALUES('widget','fixture','Fixture','show(text("fixture"))','fixture','{"saved":7}');"#,
            )
            .unwrap();
        structure(&c)
    };
    let before = std::fs::read(&path).unwrap();
    for read_only in [true, false] {
        let flags = if read_only {
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
        } else {
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
        };
        let c = Connection::open_with_flags(&path, flags).unwrap();
        let error = if read_only {
            schema::check(&c)
        } else {
            init_db(&c)
        }
        .unwrap_err()
        .to_string();
        assert!(error.contains("Unsupported database schema"));
        assert!(error.contains("new, empty data directory"));
        assert_eq!(c.total_changes(), 0);
        assert_eq!(structure(&c), original_structure);
        assert_eq!(
            c.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            c.query_row("SELECT bot_id,provider FROM bot_backup", [], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .unwrap(),
            ("fixture".into(), "claude".into())
        );
        assert_eq!(
            c.query_row("SELECT status FROM tasks", [], |row| row
                .get::<_, String>(0))
                .unwrap(),
            "running"
        );
        assert_eq!(
            c.query_row("SELECT code,data FROM islands", [], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .unwrap(),
            ("show(text(\"fixture\"))".into(), "{\"saved\":7}".into())
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        for suffix in ["wal", "shm", "journal"] {
            assert!(!d.path().join(format!("schema2.sqlite3-{suffix}")).exists());
        }
        drop(c);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    }
}
#[test]
fn other_database_formats_are_refused_without_writes() {
    for version in [0, 1, 2, schema::CURRENT + 1] {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('fixture','Fixture','codex','/tmp')",
            [],
        )
        .unwrap();
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('fixture','fixture','p','running','fixture')", []).unwrap();
        c.pragma_update(None, "user_version", version).unwrap();
        let before = c.total_changes();
        let error = init_db(&c).unwrap_err().to_string();
        let expected = if version > schema::CURRENT {
            "newer Genmubot"
        } else {
            "Unsupported database schema"
        };
        assert!(error.contains(expected), "{error}");
        assert_eq!(c.total_changes(), before);
        assert_eq!(task(&c, "fixture").unwrap()["status"], "running");
        assert_eq!(
            c.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            version
        );
    }
}
#[test]
fn native_session_extracts_provider_ids() {
    let a = test_app();
    let c = a.db.lock().unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','b','codex','/tmp')",
        [],
    )
    .unwrap();
    c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','p','stopped','k')",[]).unwrap();
    assert!(native_session(&c, "t").unwrap().is_none());
    event(
        &c,
        "t",
        "output",
        json!({"type":"thread.started","thread_id":"--invalid"}),
    )
    .unwrap();
    assert!(native_session(&c, "t").unwrap().is_none());
    event(
        &c,
        "t",
        "output",
        json!({"type":"thread.started","thread_id":"abc-123"}),
    )
    .unwrap();
    assert_eq!(
        native_session(&c, "t")
            .unwrap()
            .map(|(id, _)| id)
            .as_deref(),
        Some("abc-123")
    );
}
#[test]
fn a_session_claude_could_not_find_is_not_resumed_again() {
    let a = test_app();
    let c = a.db.lock().unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','b','claude','/tmp')",
        [],
    )
    .unwrap();
    // What `claude --resume` prints for a session that is gone.
    let lost = json!({"type":"result","subtype":"error_during_execution","is_error":true,"num_turns":0,"session_id":"lost-1"});
    // A run that started and then failed still has its session. Claude closes a failed request
    // with a message naming its error: a rate limit, sign-in or billing refusal leaves the session
    // sound, any other error may lie in the session, and a message without one ended a batch that
    // was never saved.
    for (t, (closing, resumed)) in [
        (None, true),
        (Some(None), false),
        (Some(Some("rate_limit")), true),
        (Some(Some("authentication_failed")), true),
        (Some(Some("billing_error")), true),
        (Some(Some("invalid_request")), false),
        (Some(Some("server_error")), false),
        (Some(Some("max_output_tokens")), false),
        (Some(Some("unknown")), false),
    ]
    .into_iter()
    .enumerate()
    {
        let t = t.to_string();
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,'b','p','failed',?1)",[&t]).unwrap();
        event(&c, &t, "output", lost.clone()).unwrap();
        assert!(native_session(&c, &t).unwrap().is_none());
        event(
            &c,
            &t,
            "output",
            json!({"type":"system","session_id":"live-1"}),
        )
        .unwrap();
        if let Some(error) = closing {
            event(
                &c,
                &t,
                "output",
                json!({"type":"assistant","error":error,"message":{"content":[]}}),
            )
            .unwrap();
        }
        event(&c, &t, "output", lost.clone()).unwrap();
        assert_eq!(
            native_session(&c, &t).unwrap().map(|(id, _)| id).as_deref(),
            resumed.then_some("live-1"),
            "{closing:?}"
        );
    }
}
#[tokio::test]
async fn stopped_before_registration_cannot_launch() {
    let a = test_app();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','b','codex','/tmp')",
            [],
        )
        .unwrap();
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','p','stopped','k')",[]).unwrap();
    }
    launch(a.clone(), "t".into());
    assert!(!a.stops.lock().unwrap().contains_key("t"));
    assert_eq!(
        task(&a.db.lock().unwrap(), "t").unwrap()["status"],
        "stopped"
    );
}
#[tokio::test]
async fn stopping_a_queued_message_lets_the_next_one_run() {
    let (a, _d) = with_bot();
    {
        let c = a.db.lock().unwrap();
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('one','b','p','queued','one'),('two','b','p','queued','two')",[]).unwrap();
        c.execute_batch("INSERT INTO task_execution_prompts(task_id,prompt) SELECT id,prompt FROM tasks;
                INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin) SELECT id,bot_id,id,id,'{}','queued','','user' FROM tasks;").unwrap();
    }
    let stopped = stop(State(a.clone()), Path("one".into()), HeaderMap::new())
        .await
        .unwrap();
    assert_eq!(stopped["status"], "stopped");
    wait_workers(&a).await;
    let c = a.db.lock().unwrap();
    // Engines never start in tests, so reaching `failed` shows the worker picked it up.
    assert_eq!(task(&c, "two").unwrap()["status"], "failed");
    let default_access = if cfg!(windows) { "read_only" } else { "full" };
    assert_eq!(task(&c, "two").unwrap()["access"], default_access);
}
#[tokio::test]
async fn bot_creation_retries_are_idempotent() {
    let a = test_app();
    let d = tempfile::tempdir().unwrap();
    let make = || NewBot {
        purpose: String::new(),
        avatar_shape: bot_config::shape(),
        avatar_emoji: bot_config::emoji(),
        avatar_angle: bot_config::ANGLE,
        avatar_body: String::new(),
        avatar_face: String::new(),
        avatar_material: String::new(),
        name: "Bot".into(),
        provider: Some("codex".into()),
        vendor: None,
        project: Some(d.path().to_string_lossy().into()),
        idempotency_key: Some("bot-1".into()),
    };
    let first = new_bot(
        State(a.clone()),
        Query(Made { quiet: false }),
        HeaderMap::new(),
        Json(make()),
    )
    .await
    .unwrap();
    let second = new_bot(
        State(a.clone()),
        Query(Made { quiet: false }),
        HeaderMap::new(),
        Json(make()),
    )
    .await
    .unwrap();
    assert_eq!(first["id"], second["id"]);
    let mut changed = make();
    changed.name = "different".into();
    assert_eq!(
        new_bot(
            State(a),
            Query(Made { quiet: false }),
            HeaderMap::new(),
            Json(changed)
        )
        .await
        .unwrap_err()
        .0,
        StatusCode::CONFLICT
    );
}
#[tokio::test]
async fn a_forwarded_request_is_refused() {
    let a = test_app();
    let req = Request::builder()
        .uri("/api/bots")
        .header("host", format!("127.0.0.1:{}", port()))
        .header("x-forwarded-host", "mac.example.test")
        .header("x-forwarded-proto", "https")
        .header("x-forwarded-for", "192.0.2.9")
        .body(axum::body::Body::empty())
        .unwrap();
    let response = router(a).oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}
#[tokio::test]
async fn shutdown_cancels_and_waits_for_worker_cleanup() {
    let a = test_app();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp')",
            [],
        )
        .unwrap();
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','p','running','key')",[]).unwrap();
    }
    let (tx, mut rx) = watch::channel(false);
    a.stops.lock().unwrap().insert("t".into(), tx);
    let registration = WorkerRegistration {
        app: a.clone(),
        id: "t".into(),
        bot: "b".into(),
    };
    begin_shutdown(&a);
    assert!(a.shutting_down.load(Ordering::SeqCst));
    assert!(*rx.borrow_and_update());
    assert_eq!(
        task(&a.db.lock().unwrap(), "t").unwrap()["status"],
        "interrupted"
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(10), wait_workers(&a))
            .await
            .is_err()
    );
    drop(registration);
    tokio::time::timeout(std::time::Duration::from_secs(1), wait_workers(&a))
        .await
        .unwrap();
}
#[tokio::test]
async fn shutdown_prevents_late_worker_launch() {
    let a = test_app();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp')",
            [],
        )
        .unwrap();
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','p','queued','key')",[]).unwrap();
    }
    begin_shutdown(&a);
    launch(a.clone(), "t".into());
    assert!(a.stops.lock().unwrap().is_empty());
    assert_eq!(
        task(&a.db.lock().unwrap(), "t").unwrap()["status"],
        "interrupted"
    );
    let response = router(a).oneshot(get_request("/api/bots")).await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[test]
fn compact_mode_clamps_local_access_strips_connectors_and_skips_prompt_notes() {
    let (a, _d) = with_bot();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT OR REPLACE INTO bot_metadata(bot_id, access, connectors, computer_use)
                 VALUES('b', 'full', '[\"github\",\"notion\"]', 1)",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
                 VALUES('t-cmp', 'b', 'raw compact instructions', 'queued', 'k-cmp')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO task_execution_prompts(task_id, prompt)
                 VALUES('t-cmp', 'raw compact instructions')",
            [],
        )
        .unwrap();
        c.execute(
                "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
                 VALUES('bm-cmp', 'b', 'req-cmp', 't-cmp', '{\"compact\":true,\"mode\":\"compact\"}', 'fresh', '', 'compact')",
                [],
            )
            .unwrap();
        // Even when bot has codex + team vault note, compact turn_prompt must not inject them.
        let prompt = turn_prompt(
            &a,
            &c,
            "t-cmp",
            "codex",
            "raw compact instructions",
            None,
            false,
            false,
        );
        assert_eq!(prompt, "raw compact instructions");
    }
    let mut meta = load_worker_task_meta(&a, "t-cmp", "b").unwrap();
    let (_stop_tx, stop_rx) = watch::channel(false);
    let claimed = claim_and_plan_turn(&a, "t-cmp", "b", &mut meta, &stop_rx)
        .expect("compact turn should claim cleanly");
    assert!(claimed.compact_mode);
    assert!(!claimed.plan_mode);
    assert_eq!(claimed.access, runner::Access::ReadOnly);
    assert_eq!(claimed.connectors, Some(Vec::new()));
    assert!(!claimed.computer_use);
}

#[test]
fn a_plan_mode_turn_carries_one_plan_mode_block() {
    // Every mode a message can be sent in. The runner adds its own `<plan_mode>` block only to a
    // prompt that has none.
    for (mode, blocks) in [(None, 0), (Some("execute"), 0), (Some("plan"), 1)] {
        let (a, _d) = with_bot();
        {
            let c = a.db();
            c.execute_batch(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','go','queued','k');
                 INSERT INTO task_execution_prompts(task_id,prompt) VALUES('t','go');",
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
                 VALUES('m','b','r','t',?1,'fresh','')",
                [json!({ "mode": mode }).to_string()],
            )
            .unwrap();
        }
        let mut meta = load_worker_task_meta(&a, "t", "b").unwrap();
        let (_stop, rx) = watch::channel(false);
        let claimed = claim_and_plan_turn(&a, "t", "b", &mut meta, &rx).unwrap();
        assert_eq!(claimed.plan_mode, blocks == 1, "{mode:?}");
        assert_eq!(
            claimed.asked.matches("<plan_mode>").count(),
            blocks,
            "{mode:?}"
        );
    }
}

#[test]
fn finish_task_respects_runner_stopped_and_preflight_errors_for_compact() {
    let (a, _d) = with_bot();
    let c = a.db.lock().unwrap();
    // Seed one prior completed turn so fallback_compact_summary would succeed if erroneously called.
    c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
             VALUES('t-prior', 'b', 'prior prompt', 'completed', 'k-prior', '2026-01-01T00:00:00.000Z')",
            [],
        )
        .unwrap();
    c.execute(
            "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
             VALUES('bm-prior', 'b', 'rq-prior', 't-prior', '{}', 'fresh', '', 'user')",
            [],
        )
        .unwrap();

    let seed_compact = |id: &str| {
        c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
                 VALUES(?1, 'b', '压缩上下文', 'running', ?1, '2026-01-01T00:01:00.000Z')",
            [id],
        )
        .unwrap();
        c.execute(
                "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
                 VALUES(?1, 'b', ?1, ?1, '{\"compact\":true,\"mode\":\"compact\"}', 'fresh', '', 'compact')",
                [id],
            )
            .unwrap();
    };

    // 1. Explicit runner::STOPPED maps to "stopped" and does NOT emit fallback summary.
    seed_compact("cmp-stop");
    assert_eq!(
        finish_task(&a, &c, "cmp-stop", Err(runner::STOPPED.into())).unwrap(),
        Some(("stopped", None))
    );
    assert_eq!(task(&c, "cmp-stop").unwrap()["status"], "stopped");
    let stop_outputs: i64 = c
        .query_row(
            "SELECT count(*) FROM events WHERE task_id='cmp-stop' AND kind='output'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stop_outputs, 0);

    // 2. Pre-flight error (allow_compact_fallback = false OR policy/offline error) stays "failed".
    seed_compact("cmp-preflight");
    assert_eq!(
        finish_task_with_fallback(
            &a,
            &c,
            "cmp-preflight",
            Err("平台下架了这个 Bot。要继续用，到 Bot 详情里点继续运行。".into()),
            false,
            None,
        )
        .unwrap(),
        Some(("failed", None))
    );
    assert_eq!(task(&c, "cmp-preflight").unwrap()["status"], "failed");
    let preflight_outputs: i64 = c
        .query_row(
            "SELECT count(*) FROM events WHERE task_id='cmp-preflight' AND kind='output'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(preflight_outputs, 0);

    seed_compact("cmp-policy");
    assert_eq!(
        finish_task(
            &a,
            &c,
            "cmp-policy",
            Err(providers::COMPANY_MODEL_REQUIRED.into()),
        )
        .unwrap(),
        Some(("failed", None))
    );
    assert_eq!(task(&c, "cmp-policy").unwrap()["status"], "failed");

    // 3. Actual model failure (rate limit / context overflow) degrades to fallback completion.
    seed_compact("cmp-model-err");
    assert_eq!(
        finish_task_with_fallback(
            &a,
            &c,
            "cmp-model-err",
            Err("upstream rate limit 429".into()),
            true,
            None,
        )
        .unwrap(),
        Some(("completed", None))
    );
    assert_eq!(task(&c, "cmp-model-err").unwrap()["status"], "completed");
    let fallback_flag: Option<i64> = c
            .query_row(
                "SELECT json_extract(data, '$.compact_fallback') FROM events WHERE task_id='cmp-model-err' AND kind='output' LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(fallback_flag, Some(1));
}

#[test]
fn parallel_team_chat_includes_member_compact_turns() {
    let (a, _d) = with_bot();
    let c = a.db.lock().unwrap();
    c.execute(
        "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
             VALUES('t-mem-cmp', 'b', '压缩上下文', 'queued', 'k-mc'),
                   ('t-adm-cmp', 'b', '压缩上下文', 'queued', 'k-ac')",
        [],
    )
    .unwrap();
    c.execute(
            "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin, author)
             VALUES('bm-mc', 'b', 'rq-mc', 't-mem-cmp', '{\"compact\":true}', 'fresh', '', 'compact', 'alice'),
                   ('bm-ac', 'b', 'rq-ac', 't-adm-cmp', '{\"compact\":true,\"team_admin\":true}', 'fresh', '', 'compact', 'owner')",
            [],
        )
        .unwrap();
    assert!(parallel_team_chat(&c, "t-mem-cmp").unwrap().is_some());
    assert!(parallel_team_chat(&c, "t-adm-cmp").unwrap().is_none());
}

#[tokio::test]
async fn oss_desktop_service_router_serves_workbench_without_genmu_id() {
    let (mut a, d) = with_bot();
    a.desktop = true;
    a.desktop_origin = Some("http://127.0.0.1:48761".into());
    a.data = Arc::new(d.path().to_path_buf());
    let router = service_router(a.clone(), d.path()).unwrap();

    let session = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/desktop-setup/session")
                .header("host", "127.0.0.1:48761")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(session.status(), StatusCode::OK);
    let session_body: Value = serde_json::from_slice(
        &axum::body::to_bytes(session.into_body(), 64 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(session_body["local_only"], true);
    assert_eq!(session_body["csrf_token"], a.csrf);

    let boot = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/desktop-setup/bootstrap")
                .header("host", "127.0.0.1:48761")
                .header("x-csrf-token", &a.csrf)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(boot.status(), StatusCode::OK);
    let boot_body: Value = serde_json::from_slice(
        &axum::body::to_bytes(boot.into_body(), 256 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(boot_body["owner"], "local");
    assert_eq!(boot_body["primary"], "local");
    assert_eq!(boot_body["csrf_token"], a.csrf);

    let bots = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/bots")
                .header("host", "127.0.0.1:48761")
                .header("x-csrf-token", &a.csrf)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bots.status(), StatusCode::OK);

    let space_folder = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/space/folder")
                .header("host", "127.0.0.1:48761")
                .header("x-csrf-token", &a.csrf)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(space_folder.status(), StatusCode::OK);

    let vault = router
        .oneshot(
            Request::builder()
                .uri("/api/vault")
                .header("host", "127.0.0.1:48761")
                .header("x-csrf-token", &a.csrf)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(vault.status(), StatusCode::OK);
}

#[test]
fn a_chat_response_keeps_the_same_weak_etag_across_updates() {
    assert_eq!(
        crate::compute_weak_etag(b"abc"),
        r#"W/"ba7816bf8f01cfea414140de5dae2223""#
    );
}

#[test]
fn etag_matches_handles_rfc9110_weak_comparison_cases() {
    let tag = r#"W/"0123456789abcdef0123456789abcdef""#;
    assert!(etag_matches("*", tag));
    assert!(etag_matches(" * ", tag));
    assert!(etag_matches(tag, tag));
    assert!(etag_matches(r#""0123456789abcdef0123456789abcdef""#, tag));
    assert!(etag_matches(tag, r#""0123456789abcdef0123456789abcdef""#));
    assert!(etag_matches(
        r#""other", W/"0123456789abcdef0123456789abcdef", "another""#,
        tag
    ));
    assert!(etag_matches(r#""a,b", W/"c""#, r#"W/"a,b""#));
    assert!(!etag_matches(
        r#"W/"ffffffffffffffffffffffffffffffff""#,
        tag
    ));
    assert!(!etag_matches(
        r#"w/"0123456789abcdef0123456789abcdef""#,
        tag
    ));
    assert!(!etag_matches("", tag));
    assert!(!etag_matches(tag, "invalid"));
}

#[tokio::test]
async fn conditional_etag_works_for_bots_islands_groups_and_chat_with_zero_staleness() {
    let (a, _d) = with_bot();
    let app_router = router(a.clone());

    // Helper to issue a GET with optional If-None-Match.
    let get_with_inm = |uri: &str, inm: Option<&str>| {
        let mut b = Request::builder()
            .method("GET")
            .uri(uri)
            .header("host", "127.0.0.1:4317");
        if let Some(tag) = inm {
            b = b.header(axum::http::header::IF_NONE_MATCH, tag);
        }
        b.body(axum::body::Body::empty()).unwrap()
    };

    // 1. GET /api/bots: 200 with weak ETag -> 304 on match -> 200 with new ETag after state change.
    let r1 = app_router
        .clone()
        .oneshot(get_with_inm("/api/bots", None))
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let bots_etag1 = r1
        .headers()
        .get(axum::http::header::ETAG)
        .expect("GET /api/bots must emit ETag")
        .to_str()
        .unwrap()
        .to_owned();
    assert!(bots_etag1.starts_with("W/\"") && bots_etag1.len() == 36);

    let r2 = app_router
        .clone()
        .oneshot(get_with_inm("/api/bots", Some(&bots_etag1)))
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(
        r2.headers()
            .get(axum::http::header::ETAG)
            .and_then(|v| v.to_str().ok()),
        Some(bots_etag1.as_str())
    );
    assert!(
        matches!(
            r2.headers()
                .get(axum::http::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            None | Some("0")
        ),
        "304 must not keep the 200 Content-Length header"
    );
    assert!(r2.headers().get(axum::http::header::CONTENT_TYPE).is_none());
    assert_eq!(
        r2.headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let empty_bytes = axum::body::to_bytes(r2.into_body(), 1024).await.unwrap();
    assert!(empty_bytes.is_empty());

    a.db()
        .execute("UPDATE bots SET name='Renamed Bot' WHERE id='b'", [])
        .unwrap();
    let r3 = app_router
        .clone()
        .oneshot(get_with_inm("/api/bots", Some(&bots_etag1)))
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::OK);
    let bots_etag2 = r3
        .headers()
        .get(axum::http::header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert_ne!(bots_etag1, bots_etag2);

    // 2. GET /api/islands: 200 -> 304 -> 200 on state change.
    let i1 = app_router
        .clone()
        .oneshot(get_with_inm("/api/islands", None))
        .await
        .unwrap();
    assert_eq!(i1.status(), StatusCode::OK);
    let islands_etag1 = i1
        .headers()
        .get(axum::http::header::ETAG)
        .expect("GET /api/islands must emit ETag")
        .to_str()
        .unwrap()
        .to_owned();
    let i2 = app_router
        .clone()
        .oneshot(get_with_inm("/api/islands", Some(&islands_etag1)))
        .await
        .unwrap();
    assert_eq!(i2.status(), StatusCode::NOT_MODIFIED);

    a.db()
            .execute(
                "INSERT INTO islands(id,bot_id,name,code,version,data) VALUES('w1','b','Widget','show(text(\"hi\"))','v1','{}')",
                [],
            )
            .unwrap();
    let i3 = app_router
        .clone()
        .oneshot(get_with_inm("/api/islands", Some(&islands_etag1)))
        .await
        .unwrap();
    assert_eq!(i3.status(), StatusCode::OK);
    let islands_etag2 = i3
        .headers()
        .get(axum::http::header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert_ne!(islands_etag1, islands_etag2);

    // 3. GET /api/bot-groups: 200 -> 304 -> 200 on state change.
    let g1 = app_router
        .clone()
        .oneshot(get_with_inm("/api/bot-groups", None))
        .await
        .unwrap();
    assert_eq!(g1.status(), StatusCode::OK);
    let groups_etag1 = g1
        .headers()
        .get(axum::http::header::ETAG)
        .expect("GET /api/bot-groups must emit ETag")
        .to_str()
        .unwrap()
        .to_owned();
    let g2 = app_router
        .clone()
        .oneshot(get_with_inm("/api/bot-groups", Some(&groups_etag1)))
        .await
        .unwrap();
    assert_eq!(g2.status(), StatusCode::NOT_MODIFIED);

    a.db()
        .execute(
            "INSERT INTO bot_groups(id,name) VALUES('g1','Group One')",
            [],
        )
        .unwrap();
    let g3 = app_router
        .clone()
        .oneshot(get_with_inm("/api/bot-groups", Some(&groups_etag1)))
        .await
        .unwrap();
    assert_eq!(g3.status(), StatusCode::OK);
    let groups_etag2 = g3
        .headers()
        .get(axum::http::header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert_ne!(groups_etag1, groups_etag2);

    // 4. GET /api/bots/{id}/chat: 200 -> 304 -> 200 on state change.
    let c1 = app_router
        .clone()
        .oneshot(get_with_inm("/api/bots/b/chat", None))
        .await
        .unwrap();
    assert_eq!(c1.status(), StatusCode::OK);
    let chat_etag1 = c1
        .headers()
        .get(axum::http::header::ETAG)
        .expect("GET /api/bots/{id}/chat must emit ETag")
        .to_str()
        .unwrap()
        .to_owned();
    let c2 = app_router
        .clone()
        .oneshot(get_with_inm("/api/bots/b/chat", Some(&chat_etag1)))
        .await
        .unwrap();
    assert_eq!(c2.status(), StatusCode::NOT_MODIFIED);

    a.db()
            .execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t-etag','b','hello','completed','t-etag')",
                [],
            )
            .unwrap();
    let c3 = app_router
        .clone()
        .oneshot(get_with_inm("/api/bots/b/chat", Some(&chat_etag1)))
        .await
        .unwrap();
    assert_eq!(c3.status(), StatusCode::OK);
    let chat_etag2 = c3
        .headers()
        .get(axum::http::header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert_ne!(chat_etag1, chat_etag2);
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn conditional_etag_short_circuits_304_on_wal_and_isolates_scopes() {
    let d = tempfile::tempdir().unwrap();
    let db_path = d.path().join("etag-wal.sqlite3");
    let c = Connection::open(&db_path).unwrap();
    init_db(&c).unwrap();
    for i in 0..20 {
        let bot_id = format!("b{i}");
        let project = d.path().join(&bot_id);
        std::fs::create_dir_all(&project).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES(?1,?2,'codex',?3)",
            params![&bot_id, format!("Bot {i}"), project.to_string_lossy()],
        )
        .unwrap();
        c.execute("INSERT INTO bot_metadata(bot_id) VALUES(?1)", [&bot_id])
            .unwrap();
        let task_id = format!("t{i}");
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,?2,?3,'completed',?1)",
            params![&task_id, &bot_id, format!("Hello from bot {i}")],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason) VALUES(?1,?2,?1,?1,'{}','fresh','')",
            params![&task_id, &bot_id],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_chat_entries(bot_id,task_id,source_key,kind,content,created_at) VALUES(?1,?2,?3,'user_message',?4,'2026-01-01T00:00:00Z')",
            params![&bot_id, &task_id, format!("prompt:{task_id}"), format!("Hello from bot {i}")],
        )
        .unwrap();
    }
    let a = app(c);
    let app_router = router(a.clone());

    let req = |uri: &str, inm: Option<&str>, extra_header: Option<(&str, &str)>| {
        let mut b = Request::builder()
            .method("GET")
            .uri(uri)
            .header("host", "127.0.0.1:4317");
        if let Some(tag) = inm {
            b = b.header(axum::http::header::IF_NONE_MATCH, tag);
        }
        if let Some((k, v)) = extra_header {
            b = b.header(k, v);
        }
        b.body(axum::body::Body::empty()).unwrap()
    };

    // Prime cache for all 4 routes.
    let mut tags = Vec::new();
    for uri in [
        "/api/bots",
        "/api/islands",
        "/api/bot-groups",
        "/api/bots/b0/chat",
    ] {
        let r = app_router
            .clone()
            .oneshot(req(uri, None, None))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK, "prime failed for {uri}");
        let tag = r
            .headers()
            .get(axum::http::header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        tags.push((uri, tag));
    }

    // Hold the writer Mutex while hitting 304 short-circuit on every route.
    {
        let _writer_guard = a.db();
        for (uri, tag) in &tags {
            let r = app_router
                .clone()
                .oneshot(req(uri, Some(tag), None))
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::NOT_MODIFIED, "304 failed for {uri}");
            assert_eq!(
                r.headers()
                    .get(axum::http::header::ETAG)
                    .and_then(|v| v.to_str().ok()),
                Some(tag.as_str())
            );
            assert_eq!(
                r.headers()
                    .get(axum::http::header::CACHE_CONTROL)
                    .and_then(|v| v.to_str().ok()),
                Some("no-store")
            );
        }
    }

    // Query string & header scope isolation: different query must NOT short-circuit with b0's tag.
    let chat_tag = &tags[3].1;
    let diff_query = app_router
        .clone()
        .oneshot(req("/api/bots/b0/chat?after=999999", Some(chat_tag), None))
        .await
        .unwrap();
    assert_eq!(diff_query.status(), StatusCode::OK);

    // In-memory schedule error mutation invalidates /api/islands immediately with zero DB writes.
    a.db()
        .execute(
            "INSERT INTO islands(id,bot_id,name,code,version,data) VALUES('w1','b0','W','show(text(\"hi\"))','v1','{}')",
            [],
        )
        .unwrap();
    let i_prime = app_router
        .clone()
        .oneshot(req("/api/islands", None, None))
        .await
        .unwrap();
    let i_tag = i_prime
        .headers()
        .get(axum::http::header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    a.schedule_errors.record("w1", "timeout");
    let i_after_err = app_router
        .clone()
        .oneshot(req("/api/islands", Some(&i_tag), None))
        .await
        .unwrap();
    assert_eq!(i_after_err.status(), StatusCode::OK);
    let i_body = axum::body::to_bytes(i_after_err.into_body(), 1 << 20)
        .await
        .unwrap();
    let i_json: Value = serde_json::from_slice(&i_body).unwrap();
    assert_eq!(i_json["islands"][0]["schedule_error"], "timeout");
}

#[test]
fn new_sqlite_indexes_are_used_by_query_planner() {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    let plan = |sql: &str| -> String {
        c.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .join(" | ")
    };
    let runs_plan = plan("SELECT task_id FROM runs WHERE node='server'");
    assert!(
        runs_plan.contains("idx_runs_node"),
        "expected idx_runs_node in plan: {runs_plan}"
    );
    let file_id_plan =
        plan("SELECT id FROM events WHERE kind='bot_file' AND json_extract(data,'$.file.id')='f1'");
    assert!(
        file_id_plan.contains("idx_events_bot_file_id"),
        "expected idx_events_bot_file_id in plan: {file_id_plan}"
    );
    let file_bot_plan = plan(
        "SELECT json_extract(data,'$.file.id') FROM events WHERE kind='bot_file' AND json_extract(data,'$.file.bot_id')='b1'",
    );
    assert!(
        file_bot_plan.contains("idx_events_bot_file_bot"),
        "expected idx_events_bot_file_bot in plan: {file_bot_plan}"
    );
}

#[tokio::test]
#[ignore = "manual perf measurement"]
async fn bench_bots_list_and_etag_304_short_circuit() {
    let d = tempfile::tempdir().unwrap();
    let db_path = d.path().join("bench-wal.sqlite3");
    let c = Connection::open(&db_path).unwrap();
    init_db(&c).unwrap();
    for i in 0..30 {
        let bot_id = format!("b{i}");
        let project = d.path().join(&bot_id);
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("AGENTS.md"), "# Persona\n").unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES(?1,?2,'codex',?3)",
            params![&bot_id, format!("Bot {i}"), project.to_string_lossy()],
        )
        .unwrap();
        c.execute("INSERT INTO bot_metadata(bot_id) VALUES(?1)", [&bot_id])
            .unwrap();
        c.execute(
            "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES(?1,?2)",
            params![&bot_id, project.to_string_lossy()],
        )
        .unwrap();
        for j in 0..20 {
            let task_id = format!("t{i}_{j}");
            c.execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,?2,?3,'completed',?1)",
                params![&task_id, &bot_id, format!("Prompt {j} for bot {i}")],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason) VALUES(?1,?2,?1,?1,'{}','fresh','')",
                params![&task_id, &bot_id],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id,task_id,source_key,kind,content,created_at) VALUES(?1,?2,?3,'user_message',?4,'2026-01-01T00:00:00Z')",
                params![&bot_id, &task_id, format!("prompt:{task_id}"), format!("Prompt {j} for bot {i}")],
            )
            .unwrap();
        }
    }
    let a = app(c);
    let app_router = router(a.clone());
    let req = |uri: &str, inm: Option<&str>| {
        let mut b = Request::builder()
            .method("GET")
            .uri(uri)
            .header("host", "127.0.0.1:4317");
        if let Some(tag) = inm {
            b = b.header(axum::http::header::IF_NONE_MATCH, tag);
        }
        b.body(axum::body::Body::empty()).unwrap()
    };

    // Warm up & capture ETags.
    let mut etags = Vec::new();
    for uri in [
        "/api/bots",
        "/api/islands",
        "/api/bot-groups",
        "/api/bots/b0/chat",
    ] {
        let r = app_router.clone().oneshot(req(uri, None)).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let tag = r
            .headers()
            .get(axum::http::header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        etags.push((uri, tag));
    }

    let iters = 50;
    for (uri, tag) in &etags {
        let t0 = std::time::Instant::now();
        for _ in 0..iters {
            let r = app_router.clone().oneshot(req(uri, None)).await.unwrap();
            assert_eq!(r.status(), StatusCode::OK);
        }
        let full_avg = t0.elapsed() / iters;

        let t1 = std::time::Instant::now();
        for _ in 0..iters {
            let r = app_router
                .clone()
                .oneshot(req(uri, Some(tag)))
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
        }
        let hit_avg = t1.elapsed() / iters;
        println!(
            "{uri}: 200 avg={:.3}ms, 304 short-circuit avg={:.3}ms (speedup={:.1}x)",
            full_avg.as_secs_f64() * 1000.0,
            hit_avg.as_secs_f64() * 1000.0,
            full_avg.as_secs_f64() / hit_avg.as_secs_f64().max(1e-9),
        );
    }
}

#[tokio::test]
async fn gzip_response_compresses_large_json_and_preserves_304() {
    use axum::http::header;
    use std::io::Read;

    let d = tempfile::tempdir().unwrap();
    let c = Connection::open(d.path().join("gzip.sqlite3")).unwrap();
    init_db(&c).unwrap();
    for i in 0..20 {
        let bot_id = format!("gz-b{i}");
        let project = d.path().join(&bot_id);
        std::fs::create_dir_all(&project).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES(?1,?2,'codex',?3)",
            params![
                &bot_id,
                format!("Gzip Bot {i} with enough payload text to exceed threshold"),
                project.to_string_lossy()
            ],
        )
        .unwrap();
    }
    let a = app(c);
    let app_router = router(a);

    // Uncompressed baseline
    let plain_res = app_router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/bots")
                .header("host", "127.0.0.1:4317")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(plain_res.status(), StatusCode::OK);
    assert!(plain_res.headers().get(header::CONTENT_ENCODING).is_none());
    let etag = plain_res
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let plain_bytes = axum::body::to_bytes(plain_res.into_body(), 1 << 20)
        .await
        .unwrap();
    assert!(plain_bytes.len() > 1024);

    // Gzip-enabled request
    let gz_res = app_router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/bots")
                .header("host", "127.0.0.1:4317")
                .header(header::ACCEPT_ENCODING, "gzip, deflate")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(gz_res.status(), StatusCode::OK);
    assert_eq!(
        gz_res
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    assert!(gz_res
        .headers()
        .get(header::VARY)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("accept-encoding")));
    let gz_bytes = axum::body::to_bytes(gz_res.into_body(), 1 << 20)
        .await
        .unwrap();
    assert!(
        gz_bytes.len() * 2 < plain_bytes.len(),
        "expected >2x gzip compression: {} -> {}",
        plain_bytes.len(),
        gz_bytes.len()
    );
    let mut decoded = Vec::new();
    flate2::read::GzDecoder::new(gz_bytes.as_ref())
        .read_to_end(&mut decoded)
        .unwrap();
    assert_eq!(decoded, plain_bytes.as_ref());

    // 304 Not Modified still short-circuits cleanly without Content-Encoding: gzip
    let not_mod = app_router
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/bots")
                .header("host", "127.0.0.1:4317")
                .header(header::ACCEPT_ENCODING, "gzip")
                .header(header::IF_NONE_MATCH, etag)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(not_mod.status(), StatusCode::NOT_MODIFIED);
    assert!(not_mod.headers().get(header::CONTENT_ENCODING).is_none());
}

#[tokio::test]
async fn a_backup_engine_counts_both_streams_from_the_start() {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex','/tmp/b');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','hi','running','t');
         INSERT INTO runs(task_id,run,node,kept_out,kept_err) VALUES('t','r','server',40,7);",
    )
    .unwrap();
    let a = app(c);
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    tx.try_send((runner::LINES_RESET.into(), Value::Null))
        .unwrap();
    tx.try_send((
        runner::LINES.into(),
        json!({"stream":"output","n":2,"events":[]}),
    ))
    .unwrap();
    drop(tx);
    persist_output(&a, "t", rx).await.unwrap();
    let kept = a
        .db()
        .query_row("SELECT kept_out,kept_err FROM runs", [], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        });
    assert_eq!(kept.unwrap(), (2, 0));
}

#[tokio::test(start_paused = true)]
async fn persist_output_coalesces_stream_deltas_into_fewer_commits() {
    let d = tempfile::tempdir().unwrap();
    let c = Connection::open(d.path().join("stream.sqlite3")).unwrap();
    init_db(&c).unwrap();
    let project = d.path().join("sb1");
    std::fs::create_dir_all(&project).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('sb1','StreamBot','codex',?1)",
        params![project.to_string_lossy()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('st1','sb1','hi','running','st1')",
        [],
    )
    .unwrap();
    let a = app(c);
    let rev_before = a.sync.chat_revision("sb1");
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    let writer_app = a.clone();
    let writer = tokio::spawn(async move { persist_output(&writer_app, "st1", rx).await });

    // Drive the real writer with a virtual 1 ms cadence. A busy host must
    // not stretch the burst across multiple 50 ms windows.
    for i in 0..20 {
        tx.send((
            "output".to_owned(),
            json!({
                "type": "stream_event",
                "event": {
                    "type": "content_block_delta",
                    "delta": { "type": "text_delta", "text": format!("tok{i} ") }
                }
            }),
        ))
        .await
        .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        if i == 0 {
            // The leading token is visible before the burst is complete.
            assert_eq!(a.sync.chat_revision("sb1"), rev_before + 1);
        }
    }
    // Follow with a non-delta final assistant message, which flushes immediately.
    tx.send((
        "output".to_owned(),
        json!({
            "type": "assistant",
            "message": { "content": [{ "type": "text", "text": "done" }] }
        }),
    ))
    .await
    .unwrap();
    drop(tx);
    writer.await.unwrap().unwrap();

    let (count, merged_deltas): (i64, String) = {
        let c = a.db();
        let count: i64 = c
            .query_row("SELECT COUNT(*) FROM events WHERE task_id='st1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let mut stmt = c
            .prepare("SELECT data FROM events WHERE task_id='st1' ORDER BY id ASC")
            .unwrap();
        let merged = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|raw| serde_json::from_str::<Value>(&raw).ok())
            .filter(|v| v["type"] == "stream_event")
            .filter_map(|v| v["event"]["delta"]["text"].as_str().map(str::to_owned))
            .collect::<String>();
        (count, merged)
    };
    let expected_text: String = (0..20).map(|i| format!("tok{i} ")).collect();
    assert_eq!(merged_deltas, expected_text);
    assert!(
        (2..=4).contains(&count),
        "expected 20 rapid stream deltas + 1 assistant message to coalesce into 2..=4 event rows, got {count}"
    );

    let rev_after = a.sync.chat_revision("sb1");
    let bumps = rev_after - rev_before;
    assert!(
        bumps <= 3,
        "expected 20 rapid stream deltas + 1 assistant message to coalesce into <=3 commits/bumps, got {bumps}"
    );
}
