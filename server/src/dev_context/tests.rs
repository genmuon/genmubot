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
async fn skills_lists_markdown_parses_frontmatter_skips_symlinks_and_hides_special_bots() {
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

    // Special bot (cat) returns empty skills cleanly.
    {
        let c = a.db.lock().unwrap();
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

        // Thread with no usage event -> text estimate fallback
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
    // 300 ASCII characters in the prompt and 600 in the reply, at about four per token.
    assert_eq!(res_est["context"]["used_tokens"], 225);
    assert_eq!(res_est["context"]["max_tokens"], 200_000);
    assert_eq!(res_est["context"]["turns"], 1);
}

/// One task in `thread` with these events, in order.
fn context_turn(c: &Connection, thread: &str, task: &str, events: &[(&str, Value)]) {
    c.execute(
        "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
         VALUES(?1, 'b1', 'work', 'completed', ?1)",
        [task],
    )
    .unwrap();
    c.execute(
        "INSERT OR IGNORE INTO bot_threads(id, bot_id) VALUES(?1, 'b1')",
        [thread],
    )
    .unwrap();
    c.execute(
        "INSERT INTO thread_tasks(task_id, thread_id) VALUES(?1, ?2)",
        [task, thread],
    )
    .unwrap();
    for (kind, data) in events {
        crate::event(c, task, kind, data.clone()).unwrap();
    }
}

async fn thread_context(a: &App, thread: &str) -> Value {
    let res = dev_context(
        State(a.clone()),
        Path("b1".into()),
        Query(ThreadQuery {
            thread: thread.into(),
        }),
        HeaderMap::new(),
    )
    .await
    .unwrap()
    .0;
    res["context"].clone()
}

#[tokio::test]
async fn context_meter_leaves_out_messages_still_waiting_to_be_sent() {
    let dir = tempfile::tempdir().unwrap();
    let a = test_app(dir.path());
    {
        let c = a.db.lock().unwrap();
        context_turn(&c, "th", "done", &[]);
        for (task, payload) in [("next", "{}"), ("held", r#"{"queue":true}"#)] {
            context_turn(&c, "th", task, &[]);
            c.execute("UPDATE tasks SET status='queued' WHERE id=?1", [task])
                .unwrap();
            c.execute(
                "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
                 VALUES(?1, 'b1', ?1, ?1, ?2, 'fresh', '', 'user')",
                [task, payload],
            )
            .unwrap();
        }
    }
    let context = thread_context(&a, "th").await;
    assert_eq!(context["turns"], 2);
    // One token for each four-letter prompt that counts.
    assert_eq!(context["used_tokens"], 2);
}

#[tokio::test]
async fn context_meter_reads_the_last_main_call_not_the_turn_sum() {
    let dir = tempfile::tempdir().unwrap();
    let a = test_app(dir.path());
    let claude_call = |parent: Value, input: u64, read: u64| {
        json!({"type": "assistant", "parent_tool_use_id": parent, "message": {
            "content": [{"type": "text", "text": "step"}],
            "usage": {"input_tokens": input, "cache_read_input_tokens": read,
                      "cache_creation_input_tokens": 2_000, "output_tokens": 300}}})
    };
    let built_in_call = |input: u64, read: u64| {
        json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "step"}]},
            "runtime": {"duration_ms": 9.0, "retries": 0, "usage": {"input_tokens": input,
                "cache_read_input_tokens": read, "cache_creation_input_tokens": 0,
                "output_tokens": 300, "api_bridge": true}}})
    };
    let result = |usage: Value| json!({"type": "result", "subtype": "success", "result": "done", "usage": usage});
    {
        let c = a.db();
        // Two main-thread calls of 30k and 40k, then a sub-agent's 150k call. The result sums
        // the main calls, as Claude Code does.
        context_turn(
            &c,
            "th-claude",
            "tc",
            &[
                ("output", claude_call(Value::Null, 2_000, 26_000)),
                ("output", claude_call(Value::Null, 2_000, 36_000)),
                ("output", claude_call(json!("toolu_1"), 148_000, 0)),
                (
                    "output",
                    result(
                        json!({"input_tokens": 4_000, "cache_read_input_tokens": 62_000,
                        "cache_creation_input_tokens": 4_000, "output_tokens": 600}),
                    ),
                ),
            ],
        );
        // The Codex bridge sums the turn's input and keeps the last main-thread call apart.
        context_turn(
            &c,
            "th-codex",
            "tx",
            &[(
                "output",
                json!({"type": "turn.completed", "usage": {"input_tokens": 250,
                    "cached_input_tokens": 180, "output_tokens": 12, "context_tokens": 120}}),
            )],
        );
        // The built-in runners put each call's usage on its assistant event.
        context_turn(
            &c,
            "th-api",
            "ta",
            &[
                ("output", built_in_call(2_000, 8_000)),
                ("output", built_in_call(1_000, 11_000)),
                (
                    "output",
                    result(
                        json!({"input_tokens": 3_000, "cache_read_input_tokens": 19_000,
                        "cache_creation_input_tokens": 0, "output_tokens": 600, "api_bridge": true}),
                    ),
                ),
            ],
        );
        // A newer turn on an engine without per-call usage reads its own result.
        context_turn(
            &c,
            "th-switch",
            "ts1",
            &[
                ("output", claude_call(Value::Null, 2_000, 36_000)),
                ("output", result(json!({"input_tokens": 40_000}))),
            ],
        );
        context_turn(
            &c,
            "th-switch",
            "ts2",
            &[
                (
                    "output",
                    json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "done"}]}}),
                ),
                ("output", result(json!({"input_tokens": 9_000}))),
            ],
        );
        // So does a backup engine that took over the turn.
        context_turn(
            &c,
            "th-takeover",
            "tf",
            &[
                ("output", claude_call(Value::Null, 2_000, 36_000)),
                ("fallback", json!({"provider": "cursor", "model": "auto"})),
                ("output", result(json!({"input_tokens": 7_000}))),
            ],
        );
    }
    for (thread, used) in [
        ("th-claude", 40_000),
        ("th-codex", 120),
        ("th-api", 12_000),
        ("th-switch", 9_000),
        ("th-takeover", 7_000),
    ] {
        assert_eq!(
            thread_context(&a, thread).await["used_tokens"],
            used,
            "{thread}"
        );
    }
}

