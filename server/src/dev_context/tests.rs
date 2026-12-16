use super::*;

#[tokio::test]
async fn trace_links_reused_tool_ids_to_the_right_attempt_without_counting_terminal_totals() {
    let dir = tempfile::tempdir().unwrap();
    let a = test_app(dir.path());
    {
        let c = a.db();
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b1','read','completed','key')",[]).unwrap();
        let emit = |kind: &str, data: Value| crate::event(&c, "t", kind, data).unwrap();
        emit(
            "running",
            json!({"model":"offline-fixture","vendor":"ollama"}),
        );
        for failed in [true, false] {
            if !failed {
                emit(
                    "fallback",
                    json!({"model":"unpriced-fixture","vendor":"cloud"}),
                );
            }
            emit(
                "output",
                json!({"type":"assistant","runtime":{"duration_ms":12.5,"retries":if failed {1} else {0},
                "usage":{"input_tokens":10,"output_tokens":2,"unrelated":"private"}},
                "message":{"content":[{"type":"tool_use","name":"task_plan","input":{"steps":[{"text":"read","status":"in_progress"}]}},
                {"type":"tool_use","id":"same","name":"read_file","input":{"path":"a"}}]}}),
            );
            emit(
                "output",
                json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"same","is_error":failed,
                "content":if failed {"unreadable"}else{"ok"},"duration_ms":if failed {1} else {3}}]}}),
            );
        }
        emit(
            "output",
            json!({"type":"result","usage":{"input_tokens":20,"output_tokens":4}}),
        );
    }
    let trace = turn_steps(
        State(a.clone()),
        Path(("b1".into(), "t".into())),
        HeaderMap::new(),
    )
    .await
    .unwrap()
    .0;
    let calls = trace["model_calls"].as_array().unwrap();
    let steps = trace["steps"].as_array().unwrap();
    assert_eq!((calls.len(), steps.len()), (2, 2));
    for i in 0..2 {
        assert_eq!(steps[i]["model_call_id"], calls[i]["id"]);
        assert_eq!(steps[i]["kind"], "read");
        assert_eq!(calls[i]["usage"]["tokens"], 12);
        assert_eq!(steps[i]["duration_ms"].as_f64(), Some([1., 3.][i]));
    }
    assert_eq!(calls[0]["retries"], 1);
    assert_eq!(calls[0]["usage"]["cost"], 0.0);
    assert!(calls[1]["usage"]["cost"].is_null());
    assert_eq!(steps[0]["status"], "failed");
    assert_eq!(steps[1]["status"], "done");
    assert_eq!(trace["plan"]["next_index"], 0);
    assert!(!trace.to_string().contains("private"));
    a.db()
        .execute(
            "INSERT INTO forgotten_turns(task_id,bot_id) VALUES('t','b1')",
            [],
        )
        .unwrap();
    assert!(
        turn_steps(State(a), Path(("b1".into(), "t".into())), HeaderMap::new())
            .await
            .is_err()
    );
}

fn test_app(project: &FsPath) -> App {
    let c = Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b1','Dev Bot','claude',?1)",
        [project.to_str().unwrap()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b1',?1)",
        [project.to_str().unwrap()],
    )
    .unwrap();
    crate::app(c)
}

