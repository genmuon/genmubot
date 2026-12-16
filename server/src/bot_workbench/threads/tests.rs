use super::*;

fn seed_result(c: &Connection, thread: &str) -> (i64, Value) {
    let (generation, data): (i64, String) = c
        .query_row(
            "SELECT tc.generation, e.data
         FROM task_context tc
         JOIN thread_tasks tt ON tt.task_id = tc.task_id
         JOIN bot_messages bm ON bm.task_id = tc.task_id
         JOIN events e ON e.task_id = tc.task_id
         WHERE tt.thread_id = ?1 AND bm.origin = 'handoff' AND e.kind = 'completed'",
            [thread],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    (generation, serde_json::from_str(&data).unwrap())
}

#[tokio::test]
async fn thread_meta_custom_title_clear_pin_ordering_and_validation() {
    let (a, _dir) = crate::tests::with_bot();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key) VALUES('t-a','b','first alpha prompt here','completed','k-a')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key) VALUES('t-b','b','second beta prompt here','completed','k-b')",
            [],
        )
        .unwrap();
        place(&c, "b", "tab-a", "t-a").unwrap();
        place(&c, "b", "tab-b", "t-b").unwrap();
    }

    let initial = list(&a, &a.db(), "b").unwrap();
    assert_eq!(initial.len(), 2);
    assert_eq!(initial[0]["id"], "tab-a");
    assert_eq!(initial[0]["title"], "first alpha prompt…");
    assert_eq!(initial[0]["custom_title"], false);
    assert_eq!(initial[0]["pinned"], false);
    assert_eq!(initial[1]["id"], "tab-b");

    // Set custom title on tab-b
    let patch: ThreadMetaPatch =
        serde_json::from_value(json!({ "title": "  架构评审  " })).unwrap();
    let Json(res) = set_meta(
        State(a.clone()),
        Path(("b".into(), "tab-b".into())),
        axum::http::HeaderMap::new(),
        Json(patch),
    )
    .await
    .unwrap();
    assert_eq!(
        res,
        json!({
            "id": "tab-b",
            "title": "架构评审",
            "custom_title": true,
            "pinned": false
        })
    );

    // Pin tab-b without touching title: title must be preserved and tab-b sorted first
    let patch: ThreadMetaPatch = serde_json::from_value(json!({ "pinned": true })).unwrap();
    let Json(res) = set_meta(
        State(a.clone()),
        Path(("b".into(), "tab-b".into())),
        axum::http::HeaderMap::new(),
        Json(patch),
    )
    .await
    .unwrap();
    assert_eq!(
        res,
        json!({
            "id": "tab-b",
            "title": "架构评审",
            "custom_title": true,
            "pinned": true
        })
    );
    let ordered = list(&a, &a.db(), "b").unwrap();
    assert_eq!(ordered[0]["id"], "tab-b");
    assert_eq!(ordered[0]["title"], "架构评审");
    assert_eq!(ordered[0]["custom_title"], true);
    assert_eq!(ordered[0]["pinned"], true);
    assert_eq!(ordered[1]["id"], "tab-a");

    // Explicit null clears custom title back to auto while keeping pinned=true
    let patch: ThreadMetaPatch = serde_json::from_value(json!({ "title": null })).unwrap();
    let Json(res) = set_meta(
        State(a.clone()),
        Path(("b".into(), "tab-b".into())),
        axum::http::HeaderMap::new(),
        Json(patch),
    )
    .await
    .unwrap();
    assert_eq!(
        res,
        json!({
            "id": "tab-b",
            "title": "second beta prompt…",
            "custom_title": false,
            "pinned": true
        })
    );

    // Whitespace-only title also clears back to auto
    let _ = set_meta(
        State(a.clone()),
        Path(("b".into(), "tab-b".into())),
        axum::http::HeaderMap::new(),
        Json(serde_json::from_value(json!({ "title": "临时名称" })).unwrap()),
    )
    .await
    .unwrap();
    let Json(res) = set_meta(
        State(a.clone()),
        Path(("b".into(), "tab-b".into())),
        axum::http::HeaderMap::new(),
        Json(serde_json::from_value(json!({ "title": "   " })).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(res["custom_title"], false);
    assert_eq!(res["title"], "second beta prompt…");

    // Boundary: 60 chars accepted, 61 chars rejected
    let sixty = "字".repeat(60);
    let Json(res) = set_meta(
        State(a.clone()),
        Path(("b".into(), "tab-a".into())),
        axum::http::HeaderMap::new(),
        Json(serde_json::from_value(json!({ "title": sixty })).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(res["custom_title"], true);

    let sixty_one = "字".repeat(61);
    let err = set_meta(
        State(a.clone()),
        Path(("b".into(), "tab-a".into())),
        axum::http::HeaderMap::new(),
        Json(serde_json::from_value(json!({ "title": sixty_one })).unwrap()),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::BAD_REQUEST);
    assert_eq!(err.1, "对话标题最多 60 个字");

    // Empty thread id rejected
    let err = set_meta(
        State(a.clone()),
        Path(("b".into(), String::new())),
        axum::http::HeaderMap::new(),
        Json(serde_json::from_value(json!({ "pinned": true })).unwrap()),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::NOT_FOUND);

    // Draft thread gets created in bot_threads + thread_meta
    let Json(draft_res) = set_meta(
        State(a.clone()),
        Path(("b".into(), "tab-draft".into())),
        axum::http::HeaderMap::new(),
        Json(serde_json::from_value(json!({ "title": "草稿对话", "pinned": true })).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(draft_res["title"], "草稿对话");
    assert_eq!(draft_res["custom_title"], true);
    assert_eq!(draft_res["pinned"], true);
}

#[tokio::test]
async fn threads_list_counts_unexpired_pending_approvals_per_thread_and_main() {
    let (a, _dir) = crate::tests::with_bot();
    let now = crate::time_util::now();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key) VALUES
             ('t-main','b','main task','completed','k-main'),
             ('t-1','b','tab one task','completed','k-1'),
             ('t-2','b','tab two task','completed','k-2')",
            [],
        )
        .unwrap();
        place(&c, "b", "tab-1", "t-1").unwrap();
        place(&c, "b", "tab-2", "t-2").unwrap();

        // Main thread: 2 active pending, 1 expired pending, 1 approved
        c.execute(
            "INSERT INTO connector_actions(id, bot_id, task_id, connector, request, payload_hash, status, expires_at) VALUES
             ('a1','b','t-main','github','{}','h','pending',?1),
             ('a2','b','t-main','github','{}','h','pending',?1),
             ('a3','b','t-main','github','{}','h','pending',?2),
             ('a4','b','t-main','github','{}','h','approved',?1),
             ('a5','b','t-1','github','{}','h','pending',?1),
             ('a6','b','t-1','github','{}','h','pending',?2),
             ('a7','b','t-2','github','{}','h','rejected',?1)",
            params![now + 3600, now - 60],
        )
        .unwrap();
    }

    let Json(resp) = list_route(
        State(a.clone()),
        Path("b".into()),
        axum::http::HeaderMap::new(),
    )
    .await
    .unwrap();
    assert_eq!(resp["main_pending_approvals"], 2);
    let tabs = resp["threads"].as_array().unwrap();
    let tab1 = tabs.iter().find(|t| t["id"] == "tab-1").unwrap();
    let tab2 = tabs.iter().find(|t| t["id"] == "tab-2").unwrap();
    assert_eq!(tab1["pending_approvals"], 1);
    assert_eq!(tab2["pending_approvals"], 0);

    // Chat endpoint also includes main_pending_approvals and per-thread counts
    let Json(chat_resp) = super::super::chat(
        State(a.clone()),
        Path("b".into()),
        Query(super::super::ChatQuery {
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert_eq!(chat_resp["main_pending_approvals"], 2);
    let chat_tabs = chat_resp["threads"].as_array().unwrap();
    assert_eq!(
        chat_tabs.iter().find(|t| t["id"] == "tab-1").unwrap()["pending_approvals"],
        1
    );
}

#[tokio::test]
async fn fork_from_turn_two_includes_only_prefix_seeds_next_turn_and_leaves_source_untouched() {
    let (a, _dir) = crate::tests::with_bot();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT OR REPLACE INTO bot_execution_versions(bot_id, generation) VALUES('b', 9)",
            [],
        )
        .unwrap();
        // Four turns in tab-src: turns 2 & 3 share the exact same created_at to prove
        // rowid tie-breaking strictly excludes turns after up_to_task_id.
        let turns = [
            (
                "t1",
                "2026-05-01T08:00:00.000Z",
                "Step 1: design schema",
                "Reply 1: designed schema tables",
            ),
            (
                "t2",
                "2026-05-01T08:01:00.000Z",
                "Step 2: add fork endpoint",
                "Reply 2: wired fork handler",
            ),
            (
                "t3",
                "2026-05-01T08:01:00.000Z",
                "Step 3: SECRET_AFTER_FORK_THREE",
                "Reply 3: LATER_REPLY_THREE",
            ),
            (
                "t4",
                "2026-05-01T08:02:00.000Z",
                "Step 4: SECRET_AFTER_FORK_FOUR",
                "Reply 4: LATER_REPLY_FOUR",
            ),
        ];
        for (id, ts, prompt, reply) in turns {
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
                 VALUES(?1, 'b', ?2, 'completed', ?1, ?3)",
                params![id, prompt, ts],
            )
            .unwrap();
            place(&c, "b", "tab-src", id).unwrap();
            c.execute(
                "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
                 VALUES(?1, 'b', ?1, ?1, '{}', 'fresh', '', 'user')",
                [id],
            )
            .unwrap();
            crate::event(
                &c,
                id,
                "output",
                json!({ "type": "result", "subtype": "success", "is_error": false, "result": reply }),
            )
            .unwrap();
        }
        // Custom title on source thread
        c.execute(
            "INSERT INTO thread_meta(thread_id, title, pinned) VALUES('tab-src', '原对话主题', 0)",
            [],
        )
        .unwrap();
        // File changes across turns 1..4 (with one reverted file on turn 2)
        crate::event(
            &c,
            "t1",
            "file_changes",
            json!({ "files": [{ "path": "src/turn1.rs" }] }),
        )
        .unwrap();
        crate::event(
            &c,
            "t2",
            "file_changes",
            json!({
                "files": [{ "path": "src/turn2_keep.rs" }, { "path": "src/turn2_reverted.rs" }],
                "reverted_files": ["src/turn2_reverted.rs"]
            }),
        )
        .unwrap();
        crate::event(
            &c,
            "t3",
            "file_changes",
            json!({ "files": [{ "path": "src/turn3_excluded.rs" }] }),
        )
        .unwrap();
        crate::event(
            &c,
            "t4",
            "file_changes",
            json!({ "files": [{ "path": "src/turn4_excluded.rs" }] }),
        )
        .unwrap();
    }

    let Json(res) = fork_thread(
        State(a.clone()),
        Path("b".into()),
        axum::http::HeaderMap::new(),
        Json(ForkThreadRequest {
            source_thread: Some("tab-src".into()),
            up_to_task_id: "t2".into(),
            title: None,
        }),
    )
    .await
    .unwrap();

    assert_eq!(res["ok"], true);
    let new_thread = res["thread"].as_str().unwrap().to_owned();
    assert!(!new_thread.is_empty());
    assert_eq!(res["thread_id"], new_thread);
    assert_eq!(res["source_thread"], "tab-src");
    assert_eq!(res["forked_from_task"], "t2");
    assert_eq!(res["included_turns"], 2);
    assert_eq!(res["title"], "原对话主题 (分支)");

    let summary = res["summary"].as_str().unwrap();
    assert!(summary.starts_with("## 对话分叉上下文\n"));
    assert!(summary.len() <= HANDOFF_MAX_BYTES);
    // Turns 1 & 2 included in chronological order
    let p1_pos = summary.find("Step 1: design schema").unwrap();
    let p2_pos = summary.find("Step 2: add fork endpoint").unwrap();
    assert!(p1_pos < p2_pos, "prefix summary must be chronological");
    assert!(summary.contains("Reply 1: designed schema tables"));
    assert!(summary.contains("Reply 2: wired fork handler"));
    assert!(summary.contains("src/turn1.rs"));
    assert!(summary.contains("src/turn2_keep.rs"));
    // Turns 3 & 4 and reverted file strictly excluded
    assert!(!summary.contains("SECRET_AFTER_FORK_THREE"));
    assert!(!summary.contains("LATER_REPLY_THREE"));
    assert!(!summary.contains("SECRET_AFTER_FORK_FOUR"));
    assert!(!summary.contains("LATER_REPLY_FOUR"));
    assert!(!summary.contains("src/turn2_reverted.rs"));
    assert!(!summary.contains("src/turn3_excluded.rs"));
    assert!(!summary.contains("src/turn4_excluded.rs"));

    // Response includes updated threads list with custom title on the new branch
    let threads = res["threads"].as_array().unwrap();
    let forked_tab = threads
        .iter()
        .find(|t| t["id"] == new_thread)
        .expect("threads response must include the forked thread");
    assert_eq!(forked_tab["title"], "原对话主题 (分支)");
    assert_eq!(forked_tab["custom_title"], true);

    // Next user turn in the forked thread automatically receives the seeded prefix via execution::handoff
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
             VALUES('t-fork-next', 'b', 'Explore alternative design', 'queued', 't-fork-next')",
            [],
        )
        .unwrap();
        place(&c, "b", &new_thread, "t-fork-next").unwrap();
        let fed = crate::bot_workbench::handoff(&c, "b", "t-fork-next")
            .unwrap()
            .expect("next turn in forked thread must receive seeded fork context");
        assert!(fed.contains("Step 1: design schema"));
        assert!(fed.contains("Reply 2: wired fork handler"));
        assert!(fed.contains("src/turn2_keep.rs"));
        assert!(!fed.contains("SECRET_AFTER_FORK_THREE"));
        assert!(!fed.contains("LATER_REPLY_FOUR"));

        assert_eq!(
            seed_result(&c, &new_thread),
            (
                9,
                json!({"handoff": true, "fork": true, "forked_from_task": "t2"})
            )
        );

        // Source thread remains open with all 4 original turns untouched
        assert_eq!(owned_open(&c, "b", "tab-src").unwrap(), Some(true));
        let source_count: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM thread_tasks WHERE thread_id = 'tab-src'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(source_count, 4);
    }
}