#[tokio::test]
async fn context_meter_uses_the_engine_reported_window() {
    let dir = tempfile::tempdir().unwrap();
    let a = test_app(dir.path());
    // Where the Bot names no model, as one on its CLI's default model does, the engine's init does.
    let init = json!({"type": "system", "subtype": "init", "session_id": "s", "model": "claude-sonnet-4-6"});
    {
        let c = a.db();
        context_turn(
            &c,
            "th-codex",
            "tx",
            &[
                ("running", json!({"provider": "codex"})),
                (
                    "output",
                    json!({"type": "turn.completed", "usage": {"input_tokens": 90_000,
                        "context_tokens": 25_840, "context_window": 258_400}}),
                ),
            ],
        );
        // An alias names no entry in Claude's model usage, so the largest window counts.
        context_turn(
            &c,
            "th-claude",
            "tc",
            &[
                ("running", json!({"provider": "claude", "model": "sonnet"})),
                ("output", init.clone()),
                (
                    "output",
                    json!({"type": "result", "subtype": "success", "result": "done",
                    "usage": {"input_tokens": 50_000},
                    "modelUsage": {
                        "claude-haiku-4-5": {"inputTokens": 900, "contextWindow": 200_000},
                        "claude-sonnet-4-6": {"inputTokens": 49_100, "contextWindow": 1_000_000}
                    }}),
                ),
            ],
        );
        // A sub-agent ran on a larger window than the main loop's.
        context_turn(
            &c,
            "th-sub",
            "tb",
            &[
                ("output", init.clone()),
                (
                    "output",
                    json!({"type": "result", "subtype": "success", "result": "done",
                    "usage": {"input_tokens": 50_000},
                    "modelUsage": {
                        "claude-sonnet-4-6": {"inputTokens": 49_100, "contextWindow": 200_000},
                        "claude-opus-4-6": {"inputTokens": 900, "contextWindow": 1_000_000}
                    }}),
                ),
            ],
        );
        context_turn(
            &c,
            "th-default",
            "td",
            &[
                ("output", init),
                (
                    "output",
                    json!({"type": "result", "subtype": "success", "result": "done",
                        "usage": {"input_tokens": 50_000}}),
                ),
            ],
        );
    }
    let codex = thread_context(&a, "th-codex").await;
    assert_eq!(
        (&codex["used_tokens"], &codex["max_tokens"], &codex["pct"]),
        (&json!(25_840), &json!(258_400), &json!(10))
    );
    let claude = thread_context(&a, "th-claude").await;
    assert_eq!(
        (&claude["max_tokens"], &claude["pct"], &claude["model"]),
        (&json!(1_000_000), &json!(5), &json!("sonnet"))
    );
    // The main model's own window, not the sub-agent's larger one.
    let sub = thread_context(&a, "th-sub").await;
    assert_eq!(
        (&sub["max_tokens"], &sub["pct"], &sub["model"]),
        (&json!(200_000), &json!(25), &json!("claude-sonnet-4-6"))
    );
    // Without a reported window, the model the engine started with still finds one.
    let default = thread_context(&a, "th-default").await;
    assert_eq!(
        (&default["max_tokens"], &default["pct"], &default["model"]),
        (&json!(200_000), &json!(25), &json!("claude-sonnet-4-6"))
    );
}