#[tokio::test]
async fn skills_lists_markdown_parses_frontmatter_skips_symlinks_and_hides_market_bots() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let outside = tempfile::tempdir().unwrap();
    let skills_dir = dir.path().join("skills");
    std::fs::create_dir(&skills_dir).unwrap();

    std::fs::write(
        skills_dir.join("deploy.md"),
        "---\nname: deploy\ndescription: \"Deploy service to staging safely\"\n---\n# Deploy Playbook\nRun scripts/deploy.sh\n",
    )
    .unwrap();
    std::fs::write(
        skills_dir.join("lint.md"),
        "# Run Linter\nCheck formatting and clippy warnings before opening a PR.\n",
    )
    .unwrap();
    std::fs::write(
        skills_dir.join("plain.md"),
        "Just a body line without heading.\n",
    )
    .unwrap();
    std::fs::write(skills_dir.join("notes.txt"), "not markdown").unwrap();
    std::fs::write(skills_dir.join(".hidden.md"), "# Secret").unwrap();
    #[cfg(unix)]
    {
        std::fs::write(outside.path().join("leak.md"), "# Outside Leak\nsecret").unwrap();
        std::os::unix::fs::symlink(outside.path().join("leak.md"), skills_dir.join("leak.md"))
            .unwrap();
    }

    let a = test_app(dir.path());
    let res = skills(State(a.clone()), Path("b1".into()), HeaderMap::new())
        .await
        .unwrap()
        .0;
    let list = res["skills"].as_array().unwrap();
    assert_eq!(list.len(), 3, "got {list:?}");

    assert_eq!(list[0]["name"], "deploy");
    assert_eq!(list[0]["file"], "skills/deploy.md");
    assert_eq!(list[0]["title"], "Deploy Playbook");
    assert_eq!(list[0]["summary"], "Deploy service to staging safely");

    assert_eq!(list[1]["name"], "lint");
    assert_eq!(list[1]["title"], "Run Linter");
    assert_eq!(
        list[1]["summary"],
        "Check formatting and clippy warnings before opening a PR."
    );

    assert_eq!(list[2]["name"], "plain");
    assert_eq!(list[2]["title"], "plain");
    assert_eq!(list[2]["summary"], "Just a body line without heading.");

    // Bought/rented market bot returns empty skills cleanly.
    a.db.lock()
        .unwrap()
        .execute(
            "INSERT INTO market_bots(bot_id,listing_id,version,files) VALUES('b1','listing-1','1.0','[]')",
            [],
        )
        .unwrap();
    let hidden_res = skills(State(a.clone()), Path("b1".into()), HeaderMap::new())
        .await
        .unwrap()
        .0;
    assert_eq!(hidden_res["skills"], json!([]));

    // Special bot (cat) also returns empty skills cleanly.
    {
        let c = a.db.lock().unwrap();
        c.execute("DELETE FROM market_bots WHERE bot_id='b1'", [])
            .unwrap();
        crate::settings::set(&c, "cat_bot", "b1").unwrap();
    }
    let cat_res = skills(State(a), Path("b1".into()), HeaderMap::new())
        .await
        .unwrap()
        .0;
    assert_eq!(cat_res["skills"], json!([]));
}