#[test]
fn fork_title_clipping_never_exceeds_max_chars_or_splits_utf8() {
    assert_eq!(format_fork_title(""), "对话分支");
    assert_eq!(format_fork_title("   \n\t\r  "), "对话分支");
    assert_eq!(format_fork_title("架构评审"), "架构评审 (分支)");
    assert_eq!(
        format_fork_title("多行\n标题\t测试"),
        "多行 标题 测试 (分支)"
    );

    let units = ["a", "汉", "🚀", "🎉", "👨‍👩‍👧‍👦", "a汉🚀"];
    for unit in units {
        for repeat in 0..=120 {
            let raw = unit.repeat(repeat);
            let formatted = format_fork_title(&raw);
            let char_len = formatted.chars().count();
            assert!(
                char_len <= THREAD_TITLE_MAX_CHARS,
                "title exceeded max chars ({char_len} > {THREAD_TITLE_MAX_CHARS}) for unit={unit:?} repeat={repeat}"
            );
            assert!(
                !formatted.chars().any(char::is_control),
                "formatted title must not contain control chars"
            );
            if repeat > 0 {
                assert!(
                    formatted.ends_with(FORK_TITLE_SUFFIX),
                    "non-empty title must end with suffix: {formatted:?}"
                );
            }
        }
    }

    // Exact boundary: 55 CJK chars fits without ellipsis -> 60 chars total;
    // 56 CJK chars clips to 54 + '…' + the branch suffix -> 60 chars total.
    let fit = format_fork_title(&"字".repeat(55));
    assert_eq!(fit.chars().count(), THREAD_TITLE_MAX_CHARS);
    assert!(!fit.contains('…'));

    let over = format_fork_title(&"🚀".repeat(56));
    assert_eq!(over.chars().count(), THREAD_TITLE_MAX_CHARS);
    assert!(over.ends_with("… (分支)"));
}