/// Every thread of one or two turns on engines that run their CLI's default model names the
/// model that the engine of its newest turn with usage started with, and the ring falls back to
/// that model's window. An earlier turn's engine, or one a backup engine took over from, never
/// counts.
#[test]
fn context_meter_names_the_model_of_the_engine_whose_usage_it_shows() {
    let dir = tempfile::tempdir().unwrap();
    let a = test_app(dir.path());
    let init = |model: Option<&str>| json!({"type": "system", "subtype": "init", "model": model});
    // A turn: whether a backup engine took it over, the init its engine sent (0: none, as from
    // Codex; 1: one naming a model; 2: one naming none, as from OpenCode), and whether it
    // reported usage.
    let mut turns = Vec::new();
    for takeover in [false, true] {
        for started in 0..3 {
            for usage in [false, true] {
                turns.push((takeover, started, usage));
            }
        }
    }
    let threads: Vec<Vec<_>> = turns
        .iter()
        .map(|&turn| vec![turn])
        .chain(
            turns
                .iter()
                .flat_map(|&first| turns.iter().map(move |&turn| vec![first, turn])),
        )
        .collect();
    let models = ["claude-sonnet-4-6", "claude-opus-4-6"];
    {
        let c = a.db();
        for (n, turns) in threads.iter().enumerate() {
            for (i, &(takeover, started, usage)) in turns.iter().enumerate() {
                let mut events = Vec::new();
                if takeover {
                    events.push(("output", init(Some("claude-haiku-4-5"))));
                    events.push(("fallback", json!({"provider": "opencode", "model": null})));
                }
                match started {
                    1 => events.push(("output", init(Some(models[i])))),
                    2 => events.push(("output", init(None))),
                    _ => {}
                }
                if usage {
                    events.push((
                        "output",
                        json!({"type": "result", "subtype": "success", "result": "done",
                            "usage": {"input_tokens": 1_000}}),
                    ));
                }
                context_turn(&c, &format!("th{n}"), &format!("t{n}-{i}"), &events);
            }
        }
    }
    let c = a.read_db();
    let access = crate::runner::Access::Workspace;
    for (n, turns) in threads.iter().enumerate() {
        let newest = turns.iter().rposition(|&(_, _, usage)| usage);
        let want = newest.filter(|&i| turns[i].1 == 1).map(|i| models[i]);
        let thread = format!("th{n}");
        let context = compute_thread_context(
            &a, &c, "b1", &thread, "Dev Bot", "", access, None, None, true,
        )
        .unwrap();
        assert_eq!(
            (context.model.as_deref(), context.max_tokens),
            (want, want.map(|_| 200_000)),
            "{turns:?}"
        );
    }
}