#[tokio::test]
async fn dev_context_reports_context_meter_from_usage_and_char_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let a = test_app(dir.path());
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bot_metadata(bot_id, model) VALUES('b1', 'claude-sonnet-4-6')
             ON CONFLICT(bot_id) DO UPDATE SET model = excluded.model",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_threads(id, bot_id) VALUES('th-usage', 'b1'), ('th-est', 'b1')",
            [],
        )
        .unwrap();
        // Thread with real usage event
        c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
             VALUES('tu1', 'b1', 'inspect code', 'completed', 'tu1')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO thread_tasks(task_id, thread_id) VALUES('tu1', 'th-usage')",
            [],
        )
        .unwrap();
        crate::event(
            &c,
            "tu1",
            "running",
            json!({ "provider": "claude", "model": "claude-sonnet-4-6" }),
        )
        .unwrap();
        crate::event(
            &c,
            "tu1",
            "output",
            json!({
                "type": "result",
                "result": "done",
                "usage": {
                    "input_tokens": 2000,
                    "cache_read_input_tokens": 10000,
                    "cache_creation_input_tokens": 400,
                    "output_tokens": 500
                }
            }),
        )
        .unwrap();

        // Thread with no usage event -> rough char / 3 fallback
        let long_prompt = "a".repeat(300);
        c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
             VALUES('te1', 'b1', ?1, 'completed', 'te1')",
            [&long_prompt],
        )
        .unwrap();
        c.execute(
            "INSERT INTO thread_tasks(task_id, thread_id) VALUES('te1', 'th-est')",
            [],
        )
        .unwrap();
        crate::event(
            &c,
            "te1",
            "output",
            json!({ "type": "result", "result": "b".repeat(600) }),
        )
        .unwrap();
    }

    let res_usage = dev_context(
        State(a.clone()),
        Path("b1".into()),
        Query(ThreadQuery {
            thread: "th-usage".into(),
        }),
        HeaderMap::new(),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(res_usage["context"]["used_tokens"], 12_400);
    assert_eq!(res_usage["context"]["max_tokens"], 200_000);
    assert_eq!(res_usage["context"]["pct"], 6);
    assert_eq!(res_usage["context"]["turns"], 1);
    assert_eq!(res_usage["context"]["model"], "claude-sonnet-4-6");
    assert_eq!(res_usage["context"]["continuation"], true);

    let res_est = dev_context(
        State(a),
        Path("b1".into()),
        Query(ThreadQuery {
            thread: "th-est".into(),
        }),
        HeaderMap::new(),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(res_est["context"]["used_tokens"], 300);
    assert_eq!(res_est["context"]["max_tokens"], 200_000);
    assert_eq!(res_est["context"]["turns"], 1);
    assert_eq!(res_est["context"]["continuation"], true);
}

#[tokio::test]
async fn dev_overview_personal_mode_sorts_by_status_and_excludes_special_or_rooms() {
    let dir = tempfile::tempdir().unwrap();
    let a = test_app(dir.path());
    let future = crate::time_util::now() + 3600;
    {
        let c = a.db.lock().unwrap();
        c.execute_batch(&format!(
            "INSERT INTO bots(id,name,provider,project,created_at) VALUES
                ('b-run','Runner','claude','/tmp','2026-12-07T01:00:00Z'),
                ('b-wait','Waiter','claude','/tmp','2026-12-07T01:00:00Z'),
                ('b-fail','Failer','claude','/tmp','2026-12-07T01:00:00Z'),
                ('b-room','Room','{}','/tmp','2026-12-07T01:00:00Z');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key,updated_at) VALUES
                ('t-run','b-run','build','running','t-run','2026-12-07T02:00:00Z'),
                ('t-wait','b-wait','deploy','completed','t-wait','2026-12-07T03:00:00Z'),
                ('t-fail','b-fail','test','failed','t-fail','2026-12-07T04:00:00Z');
             INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
             VALUES('act1','b-wait','t-wait','github','{{}}','h1','pending',{future});",
            crate::rooms::PROVIDER
        ))
        .unwrap();
        crate::bot_pulls::record(&c, "b-run", "acme/app", 7, "", None, Some("feat/pr7")).unwrap();
        // A PR whose chat has nothing running is not one it is working on.
        crate::bot_pulls::record(&c, "b-run", "acme/app", 8, "th-idle", None, None).unwrap();
        c.execute(
            "UPDATE bot_tracked_pulls SET updated_at = '2026-12-07T00:00:00Z' WHERE number = 8",
            [],
        )
        .unwrap();
    }

    let res = dev_overview(State(a), HeaderMap::new()).await.unwrap().0;
    let bots = res["bots"].as_array().unwrap();
    let ids: Vec<&str> = bots.iter().map(|b| b["bot_id"].as_str().unwrap()).collect();
    // Order: running -> waiting_approval -> failed -> idle (b1 from test_app); room excluded
    assert_eq!(ids, vec!["b-run", "b-wait", "b-fail", "b1"]);
    assert_eq!(bots[0]["status"], "running");
    assert_eq!(bots[0]["pr"]["number"], 7);
    assert_eq!(bots[0]["pr"]["url"], "https://github.com/acme/app/pull/7");
    assert_eq!(bots[0]["branch"], "feat/pr7");
    let working: Vec<&Value> = bots[0]["prs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p["number"])
        .collect();
    assert_eq!(working, [7]);
    assert_eq!(bots[3]["prs"], json!([]));
    assert_eq!(bots[1]["status"], "waiting_approval");
    assert_eq!(bots[1]["pending_approvals"], 1);
    assert_eq!(bots[2]["status"], "failed");
    assert_eq!(bots[3]["status"], "idle");
    assert_eq!(res["summary"]["running"], 1);
    assert_eq!(res["summary"]["waiting_approval"], 1);
    assert_eq!(res["summary"]["failed"], 1);
    assert_eq!(res["summary"]["idle"], 1);
    assert_eq!(res["summary"]["tracked_prs"], 2);
}

#[tokio::test]
async fn dev_context_resets_turns_and_drops_used_tokens_after_in_place_compaction() {
    let dir = tempfile::tempdir().unwrap();
    let a = test_app(dir.path());
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
             VALUES('t-old', 'b1', 'Huge conversation before compact', 'completed', 'k-old', '2026-12-08T10:00:00.000Z')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
             VALUES('m-old', 'b1', 'r-old', 't-old', '{}', 'fresh', '', 'user')",
            [],
        )
        .unwrap();
        crate::event(
            &c,
            "t-old",
            "output",
            json!({
                "type": "result",
                "subtype": "success",
                "result": "Old long reply",
                "usage": {
                    "input_tokens": 10000,
                    "cache_read_input_tokens": 150000
                }
            }),
        )
        .unwrap();
    }

    let before = dev_context(
        State(a.clone()),
        Path("b1".into()),
        Query(ThreadQuery {
            thread: String::new(),
        }),
        HeaderMap::new(),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(before["context"]["used_tokens"], 160000);
    assert_eq!(before["context"]["turns"], 1);
    assert_eq!(before["context"]["continuation"], true);

    // Completed in-place compact turn carrying its own huge usage from the old session,
    // plus a concise summary. dev_context MUST ignore the compact turn's usage and reset!
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
             VALUES('t-cmp', 'b1', 'compact prompt', 'completed', 'k-cmp', '2026-12-08T10:01:00.000Z')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
             VALUES('m-cmp', 'b1', 'r-cmp', 't-cmp', '{}', 'resumed', '', 'compact')",
            [],
        )
        .unwrap();
        crate::event(
            &c,
            "t-cmp",
            "output",
            json!({
                "type": "result",
                "subtype": "success",
                "result": "## 摘要\n- 只需要记住这一小段上下文摘要。",
                "usage": {
                    "input_tokens": 15000,
                    "cache_read_input_tokens": 150000
                }
            }),
        )
        .unwrap();
    }

    let after_compact = dev_context(
        State(a.clone()),
        Path("b1".into()),
        Query(ThreadQuery {
            thread: String::new(),
        }),
        HeaderMap::new(),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(after_compact["context"]["turns"], 0);
    assert_eq!(after_compact["context"]["continuation"], true);
    let compact_tokens = after_compact["context"]["used_tokens"].as_u64().unwrap();
    assert!(
        compact_tokens > 0 && compact_tokens < 1000,
        "used_tokens must drop to compact summary estimate, got {compact_tokens}"
    );

    // Next post-compact turn reports its fresh, low session usage.
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
             VALUES('t-next', 'b1', 'Continue after compact', 'completed', 'k-next', '2026-12-08T10:02:00.000Z')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
             VALUES('m-next', 'b1', 'r-next', 't-next', '{}', 'fresh', '', 'user')",
            [],
        )
        .unwrap();
        crate::event(
            &c,
            "t-next",
            "output",
            json!({
                "type": "result",
                "subtype": "success",
                "result": "Fresh low-context answer",
                "usage": {
                    "input_tokens": 2400
                }
            }),
        )
        .unwrap();
    }

    let after_next = dev_context(
        State(a),
        Path("b1".into()),
        Query(ThreadQuery {
            thread: String::new(),
        }),
        HeaderMap::new(),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(after_next["context"]["turns"], 1);
    assert_eq!(after_next["context"]["used_tokens"], 2400);
    assert_eq!(
        after_next["context"]["last_compacted_at"],
        "2026-12-08T10:01:00.000Z"
    );
}