#[tokio::test]
async fn fork_scrubs_secrets_excludes_failed_results_and_extracts_assistant_replies() {
    let (a, _dir) = crate::tests::with_bot();
    let prompt_secret = concat!("sk-ant-", "api03-1111111111abcdef1111111111abcdef");
    let reply_secret = concat!("ghp_", "2222222222abcdef2222222222abcdef2222");
    let path_secret = concat!("sk-ant-", "api03-3333333333abcdef3333333333abcdef");
    let failed_secret = concat!("sk-ant-", "api03-4444444444abcdef4444444444abcdef");
    let asst_secret = concat!("ghp_", "5555555555abcdef5555555555abcdef5555");
    let meta_secret = concat!("sk-ant-", "api03-6666666666abcdef6666666666abcdef");
    {
        let c = a.db.lock().unwrap();
        let t1_prompt = format!("Configure {prompt_secret} in env");
        for (id, ts, prompt) in [
            ("t1", "2026-05-01T08:00:00.000Z", t1_prompt.as_str()),
            ("t2", "2026-05-01T08:01:00.000Z", "Run failing deploy"),
            (
                "t3",
                "2026-05-01T08:02:00.000Z",
                "Streamed assistant turn without result",
            ),
        ] {
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
                 VALUES(?1, 'b', ?2, 'completed', ?1, ?3)",
                params![id, prompt, ts],
            )
            .unwrap();
            place(&c, "b", "tab-sec", id).unwrap();
            c.execute(
                "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
                 VALUES(?1, 'b', ?1, ?1, '{}', 'fresh', '', 'user')",
                [id],
            )
            .unwrap();
        }
        crate::event(
            &c,
            "t1",
            "output",
            json!({
                "type": "result",
                "subtype": "success",
                "is_error": false,
                "result": format!("Saved token {reply_secret} safely")
            }),
        )
        .unwrap();
        crate::event(
            &c,
            "t1",
            "file_changes",
            json!({
                "files": [{ "path": format!("src/{path_secret}/config.rs") }]
            }),
        )
        .unwrap();
        crate::event(
            &c,
            "t2",
            "output",
            json!({
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": true,
                "result": format!("FAILED_CLI_TRACE {failed_secret}")
            }),
        )
        .unwrap();
        crate::event(
            &c,
            "t3",
            "output",
            json!({
                "type": "assistant",
                "message": {
                    "content": [
                        { "type": "text", "text": format!("Assistant spoken reply with {asst_secret}") }
                    ]
                }
            }),
        )
        .unwrap();
        crate::event(
            &c,
            "t3",
            "output",
            json!({
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": true,
                "result": "SECOND_FAILED_TRACE"
            }),
        )
        .unwrap();
    }

    let Json(res) = fork_thread(
        State(a.clone()),
        Path("b".into()),
        axum::http::HeaderMap::new(),
        Json(ForkThreadRequest {
            source_thread: Some("tab-sec".into()),
            up_to_task_id: "t3".into(),
            title: None,
        }),
    )
    .await
    .unwrap();

    let new_thread = res["thread"].as_str().unwrap().to_owned();
    let title = res["title"].as_str().unwrap();
    let summary = res["summary"].as_str().unwrap();
    assert!(summary.contains("Configure [密钥 ANTHROPIC_API_KEY] in env"));
    assert!(summary.contains("Saved token [密钥 GITHUB_TOKEN] safely"));
    assert!(summary.contains("src/[密钥 ANTHROPIC_API_KEY]/config.rs"));
    assert!(summary.contains("Assistant spoken reply with [密钥 GITHUB_TOKEN]"));
    assert!(!summary.contains("FAILED_CLI_TRACE"));
    assert!(!summary.contains("SECOND_FAILED_TRACE"));
    assert!(!crate::chat_secrets::contains(title.as_bytes()));
    assert!(!crate::chat_secrets::contains(summary.as_bytes()));

    let leaked_needles = [
        "1111111111abcdef",
        "2222222222abcdef",
        "3333333333abcdef",
        "4444444444abcdef",
        "5555555555abcdef",
        "FAILED_CLI_TRACE",
        "SECOND_FAILED_TRACE",
    ];
    for needle in leaked_needles {
        assert!(!title.contains(needle), "title leaked {needle}: {title}");
        assert!(
            !summary.contains(needle),
            "summary leaked {needle}: {summary}"
        );
    }

    {
        let c = a.db.lock().unwrap();
        let (seeded_task_id, seeded_prompt, seeded_payload): (String, String, String) = c
            .query_row(
                "SELECT t.id, t.prompt, bm.payload
                 FROM thread_tasks tt
                 JOIN tasks t ON t.id = tt.task_id
                 JOIN bot_messages bm ON bm.task_id = t.id
                 WHERE tt.thread_id = ?1",
                [&new_thread],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        let stored_meta_title: String = c
            .query_row(
                "SELECT title FROM thread_meta WHERE thread_id = ?1",
                [&new_thread],
                |r| r.get(0),
            )
            .unwrap();
        let stored_events: Vec<String> = c
            .prepare("SELECT data FROM events WHERE task_id = ?1")
            .unwrap()
            .query_map([&seeded_task_id], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let stored_entries: Vec<String> = c
            .prepare("SELECT COALESCE(content, '') FROM bot_chat_entries WHERE task_id = ?1")
            .unwrap()
            .query_map([&seeded_task_id], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let stored_fts: Vec<String> = c
            .prepare(
                "SELECT fts.tokens
                 FROM chat_search_fts fts
                 JOIN bot_chat_entries ce ON ce.id = fts.rowid
                 WHERE ce.task_id = ?1",
            )
            .unwrap()
            .query_map([&seeded_task_id], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();

        for blob in [
            seeded_prompt.as_str(),
            seeded_payload.as_str(),
            stored_meta_title.as_str(),
        ]
        .into_iter()
        .chain(stored_events.iter().map(String::as_str))
        .chain(stored_entries.iter().map(String::as_str))
        .chain(stored_fts.iter().map(String::as_str))
        {
            assert!(
                !crate::chat_secrets::contains(blob.as_bytes()),
                "DB artifact contained secret: {blob}"
            );
            for needle in leaked_needles {
                assert!(
                    !blob.contains(needle),
                    "DB artifact leaked {needle}: {blob}"
                );
            }
        }

        // Legacy custom thread_meta.title containing a secret must also be scrubbed on fork.
        c.execute(
            "INSERT INTO thread_meta(thread_id, title, pinned) VALUES('tab-sec', ?1, 0)",
            [format!("Legacy {meta_secret} title")],
        )
        .unwrap();
    }

    let Json(res_meta) = fork_thread(
        State(a.clone()),
        Path("b".into()),
        axum::http::HeaderMap::new(),
        Json(ForkThreadRequest {
            source_thread: Some("tab-sec".into()),
            up_to_task_id: "t1".into(),
            title: None,
        }),
    )
    .await
    .unwrap();
    let meta_fork_thread = res_meta["thread"].as_str().unwrap();
    let meta_fork_title = res_meta["title"].as_str().unwrap();
    assert!(!meta_fork_title.contains("6666666666abcdef"));
    assert!(meta_fork_title.contains("[密钥 ANTHROPIC_API_KEY]"));
    let c = a.db.lock().unwrap();
    let persisted_title: String = c
        .query_row(
            "SELECT title FROM thread_meta WHERE thread_id = ?1",
            [meta_fork_thread],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!persisted_title.contains("6666666666abcdef"));
}

#[tokio::test]
async fn fork_prefers_display_content_and_never_leaks_hidden_forgotten_notice_or_queued_turns() {
    let (a, _dir) = crate::tests::with_bot();
    {
        let c = a.db.lock().unwrap();
        for (id, ts, prompt, status) in [
            (
                "t-forgotten",
                "2026-05-01T08:00:00.000Z",
                "LEAK_FORGOTTEN",
                "completed",
            ),
            (
                "t-hidden",
                "2026-05-01T08:01:00.000Z",
                "LEAK_HIDDEN",
                "completed",
            ),
            (
                "t-notice",
                "2026-05-01T08:02:00.000Z",
                "LEAK_NOTICE",
                "completed",
            ),
            ("t-usage", "2026-05-01T08:03:00.000Z", "LEAK_USAGE", "usage"),
            (
                "t-queued",
                "2026-05-01T08:05:00.000Z",
                "LEAK_QUEUED",
                "queued",
            ),
            (
                "t-visible",
                "2026-05-01T08:06:00.000Z",
                "RAW_EXPANDED_TEMPLATE_BODY",
                "completed",
            ),
        ] {
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
                 VALUES(?1, 'b', ?2, ?3, ?1, ?4)",
                params![id, prompt, status, ts],
            )
            .unwrap();
            place(&c, "b", "tab-vis", id).unwrap();
        }
        c.execute(
            "INSERT INTO forgotten_turns(task_id, bot_id) VALUES('t-forgotten', 'b')",
            [],
        )
        .unwrap();
        for (id, payload, origin) in [
            ("t-forgotten", "{}", "user"),
            ("t-hidden", r#"{"hidden":true}"#, "user"),
            ("t-notice", "{}", "notice"),
            ("t-usage", "{}", "user"),
            ("t-queued", r#"{"queue":true}"#, "user"),
            ("t-visible", r#"{"display_content":"友好展示标题"}"#, "user"),
        ] {
            c.execute(
                "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
                 VALUES(?1, 'b', ?1, ?1, ?2, 'fresh', '', ?3)",
                params![id, payload, origin],
            )
            .unwrap();
        }
        crate::event(
            &c,
            "t-visible",
            "output",
            json!({ "type": "result", "subtype": "success", "is_error": false, "result": "Visible reply" }),
        )
        .unwrap();

        assert_eq!(
            effective_title(&c, "b", "tab-vis").unwrap(),
            ("友好展示标题".to_owned(), false)
        );

        // Insert an earlier orphan task (no bot_messages row) to verify fork's INNER JOIN excludes it too.
        c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
             VALUES('t-orphan', 'b', 'LEAK_ORPHAN', 'completed', 't-orphan', '2026-05-01T08:04:00.000Z')",
            [],
        )
        .unwrap();
        place(&c, "b", "tab-vis", "t-orphan").unwrap();

        // Main thread task with display_content
        c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
             VALUES('t-main-disp', 'b', 'RAW_MAIN_TEMPLATE', 'completed', 't-main-disp', '2026-05-01T08:10:00.000Z')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
             VALUES('bm-main-disp', 'b', 'rq-main-disp', 't-main-disp', '{\"display_content\":\"主对话展示名\"}', 'fresh', '', 'user')",
            [],
        )
        .unwrap();
    }

    // Hidden, notice, orphan (no bot_messages), and unclaimed queued turns cannot be fork anchors
    for blocked_id in ["t-hidden", "t-notice", "t-orphan", "t-queued"] {
        let err = fork_thread(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(ForkThreadRequest {
                source_thread: Some("tab-vis".into()),
                up_to_task_id: blocked_id.into(),
                title: None,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.0,
            StatusCode::NOT_FOUND,
            "should reject anchor {blocked_id}"
        );
    }

    let Json(res) = fork_thread(
        State(a.clone()),
        Path("b".into()),
        axum::http::HeaderMap::new(),
        Json(ForkThreadRequest {
            source_thread: Some("tab-vis".into()),
            up_to_task_id: "t-visible".into(),
            title: None,
        }),
    )
    .await
    .unwrap();

    let new_thread = res["thread"].as_str().unwrap();
    let title = res["title"].as_str().unwrap();
    let summary = res["summary"].as_str().unwrap();
    assert_eq!(res["included_turns"], 1);
    assert_eq!(title, "友好展示标题 (分支)");
    assert!(summary.contains("友好展示标题"));
    assert!(summary.contains("Visible reply"));
    let stored_title: String =
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT title FROM thread_meta WHERE thread_id = ?1",
                [new_thread],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(stored_title, "友好展示标题 (分支)");
    for forbidden in [
        "LEAK_FORGOTTEN",
        "LEAK_HIDDEN",
        "LEAK_NOTICE",
        "LEAK_USAGE",
        "LEAK_ORPHAN",
        "LEAK_QUEUED",
        "RAW_EXPANDED_TEMPLATE_BODY",
    ] {
        assert!(!title.contains(forbidden), "title leaked {forbidden}");
        assert!(!summary.contains(forbidden), "summary leaked {forbidden}");
        assert!(
            !stored_title.contains(forbidden),
            "stored_title leaked {forbidden}"
        );
    }

    // Main thread fork also prefers display_content over raw t.prompt
    let Json(main_res) = fork_thread(
        State(a),
        Path("b".into()),
        axum::http::HeaderMap::new(),
        Json(ForkThreadRequest {
            source_thread: None,
            up_to_task_id: "t-main-disp".into(),
            title: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(main_res["title"], "主对话展示名 (分支)");
    let main_summary = main_res["summary"].as_str().unwrap();
    assert!(main_summary.contains("主对话展示名"));
    assert!(!main_summary.contains("RAW_MAIN_TEMPLATE"));
}

#[test]
fn auto_and_fork_titles_stay_compact_clean_and_non_stacking() {
    // Strips markdown syntax, trailing punctuation, and stops at first sentence.
    assert_eq!(
        auto_title(Some("## 修复登录报错。顺便重构侧边栏".into())),
        "修复登录报错"
    );
    assert_eq!(
        auto_title(Some(
            "> - 查看 [GitHub 仓库](https://github.com/a/b) 状态？".into()
        )),
        "查看 GitHub 仓库…"
    );
    assert_eq!(
        auto_title(Some("```\ncode()\n```\n修复缓存泄漏".into())),
        "修复缓存泄漏"
    );
    // Display-width bounded (20 units ≈ 10 CJK or 20 ASCII).
    let cjk = auto_title(Some("你看得见github仓库吗这个问题太长了".into()));
    assert!(title_display_width(&cjk) <= AUTO_TITLE_MAX_UNITS, "{cjk}");
    assert!(cjk.ends_with('…'), "{cjk}");

    assert_eq!(format_fork_title("架构评审 (分支)"), "架构评审 (分支)");
    assert_eq!(
        format_fork_title("架构评审 (分支) (分支)"),
        "架构评审 (分支)"
    );
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

    #[test]
    fn auto_titles_always_respect_display_width_and_no_control_chars(
        raw in "(.|\n){0,120}",
    ) {
        let title = auto_title(Some(raw));
        proptest::prop_assert!(
            title_display_width(&title) <= AUTO_TITLE_MAX_UNITS,
            "auto_title too wide: {:?}",
            title
        );
        proptest::prop_assert!(!title.chars().any(char::is_control));
    }
}

#[tokio::test]
async fn compact_thread_enqueues_in_place_resets_session_and_falls_back_cleanly() {
    let (a, _dir) = crate::tests::with_bot();
    {
        let c = a.db.lock().unwrap();
        c.execute("UPDATE bots SET provider = 'claude' WHERE id = 'b'", [])
            .unwrap();
        c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at, updated_at) VALUES
             ('t1', 'b', 'PRE_COMPACT_SECRET_PROMPT_ONE', 'completed', 'k-t1', strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-2 minutes'), strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-2 minutes')),
             ('t2', 'b', 'Follow-up detail two', 'completed', 'k-t2', strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-1 minutes'), strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-1 minutes'))",
            [],
        )
        .unwrap();
        place(&c, "b", "tab-cmp", "t1").unwrap();
        place(&c, "b", "tab-cmp", "t2").unwrap();
        c.execute(
            "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
             VALUES ('m1', 'b', 'r1', 't1', '{}', 'fresh', '', 'user'),
                    ('m2', 'b', 'r2', 't2', '{}', 'native', '', 'user')",
            [],
        )
        .unwrap();
        crate::event(
            &c,
            "t1",
            "output",
            json!({"type": "result", "subtype": "success", "session_id": "sess-bloated-1", "result": "Reply 1 details"}),
        )
        .unwrap();
        crate::event(
            &c,
            "t2",
            "output",
            json!({"type": "result", "subtype": "success", "session_id": "sess-bloated-1", "result": "Reply 2 details"}),
        )
        .unwrap();
    }

    // 1. Trigger in-place compaction: stays in tab-cmp, creates no new thread, enqueues compact turn.
    let Json(res) = compact_thread(
        State(a.clone()),
        Path("b".into()),
        axum::http::HeaderMap::new(),
        Json(CompactThreadRequest {
            source_thread: Some("tab-cmp".into()),
        }),
    )
    .await
    .unwrap();
    assert_eq!(res["ok"], true);
    assert_eq!(res["in_place"], true);
    assert_eq!(res["thread_id"], "tab-cmp");
    let compact_id = res["task_id"].as_str().unwrap().to_owned();

    // 2. While compact turn is queued/running, another compact request gets 409 CONFLICT.
    let busy = compact_thread(
        State(a.clone()),
        Path("b".into()),
        axum::http::HeaderMap::new(),
        Json(CompactThreadRequest {
            source_thread: Some("tab-cmp".into()),
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(busy.0, StatusCode::CONFLICT);

    {
        let c = a.db.lock().unwrap();
        assert!(super::messages::turn_compact_mode(&c, &compact_id));
        let thread_count: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM bot_threads WHERE bot_id = 'b'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            thread_count, 1,
            "in-place compact must not create a new thread"
        );

        // The compact turn itself resumes the active bloated session so the model reads full context.
        let compact_plan =
            super::execution::plan_start(&c, "b", &compact_id, Some("claude"), None, None).unwrap();
        assert_eq!(
            compact_plan.resume_id.as_deref(),
            Some("sess-bloated-1"),
            "compact turn should resume existing session to summarize full context"
        );

        // Simulate the model finishing compaction with a concise summary.
        crate::event(
            &c,
            &compact_id,
            "output",
            json!({
                "type": "result",
                "subtype": "success",
                "session_id": "sess-bloated-1",
                "result": "## 摘要\n- 关键结论 COMPACT_SUMMARY_ALPHA"
            }),
        )
        .unwrap();
        c.execute(
            "UPDATE tasks SET status = 'completed' WHERE id = ?1",
            [&compact_id],
        )
        .unwrap();
    }

    // 3. Compacting immediately again with no new turns since compaction is rejected (400).
    let nothing_new = compact_thread(
        State(a.clone()),
        Path("b".into()),
        axum::http::HeaderMap::new(),
        Json(CompactThreadRequest {
            source_thread: Some("tab-cmp".into()),
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(nothing_new.0, StatusCode::BAD_REQUEST);

    // 4. Next user turn in the SAME thread starts a fresh session (resume_id = None)
    //    and receives ONLY the compact summary (never leaking pre-compaction prompts).
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
             VALUES('t3', 'b', 'Post-compact question three', 'queued', 'k-t3', strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '+1 minutes'))",
            [],
        )
        .unwrap();
        place(&c, "b", "tab-cmp", "t3").unwrap();
        c.execute(
            "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
             VALUES ('m3', 'b', 'r3', 't3', '{}', 'queued', '', 'user')",
            [],
        )
        .unwrap();

        let next_plan =
            super::execution::plan_start(&c, "b", "t3", Some("claude"), None, None).unwrap();
        assert_eq!(
            next_plan.resume_id, None,
            "turn after compaction must start a fresh engine session"
        );
        let fed = crate::bot_workbench::handoff(&c, "b", "t3")
            .unwrap()
            .expect("turn after compaction must receive compact summary");
        assert!(
            fed.contains("COMPACT_SUMMARY_ALPHA"),
            "must carry compact summary forward: {fed}"
        );
        assert!(
            !fed.contains("PRE_COMPACT_SECRET_PROMPT_ONE"),
            "must NOT leak pre-compaction turns: {fed}"
        );

        // Complete t3 so we can test a second compaction with automatic fallback summary.
        c.execute("UPDATE tasks SET status = 'completed' WHERE id = 't3'", [])
            .unwrap();
        crate::event(
            &c,
            "t3",
            "output",
            json!({"type": "result", "subtype": "success", "result": "Post-compact reply three"}),
        )
        .unwrap();
    }

    // 5. Second compaction fails -> fallback_compact_summary builds deterministic summary
    //    carrying prior compact summary + t3, still without leaking t1.
    let Json(res2) = compact_thread(
        State(a.clone()),
        Path("b".into()),
        axum::http::HeaderMap::new(),
        Json(CompactThreadRequest {
            source_thread: Some("tab-cmp".into()),
        }),
    )
    .await
    .unwrap();
    let compact_id_2 = res2["task_id"].as_str().unwrap().to_owned();
    {
        let c = a.db.lock().unwrap();
        assert!(fallback_compact_summary(&c, &compact_id_2).unwrap());
        let fb_text = super::last_reply(&c, &compact_id_2, "claude")
            .unwrap()
            .expect("fallback summary output event");
        assert!(
            fb_text.contains("COMPACT_SUMMARY_ALPHA"),
            "fallback must preserve prior compact summary: {fb_text}"
        );
        assert!(
            fb_text.contains("Post-compact question three"),
            "fallback must include post-compact turn: {fb_text}"
        );
        assert!(
            !fb_text.contains("PRE_COMPACT_SECRET_PROMPT_ONE"),
            "fallback must not reach past prior compact boundary: {fb_text}"
        );
        let payload: String = c
            .query_row(
                "SELECT payload FROM bot_messages WHERE task_id = ?1",
                [&compact_id_2],
                |r| r.get(0),
            )
            .unwrap();
        let parsed: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(parsed["fallback"], true);
    }
}