/// What the ring shows for the test Bot's `thread`.
fn ring(a: &App, thread: &str) -> u64 {
    let c = a.read_db();
    let access = crate::runner::Access::Workspace;
    compute_thread_context(a, &c, "b1", thread, "Dev Bot", "", access, None, None, true)
        .unwrap()
        .used_tokens
}

/// The ring of a fresh workbench whose Bot ran `calls` in one turn, then optionally a newer turn
/// on an engine without per-call usage.
fn ring_after(calls: &[(u8, u64, u64, u64)], newer: Option<u64>) -> u64 {
    let dir = tempfile::tempdir().unwrap();
    let a = test_app(dir.path());
    {
        let c = a.db();
        let mut events = Vec::new();
        let mut sum = 0;
        for &(kind, input, read, write) in calls {
            let (input, read, write) = if kind == 3 {
                (0, 0, 0)
            } else {
                (input, read, write)
            };
            sum += input + read + write;
            let usage = json!({"input_tokens": input, "cache_read_input_tokens": read,
                "cache_creation_input_tokens": write, "output_tokens": 10});
            events.push((
                "output",
                match kind {
                    // A built-in runner's call; its sub-agents' calls never reach the stream.
                    2 => json!({"type": "assistant", "runtime": {"usage": usage},
                        "message": {"content": [{"type": "text", "text": "step"}]}}),
                    // A Claude main-thread call, a sub-agent's call, or a synthetic message.
                    _ => json!({"type": "assistant",
                        "parent_tool_use_id": if kind == 1 { json!("toolu_1") } else { Value::Null },
                        "message": {"content": [{"type": "text", "text": "step"}], "usage": usage}}),
                },
            ));
        }
        events.push((
            "output",
            json!({"type": "result", "subtype": "success", "result": "done",
                "usage": {"input_tokens": sum}}),
        ));
        context_turn(&c, "th", "t1", &events);
        if let Some(input) = newer {
            context_turn(
                &c,
                "th",
                "t2",
                &[(
                    "output",
                    json!({"type": "result", "subtype": "success", "result": "done",
                        "usage": {"input_tokens": input}}),
                )],
            );
        }
    }
    ring(&a, "th")
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(48))]

    /// However much a turn adds up, the ring shows the prompt of its newest main-thread call:
    /// sub-agent calls and empty synthetic messages never count, and a newer turn without
    /// per-call usage reads its own result.
    #[test]
    fn context_meter_is_the_newest_main_call_whatever_the_turn_adds_up(
        // (0 Claude main, 1 Claude sub-agent, 2 built-in, 3 synthetic; input; cache read; cache write)
        calls in proptest::collection::vec((0u8..4, 0u64..50_000, 0u64..150_000, 0u64..5_000), 1..8),
        newer in proptest::option::of(1u64..100_000),
    ) {
        let newest_main = calls
            .iter()
            .filter(|(kind, ..)| matches!(kind, 0 | 2))
            .map(|&(_, input, read, write)| input + read + write)
            .rfind(|&n| n > 0);
        let sum: u64 = calls
            .iter()
            .filter(|(kind, ..)| *kind != 3)
            .map(|&(_, input, read, write)| input + read + write)
            .sum();
        // A turn that reports nothing falls back to the text estimate, covered below.
        proptest::prop_assume!(newer.is_some() || sum > 0);
        let want = newer.or(newest_main).unwrap_or(sum);
        proptest::prop_assert_eq!(ring_after(&calls, newer), want);
    }

    /// With no usage to read, the ring estimates prompts and replies the way the breakdown
    /// does, about 0.67 tokens for each CJK character rather than one per three characters.
    #[test]
    fn context_meter_estimates_text_without_usage_at_the_cjk_aware_rate(
        prompt in "[a-z 你好上下文]{0,60}",
        reply in "[a-z 你好上下文。]{1,60}",
    ) {
        let dir = tempfile::tempdir().unwrap();
        let a = test_app(dir.path());
        {
            let c = a.db();
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
                 VALUES('t', 'b1', ?1, 'completed', 't')",
                [&prompt],
            )
            .unwrap();
            crate::event(&c, "t", "output", json!({"type": "result", "result": reply})).unwrap();
        }
        proptest::prop_assert_eq!(
            ring(&a, ""),
            estimate_text_tokens(&prompt) + estimate_text_tokens(&reply)
        );
    }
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
    let working: Vec<&Value> = bots[0]["prs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p["number"])
        .collect();
    assert_eq!(working, [7]);
    assert_eq!(bots[3]["prs"], json!([]));
    assert_eq!(bots[1]["status"], "waiting_approval");
    assert_eq!(bots[2]["status"], "failed");
    assert_eq!(bots[3]["status"], "idle");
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

#[tokio::test]
async fn an_archived_conversation_does_not_show_the_current_ones_pull_request() {
    struct Team;
    impl crate::hooks::PolicyHooks for Team {
        fn caps(&self, _: &App) -> Option<std::sync::Arc<crate::hooks::Caps>> {
            Some(Default::default())
        }

        fn central_main_thread(&self, _a: &App, _bot: &str) -> rusqlite::Result<String> {
            Ok("current".into())
        }
    }
    impl crate::hooks::ServerHooks for Team {
        fn policy(&self) -> &dyn crate::hooks::PolicyHooks {
            self
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let mut a = test_app(dir.path());
    a.hooks = std::sync::Arc::new(Team);
    a.team_user = Some(crate::hooks::CENTRAL_WORKBENCH.into());
    crate::bot_pulls::record(&a.db(), "b1", "acme/app", 7, "current", None, None).unwrap();
    // The first conversation, "", is the archived one.
    for (thread, number) in [("current", json!(7)), ("", Value::Null)] {
        let Json(context) = dev_context(
            State(a.clone()),
            Path("b1".into()),
            Query(ThreadQuery {
                thread: thread.into(),
            }),
            HeaderMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(context["pull"]["number"], number, "{thread:?}");
    }
}

#[tokio::test]
async fn dev_context_totals_every_run_of_the_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let a = test_app(dir.path());
    let result = |usage: Value| json!({"type": "result", "subtype": "success", "usage": usage});
    let run =
        |input: u64, output: u64| result(json!({"input_tokens": input, "output_tokens": output}));
    {
        let c = a.db();
        // A Claude run with cache reads and writes, and an assistant event whose usage the result
        // already sums: 1160.
        context_turn(
            &c,
            "t1",
            "c1",
            &[
                (
                    "running",
                    json!({"provider": "claude", "model": "claude-opus-5-5"}),
                ),
                (
                    "output",
                    json!({"type": "assistant", "message": {"usage": {"input_tokens": 5_000}}}),
                ),
                (
                    "output",
                    result(
                        json!({"input_tokens": 100, "cache_read_input_tokens": 1_000,
                        "cache_creation_input_tokens": 50, "output_tokens": 10}),
                    ),
                ),
            ],
        );
        // A follow-up's own result adds to the turn's: 110. A result without usage adds nothing.
        context_turn(
            &c,
            "t1",
            "c2",
            &[
                ("output", run(40, 4)),
                ("output", run(60, 6)),
                ("output", json!({"type": "result", "usage": null})),
            ],
        );
        // Codex took over from Claude Code on a vendor's key, so its turn is a subscription's: 550.
        context_turn(
            &c,
            "t1",
            "c3",
            &[
                (
                    "running",
                    json!({"provider": "claude", "vendor": "zhipu", "model": "glm-5.1"}),
                ),
                ("fallback", json!({"provider": "codex"})),
                (
                    "output",
                    json!({"type": "turn.completed", "usage": {"input_tokens": 500,
                        "cached_input_tokens": 400, "output_tokens": 50}}),
                ),
            ],
        );
        // A compaction (220) and a deleted turn (330) spent their tokens too.
        context_turn(&c, "t1", "c4", &[("output", run(200, 20))]);
        c.execute(
            "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
             VALUES('m-c4', 'b1', 'r-c4', 'c4', '{}', 'resumed', '', 'compact')",
            [],
        )
        .unwrap();
        context_turn(&c, "t1", "c5", &[("output", run(300, 30))]);
        c.execute(
            "INSERT INTO forgotten_turns(task_id, bot_id) VALUES('c5', 'b1')",
            [],
        )
        .unwrap();
        // The bridge on DeepSeek's key, with no price known: 110, all of it unpriced.
        context_turn(
            &c,
            "t1",
            "c6",
            &[
                (
                    "running",
                    json!({"provider": "claude", "vendor": "deepseek", "model": "deepseek-chat"}),
                ),
                (
                    "output",
                    result(json!({"input_tokens": 100, "output_tokens": 10, "api_bridge": true})),
                ),
            ],
        );
        // A background run the conversation started, in a hidden tab of its own: 440.
        context_turn(&c, "bg:bg1", "bg1", &[("output", run(400, 40))]);
        c.execute(
            "INSERT INTO background_runs(task_id, parent_task, title) VALUES('bg1', 'c1', 'job')",
            [],
        )
        .unwrap();
        // Another conversation's run.
        context_turn(&c, "t2", "d1", &[("output", run(999, 0))]);
    }
    assert_eq!(
        thread_context(&a, "t1").await["spend"],
        json!({"tokens": 2_920, "api_usd": 0.0, "api_unpriced": 110})
    );
    assert_eq!(
        thread_context(&a, "t2").await["spend"],
        json!({"tokens": 999, "api_usd": 0.0, "api_unpriced": 0})
    );
}

/// The breakdown counts the text a Bot is given: whole characters, only the skills it can read,
/// and the tools its own settings give it.
#[tokio::test]
async fn context_breakdown_counts_what_the_bot_is_given() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(ws.join("skills")).unwrap();
    let a = test_app(&ws);
    let agents = "你是一个专注的工程师。".repeat(200);
    let notes = "偏好简短回复。".repeat(100);
    let shared_notes = "公司在大阪。".repeat(100);
    let deploy = format!("# Deploy Guide\n{}", "Run the checks. ".repeat(20));
    std::fs::write(ws.join("AGENTS.md"), &agents).unwrap();
    std::fs::write(ws.join("MEMORY.md"), &notes).unwrap();
    std::fs::write(ws.join("skills/deploy.md"), &deploy).unwrap();
    std::fs::write(ws.join("skills/too-big.md"), "x".repeat(90_000)).unwrap();
    {
        let c = a.db();
        crate::memory::set_shared(&c, &shared_notes, "owner").unwrap();
        // The skills this Bot has off come first by name.
        for i in 0..30 {
            let name = format!("a{i:02}");
            c.execute(
                "INSERT INTO shared_skills(name, content, enabled) VALUES(?1, 'body', 1)",
                [&name],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_disabled_skills(bot_id, skill) VALUES('b1', ?1)",
                [&name],
            )
            .unwrap();
        }
        for (name, content) in [
            ("b-long", "b".repeat(12_000)),
            ("c-cut", "c".repeat(12_000)),
        ] {
            c.execute(
                "INSERT INTO shared_skills(name, content, enabled) VALUES(?1, ?2, 1)",
                [name, &content],
            )
            .unwrap();
        }
        let usage = json!({"type": "result", "result": "ok", "usage": {"input_tokens": 120_000}});
        context_turn(&c, "th", "t1", &[("output", usage)]);
    }
    let items = |context: &Value, key: &str| -> Vec<(String, u64)> {
        let rows = context["breakdown"].as_array().unwrap();
        rows.iter()
            .filter(|row| row["key"] == key)
            .flat_map(|row| row["items"].as_array().unwrap())
            .map(|item| {
                let name = item["name"].as_str().unwrap().to_owned();
                (name, item["tokens"].as_u64().unwrap())
            })
            .collect()
    };
    let row = |name: &str, text: &str| (name.to_owned(), estimate_text_tokens(text));

    let context = thread_context(&a, "th").await;
    assert!(items(&context, "system_prompt").contains(&row("AGENTS.md", &agents)));
    let mut memory = items(&context, "memory");
    memory.sort();
    assert_eq!(
        memory,
        [row("MEMORY.md", &notes), row("共享记忆", &shared_notes)]
    );
    assert_eq!(
        items(&context, "skills"),
        [
            row("b-long", &"b".repeat(12_000)),
            row("c-cut", &"c".repeat(16 * 1024 - 12_000)),
            row("Deploy Guide", &deploy),
        ]
    );
    let tools = items(&context, "system_tools");
    assert!(tools.iter().any(|(name, _)| name == "island_save"));

    a.db()
        .execute_batch(
            "INSERT INTO bot_metadata(bot_id, widgets_enabled) VALUES('b1', 0)
             ON CONFLICT(bot_id) DO UPDATE SET widgets_enabled = 0",
        )
        .unwrap();
    let context = thread_context(&a, "th").await;
    let tools = items(&context, "system_tools");
    assert!(!tools.is_empty() && !tools.iter().any(|(name, _)| name == "island_save"));

    crate::settings::set(&a.db(), "cat_bot", "b1").unwrap();
    let context = thread_context(&a, "th").await;
    let prompt = items(&context, "system_prompt");
    assert!(prompt.iter().any(|(name, _)| name == "操作手册"));
}

/// Without usage, the ring reads the reply the turn's own engine gave, whatever blank or foreign
/// events follow it.
#[test]
fn context_meter_without_usage_skips_blank_replies() {
    let dir = tempfile::tempdir().unwrap();
    let a = test_app(dir.path());
    let long = "word ".repeat(400);
    let message = |text: &str| json!({"type": "item.completed", "item": {"type": "agent_message", "text": text}});
    let result = |text: Value| json!({"type": "result", "result": text});
    let read = estimate_text_tokens("work") + estimate_text_tokens(&long);
    for (task, provider, events, want) in [
        ("empty", "codex", [message(&long), result(json!(""))], read),
        (
            "blank",
            "codex",
            [message(&long), message(" \n\u{3000}")],
            read,
        ),
        ("none", "codex", [message(&long), result(Value::Null)], read),
        (
            "claude",
            "claude",
            [result(json!(long)), result(json!(""))],
            read,
        ),
        ("foreign", "claude", [message(&long), result(json!(""))], 1),
    ] {
        {
            let c = a.db();
            c.execute("UPDATE bots SET provider = ?1 WHERE id = 'b1'", [provider])
                .unwrap();
            context_turn(&c, task, task, &events.map(|event| ("output", event)));
        }
        assert_eq!(ring(&a, task), want, "{task}");
    }
}

#[tokio::test]
async fn turn_steps_keep_a_false_result_and_a_command_line_beside_an_empty_command() {
    let dir = tempfile::tempdir().unwrap();
    let a = test_app(dir.path());
    let block = |kind: &str, block: Value| json!({"type": kind, "message": {"content": [block]}});
    let input = json!({"command": "", "CommandLine": "dir"});
    let call = json!({"type": "tool_use", "id": "1", "name": "Bash", "input": input});
    let answer = json!({"type": "tool_result", "tool_use_id": "1", "content": false});
    let events = [
        ("output", block("assistant", call)),
        ("output", block("user", answer)),
    ];
    context_turn(&a.db(), "th", "t1", &events);
    let path = Path(("b1".into(), "t1".into()));
    let trace = turn_steps(State(a), path, HeaderMap::new())
        .await
        .unwrap()
        .0;
    assert_eq!(trace["steps"][0]["command"], "dir");
    assert_eq!(trace["steps"][0]["output"], "false");
}