#[tokio::test]
async fn dev_context_reports_real_breakdown_items_and_reconciles_totals() {
    let dir = tempfile::tempdir().unwrap();
    let a = test_app(dir.path());
    let workspace = dir.path().join("bot-ws");
    std::fs::create_dir_all(workspace.join("skills")).unwrap();
    std::fs::write(
        workspace.join("AGENTS.md"),
        "# Persona\nYou are a focused systems engineer.\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("MEMORY.md"),
        "# Memory\nUser prefers concise Chinese replies and Rust.\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("skills/deploy.md"),
        "# Deploy Guide\nRun clippy and tests before shipping.\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("skills/disabled_one.md"),
        "# Disabled Skill\nShould not appear.\n",
    )
    .unwrap();

    {
        let c = a.db.lock().unwrap();
        c.execute(
            "UPDATE bots SET project = ?1 WHERE id = 'b1'",
            [workspace.to_string_lossy().as_ref()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_metadata(bot_id, model) VALUES('b1', 'claude-sonnet-4-6')
             ON CONFLICT(bot_id) DO UPDATE SET model = excluded.model",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO shared_skills(name, content, enabled) VALUES('code-review', '# Review\nCheck edge cases.', 1)",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_disabled_skills(bot_id, skill) VALUES('b1', 'disabled_one')",
            [],
        )
        .unwrap();
        crate::memory::set_shared(&c, "- 用户常驻东京", "owner").unwrap();
        c.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
             VALUES('t-bd', 'b1', 'Review architecture', 'completed', 'k-bd')",
            [],
        )
        .unwrap();
        crate::event(
            &c,
            "t-bd",
            "output",
            json!({
                "type": "result",
                "result": "Looks solid",
                "usage": {
                    "input_tokens": 20_000,
                    "cache_read_input_tokens": 100_000
                }
            }),
        )
        .unwrap();
    }

    let res = dev_context(
        State(a),
        Path("b1".into()),
        Query(ThreadQuery {
            thread: String::new(),
        }),
        HeaderMap::new(),
    )
    .await
    .unwrap()
    .0;

    let ctx = &res["context"];
    assert_eq!(ctx["used_tokens"], 120_000);
    assert_eq!(ctx["max_tokens"], 200_000);
    assert_eq!(ctx["free_tokens"], 80_000);
    assert!(ctx.get("last_compacted_at").is_none());

    let breakdown = ctx["breakdown"].as_array().expect("breakdown array");
    let sum: u64 = breakdown.iter().filter_map(|c| c["tokens"].as_u64()).sum();
    assert_eq!(
        sum, 120_000,
        "breakdown category tokens must sum exactly to used_tokens"
    );

    let find = |key: &str| {
        breakdown
            .iter()
            .find(|c| c["key"] == key)
            .unwrap_or_else(|| panic!("missing breakdown category {key}"))
    };
    assert!(find("messages")["tokens"].as_u64().unwrap() > 100_000);
    assert!(find("system_tools")["items"].as_array().unwrap().len() >= 5);

    let prompt_names: Vec<&str> = find("system_prompt")["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["name"].as_str())
        .collect();
    assert!(prompt_names.contains(&"AGENTS.md"));
    assert!(prompt_names.contains(&"Genmubot 运行指令"));

    let memory_names: Vec<&str> = find("memory")["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["name"].as_str())
        .collect();
    assert!(memory_names.contains(&"MEMORY.md"));
    assert!(memory_names.contains(&"共享记忆"));

    let skill_names: Vec<&str> = find("skills")["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["name"].as_str())
        .collect();
    assert!(skill_names.contains(&"Deploy Guide"));
    assert!(skill_names.contains(&"code-review"));
    assert!(!skill_names.contains(&"Disabled Skill"));
}

struct TraceCounter {
    count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    handle: *mut rusqlite::ffi::sqlite3,
}

impl TraceCounter {
    fn install(c: &Connection) -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        unsafe extern "C" fn on_trace(
            kind: std::ffi::c_uint,
            ctx: *mut std::ffi::c_void,
            _p: *mut std::ffi::c_void,
            _x: *mut std::ffi::c_void,
        ) -> std::ffi::c_int {
            if kind == rusqlite::ffi::SQLITE_TRACE_STMT {
                let count = unsafe { &*(ctx as *const AtomicUsize) };
                count.fetch_add(1, Ordering::Relaxed);
            }
            0
        }
        let count = std::sync::Arc::new(AtomicUsize::new(0));
        let handle = unsafe { c.handle() };
        unsafe {
            rusqlite::ffi::sqlite3_trace_v2(
                handle,
                rusqlite::ffi::SQLITE_TRACE_STMT,
                Some(on_trace),
                std::sync::Arc::as_ptr(&count) as *mut std::ffi::c_void,
            );
        }
        Self { count, handle }
    }

    fn get(&self) -> usize {
        self.count.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl Drop for TraceCounter {
    fn drop(&mut self) {
        unsafe {
            rusqlite::ffi::sqlite3_trace_v2(self.handle, 0, None, std::ptr::null_mut());
        }
    }
}

#[tokio::test]
async fn dev_overview_and_thread_context_fallback_execute_batched_queries() {
    let dir = tempfile::tempdir().unwrap();
    let a = test_app(dir.path());
    {
        let mut c = a.db();
        let tx = c.transaction().unwrap();
        for b in 0..50 {
            let bot_id = format!("bot-{b:02}");
            tx.execute(
                "INSERT INTO bots(id, name, provider, project) VALUES(?1, ?2, 'codex', ?3)",
                params![bot_id, format!("Bot {b}"), dir.path().to_str().unwrap()],
            )
            .unwrap();
            for t in 0..100 {
                let task_id = format!("task-{b:02}-{t:03}");
                tx.execute(
                    "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
                     VALUES(?1, ?2, 'work', 'completed', ?1)",
                    params![task_id, bot_id],
                )
                .unwrap();
            }
        }
        // Give b1 1 completed task first, then 99 more, to prove dev_context statement count is O(1).
        tx.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
             VALUES('b1-task-000', 'b1', 'question prompt', 'completed', 'b1-task-000')",
            [],
        )
        .unwrap();
        crate::event(
            &tx,
            "b1-task-000",
            "output",
            json!({
                "type": "item.completed",
                "item": {
                    "type": "agent_message",
                    "text": "batched reply text"
                }
            }),
        )
        .unwrap();
        tx.commit().unwrap();
    }

    let trace_overview = {
        let c = a.db();
        TraceCounter::install(&c)
    };
    let Json(overview) = dev_overview(State(a.clone()), HeaderMap::new())
        .await
        .unwrap();
    let overview_stmts = trace_overview.get();
    drop(trace_overview);
    assert_eq!(overview["bots"].as_array().unwrap().len(), 51);
    assert!(
        overview_stmts <= 15,
        "dev_overview should use constant batched queries, got {overview_stmts}"
    );

    let trace_ctx_1 = {
        let c = a.db();
        TraceCounter::install(&c)
    };
    let Json(ctx_1) = dev_context(
        State(a.clone()),
        Path("b1".into()),
        Query(ThreadQuery {
            thread: String::new(),
        }),
        HeaderMap::new(),
    )
    .await
    .unwrap();
    let ctx_stmts_1 = trace_ctx_1.get();
    drop(trace_ctx_1);
    let tokens_1 = ctx_1["context"]["used_tokens"].as_u64().unwrap();
    assert!(tokens_1 > 0);

    {
        let mut c = a.db();
        let tx = c.transaction().unwrap();
        for t in 1..100 {
            let task_id = format!("b1-task-{t:03}");
            tx.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
                 VALUES(?1, 'b1', 'question prompt', 'completed', ?1)",
                params![task_id],
            )
            .unwrap();
            crate::event(
                &tx,
                &task_id,
                "output",
                json!({
                    "type": "item.completed",
                    "item": {
                        "type": "agent_message",
                        "text": "batched reply text"
                    }
                }),
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }

    let trace_ctx_100 = {
        let c = a.db();
        TraceCounter::install(&c)
    };
    let Json(ctx_100) = dev_context(
        State(a),
        Path("b1".into()),
        Query(ThreadQuery {
            thread: String::new(),
        }),
        HeaderMap::new(),
    )
    .await
    .unwrap();
    let ctx_stmts_100 = trace_ctx_100.get();
    drop(trace_ctx_100);
    let tokens_100 = ctx_100["context"]["used_tokens"].as_u64().unwrap();
    assert!(tokens_100 > tokens_1 * 50);
    assert_eq!(
        ctx_stmts_100, ctx_stmts_1,
        "dev_context fallback should execute O(1) batched queries regardless of task count"
    );
    assert!(
        ctx_stmts_100 <= 55,
        "dev_context fallback should stay bounded, got {ctx_stmts_100}"
    );
}
