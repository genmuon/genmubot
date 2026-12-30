use super::*;
#[test]
fn labelled_verification_codes_do_not_hide_pr_numbers_or_links() {
    let references = "PR #123456 https://example.test/repo/pull/123456 issue 4567 status code 400";
    for label in [
        "OTP=",
        "verification code is ",
        "Login code: ",
        "验证码是",
        "驗證碼：",
        "認証コードは",
        "인증번호 ",
    ] {
        for code in ["123456", "4567", "123 456", "123-456", "00123456"] {
            let text = format!("{label}{code}。{references}");
            let safe = redact_text(&text, &[]);
            assert_eq!(safe, format!("{label}[redacted]。{references}"));
            assert_eq!(redact_text(&safe, &[]), safe);
        }
    }
    let request = json!({"otp":"123456","verification_code":4567,"body":{"oneTimeCode":"123456","text":references}});
    assert_eq!(
        redacted_approval_display(&request),
        json!({"body":{"text":references}})
    );
}

fn event(id: i64, task: &str, kind: &str, data: Value) -> Value {
    json!({"id":id,"task_id":task,"kind":"task_event","event":{"kind":kind,"data":data}})
}

fn output(id: i64, task: &str, data: Value) -> Value {
    event(id, task, "output", data)
}

fn assistant(id: i64, task: &str, text: &str) -> Value {
    output(
        id,
        task,
        json!({"type":"assistant","message":{"id":format!("m{id}"),"content":[{"type":"text","text":text}]}}),
    )
}

#[test]
fn a_run_s_file_changes_follow_its_reply_and_say_when_they_were_reverted() {
    let changed = json!({"files":[{"path":"src/a.rs","before":"b","after":"a","added":2,"removed":1,"diff":"@@ -1 +1 @@\n-x\n+y\n","extra":"dropped"}]});
    let rows = dialogue(&[
        assistant(1, "turn", "Done"),
        event(2, "turn", "file_changes", changed.clone()),
    ]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["role"], "changes");
    assert_eq!(rows[1]["files"][0]["diff"], "@@ -1 +1 @@\n-x\n+y\n");
    assert!(rows[1]["files"][0].get("extra").is_none());
    assert!(rows[1]["reverted"].is_null());
    let rows = dialogue(&[
        assistant(1, "turn", "Done"),
        event(2, "turn", "file_changes", changed),
        event(
            3,
            "turn",
            "files_reverted",
            json!({"reverted":["src/a.rs"],"skipped":[]}),
        ),
    ]);
    // The revert marks the card; it is no row of its own.
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["reverted"]["reverted"][0], "src/a.rs");
}

/// An engine without read-only flags can write while it compacts; that must be as easy to undo.
#[test]
fn files_changed_during_a_compaction_show_beside_its_note() {
    let mut changed = event(
        2,
        "cmp",
        "file_changes",
        json!({"files":[{"path":"src/a.rs","before":"b","after":"a","added":2,"removed":1}]}),
    );
    changed["origin"] = json!("compact");
    let rows = dialogue(&[
        json!({"id":1,"task_id":"cmp","kind":"user_message","origin":"compact","content":"x","task":{"id":"cmp","status":"completed"}}),
        changed,
    ]);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0]["role"], "system");
    assert_eq!(rows[1]["role"], "changes");
    assert_eq!(rows[1]["files"][0]["path"], "src/a.rs");
}

#[test]
fn team_file_evidence_keeps_change_types_without_restore_hashes() {
    let rows = dialogue(&[
        assistant(1, "turn", "Done"),
        event(
            2,
            "turn",
            "file_changes",
            json!({"view_only":true,"file_count":2,"files":[
                {"path":"changed.txt","change":"modified"},
                {"path":"deleted.txt","change":"deleted"},
            ]}),
        ),
    ]);
    assert_eq!(rows[1]["view_only"], true);
    assert_eq!(
        rows[1]["files"],
        json!([
            {"path":"changed.txt","change":"modified"},
            {"path":"deleted.txt","change":"deleted"},
        ])
    );
}

#[test]
fn a_finished_turn_has_one_result_with_its_deliveries_and_recorded_checks() {
    let task = "turn";
    let check = |id, cmd: &str, passed: bool, code: i32| {
        let mut entry = output(
            id,
            task,
            json!({"type":"item.completed","item":{"type":"command_execution",
            "result_evidence":{"check":cmd,"passed":passed,"exit_code":code}}}),
        );
        // Chat entries and task events each have their own ID sequence.
        entry["event"]["id"] = json!(1);
        entry
    };
    let pull = "https://github.com/acme/client/pull/25";
    let events = [
        assistant(
            1,
            task,
            "Cargo clippy passed and I opened https://github.com/elsewhere/claimed/pull/4",
        ),
        check(2, "cargo test", false, 101),
        check(2, "cargo test", false, 101),
        output(
            3,
            task,
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"not-finished","result_check":"cargo build"},{"type":"tool_use","id":"tool-1","result_check":"pnpm lint"}]}}),
        ),
        output(
            4,
            task,
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tool-1","is_error":false},{"type":"tool_result","tool_use_id":"other","is_error":false}]}}),
        ),
        output(
            5,
            task,
            json!({"type":"item.completed","item":{"type":"command_execution",
            "result_evidence":{"pull":"https://github.com/acme/client/pull/24"}}}),
        ),
        event(
            6,
            task,
            "tool_result",
            json!({"status":"succeeded","result_pull":pull}),
        ),
        event(
            7,
            task,
            "connector_action_finished",
            json!({"status":"executed","result_pull":"https://github.com/acme/client/pull/26"}),
        ),
        event(
            8,
            task,
            "bot_file",
            json!({"file":{"id":"sent","bot_id":"bot","filename":"report.md","stored_path":"/private/report.md"}}),
        ),
        event(9, task, "completed", json!({})),
    ];
    assert!(
        dialogue(&events[..8])
            .iter()
            .all(|row| row["role"] != "changes")
    );
    let rows = dialogue(&events);
    let result = rows.last().unwrap();
    assert_eq!(result["role"], "changes");
    assert!(result["files"].is_null());
    assert_eq!(
        result["result"],
        json!({
            "delivered":[{"id":"sent","bot_id":"bot","filename":"report.md"}],
            "pulls":[
                {"url":"https://github.com/acme/client/pull/24"},
                {"url":pull,"verified":true},
                {"url":"https://github.com/acme/client/pull/26","verified":true},
            ],
            "checks":[{"command":"cargo test","passed":false,"exit_code":101},{"command":"pnpm lint","passed":true}],
        })
    );
    let rows = dialogue(
        &[
            events.as_slice(),
            &[event(
                10,
                task,
                "file_changes",
                json!({"files":[{"path":"code.rs","diff":"+actual code"}]}),
            )],
        ]
        .concat(),
    );
    let result_cards = rows
        .iter()
        .filter(|row| row["role"] == "changes")
        .collect::<Vec<_>>();
    assert_eq!(result_cards.len(), 1);
    assert_eq!(result_cards[0]["files"][0]["path"], "code.rs");
    assert_eq!(result_cards[0]["result"], result["result"]);
}

#[test]
fn a_private_workspace_report_and_its_test_result_share_the_same_task_card() {
    let entries = [
        assistant(1, "turn", "Done"),
        output(
            2,
            "turn",
            json!({"type":"item.completed","item":{
                "type":"command_execution",
                "result_evidence":{"check":"cargo test","passed":true,"exit_code":0}
            }}),
        ),
        event(
            3,
            "turn",
            "file_changes",
            json!({
                "files":[{"path":"src/main.rs","added":1}],
                "file_count":1,"view_only":true
            }),
        ),
        event(4, "turn", "completed", json!({})),
    ];
    let rows = dialogue(&entries);
    let cards: Vec<_> = rows.iter().filter(|row| row["role"] == "changes").collect();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["view_only"], true);
    assert_eq!(cards[0]["files"][0]["path"], "src/main.rs");
    assert_eq!(cards[0]["result"]["checks"][0]["command"], "cargo test");
}

#[test]
fn unavailable_runner_tools_show_a_notice_without_hiding_the_reply() {
    for reason in [
        "cursor_plugin_unavailable",
        "antigravity_config_unavailable",
        "windows_tools_unavailable",
    ] {
        let rows = dialogue(&[
            event(1, "turn", "runner_notice", json!({"reason":reason})),
            assistant(2, "turn", "Ordinary reply"),
        ]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["role"], "system");
        assert_eq!(rows[0]["notice"], true);
        assert!(!rows[0]["text"].as_str().unwrap().is_empty());
        assert_eq!(rows[1]["text"], "Ordinary reply");
    }
}

#[test]
fn old_cli_login_notices_stay_out_of_the_chat() {
    let notice = json!({"id":1,"task_id":"sign-in","kind":"user_message","origin":"notice","content":"Claude Code 等你登录"});
    let link = event(
        2,
        "sign-in",
        "cli_login",
        json!({"provider":"claude","job":"job-1","url":"https://example.invalid/live-link","code":"synthetic-code"}),
    );
    // Sign-ins happen in settings; a notice an older build left in the chat stays hidden.
    assert!(dialogue(&[notice, link]).is_empty());
}

#[test]
fn local_setup_folds_only_approved_dialogue_and_other_origins_keep_their_prompt() {
    let mut summary = assistant(2, "import", "Approved summary fixture-token");
    summary["origin"] = json!("setup");
    let mut tool = output(
        3,
        "import",
        json!({"type":"assistant","message":{"content":[{"type":"tool_use","text":"private-tool-output"}]}}),
    );
    tool["origin"] = json!("setup");
    let rows = dialogue(&[
        json!({"id":1,"task_id":"import","kind":"user_message","origin":"setup","content":"raw-local-import-instructions"}),
        summary,
        tool,
        json!({"secret":"fixture-token"}),
    ]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["role"], "system");
    assert_eq!(rows[0]["origin"], "setup");
    assert_eq!(rows[0]["text"], "Approved summary [redacted]");
    let shown = serde_json::to_string(&rows).unwrap();
    for hidden in [
        "raw-local-import-instructions",
        "private-tool-output",
        "fixture-token",
    ] {
        assert!(!shown.contains(hidden));
    }
    for origin in ["routine", "system", "delegate", "review", "report"] {
        let mut reply = assistant(2, "task", "Actual bot reply");
        reply["origin"] = json!(origin);
        let rows = dialogue(&[
            json!({"id":1,"task_id":"task","kind":"user_message","origin":origin,"from":"Source Bot","content":"Source prompt"}),
            reply,
        ]);
        assert_eq!(rows.len(), 2, "{origin}");
        assert_eq!(rows[0]["role"], "system", "{origin}");
        assert_eq!(rows[0]["from"], "Source Bot", "{origin}");
        assert_eq!(rows[0]["text"], "Source prompt", "{origin}");
        assert_eq!(rows[1]["role"], "assistant", "{origin}");
        assert_eq!(rows[1]["text"], "Actual bot reply", "{origin}");
    }
}

#[test]
fn compact_turn_folds_into_single_system_row_without_raw_prompt_or_assistant_bubble() {
    let mut summary = assistant(2, "cmp-done", "## 摘要\n- 已完成修复 fixture-token");
    summary["origin"] = json!("compact");
    let mut tool = output(
        3,
        "cmp-done",
        json!({"type":"assistant","message":{"content":[{"type":"tool_use","text":"hidden-tool-step"}]}}),
    );
    tool["origin"] = json!("compact");
    let entries = vec![
        json!({"id":1,"task_id":"cmp-done","kind":"user_message","origin":"compact","content":"raw-compact-prompt-instructions","task":{"id":"cmp-done","status":"completed"}}),
        summary,
        tool,
        json!({"id":4,"task_id":"cmp-live","kind":"user_message","origin":"compact","content":"raw-live-compact-prompt","task":{"id":"cmp-live","status":"running"}}),
        json!({"secret":"fixture-token"}),
    ];
    let rows = dialogue(&entries);
    assert_eq!(
        rows.len(),
        2,
        "must emit one row per compact turn: {rows:?}"
    );
    assert_eq!(rows[0]["role"], "system");
    assert_eq!(rows[0]["origin"], "compact");
    assert_eq!(rows[0]["text"], "## 摘要\n- 已完成修复 [redacted]");
    assert_ne!(rows[0]["running"], true);
    assert_eq!(rows[1]["role"], "system");
    assert_eq!(rows[1]["origin"], "compact");
    assert_eq!(rows[1]["text"], "");
    assert_eq!(rows[1]["running"], true);
    let shown = serde_json::to_string(&rows).unwrap();
    for hidden in [
        "raw-compact-prompt-instructions",
        "raw-live-compact-prompt",
        "hidden-tool-step",
        "fixture-token",
    ] {
        assert!(!shown.contains(hidden), "must not leak {hidden}: {shown}");
    }
}

#[test]
fn compact_turn_hides_aborted_states_prefers_fallback_summary_and_ignores_split_page_plan() {
    // 1. Stopped / failed / interrupted compact turns do not emit an origin="compact" divider.
    let mut stopped_out = assistant(2, "cmp-stop", "partial before stop");
    stopped_out["origin"] = json!("compact");
    let mut failed_out = assistant(5, "cmp-fail", "partial before fail");
    failed_out["origin"] = json!("compact");
    let mut interrupted_out = assistant(8, "cmp-int", "partial before restart");
    interrupted_out["origin"] = json!("compact");
    let aborted_entries = vec![
        json!({"id":1,"task_id":"cmp-stop","kind":"user_message","origin":"compact","content":"prompt","task":{"id":"cmp-stop","status":"stopped"}}),
        stopped_out,
        event(
            3,
            "cmp-stop",
            "stopped",
            json!({"message":"Stopped by user"}),
        ),
        json!({"id":4,"task_id":"cmp-fail","kind":"user_message","origin":"compact","content":"prompt","task":{"id":"cmp-fail","status":"failed"}}),
        failed_out,
        event(6, "cmp-fail", "failed", json!({"message":"租期到了"})),
        json!({"id":7,"task_id":"cmp-int","kind":"user_message","origin":"compact","content":"prompt","task":{"id":"cmp-int","status":"interrupted"}}),
        interrupted_out,
        event(9, "cmp-int", "interrupted", json!({})),
    ];
    let rows = dialogue(&aborted_entries);
    assert!(
        rows.iter().all(|r| r["origin"] != "compact"),
        "aborted compact turns must not render as completed compact dividers: {rows:?}"
    );
    assert!(
        rows.iter()
            .any(|r| r["task_id"] == "cmp-fail" && r["failed"] == true),
        "failed compact turn still surfaces failure notice: {rows:?}"
    );

    // 2. Fallback compact selects ONLY the fallback summary (never concatenates partial text).
    let mut partial = assistant(11, "cmp-fb", "PARTIAL_GARBAGE_STREAM");
    partial["origin"] = json!("compact");
    let mut fallback = output(
        12,
        "cmp-fb",
        json!({
            "type": "result",
            "subtype": "success",
            "compact_fallback": true,
            "result": "CLEAN_FALLBACK_SUMMARY"
        }),
    );
    fallback["origin"] = json!("compact");
    let fb_rows = dialogue(&[
        json!({"id":10,"task_id":"cmp-fb","kind":"user_message","origin":"compact","content":"prompt","task":{"id":"cmp-fb","status":"completed"}}),
        partial,
        fallback,
    ]);
    assert_eq!(fb_rows.len(), 1);
    assert_eq!(fb_rows[0]["text"], "CLEAN_FALLBACK_SUMMARY");

    // 3. Page boundary splitting user_message from compact output must not leak a stray plan row.
    let mut split_tool = output(
        20,
        "cmp-split",
        json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":{}}]}}),
    );
    split_tool["origin"] = json!("compact");
    let split_rows = dialogue(&[split_tool]);
    assert!(
        split_rows.iter().all(|r| r["role"] != "plan"),
        "split-page compact events must not leak a plan row: {split_rows:?}"
    );
}

#[test]
fn streams_replace_their_anchor_and_terminal_results_do_not_repeat() {
    let frames = [
        json!({"type":"message_start","message":{"id":"m"}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"你好"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"世界"}}),
    ];
    let mut entries = frames
        .into_iter()
        .enumerate()
        .map(|(i, frame)| {
            output(
                i as i64 + 1,
                "t",
                json!({"type":"stream_event","event":frame}),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(dialogue(&entries)[0]["text"], "你好世界");
    entries.push(output(5, "t", json!({"type":"assistant","message":{"id":"m","content":[{"type":"text","text":"你好世界！"}]}})));
    entries.push(output(
        6,
        "t",
        json!({"type":"result","subtype":"success","result":"你好世界！"}),
    ));
    entries.push(entries[3].clone());
    let rows = dialogue(&entries);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], 1);
    assert_eq!(rows[0]["text"], "你好世界！");
}

#[test]
fn identical_words_stay_distinct_across_tasks_and_native_message_ids() {
    let entries = [
        assistant(1, "one", "OK"),
        assistant(2, "two", "OK"),
        assistant(3, "two", "OK"),
    ];
    let before = serde_json::to_string(&entries).unwrap();
    let rows = dialogue(&entries);
    assert_eq!(rows.len(), 3);
    assert_eq!(serde_json::to_string(&entries).unwrap(), before);
}

#[test]
fn live_flags_and_failure_notes_preserve_the_visible_turns_date() {
    let mut live = assistant(1, "t", "正在回复");
    live["task"] = json!({"id":"t", "status":"running"});
    live["created_at"] = json!("2026-11-06T05:00:00Z");
    live["timestamp"] = json!("2026-11-06T05:00:00Z");
    assert_eq!(dialogue(&[live.clone()])[0]["streaming"], true);
    let mut done = live;
    done["task"]["status"] = json!("failed");
    let rows = dialogue(&[
        done,
        event(2, "t", "failed", json!({"error":"interrupted"})),
    ]);
    assert_eq!(rows[0]["streaming"], false);
    assert_eq!(rows[1]["created_at"], "2026-11-06T05:00:00Z");
    assert_eq!(rows[1]["timestamp"], "2026-11-06T05:00:00Z");
}

#[test]
fn snapshots_replace_only_the_same_message_identity() {
    let snapshot = |id, task, text| {
        output(
            id,
            task,
            json!({"type":"assistant","message":{"id":"native","content":[{"type":"text","text":text}]}}),
        )
    };
    let rows = dialogue(&[
        snapshot(1, "t", "O"),
        snapshot(2, "t", "OK"),
        snapshot(3, "other", "OK"),
    ]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], 2);
    assert_eq!(rows[0]["text"], "OK");
    assert_eq!(rows[1]["task_id"], "other");
}

#[test]
fn replayed_pages_do_not_move_earlier_turns_after_later_ones() {
    let first = assistant(1, "first", "第一条");
    let second = assistant(2, "second", "第二条");
    let rows = dialogue(&[first.clone(), second, first]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["task_id"], "first");
    assert_eq!(rows[1]["task_id"], "second");
}

#[test]
fn indexed_blocks_keep_earlier_words_and_private_tool_thinking_never_appear() {
    let frame = |id, body| output(id, "t", json!({"type":"stream_event","event":body}));
    let snap = |id, text| {
        output(
            id,
            "t",
            json!({"type":"assistant","message":{"id":"m","content":[{"type":"text","text":text}]}}),
        )
    };
    let rows = dialogue(&[
        frame(1, json!({"type":"message_start","message":{"id":"m"}})),
        frame(
            2,
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"First"}}),
        ),
        snap(3, "First"),
        frame(4, json!({"type":"content_block_stop","index":0})),
        frame(
            5,
            json!({"type":"content_block_start","index":1,"content_block":{"type":"thinking"}}),
        ),
        output(
            6,
            "t",
            json!({"type":"assistant","message":{"id":"m","content":[{"type":"thinking","thinking":"private reasoning"}]}}),
        ),
        frame(7, json!({"type":"content_block_stop","index":1})),
        frame(
            8,
            json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use"}}),
        ),
        frame(
            9,
            json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"private tool args"}}),
        ),
        frame(10, json!({"type":"content_block_stop","index":2})),
        frame(
            11,
            json!({"type":"content_block_start","index":3,"content_block":{"type":"text","text":"Second"}}),
        ),
        snap(12, "Second"),
    ]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["role"], "assistant");
    assert_eq!(rows[0]["text"], "First\nSecond");
    assert!(!rows[0]["text"].as_str().unwrap().contains("private"));
    assert_eq!(rows[1]["role"], "plan");
    assert_eq!(rows[1]["thinking"], "private reasoning");
    assert!(
        !serde_json::to_string(&rows)
            .unwrap()
            .contains("private tool args")
    );

    // Codex reasoning items also surface under `thinking` without polluting main assistant text.
    let codex_rows = dialogue(&[
        output(
            1,
            "t-codex",
            json!({
                "type": "item.completed",
                "item": {"id": "r1", "type": "reasoning", "thinking": "Checking SQL index selectivity"}
            }),
        ),
        output(
            2,
            "t-codex",
            json!({
                "type": "item.completed",
                "item": {"id": "m1", "type": "agent_message", "text": "Added composite index."}
            }),
        ),
    ]);
    assert_eq!(codex_rows.len(), 2);
    let assistant_row = codex_rows
        .iter()
        .find(|r| r["role"] == "assistant")
        .expect("assistant row");
    let plan_row = codex_rows
        .iter()
        .find(|r| r["role"] == "plan")
        .expect("plan row");
    assert_eq!(assistant_row["text"], "Added composite index.");
    assert_eq!(plan_row["thinking"], "Checking SQL index selectivity");
}

/// Claude sends each block of a message on a line of its own, under the same message id.
#[test]
fn every_finished_thought_of_a_message_stays_in_the_panel() {
    let block = |id, block: Value| {
        output(
            id,
            "t",
            json!({"type":"assistant","message":{"id":"m","content":[block]}}),
        )
    };
    let first = block(1, json!({"type":"thinking","thinking":"Read the log."}));
    let rows = dialogue(&[
        first.clone(),
        block(2, json!({"type":"text","text":"Looking."})),
        block(3, json!({"type":"thinking","thinking":"It is the cache."})),
        // A replayed page brings it again.
        first,
    ]);
    let plan = rows.iter().find(|row| row["role"] == "plan").unwrap();
    assert_eq!(plan["thinking"], "Read the log.\n\nIt is the cache.");
}

#[test]
fn result_only_replaces_unfinished_stream_but_failure_keeps_partial_words() {
    let frame = |id, body| output(id, "t", json!({"type":"stream_event","event":body}));
    let partial = vec![
        frame(1, json!({"type":"message_start","message":{"id":"m"}})),
        frame(
            2,
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"O"}}),
        ),
    ];
    let mut success = partial.clone();
    success.push(output(
        3,
        "t",
        json!({"type":"result","subtype":"success","result":"OK"}),
    ));
    assert_eq!(dialogue(&success)[0]["text"], "OK");
    assert_eq!(dialogue(&success).len(), 1);
    let mut failed = partial;
    failed.push(output(
        3,
        "t",
        json!({"type":"result","subtype":"error","errors":["interrupted"]}),
    ));
    failed.push(event(4, "t", "failed", json!({})));
    let rows = dialogue(&failed);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["text"], "O");
    assert_eq!(rows[1]["failed"], true);
    assert!(rows[1]["detail"].as_str().unwrap().contains("interrupted"));
}

#[test]
fn codex_completed_item_and_claude_snapshots_are_dialogue_but_tools_are_not() {
    let entries = vec![
        output(
            1,
            "t",
            json!({"type":"item.completed","item":{"type":"agent_message","id":"i","text":"完成"}}),
        ),
        output(
            2,
            "t",
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"shell","input":{"command":"do not show"}}]}}),
        ),
        output(
            3,
            "t",
            json!({"type":"item.completed","item":{"type":"command_execution","text":"do not show"}}),
        ),
        event(
            4,
            "t",
            "tool_call",
            json!({"tool":"connector","secret":"synthetic-fixture-only"}),
        ),
        event(5, "t", "stderr", json!({"text":"do not show"})),
        json!({"id":6,"task_id":"t","kind":"task_event","assistantText":"forged","event":{"kind":"output","data":{"text":"do not show"}}}),
    ];
    let rows = dialogue(&entries);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["text"], "完成");
}

#[test]
fn question_snapshots_anchor_once_hide_post_question_prose_and_never_return_secrets() {
    let action = json!({"id":"a","task_id":"t","connector":"question","status":"pending","payload_hash":"original-hash","request":{"method":"ASK","path":"/","body":{"questions":[{"question":"填写密钥","options":[],"multiple":false,"secret":"WEATHER_KEY"}]}},"result":{"secret":"synthetic-secret-value"}});
    let entries = vec![
        assistant(1, "t", "需要一个信息"),
        event(
            2,
            "t",
            "connector_action",
            json!({"action_id":"a","connector":"question"}),
        ),
        assistant(3, "t", "I will wait for you"),
        action.clone(),
        action,
        json!({"id":4,"task_id":"t","kind":"user_message","content":"synthetic-secret-value","secret":"synthetic-secret-value"}),
    ];
    let rows = dialogue(&entries);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["role"], "question");
    assert_eq!(rows[1]["id"], 2);
    assert_eq!(rows[1]["action"]["payload_hash"], "original-hash");
    assert_eq!(
        rows[1]["action"]["request"]["body"]["questions"][0]["secret"],
        true
    );
    assert!(
        !serde_json::to_string(&rows)
            .unwrap()
            .contains("synthetic-secret-value")
    );
    assert!(
        !serde_json::to_string(&rows)
            .unwrap()
            .contains("WEATHER_KEY")
    );
}

#[test]
fn secret_questions_expose_only_valid_field_names_in_request_order() {
    let mut action = json!({"id":"q","task_id":"t","connector":"question","status":"pending",
        "payload_hash":"hash","request":{"body":{"questions":[{"question":"test",
        "secret":"PRIVATE_VAR","secret_fields":["openId","appKey","base_url","productCode"]}]}}});
    let project = |action: &Value| {
        waiting_questions(&json!([action]))[0]["request"]["body"]["questions"][0].clone()
    };
    assert_eq!(
        project(&action),
        json!({"question":"test","secret":true,
            "secret_fields":["openId","appKey","base_url","productCode"]})
    );
    for invalid in [
        json!(["duplicate", "DUPLICATE"]),
        json!(["valid",{"value":"synthetic-test"}]),
        json!(["a\nb"]),
        json!((0..17).map(|n| format!("field{n}")).collect::<Vec<_>>()),
    ] {
        action["request"]["body"]["questions"][0]["secret_fields"] = invalid;
        assert_eq!(project(&action)["secret_fields"], json!([]));
    }
}

#[test]
fn expired_questions_leave_no_bubbles_and_keep_other_card_outcomes() {
    let mut entries = vec![assistant(1, "t", "Before asking")];
    for (index, (id, connector, status)) in [
        ("old", "question", "pending"),
        ("other", "question", "expired"),
        ("mail", "gmail", "expired"),
        ("reply", "question", "answered"),
        ("new", "question", "pending"),
    ]
    .into_iter()
    .enumerate()
    {
        entries.push(event(
            index as i64 + 2,
            "t",
            "connector_action",
            json!({"action_id":id,"connector":connector}),
        ));
        entries.push(
            json!({"id":id, "task_id":"t", "connector":connector, "status":status,
            "payload_hash":"hash", "request":{"body":{"questions":[{"question":"Pick one"}]}}}),
        );
        if id == "old" {
            entries.push(assistant(9, "t", "I will wait for you"));
        }
    }
    let mut expired = entries[2].clone();
    expired["status"] = json!("expired");
    entries.push(expired);
    let rows = dialogue(&entries);
    let cards = rows
        .iter()
        .filter_map(|row| row["action"]["id"].as_str())
        .collect::<Vec<_>>();
    assert_eq!(cards, ["mail", "reply", "new"]);
    assert!(rows.iter().any(|row| row["text"] == "Before asking"));
    assert!(!rows.iter().any(|row| row["text"] == "I will wait for you"));
}

#[test]
fn pre_question_report_and_card_stay_visible_when_connector_action_races_ahead_of_stdout() {
    let action = json!({
        "id": "q-ads",
        "task_id": "t",
        "connector": "question",
        "status": "pending",
        "payload_hash": "ads-hash",
        "request": {
            "method": "ASK",
            "path": "/",
            "body": {
                "questions": [{
                    "question": "What should we adjust next?",
                    "options": ["Adjust the budget", "Review the control group"],
                    "multiple": false
                }]
            }
        }
    });
    let report = "## Sample report\n\n```genmubot-card\n{\"t\":\"card\",\"p\":{\"title\":\"Sample campaign summary\"},\"c\":[]}\n```";
    // Reproduces post-`drop_deltas` remote batch ordering: `connector_action(question)` received
    // event id 2 over HTTP before `Retell::close()` flushed `agy-2` (id 3) and `agy-tool` (id 4).
    let entries = vec![
        assistant(1, "t", "I will review recent campaign results."),
        event(
            2,
            "t",
            "connector_action",
            json!({"action_id": "q-ads", "connector": "question"}),
        ),
        event(
            3,
            "t",
            "output",
            json!({"type": "assistant", "message": {"id": "agy-2", "content": [{"type": "text", "text": report}]}}),
        ),
        event(
            4,
            "t",
            "output",
            json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "agy-tool-94", "name": "mcp__genmubot__ask_user"}]}}),
        ),
        event(
            5,
            "t",
            "output",
            json!({"type": "assistant", "message": {"id": "agy-3", "content": [{"type": "text", "text": "Understood."}]}}),
        ),
        action.clone(),
    ];
    let rows = dialogue(&entries);
    let combined = serde_json::to_string(&rows).unwrap();
    assert!(combined.contains("I will review recent campaign results."));
    assert!(combined.contains("Sample report"));
    assert!(combined.contains("genmubot-card"));
    assert!(!combined.contains("Understood."));
    assert!(rows.iter().any(|row| row["role"] == "question"));

    // Claude / API-bridge single `assistant` frame carrying both text and `mcp__genmubot__ask_user`.
    let claude_entries = vec![
        event(
            10,
            "t2",
            "connector_action",
            json!({"action_id": "q-ads-2", "connector": "question"}),
        ),
        event(
            11,
            "t2",
            "output",
            json!({
                "type": "assistant",
                "message": {
                    "id": "msg-1",
                    "content": [
                        {"type": "text", "text": "Total spend was $1,234."},
                        {"type": "tool_use", "id": "tu-1", "name": "mcp__genmubot__ask_user", "input": {}}
                    ]
                }
            }),
        ),
        assistant(12, "t2", "I sent the options."),
        json!({
            "id": "q-ads-2",
            "task_id": "t2",
            "connector": "question",
            "status": "pending",
            "payload_hash": "ads-hash-2",
            "request": {"method": "ASK", "path": "/", "body": {"questions": [{"question": "What next?", "options": ["A", "B"]}]}}
        }),
    ];
    let claude_rows = dialogue(&claude_entries);
    let claude_text = serde_json::to_string(&claude_rows).unwrap();
    assert!(claude_text.contains("Total spend was $1,234."));
    assert!(!claude_text.contains("I sent the options."));
}

#[test]
fn what_a_bot_says_after_a_refused_question_stays_visible() {
    let claude = |id: i64| {
        event(
            id,
            "t",
            "output",
            json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": format!("ask-{id}"), "name": "mcp__genmubot__ask_user", "input": {}}
            ]}}),
        )
    };
    let codex = |id: i64| {
        event(
            id,
            "t",
            "output",
            json!({"type": "item.completed", "item": {"type": "mcp_tool_call", "tool": "ask_user", "failed": true}}),
        )
    };
    let asks: [&dyn Fn(i64) -> Value; 2] = [&claude, &codex];
    for ask in asks {
        let mut entries = vec![
            assistant(1, "t", "Hello, I sort your mail."),
            ask(2),
            assistant(3, "t", "Open Mailbox and sign in first."),
        ];
        let shown = |entries: &[Value]| serde_json::to_string(&dialogue(entries)).unwrap();
        assert!(shown(&entries).contains("Open Mailbox and sign in first."));
        // It asks again, and this time the question is there: only what follows it goes.
        entries.extend([
            ask(4),
            event(
                5,
                "t",
                "connector_action",
                json!({"action_id": "q", "connector": "question"}),
            ),
            assistant(6, "t", "I sent the question."),
        ]);
        let all = shown(&entries);
        assert!(all.contains("Open Mailbox and sign in first."), "{all}");
        assert!(!all.contains("I sent the question."), "{all}");
    }
}

#[test]
fn terminal_handoff_question_preserves_command_and_cwd() {
    let action = json!({
        "id": "a-term",
        "task_id": "t",
        "connector": "question",
        "status": "pending",
        "payload_hash": "term-hash",
        "request": {
            "method": "ASK",
            "path": "/",
            "body": {
                "questions": [{
                    "question": "需要在本机终端执行 sudo 安装 ripgrep",
                    "options": [],
                    "multiple": false,
                    "command": "sudo brew install ripgrep",
                    "cwd": "/Users/demo/project"
                }]
            }
        }
    });
    let entries = vec![
        event(
            1,
            "t",
            "connector_action",
            json!({"action_id":"a-term","connector":"question"}),
        ),
        action.clone(),
    ];
    let rows = dialogue(&entries);
    assert_eq!(rows.len(), 1);
    let q = &rows[0]["action"]["request"]["body"]["questions"][0];
    assert_eq!(q["command"], "sudo brew install ripgrep");
    assert_eq!(q["cwd"], "/Users/demo/project");
    assert_eq!(q["secret"], false);

    let waiting = waiting_questions(&json!([action]));
    assert_eq!(waiting.len(), 1);
    assert_eq!(
        waiting[0]["request"]["body"]["questions"][0]["command"],
        "sudo brew install ripgrep"
    );
}

#[test]
fn approvals_keep_the_exact_hash_and_status_but_drop_sensitive_request_fields() {
    let action = json!({"id":"a","task_id":"t","connector":"mail","status":"approved","payload_hash":"unchanged","source":{"bot_id":"source","name":"开发"},"requester":{"bot_id":"worker","name":"执行"},"request":{"method":"POST","path":"/send","query":{"token":"token-fixture"},"body":{"to":"someone@example.test","text":"hello","headers":{"Authorization":"Bearer token-fixture"},"api_key":"key-fixture"}},"result":{"secret":"result-fixture"}});
    let rows = dialogue(&[
        json!({"id":1,"task_id":"t","kind":"task_event","action":action,"event":{"kind":"connector_action","data":{"action_id":"a","connector":"mail"}}}),
    ]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["action"]["status"], "approved");
    assert_eq!(
        rows[0]["action"]["request"]["body"]["to"],
        "someone@example.test"
    );
    assert_eq!(rows[0]["action"]["source"]["bot_id"], "source");
    let text = serde_json::to_string(&rows).unwrap();
    for value in ["token-fixture", "key-fixture", "result-fixture"] {
        assert!(!text.contains(value));
    }
}

#[test]
fn company_approval_retains_form_field_names_but_redacts_other_keys() {
    let rows = waiting(&json!([
        {"id":"a","connector":"company","status":"pending","payload_hash":"unchanged",
            "company_fields":[{"key":"contact","label":"联系人","summary_label":"联系人",
                "token":"preview-secret"}],
            "request":{"method":"POST","path":"/company/clients/5",
                "body":{"contact":"contact preview-secret"}}},
        {"id":"person","connector":"company","status":"pending","payload_hash":"shown",
            "request":{"method":"POST","path":"/company/people/last_name",
                "body":{"fields":{"last_name":""},"about":{"name":"Last Name",
                    "fields":[{"key":"last_name","label":"姓"}]}}}},
        {"id":"notion","connector":"notion","status":"pending","payload_hash":"other",
            "request":{"method":"POST","path":"/pages",
                "body":{"key":"ordinary-key","label":"ordinary-key"}}}
    ]));
    assert_eq!(rows[0]["payload_hash"], "unchanged");
    assert_eq!(
        rows[0]["company_fields"],
        json!([
            {"key":"contact","label":"联系人","summary_label":"联系人"}
        ])
    );
    assert_eq!(rows[0]["request"]["body"]["contact"], "contact [redacted]");
    assert_eq!(rows[1]["request"]["path"], "/company/people/last_name");
    assert_eq!(
        rows[1]["request"]["body"]["about"]["fields"],
        json!([
            {"key":"last_name","label":"姓"}
        ])
    );
    assert_eq!(rows[2]["request"]["body"], json!({"label":"[redacted]"}));
}

#[test]
fn a_report_card_shows_every_word_that_goes() {
    // What the preview would hide elsewhere still travels here, so the owner has to see it.
    let body = json!({"version":"0.6.14","os":"macos-aarch64","summary":"登录后 token=abc 还在地址栏","api_key":"shown"});
    let action = json!({"id":"a","task_id":"t","connector":"report","status":"pending","payload_hash":"h","request":{"connector":"report","method":"POST","path":"/report","body":body}});
    let rows = dialogue(&[
        json!({"id":1,"task_id":"t","kind":"task_event","action":action,"event":{"kind":"connector_action","data":{"action_id":"a","connector":"report"}}}),
    ]);
    assert_eq!(rows[0]["action"]["request"]["body"], body);
    assert!(!can_keep_grant(&rows[0]["action"]));
}

#[test]
fn a_tool_card_carries_the_servers_word_on_a_standing_yes() {
    for standing in [true, false] {
        let action = json!({"id":"a","task_id":"t","connector":"notion","status":"pending","payload_hash":"h","standing":standing,"request":{"method":"TOOL","path":"/patch_page","body":{"page_id":"fixture"}}});
        let rows = dialogue(&[
            json!({"id":1,"task_id":"t","kind":"task_event","action":action,"event":{"kind":"connector_action","data":{"action_id":"a","connector":"notion"}}}),
        ]);
        assert_eq!(rows[0]["action"]["standing"], standing);
        assert_eq!(can_keep_grant(&rows[0]["action"]), standing);
    }
    // Once decided, or with nothing from the server, there is no standing yes to offer.
    let decided = json!({"status":"approved","standing":true,"request":{"method":"TOOL","path":"/patch_page"}});
    assert!(!can_keep_grant(&decided));
    let unmarked = json!({"status":"pending","request":{"method":"TOOL","path":"/patch_page"}});
    assert!(!can_keep_grant(&unmarked));
}

#[test]
fn unknown_and_failed_approvals_are_not_relabelled_as_success() {
    for status in ["unknown", "failed", "executed", "pending"] {
        let action = json!({"id":"a","task_id":"t","connector":"computer","status":status,"payload_hash":"h","request":{"method":"POST","path":"/control","body":{"task_only":true}}});
        let entry = json!({"id":1,"task_id":"t","kind":"task_event","action":action,"event":{"kind":"connector_action","data":{"action_id":"a","connector":"computer"}}});
        let rows = dialogue(&[entry]);
        assert_eq!(rows[0]["action"]["status"], status);
        assert_eq!(rows[0]["action"]["request"]["body"]["task_only"], true);
    }
}

#[test]
fn pending_cards_without_a_visible_anchor_remain_actionable_once() {
    let action = json!({"id":"a","task_id":"old","connector":"github","status":"pending","payload_hash":"hash","request":{"method":"POST","path":"/issues"}});
    let rows = dialogue(&[action.clone(), action]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], "action:a");
    assert_eq!(rows[0]["action"]["payload_hash"], "hash");
}

#[test]
fn quoted_widget_sources_keep_only_display_fields_and_the_exact_link() {
    let row = json!({"id":1,"task_id":"t","kind":"user_message","content":"Review",
    "reply":{"entry":0,"from":"island","name":"GitHub","text":"- [Docs](https://github.com/example/test/pull/27)",
        "card":{"kind":"github","title":"Docs","meta":"#27","target":"https://github.com/example/test/pull/27"}},
    "attachments":[{"id":"a","bot_id":"b","filename":"letter.eml","mail":{
        "from":"Alice","subject":"Meeting","date":"2026-12-15T02:00:00Z","bcc":"never visible","identity":"internal id"
    }}]});
    let shown = &dialogue(std::slice::from_ref(&row))[0];
    assert_eq!(shown["reply"]["card"], row["reply"]["card"]);
    assert_eq!(
        shown["attachments"][0]["mail"],
        json!({"from":"Alice","subject":"Meeting","date":"2026-12-15T02:00:00Z"})
    );
    let mut changed = row;
    changed["reply"]["card"]["target"] = json!("https://github.com/example/test/pull/2");
    let shown = &dialogue(&[changed])[0];
    assert_eq!(shown["reply"]["card"]["target"], "");
    assert_eq!(shown["reply"]["card"]["title"], "Docs");
}

#[test]
fn files_expose_metadata_without_server_paths_and_user_replies_keep_their_quotes() {
    let rows = dialogue(&[
        json!({"id":1,"task_id":"t","kind":"user_message","content":"请看","reply":{"entry":0,"from":"island","name":"计划","text":"明天"},"attachments":[{"id":"f","bot_id":"b","filename":"说明.pdf","size_bytes":123,"stored_path":"/private/hidden"}]}),
        event(
            2,
            "t",
            "bot_file",
            json!({"file":{"id":"g","bot_id":"b","filename":"结果.xlsx","stored_path":"/private/other","preview":"data:private"}}),
        ),
    ]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["role"], "user");
    assert_eq!(rows[0]["reply"]["text"], "明天");
    assert_eq!(rows[1]["role"], "file");
    assert!(!serde_json::to_string(&rows).unwrap().contains("/private/"));
}

#[test]
fn group_speaker_comes_from_the_task_record() {
    let mut answer = assistant(2, "room", "大家好");
    answer["task"] = json!({"bot_id":"member-a","status":"completed","private":"secret"});
    answer["speaker"] = json!("member-b");
    let rows = dialogue(&[
        json!({"id":1,"task_id":"room","kind":"user_message","origin":"room","content":"你好"}),
        answer,
    ]);
    assert!(rows[0]["speaker"].is_null());
    assert_eq!(rows[1]["speaker"], "member-a");
    assert!(rows[1]["task"].is_null());
}

#[test]
fn a_task_list_stopped_before_any_words_still_has_its_speaker() {
    let mut list = output(
        2,
        "room",
        json!({"type":"assistant","message":{"content":[{
            "type":"tool_use","name":"TodoWrite","input":{"todos":[{"content":"检查","status":"in_progress"}]}
        }]}}),
    );
    list["task"] = json!({"bot_id":"member-a","status":"stopped"});
    let rows = bubbles(&[prompt(1, "room", "开始"), list], &[]);
    assert_eq!(rows[1]["steps"][0][0], "检查");
    assert_eq!(rows[1]["text"], "");
    assert_eq!(rows[1]["speaker"], "member-a");
}

#[test]
fn quiet_markers_and_group_emoji_do_not_become_dialogue() {
    let mut quiet = assistant(2, "quiet", "[[nothing-to-re");
    quiet["origin"] = json!("quiet");
    let mut nod = assistant(4, "room", "👍🏽");
    nod["origin"] = json!("room");
    assert!(dialogue(&[
        json!({"id":1,"task_id":"quiet","kind":"user_message","origin":"quiet","content":"check"}),
        quiet,
        nod
    ])
    .is_empty());
}

#[test]
fn a_step_that_failed_does_not_fail_a_run_that_carries_on() {
    // What a run leaves when one of its steps goes wrong and it carries on: a Genmubot tool
    // that failed, an approved action that failed, Codex reconnecting, Claude retrying.
    let steps = [
        event(
            3,
            "t",
            "tool_result",
            json!({"call_id":"c","status":"failed"}),
        ),
        event(
            4,
            "t",
            "connector_action_finished",
            json!({"id":"a","status":"failed"}),
        ),
        output(
            5,
            "t",
            json!({"type":"error","message":"Reconnecting... 1/5"}),
        ),
        output(
            6,
            "t",
            json!({"type":"system","subtype":"api_retry","error":"server_error"}),
        ),
    ];
    let run = |status: &str, end: Option<Value>| {
        let mut entries =
            vec![json!({"id":1,"task_id":"t","kind":"user_message","content":"都合并了吗"})];
        entries.push(assistant(2, "t", "再核对一下就答复你"));
        entries.extend(steps.iter().cloned());
        entries.extend(end);
        for entry in &mut entries {
            entry["task"] = json!({"id":"t","status":status});
        }
        dialogue(&entries)
    };
    for rows in [
        run("running", None),
        run("completed", Some(event(7, "t", "completed", json!({})))),
        run("stopped", Some(event(7, "t", "stopped", json!({})))),
    ] {
        assert!(rows.iter().all(|row| row["failed"] != true), "{rows:?}");
    }
    // Only the server's own verdict fails the run; the steps then say why.
    let end = json!({"message":"CLI did not emit a successful terminal result; inspect persisted events"});
    let rows = run("failed", Some(event(7, "t", "failed", end)));
    let note = rows.last().unwrap();
    assert_eq!(note["failed"], true);
    assert_eq!(note["retryable"], true);
    assert!(note["detail"].as_str().unwrap().contains("Reconnecting"));
}

#[test]
#[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
fn localization_tests_a_routines_reason_is_in_the_readers_words() {
    let reason = "这个模型还没有登录，或登录已经失效";
    let note = |reason: &str| {
        let said = format!("定时任务「Digest」执行失败。原因：{reason}");
        bubbles(
            &[
                prompt(1, "t", "Digest"),
                event(2, "t", "failed", json!({"message": said})),
            ],
            &[],
        )
        .into_iter()
        .find(|row| row["failed"] == true)
        .unwrap()["end_note"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    for lang in ["en", "de", "zh"] {
        genmubot_client_core::i18n::set_language(lang);
        for said in [reason, "Cannot launch codex; install it first"] {
            let (note, told) = (note(said), routine_reason(said));
            assert_ne!(told, "Cannot launch codex; install it first");
            assert!(
                note.contains(&told) && note.contains("Digest"),
                "{lang}: {note}"
            );
            let han = note
                .chars()
                .any(|ch| ('\u{4E00}'..='\u{9FFF}').contains(&ch));
            assert_eq!(han, lang == "zh", "{note}");
        }
    }
}

#[test]
fn foreign_failure_text_moves_to_detail_and_server_lines_stay_reasons() {
    let unfinished = t("执行没有完成", &[]);
    let reply = |entries: &[Value]| {
        bubbles(entries, &[])
            .into_iter()
            .find(|row| row["failed"] == true)
            .unwrap()
    };
    // What an engine or CLI wrote in its own words is the turn's detail, not its reason.
    for said in [
        "Error: EACCES: permission denied, open '/Users/someone/.claude/settings.json'",
        r#"API Error: 400 {"type":"error","error":{"type":"invalid_request_error","message":"fixture"}}"#,
    ] {
        let reply = reply(&[
            prompt(1, "t", "Tidy up the settings"),
            event(
                2,
                "t",
                "running",
                json!({"provider":"claude","vendor":null}),
            ),
            output(
                3,
                "t",
                json!({"type":"result","is_error":true,"result":said}),
            ),
            event(
                4,
                "t",
                "failed",
                json!({"message":"CLI exited unsuccessfully (exit status: 1)"}),
            ),
        ]);
        assert_eq!(reply["end_note"], unfinished, "{said}");
        assert_eq!(reply["end_detail"], said);
    }
    // The server's own lines stay the reason, which is what their recovery buttons read.
    for said in [
        "模型供应商拒绝了这次请求，可能是 API Key 失效，或不能用这个模型",
        "执行节点不在线。",
        "上游服务暂时不可用，请稍后重试。",
        "公司权限已更新或过期，请重新运行",
    ] {
        let reply = reply(&[
            prompt(1, "t", "Tidy up the settings"),
            event(2, "t", "failed", json!({"message":said})),
        ]);
        let reason = genmubot_client_core::i18n::t_server(said);
        assert_eq!(
            reply["end_note"],
            t("执行没有完成{0}", &[&format!("{}{reason}", t("：", &[]))])
        );
        assert!(reply["end_detail"].is_null(), "{said}");
    }
    // Lines only stderr carried stay out of the chat.
    let reply = reply(&[
        prompt(1, "t", "Tidy up the settings"),
        event(2, "t", "stderr", json!({"text":"thread 'main' panicked"})),
        event(
            3,
            "t",
            "failed",
            json!({"message":"CLI exited unsuccessfully (exit status: 101)"}),
        ),
    ]);
    assert_eq!(reply["end_note"], unfinished);
    assert!(reply["end_detail"].is_null());
}

proptest::proptest! {
    /// A failure line nothing here recognizes, and that is not the server's own (no Chinese),
    /// only adds the turn's detail: the note reads as if the engine had said nothing. A server
    /// line stays the reason. Consonant-only text can't contain any classifier phrase or status.
    #[test]
    fn foreign_failure_lines_change_only_the_detail_and_server_lines_stay_reasons(
        foreign in "[B-DF-HJ-NP-TV-Zb-df-hj-np-tv-z][B-DF-HJ-NP-TV-Zb-df-hj-np-tv-z .,:;/'_()\n-]{0,80}",
        server in "[\u{4e00}-\u{9fa5}]{1,16}[。，]?",
        vendor in proptest::prelude::any::<bool>(),
        in_result in proptest::prelude::any::<bool>(),
    ) {
        let note = |said: &str| {
            let mut entries = vec![event(
                1,
                "t",
                "running",
                json!({"provider":"claude","vendor":if vendor { json!("relay") } else { Value::Null }}),
            )];
            if in_result {
                entries.push(output(2, "t", json!({"type":"result","is_error":true,"result":said})));
                entries.push(event(3, "t", "failed", json!({})));
            } else {
                entries.push(event(3, "t", "failed", json!({"message":said})));
            }
            dialogue(&entries).into_iter().find(|row| row["failed"] == true).unwrap()
        };
        let silent = note("");
        let first: String = foreign.trim().split('\n').next().unwrap_or("").chars().take(300).collect();
        let shown = note(&foreign);
        proptest::prop_assert_eq!(&shown["text"], &silent["text"]);
        proptest::prop_assert_eq!(&shown["detail"], &json!(redact_text(&first, &[])));
        let reason = genmubot_client_core::i18n::t_server(&server);
        let said = t("执行没有完成{0}", &[&format!("{}{reason}", t("：", &[]))]);
        let shown = note(&server);
        proptest::prop_assert_eq!(&shown["text"], &json!(said));
        proptest::prop_assert!(shown["detail"].is_null());
    }
}

#[test]
fn room_failures_keep_their_speakers() {
    let failure = |id, task, member| {
        let mut row = event(id, task, "failed", json!({"message":"执行节点不在线。"}));
        row["origin"] = json!("room");
        row["task"] = json!({"bot_id":member,"status":"failed"});
        row
    };
    let failures = [failure(1, "first", "bot-a"), failure(2, "second", "bot-b")];
    let rows = bubbles(&failures, &[]);
    for (task, speaker) in [("first", "bot-a"), ("second", "bot-b")] {
        let reply = rows.iter().find(|row| row["task_id"] == task).unwrap();
        assert_eq!(reply["failed"], true);
        assert_eq!(reply["retryable"], true);
        assert_eq!(reply["speaker"], speaker);
    }
}

#[test]
fn a_group_members_failed_reply_can_be_retried_after_the_owners_message() {
    let mut failed = event(
        3,
        "member",
        "failed",
        json!({"message":"CLI did not emit a successful terminal result; inspect persisted events"}),
    );
    failed["origin"] = json!("room");
    let rows = dialogue(&[
        json!({"id":1,"task_id":"said","kind":"user_message","content":"大家看看"}),
        event(2, "said", "completed", json!({"message":"Passed on"})),
        failed,
    ]);
    let note = rows
        .iter()
        .find(|row| row["task_id"] == "member" && row["failed"] == true)
        .unwrap();
    assert_eq!(note["retryable"], true);
    // Once that member replies in a later room turn, the older failure stops offering retry.
    let mut old_fail = event(
        3,
        "member-1",
        "failed",
        json!({"message":"CLI did not emit a successful terminal result; inspect persisted events"}),
    );
    old_fail["origin"] = json!("room");
    old_fail["task"] = json!({"id":"member-1","bot_id":"bot-a","status":"failed"});
    let mut later_ok = assistant(4, "member-2", "这次说完了");
    later_ok["origin"] = json!("room");
    later_ok["task"] = json!({"id":"member-2","bot_id":"bot-a","status":"completed"});
    let rows = dialogue(&[
        json!({"id":1,"task_id":"said","kind":"user_message","content":"大家看看"}),
        event(2, "said", "completed", json!({"message":"Passed on"})),
        old_fail,
        later_ok,
    ]);
    let stale = rows
        .iter()
        .find(|row| row["task_id"] == "member-1" && row["failed"] == true)
        .unwrap();
    assert_eq!(stale["retryable"], false);
}

#[test]
fn a_run_cut_off_by_a_restart_says_so_and_can_be_retried() {
    let rows = dialogue(&[
        json!({"id":1,"task_id":"t","kind":"user_message","content":"写一份报告"}),
        assistant(2, "t", "我先看看"),
        event(
            3,
            "t",
            "interrupted",
            json!({"message":"Server restarted; send a new message to continue"}),
        ),
    ]);
    let note = rows.last().unwrap();
    assert_eq!(note["failed"], true);
    assert_eq!(note["retryable"], true);
    let text = note["text"].as_str().unwrap();
    assert!(text.contains("重启"), "{text}");
    assert!(
        !serde_json::to_string(&rows)
            .unwrap()
            .contains("Server restarted")
    );
}

#[test]
fn ending_notes_for_every_failed_stopped_interrupted_combination() {
    let foreign = "Error: EACCES: permission denied, open '/Users/someone/.claude/settings.json'";
    let server = "执行节点不在线。";
    for case in 0..128u8 {
        let [
            failed,
            stopped,
            interrupted,
            ran,
            server_line,
            latest,
            marked,
        ] = std::array::from_fn(|bit| case & (1 << bit) != 0);
        let said = if server_line { server } else { foreign };
        // What the server writes: every message is queued first, and Stop marks the run it
        // halts before it looks at its status, so a queued run gets the mark as well.
        let mut entries = vec![
            prompt(1, "t", "Tidy up the settings"),
            event(2, "t", "queued", json!({"message":"Bot message saved"})),
        ];
        if ran {
            entries.push(event(3, "t", "running", json!({"provider":"claude"})));
        }
        if interrupted {
            entries.push(event(
                4,
                "t",
                "interrupted",
                json!({"message":"Server restarted; send a new message to continue"}),
            ));
        }
        if stopped && marked {
            entries.push(event(
                5,
                "t",
                "delegation_stopped",
                json!({"message":"Source and delegated work stopped by the owner"}),
            ));
        }
        if stopped {
            entries.push(event(
                6,
                "t",
                "stopped",
                json!({"message":"Stopped by user"}),
            ));
        }
        if failed {
            entries.push(event(7, "t", "failed", json!({"message":said})));
        }
        if !latest {
            entries.push(prompt(8, "next", "One more look"));
        }
        let rows = bubbles(&entries, &[]);
        let reply = rows
            .iter()
            .find(|row| row["task_id"] == "t" && row["role"] == "assistant");
        let field = |key: &str| reply.map_or(Value::Null, |reply| reply[key].clone());
        let (note, detail) = if failed && server_line {
            let reason = genmubot_client_core::i18n::t_server(server);
            let note = t("执行没有完成{0}", &[&format!("{}{reason}", t("：", &[]))]);
            (note, Value::Null)
        } else if failed {
            (t("执行没有完成", &[]), json!(foreign))
        } else if interrupted {
            (t("这次没做完：Genmubot 中途重启了", &[]), Value::Null)
        } else if stopped && ran {
            (t("已停止", &[]), Value::Null)
        } else {
            // Nothing ended, or a run stopped while still queued: it never started.
            assert!(reply.is_none(), "{case:07b} {rows:?}");
            continue;
        };
        assert_eq!(field("end_note"), json!(note), "{case:07b}");
        assert_eq!(field("end_detail"), detail, "{case:07b}");
        assert_eq!(field("failed"), json!(failed || interrupted), "{case:07b}");
        assert_eq!(field("retryable"), json!(latest), "{case:07b}");
    }
}

#[test]
fn failure_code_belongs_to_the_last_attempt_even_with_partial_output() {
    for partial in [false, true] {
        let mut entries = vec![
            prompt(1, "t", "translate"),
            event(2, "t", "running", json!({"provider":"codex"})),
            event(3, "t", "fallback", json!({"from":"codex","to":"claude"})),
        ];
        if partial {
            entries.push(output(
                4,
                "t",
                json!({"type":"assistant","message":{"content":[{"type":"text","text":"draft"}]}}),
            ));
        }
        entries.push(event(
            5,
            "t",
            "failed",
            json!({"message":"HTTP 401","failure_code":"api_key_refused"}),
        ));
        let rows = bubbles(&entries, &[]);
        let row = rows.iter().find(|row| row["failed"] == true).unwrap();
        assert_eq!(row["failure_code"], "api_key_refused");
    }
}

#[test]
fn a_failed_reply_remembers_its_execution_node_through_model_fallback() {
    for node in ["server", "studio"] {
        let rows = bubbles(
            &[
                prompt(1, "t", "translate"),
                event(
                    2,
                    "t",
                    "running",
                    json!({
                        "provider":"codex", "execution_node":node, "execution_owner":"private-owner"
                    }),
                ),
                event(3, "t", "fallback", json!({"from":"codex","to":"claude"})),
                output(4, "t", json!({"type":"error","message":"401 Unauthorized"})),
                event(
                    5,
                    "t",
                    "failed",
                    json!({"message":"CLI exited unsuccessfully"}),
                ),
            ],
            &[],
        );
        let row = rows.iter().find(|row| row["failed"] == true).unwrap();
        assert_eq!(row["run"]["provider"], "claude");
        assert_eq!(row["run"]["execution_node"], node);
        assert!(!row.to_string().contains("private-owner"));
    }
}

#[test]
fn failures_stay_on_their_turn_and_only_the_latest_can_be_retried() {
    let rows = dialogue(&[
        json!({"id":1,"task_id":"old","kind":"user_message","content":"旧请求"}),
        output(
            2,
            "old",
            json!({"type":"result","subtype":"error","errors":["429 Too Many Requests"]}),
        ),
        event(
            5,
            "old",
            "failed",
            json!({"message":"CLI did not emit a successful terminal result; inspect persisted events"}),
        ),
        json!({"id":3,"task_id":"latest","kind":"user_message","content":"新请求"}),
        event(
            4,
            "latest",
            "failed",
            json!({"error":"Request failed: Bearer synthetic-credential","api_key":"other-credential"}),
        ),
    ]);
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[1]["task_id"], "old");
    assert_eq!(rows[1]["failed"], true);
    assert_eq!(rows[1]["retryable"], false);
    assert!(rows[1]["text"].as_str().unwrap().contains("额度"));
    assert_eq!(rows[3]["retryable"], true);
    assert!(
        !serde_json::to_string(&rows)
            .unwrap()
            .contains("synthetic-credential")
    );
}

#[test]
fn fallback_hides_the_spent_engines_failure_and_does_not_claim_the_turn_failed() {
    let rows = dialogue(&[
        output(
            1,
            "t",
            json!({"type":"result","subtype":"error","errors":["429"]}),
        ),
        event(2, "t", "fallback", json!({"from":"codex","to":"claude"})),
        assistant(3, "t", "已完成"),
    ]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["text"], "已完成");
    assert_eq!(rows[1]["failed"], false);
    assert_eq!(rows[1]["text"], "codex 的额度用完了，换成 claude 接着做");
    // A turn that began on a vendor's key says the bill moved to the other CLI's own account.
    let rows = dialogue(&[
        output(
            1,
            "t",
            json!({"type":"result","subtype":"error","errors":["429"]}),
        ),
        event(
            2,
            "t",
            "fallback",
            json!({"from":"claude","from_vendor":"DeepSeek","to":"codex"}),
        ),
        assistant(3, "t", "已完成"),
    ]);
    assert_eq!(rows[1]["failed"], false);
    assert_eq!(
        rows[1]["text"],
        "DeepSeek 的 Key 被限流或余额不足，换成 codex（用它自己的登录）接着做"
    );
    // CLI -> vendor quota fallback displays `to_vendor` rather than raw engine name.
    let rows = dialogue(&[
        event(
            1,
            "t",
            "fallback",
            json!({"from":"codex","to":"codex","to_vendor":"Ollama","provider":"codex","vendor":"ollama","reason":"limited"}),
        ),
        assistant(2, "t", "已完成"),
    ]);
    assert_eq!(rows[1]["failed"], false);
    assert_eq!(rows[1]["text"], "codex 的额度用完了，换成 Ollama 接着做");
    // Vendor -> vendor quota fallback omits the CLI-login parenthetical.
    let rows = dialogue(&[
        event(
            1,
            "t",
            "fallback",
            json!({"from":"claude","from_vendor":"DeepSeek","to":"codex","to_vendor":"OpenRouter","provider":"codex","vendor":"openrouter","reason":"limited"}),
        ),
        assistant(2, "t", "已完成"),
    ]);
    assert_eq!(rows[1]["failed"], false);
    assert_eq!(
        rows[1]["text"],
        "DeepSeek 的 Key 被限流或余额不足，换成 OpenRouter 接着做"
    );
    // Vendor -> vendor upstream error fallback uses plain-language upstream-failover wording.
    let rows = dialogue(&[
        output(
            1,
            "t",
            json!({"type":"result","subtype":"error","errors":["API Error: 503 Service Unavailable"]}),
        ),
        event(
            2,
            "t",
            "fallback",
            json!({"from":"claude","from_vendor":"DeepSeek","to":"codex","to_vendor":"OpenRouter","provider":"codex","vendor":"openrouter","reason":"upstream_error"}),
        ),
        assistant(3, "t", "已完成"),
    ]);
    assert_eq!(rows[1]["failed"], false);
    assert_eq!(
        rows[1]["text"],
        "DeepSeek 上游临时故障，已自动切换至 OpenRouter 继续完成"
    );
    // CLI -> vendor upstream error fallback uses `from` and `to_vendor`.
    let rows = dialogue(&[
        event(
            1,
            "t",
            "fallback",
            json!({"from":"claude","to":"codex","to_vendor":"Ollama","provider":"codex","vendor":"ollama","reason":"upstream_error"}),
        ),
        assistant(2, "t", "已完成"),
    ]);
    assert_eq!(rows[1]["failed"], false);
    assert_eq!(
        rows[1]["text"],
        "claude 上游临时故障，已自动切换至 Ollama 继续完成"
    );
}

#[test]
fn a_secret_inside_an_encoded_gmail_subject_body_or_file_name_is_redacted_after_decoding() {
    use base64::Engine as _;
    let standard = base64::engine::general_purpose::STANDARD;
    let hidden = "Token=fixture-secret and stored-secret";
    let message = format!(
        "To: synthetic@example.invalid\r\nSubject: =?UTF-8?B?{}?=\r\nMIME-Version: 1.0\r\n\
        Content-Type: multipart/mixed; boundary=b\r\n\r\n\
        --b\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n\
        --b\r\nContent-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n\
        --b\r\nContent-Type: text/plain\r\nContent-Disposition: attachment; filename=\"=?UTF-8?B?{}?=\"\r\n\r\nx\r\n--b--\r\n",
        standard.encode("stored-secret"),
        standard.encode(hidden),
        standard.encode(format!("<p>{hidden}</p>")),
        standard.encode("stored-secret.txt"),
    );
    // Nothing in the source itself matches: the filter has to run on what it decodes to.
    assert!(!message.contains("secret"));
    let entry = json!({"id":"action","task_id":"t","connector":"gmail","status":"pending",
        "payload_hash":"original-hash","request":{"method":"POST","path":"/users/me/messages/send",
            "query":{"api_key":"stored-secret"},"body":{"raw":URL_SAFE_NO_PAD.encode(&message)}}});
    let rows = dialogue(&[entry]);
    let preview = &rows[0]["action"]["gmail_preview"];
    assert_eq!(preview["subject"], "[redacted]");
    for part in ["plain", "laid_out"] {
        let said = preview["body"][part].as_str().unwrap();
        assert!(said.contains("Token=[redacted] and [redacted]"), "{said}");
    }
    assert_eq!(preview["files"], json!(["[redacted].txt"]));
    assert!(!rows[0].to_string().contains("secret"));
}

#[test]
fn gmail_preview_decodes_base64url_then_redacts_and_preserves_original_hash() {
    use base64::Engine as _;
    let message = "To: synthetic@example.invalid\r\nSubject: 审批预览\r\n\r\nToken=fixture-secret and stored-secret";
    for raw in [URL_SAFE.encode(message), URL_SAFE_NO_PAD.encode(message)] {
        let entry = json!({"id":"action","task_id":"t","connector":"gmail","status":"pending",
            "payload_hash":"original-hash","request":{"method":"POST","path":"/users/me/messages/send",
                "query":{"api_key":"stored-secret"},"body":{"raw":raw,"threadId":"test-thread"}}});
        let rows = dialogue(&[entry]);
        let action = &rows[0]["action"];
        assert_eq!(action["payload_hash"], "original-hash");
        assert_eq!(action["request"]["body"]["threadId"], "test-thread");
        assert!(action["request"]["body"].get("raw").is_none());
        let preview = &action["gmail_preview"];
        assert_eq!(preview["subject"], "审批预览");
        assert_eq!(preview["to"], "synthetic@example.invalid");
        assert_eq!(preview["body"]["plain"], "Token=[redacted] and [redacted]");
        let projected = rows[0].to_string();
        assert!(!projected.contains("fixture-secret"));
        assert!(!projected.contains("stored-secret"));
        assert!(!projected.contains(&raw));
    }
    let missing = json!({"id":"action","task_id":"t","connector":"gmail","status":"pending",
        "payload_hash":"original-hash","request":{"method":"POST","path":"/users/me/messages/send",
            "body":{"raw":"not valid base64url!"}}});
    let rows = dialogue(&[missing]);
    assert!(
        rows[0]["action"]
            .get("gmail_preview")
            .is_some_and(Value::is_null)
    );
    assert!(rows[0]["action"]["request"]["body"].get("raw").is_none());
}

#[test]
fn a_running_task_shows_the_tool_it_waits_on_and_nothing_once_it_hears_back() {
    let call = |id, name: &str| {
        output(
            id,
            "t",
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"Let me look."},{"type":"tool_use","name":name}]}}),
        )
    };
    let back = |id| {
        output(
            id,
            "t",
            json!({"type":"user","message":{"content":[{"type":"tool_result"}]}}),
        )
    };
    let step = |entries: &[Value]| running_step(entries, "t");
    assert_eq!(step(&[]), None);
    assert_eq!(step(&[call(1, "Bash")]).as_deref(), Some("command:1"));
    assert_eq!(step(&[call(1, "Bash"), back(2)]), None);
    assert_eq!(
        step(&[call(1, "Bash"), back(2), call(3, "Edit")]).as_deref(),
        Some("edit:2")
    );
    assert_eq!(
        step(&[call(1, "mcp__genmubot__send_file")]).as_deref(),
        Some("tool:1")
    );
    assert_eq!(running_step(&[call(1, "Bash")], "other"), None);
    let streamed = output(
        1,
        "t",
        json!({"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"tool_use","name":"WebSearch"}}}),
    );
    assert_eq!(step(&[streamed]).as_deref(), Some("search:1"));
    let codex =
        |id, kind: &str, item: &str| output(id, "t", json!({"type":kind,"item":{"type":item}}));
    assert_eq!(
        step(&[codex(1, "item.started", "command_execution")]).as_deref(),
        Some("command:1")
    );
    assert_eq!(
        step(&[
            codex(1, "item.started", "command_execution"),
            codex(2, "item.completed", "command_execution")
        ]),
        None
    );
    assert_eq!(step(&[codex(1, "item.started", "reasoning")]), None);
    // The same kind again keeps its turn, so the line beside the dots stays put.
    assert_eq!(
        step(&[
            call(1, "Read"),
            back(2),
            call(3, "Grep"),
            back(4),
            call(5, "Read")
        ])
        .as_deref(),
        Some("read:1")
    );
    // A connector call is named by its connector, from Claude's input or Codex's arguments.
    let connector = |id, input: Value| {
        output(
            id,
            "t",
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"mcp__genmubot__connector_request","input":input}]}}),
        )
    };
    assert_eq!(
        step(&[
            call(1, "Bash"),
            back(2),
            connector(
                3,
                json!({"connector":"github","method":"GET","path":"/user"})
            )
        ])
        .as_deref(),
        Some("github:2")
    );
    assert_eq!(step(&[connector(1, json!({}))]).as_deref(), Some("tool:1"));
    let codex_call = output(
        1,
        "t",
        json!({"type":"item.started","item":{"type":"mcp_tool_call","server":"genmubot","tool":"connector_call","arguments":"{\"connector\":\"notion\",\"tool\":\"search\"}"}}),
    );
    assert_eq!(step(&[codex_call]).as_deref(), Some("notion:1"));
    // The chat API's slimmed shape (server bot_workbench::slim_output): arguments as an object.
    let slimmed = output(
        1,
        "t",
        json!({"type":"item.started","item":{"id":"m","type":"mcp_tool_call","tool":"connector_request","arguments":{"connector":"gmail"}}}),
    );
    assert_eq!(step(&[slimmed]).as_deref(), Some("gmail:1"));
    // Claude streams a connector call's start before its input: the same call, not a change.
    let opened = |id| {
        output(
            id,
            "t",
            json!({"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"tool_use","name":"mcp__genmubot__connector_request","input":{}}}}),
        )
    };
    let github = || json!({"connector":"github"});
    assert_eq!(
        step(&[
            opened(1),
            connector(2, github()),
            back(3),
            opened(4),
            connector(5, github())
        ])
        .as_deref(),
        Some("github:1")
    );
    assert_eq!(step(&[opened(1)]), None);
}

#[test]
fn a_task_list_is_the_last_one_written_whichever_engine_wrote_it() {
    let claude = |id, steps: Value| {
        output(
            id,
            "t",
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"mcp__genmubot__task_plan","input":{"steps":steps}}]}}),
        )
    };
    let listed = |entries: &[Value]| plan(entries, "t", &[]);
    assert!(listed(&[]).is_empty());
    let first = claude(
        1,
        json!([{"text":"查","status":"in_progress"},{"text":" 改 ","status":"pending"},{"text":" ","status":"pending"}]),
    );
    let pair = |text: &str, status: &str| (text.to_owned(), status.to_owned(), 0, vec![]);
    assert_eq!(
        listed(std::slice::from_ref(&first)),
        [pair("查", "in_progress"), pair("改", "pending")]
    );
    let second = claude(
        2,
        json!([{"text":"查","status":"completed"},{"text":"改","status":"in_progress"}]),
    );
    assert_eq!(
        listed(&[first.clone(), second.clone()]),
        [pair("查", "completed"), pair("改", "in_progress")]
    );
    assert!(plan(std::slice::from_ref(&first), "other", &[]).is_empty());
    // Writing the list is not a step: the line beside the dots stays as it was.
    assert_eq!(running_step(&[first, second], "t"), None);

    // Codex: the same tool as an MCP call, and its own plan from the bridge or from exec.
    let item = |id, kind: &str, item: Value| output(id, "t", json!({"type":kind,"item":item}));
    let called = item(
        1,
        "item.started",
        json!({"type":"mcp_tool_call","tool":"task_plan","arguments":{"steps":[{"text":"查","status":"in_progress"}]}}),
    );
    assert_eq!(
        listed(std::slice::from_ref(&called)),
        [pair("查", "in_progress")]
    );
    assert_eq!(running_step(&[called], "t"), None);
    let own = item(
        2,
        "item.updated",
        json!({"type":"todo_list","items":[{"text":"查","status":"in_progress"},{"text":"改","completed":true},{"text":"测","completed":false}]}),
    );
    assert_eq!(
        listed(std::slice::from_ref(&own)),
        [
            pair("查", "in_progress"),
            pair("改", "completed"),
            pair("测", "pending")
        ]
    );
    assert_eq!(running_step(&[own], "t"), None);
}

#[test]
fn a_finished_task_keeps_its_list_with_the_time_each_step_took() {
    let todo = |id, at: &str, todos: Value| {
        let mut entry = output(
            id,
            "t",
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"TodoWrite","input":{"todos":todos}}]}}),
        );
        entry["created_at"] = json!(at);
        entry
    };
    let called = |id, blocks: Value| {
        output(
            id,
            "t",
            json!({"type":"assistant","message":{"content":blocks}}),
        )
    };
    let mut entries = vec![
        json!({"id":1,"task_id":"t","kind":"user_message","origin":"user","content":"做吧","created_at":"2026-11-13 10:00:00"}),
        // Before there is a list, a call counts toward no step.
        called(10, json!([{"type":"tool_use","name":"Bash","input":{}}])),
        todo(
            2,
            "2026-11-13 10:00:05",
            json!([{"content":"查 token=synthetic-title","status":"in_progress"},{"content":"改","status":"pending"}]),
        ),
        called(
            11,
            json!([
                {"type":"tool_use","name":"Read","input":{}},
                {"type":"tool_use","name":"mcp__genmubot__connector_request","input":{"connector":"github"}},
                {"type":"tool_use","name":"Grep","input":{}}
            ]),
        ),
        todo(
            3,
            "2026-11-13T10:00:35Z",
            json!([{"content":"查 token=synthetic-title","status":"completed"},{"content":"改","status":"completed"}]),
        ),
        assistant(4, "t", "好了"),
    ];
    let step = |text: &str, secs, tools: &[&str]| {
        let tools = tools.iter().map(|t| t.to_string()).collect();
        (text.to_owned(), "completed".to_owned(), secs, tools)
    };
    assert_eq!(
        plan(&entries, "t", &[]),
        [
            step("查 token=[redacted]", 30, &["read", "github"]),
            step("改", 0, &[])
        ]
    );
    // Writing the list is not a step of the work.
    assert_eq!(running_step(&entries, "t"), None);

    let rows = dialogue(&entries);
    let at = |role: &str| rows.iter().position(|row| row["role"] == role).unwrap();
    assert!(at("user") < at("plan") && at("plan") < at("assistant"));
    assert_eq!(
        rows[at("plan")]["steps"],
        json!([
            ["查 token=[redacted]", "completed", 30, ["read", "github"]],
            ["改", "completed", 0, []]
        ])
    );

    // A running task shows its list under the dots instead.
    entries.last_mut().unwrap()["task"] = json!({"status":"running"});
    assert!(dialogue(&entries).iter().all(|row| row["role"] != "plan"));

    // A quiet routine with nothing to report leaves the chat as it was.
    let quiet = [
        json!({"id":1,"task_id":"q","kind":"user_message","origin":"quiet","content":"看看邮箱","task":{"status":"completed"}}),
        output(
            2,
            "q",
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"TodoWrite","input":{"todos":[{"content":"查","status":"completed"}]}}]}}),
        ),
        assistant(3, "q", SILENT),
    ];
    assert_eq!(plan(&quiet, "q", &[]).len(), 1);
    assert!(dialogue(&quiet).is_empty());
}

#[test]
fn a_reply_keeps_the_model_its_run_used() {
    let rows = dialogue(&[
        json!({"id":1,"task_id":"t","kind":"user_message","content":"hi"}),
        event(
            2,
            "t",
            "running",
            json!({"provider":"claude","vendor":null,"model":"claude-opus-5-5","access":"full"}),
        ),
        assistant(3, "t", "hello"),
    ]);
    let reply = rows.iter().find(|row| row["role"] == "assistant").unwrap();
    assert_eq!(
        reply["run"],
        json!({"provider":"claude","vendor":null,"model":"claude-opus-5-5"})
    );
    // A backup that takes over labels the replies after it.
    let rows = dialogue(&[
        event(
            2,
            "t",
            "running",
            json!({"provider":"codex","vendor":null,"model":"gpt-5.5"}),
        ),
        assistant(3, "t", "before"),
        event(
            4,
            "t",
            "fallback",
            json!({"from":"codex","to":"claude","provider":"claude","vendor":null,"model":"opus"}),
        ),
        assistant(5, "t", "after"),
    ]);
    let runs: Vec<_> = rows
        .iter()
        .filter(|row| row["role"] == "assistant" && row["notice"] != true)
        .map(|row| row["run"]["model"].clone())
        .collect();
    assert_eq!(runs, [json!("gpt-5.5"), json!("opus")]);
}

#[test]
fn only_a_running_tasks_newest_reply_is_streaming() {
    let mut first = assistant(2, "t", "one");
    first["task"] = json!({"status":"running"});
    let rows = dialogue(&[first, assistant(3, "t", "two")]);
    let streaming: Vec<_> = rows.iter().map(|row| row["streaming"].clone()).collect();
    assert_eq!(streaming, [json!(false), json!(true)]);
}

fn bubbles(entries: &[Value], active: &[&str]) -> Vec<Value> {
    let (mut rows, models) = dialogue_with_models(entries);
    for row in &mut rows {
        if let Some(id) = row["id"].as_i64() {
            row["entry"] = json!(id);
        }
    }
    let thinking = active
        .iter()
        .map(|task| (task.to_string(), "bot".to_owned(), String::new()))
        .collect::<Vec<_>>();
    reply_bubbles(rows, &thinking, &models)
}

#[test]
fn acknowledged_follow_ups_keep_the_single_live_reply_below_the_new_instructions() {
    let follow_up = |id: i64, text: &str| {
        let mut update = prompt(id, &format!("q-{id}"), text);
        update["continuation_reason"] = "follow_up".into();
        update["follow_up_to"] = "t".into();
        update
    };
    let mut entries = vec![
        prompt(1, "t", "first"),
        assistant(2, "t", "before"),
        follow_up(3, "extra"),
        event(4, "q-3", "completed", json!({"follow_up":"t"})),
        follow_up(5, "also"),
        event(6, "q-5", "completed", json!({"follow_up":"t"})),
    ];
    for live in [true, false] {
        if !live {
            entries.extend([
                assistant(7, "t", "after"),
                event(8, "t", "completed", json!({})),
            ]);
        }
        let rows = bubbles(&entries, if live { &["t"] } else { &[] });
        assert_eq!(rows.len(), 4, "{rows:?}");
        assert_eq!(rows[0]["text"], "first");
        assert_eq!(rows[1]["text"], "extra");
        assert_eq!(rows[2]["text"], "also");
        assert_eq!(rows[3]["id"], "reply:t:0");
        assert_eq!(rows[3]["streaming"], live);
        assert!(rows[3].to_string().contains("before"));
        if !live {
            assert!(rows[3].to_string().contains("after"));
        }
    }
}

fn prompt(id: i64, task: &str, text: &str) -> Value {
    json!({"id":id,"task_id":task,"kind":"user_message","origin":"user","content":text})
}

#[test]
fn task_execution_uses_the_recorded_attempt_before_and_after_the_reply() {
    let mut entries = vec![
        prompt(1, "t", "开始"),
        event(2, "t", "running", json!({"provider":"codex"})),
        event(
            3,
            "t",
            "execution",
            json!({
                "node":{"kind":"sandbox","private_path":"/service"},
                "access":"workspace","workspace_read_only":true,
                "network":"proxy","sudo":false,"argv":["private"]
            }),
        ),
    ];
    let rows = bubbles(&entries, &["t"]);
    assert_eq!(rows[1]["text"], "");
    assert_eq!(
        rows[1]["activity"]["execution"],
        json!({
            "node":{"kind":"sandbox"},"access":"workspace","workspace_read_only":true,
            "network":"proxy","sudo":false
        })
    );
    entries.extend([
        assistant(4, "t", "换模型前的回复"),
        event(5, "t", "fallback", json!({"from":"codex","to":"claude"})),
    ]);
    let rows = bubbles(&entries, &["t"]);
    assert!(rows[2]["activity"]["execution"].is_null());

    entries.extend([
        event(
            6,
            "t",
            "execution",
            json!({"node":{"kind":"sandbox"},"access":"workspace","network":"restricted","sudo":false}),
        ),
        event(
            7,
            "t",
            "runner_notice",
            json!({"reason":"execution_permission","message":"命令尝试写入只读位置，写入已被拒绝。"}),
        ),
        event(
            8,
            "t",
            "failed",
            json!({"message":"公司权限已更新或过期，请重新运行"}),
        ),
    ]);
    let rows = bubbles(&entries, &[]);
    let reply = rows
        .iter()
        .rev()
        .find(|row| row["role"] == "assistant")
        .unwrap();
    assert_eq!(reply["streaming"], false);
    assert_eq!(reply["activity"]["execution"]["network"], "restricted");
    assert!(
        reply["end_note"]
            .as_str()
            .unwrap()
            .contains("公司权限已更新或过期")
    );
    assert!(rows.iter().any(|row| {
        row["role"] == "system" && row["text"] == "命令尝试写入只读位置，写入已被拒绝。"
    }));
    entries.extend([
        event(9, "t", "fallback", json!({"from":"claude","to":"codex"})),
        event(10, "t", "runner_notice", json!({"reason":"execution_permission","tool":"private-unknown-name","message":"引擎拒绝了这一步。只读的 Bot 要在 Bot 设置里把「文件」调高才能改文件、跑命令；服务器数据、密钥和别人的文件一直受保护，调高也不行；卡片上没允许的一步也会这样。"})),
        event(11, "t", "execution", json!({"node":{"kind":"desktop","name":"设计电脑"},"access":"workspace","network":"direct","sudo":false})),
        event(12, "t", "runner_notice", json!({"reason":"execution_permission","tool":"connector","message":"引擎拒绝了这一步。只读的 Bot 要在 Bot 设置里把「文件」调高才能改文件、跑命令；服务器数据、密钥和别人的文件一直受保护，调高也不行；卡片上没允许的一步也会这样。","tool_input":{"path":"private-path"}})),
    ]);
    let rows = bubbles(&entries, &[]);
    let activity = &rows
        .iter()
        .find(|row| row["role"] == "assistant" && row["activity"].is_object())
        .unwrap()["activity"];
    assert_eq!(activity["execution"]["node"]["kind"], "desktop");
    assert!(rows.iter().any(|row| {
        row["execution_permission"] == true
            && row["text"]
                .as_str()
                .is_some_and(|s| s.starts_with("Genmubot 连接器\u{2003}"))
    }));
    assert!(!json!(rows).to_string().contains("private-"));
}

#[test]
fn a_reply_bubble_grows_in_place_and_its_plan_stays_inside_when_done() {
    let mut entries = vec![prompt(1, "t", "开始")];
    let rows = bubbles(&entries, &["t"]);
    let key = rows[1]["id"].clone();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["text"], "");
    assert_eq!(rows[1]["streaming"], true);

    entries.extend([
        event(2, "t", "running", json!({"provider":"codex","model":"a"})),
        assistant(3, "t", "先查一下"),
        assistant(4, "t", "## 查到了\n\n- 第一项"),
        output(5, "t", json!({"type":"assistant","message":{"content":[{
            "type":"tool_use","name":"TodoWrite","input":{"todos":[{"content":"检查","status":"completed"}]}
        }]}})),
        assistant(6, "t", "完成"),
    ]);
    let rows = bubbles(&entries[..4], &["t"]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["id"], key);
    assert_eq!(rows[1]["parts"][0]["text"], "先查一下");
    assert_eq!(
        rows[1]["parts"][1]["text"],
        entries[3]["event"]["data"]["message"]["content"][0]["text"]
    );
    assert!(has_entry(&rows[1], 4));

    let rows = bubbles(&entries, &[]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["id"], key);
    assert_eq!(rows[1]["streaming"], false);
    assert_eq!(rows[1]["parts"][2]["text"], "完成");
    assert_eq!(rows[1]["steps"][0][0], "检查");
    assert_eq!(entry_ids(&rows[1]).collect::<Vec<_>>(), [3, 4, 6]);
}

#[test]
fn a_run_still_going_counts_its_changes_until_the_recorded_ones_replace_them() {
    let mut running = event(2, "t", "running", json!({}));
    running["event"]["created_at"] = json!("2026-11-28T10:00:00Z");
    let mut entries = vec![prompt(1, "t", "改一下"), running, assistant(3, "t", "在改")];
    entries[2]["task"] = json!({"status":"running",
        "changing":[{"path":"a.rs","before":"b","after":"a","added":2,"removed":1}]});
    let rows = bubbles(&entries, &["t"]);
    let changes: Vec<&Value> = rows.iter().filter(|row| row["role"] == "changes").collect();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["id"], "changing:t");
    assert_eq!(changes[0]["files"][0]["added"], 2);
    assert_eq!(changes[0]["task_status"], "running");
    assert!(rows[1]["activity"]["started_ms"].is_number());

    entries.push(event(
        4,
        "t",
        "file_changes",
        json!({"files":[{"path":"a.rs","added":3,"removed":1}]}),
    ));
    let rows = bubbles(&entries, &["t"]);
    let changes: Vec<&Value> = rows.iter().filter(|row| row["role"] == "changes").collect();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["files"][0]["added"], 3);
}

#[test]
fn approval_time_is_a_union_of_blocking_intervals_only() {
    let stamped = |sec, kind, id, blocking| {
        let mut entry = event(
            sec,
            "t",
            kind,
            json!({"action_id":id, "waits_for_approval":blocking}),
        );
        entry["event"]["created_at"] = json!(format!("2026-11-28T10:00:{sec:02}Z"));
        entry
    };
    let run = |entries: &[Value]| work_activity(&entries.iter().collect::<Vec<_>>(), None, &[]);
    for terminal in ["completed", "stopped", "interrupted", "failed"] {
        let mut events = vec![
            stamped(0, "running", "", false),
            stamped(1, "connector_action", "a", true),
            stamped(2, "connector_action", "notice", false),
            stamped(3, "connector_action", "b", true),
            stamped(4, "connector_action_started", "a", false),
            stamped(5, "connector_action_finished", "a", false),
        ];
        let live = run(&events);
        assert_eq!(
            live["waiting_since_ms"],
            live["started_ms"].as_i64().unwrap() + 1000
        );
        events.extend([
            stamped(6, "connector_action_finished", "b", false),
            stamped(8, "connector_action", "c", true),
            stamped(11, terminal, "", false),
            stamped(12, "connector_action_finished", "c", false),
        ]);
        let finished = run(&events);
        assert_eq!(finished["elapsed_secs"], 3);
        assert_eq!(finished["waited_ms"], 8000);
        assert!(finished["waiting_since_ms"].is_null());
    }
}

#[test]
fn task_activity_uses_recorded_runtime_and_named_delegation_results() {
    let stamped = |id, kind, at: &str, data| {
        let mut entry = event(id, "t", kind, data);
        entry["event"]["created_at"] = json!(at);
        entry
    };
    let mut entries = vec![
        prompt(1, "t", "先排队"),
        stamped(2, "running", "2026-11-28T10:00:00.900Z", json!({})),
        stamped(
            3,
            "delegated",
            "2026-11-28T10:00:03.000Z",
            json!({"task_id":"child","name":"复核 Bot"}),
        ),
        assistant(4, "t", "我已提交复核"),
        stamped(5, "completed", "2026-11-28T10:00:20.500Z", json!({})),
    ];
    entries[4]["task"] = json!({"status":"completed","active_descendants":1});
    let rows = bubbles(&entries, &["t"]);
    let live = &rows[1]["activity"];
    assert!(live["started_ms"].is_number());
    assert!(live["elapsed_secs"].is_null(), "the child is still working");
    assert_eq!(
        live["bots"],
        json!([{"name":"复核 Bot","status":"delegated"}])
    );

    entries.push(stamped(
        6,
        "delegation_result",
        "2026-11-28T10:01:13.050Z",
        json!({"task_id":"child","status":"waiting","report_task_id":"internal"}),
    ));
    // A follow-up report can leave the parent snapshot's active count higher than its
    // named stages. The real child result is sufficient to freeze the elapsed time.
    entries[5]["task"] = json!({"status":"completed","active_descendants":1});
    let rows = bubbles(&entries, &[]);
    let finished = &rows[1]["activity"];
    assert_eq!(finished["elapsed_secs"], 72);
    assert_eq!(finished["finished"], true);
    assert_eq!(
        finished["bots"],
        json!([{"name":"复核 Bot","status":"waiting"}])
    );
    assert!(rows[1]["steps"].is_null());
    assert!(!finished.to_string().contains("internal"));

    entries.remove(1);
    let rows = bubbles(&entries, &[]);
    assert!(
        rows[1]["activity"]["elapsed_secs"].is_null(),
        "no recorded start time"
    );
}

#[test]
fn a_queued_or_steering_message_leaves_each_reply_below_its_own_prompt() {
    let mut entries = vec![
        prompt(1, "first", "先做第一件事"),
        assistant(2, "first", "已经开始"),
        prompt(3, "second", "中途补充"),
        assistant(4, "first", "上一轮后续"),
    ];
    let queued = bubbles(&entries, &["first"]);
    assert_eq!(queued.len(), 3);
    assert_eq!(queued[1]["id"], "reply:first:0");
    assert_eq!(queued[1]["text"], "已经开始\n\n上一轮后续");
    assert_eq!(queued[1]["streaming"], true);
    assert_eq!(queued[2]["id"], 3);

    let steered = bubbles(&entries, &["second"]);
    assert_eq!(steered.len(), 4);
    assert_eq!(steered[1]["id"], queued[1]["id"]);
    assert_eq!(steered[1]["streaming"], false);
    assert_eq!(steered[2]["id"], queued[2]["id"]);
    assert_eq!(steered[3]["id"], "reply:second:0");
    assert_eq!(steered[3]["streaming"], true);
    entries.push(assistant(5, "second", "按补充继续"));
    let finished = bubbles(&entries, &[]);
    assert_eq!(finished[3]["id"], steered[3]["id"]);
    assert_eq!(finished[3]["text"], "按补充继续");
}

#[test]
fn the_actual_model_splits_a_reply_before_new_words_and_ids_are_scoped_to_it() {
    let running = |id, model, vendor| {
        event(
            id,
            "t",
            "running",
            json!({"provider":"codex","model":model,"vendor":vendor}),
        )
    };
    // Another runner can reuse its message ids. Only snapshots within the same model phase merge.
    let words = |id, text| {
        output(
            id,
            "t",
            json!({
                "type":"assistant","message":{"id":"shared","content":[{"type":"text","text":text}]}
            }),
        )
    };
    let mut entries = vec![
        prompt(1, "t", "问题"),
        running(2, "a", None::<&str>),
        words(3, "模型甲答复"),
        running(4, "a", None),
    ];
    let rows = bubbles(&entries, &["t"]);
    assert_eq!(rows.len(), 2);
    let first = rows[1]["id"].clone();

    entries.push(running(5, "b", None));
    let rows = bubbles(&entries, &["t"]);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1]["id"], first);
    assert_eq!(rows[1]["run"]["model"], "a");
    assert_eq!(rows[1]["streaming"], false);
    assert_eq!(rows[2]["text"], "");
    assert_eq!(rows[2]["streaming"], true);
    assert_eq!(rows[2]["run"]["model"], "b");
    let second = rows[2]["id"].clone();

    entries.extend([
        words(6, "模型乙答复"),
        running(7, "b", Some("other-source")),
        words(8, "另一个来源"),
        running(9, "a", None),
        words(10, "模型甲重新接手"),
    ]);
    let rows = bubbles(&entries, &[]);
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[1]["id"], first);
    assert_eq!(rows[2]["id"], second);
    assert_eq!(rows[1]["text"], "模型甲答复");
    assert_eq!(rows[2]["text"], "模型乙答复");
    assert_eq!(rows[3]["run"]["vendor"], "other-source");
    assert_eq!(rows[3]["text"], "另一个来源");
    assert_eq!(rows[4]["text"], "模型甲重新接手");
    assert_eq!(rows[4]["run"]["model"], "a");
    assert_ne!(rows[4]["id"], first);
}

#[test]
fn sent_files_stay_with_their_bot_reply_and_model_phase() {
    let sent = |id, task, bot, name| {
        let mut entry = event(
            id,
            task,
            "bot_file",
            json!({"file":{"id":format!("f{id}"),"bot_id":bot,"filename":name}}),
        );
        entry["task"] = json!({"bot_id":bot});
        entry
    };
    let entries = [
        prompt(1, "wiki", "生成网页预览"),
        event(
            2,
            "wiki",
            "running",
            json!({"provider":"claude","model":"claude-sonnet"}),
        ),
        sent(3, "wiki", "wiki-bot", "draft.html"),
        assistant(4, "wiki", "已生成页面。"),
        prompt(5, "other", "生成表格"),
        event(
            6,
            "other",
            "running",
            json!({"provider":"gemini","model":"gemini-pro"}),
        ),
        sent(7, "other", "other-bot", "report.csv"),
        sent(8, "wiki", "wiki-bot", "preview.html"),
        event(
            9,
            "wiki",
            "fallback",
            json!({"from":"claude","to":"codex","model":"gpt-5.5"}),
        ),
        assistant(10, "wiki", "已补充说明。"),
        sent(11, "wiki", "wiki-bot", "notes.md"),
    ];
    let raw = dialogue(&entries);
    for (id, model, phase) in [
        (3, "claude-sonnet", 0),
        (8, "claude-sonnet", 0),
        (11, "gpt-5.5", 1),
    ] {
        let row = raw.iter().find(|row| row["id"] == id).unwrap();
        assert_eq!(row["role"], "file");
        assert_eq!(row["run"]["model"], model);
        assert_eq!(row["model_phase"].as_u64().unwrap_or_default(), phase);
    }

    let shown = bubbles(&entries, &[]);
    let replies: Vec<_> = shown
        .iter()
        .filter(|row| row["role"] == "assistant")
        .collect();
    assert_eq!(replies.len(), 3);
    let first = replies
        .iter()
        .find(|row| row["run"]["model"] == "claude-sonnet")
        .unwrap();
    assert_eq!(first["task_id"], "wiki");
    assert_eq!(first["speaker"], "wiki-bot");
    assert_eq!(first["text"], "已生成页面。");
    assert_eq!(first["parts"].as_array().unwrap().len(), 1);
    assert_eq!(first["parts"][0]["id"], 4);
    assert_eq!(
        first["attachments"],
        json!([
            {"id":"f3","bot_id":"wiki-bot","filename":"draft.html"},
            {"id":"f8","bot_id":"wiki-bot","filename":"preview.html"},
        ])
    );
    assert!([3, 4, 8].into_iter().all(|id| has_entry(first, id)));
    assert!(!has_entry(first, 7) && !has_entry(first, 11));

    let second = replies
        .iter()
        .find(|row| row["run"]["model"] == "gpt-5.5")
        .unwrap();
    assert_eq!(second["task_id"], "wiki");
    assert_eq!(
        second["attachments"],
        json!([
            {"id":"f11","bot_id":"wiki-bot","filename":"notes.md"},
        ])
    );
    assert!(has_entry(second, 11) && !has_entry(second, 8));

    let other = replies
        .iter()
        .find(|row| row["task_id"] == "other")
        .unwrap();
    assert_eq!(other["speaker"], "other-bot");
    assert_eq!(
        other["attachments"],
        json!([
            {"id":"f7","bot_id":"other-bot","filename":"report.csv"},
        ])
    );
    assert!(has_entry(other, 7) && !has_entry(other, 8));
}

#[test]
fn a_file_only_turn_is_a_normal_bot_reply() {
    let file = json!({"id":"preview","bot_id":"wiki-bot","filename":"index.html"});
    let notes = json!({"id":"notes","bot_id":"wiki-bot","filename":"notes.md"});
    let rows = bubbles(
        &[
            event(
                1,
                "wiki",
                "running",
                json!({"provider":"claude","model":"claude-sonnet"}),
            ),
            event(2, "wiki", "bot_file", json!({"file":file})),
            event(3, "wiki", "bot_file", json!({"file":notes})),
        ],
        &[],
    );
    assert_eq!(rows.len(), 1);
    let reply = &rows[0];
    assert_eq!(reply["role"], "assistant");
    assert_eq!(reply["speaker"], "wiki-bot");
    assert_eq!(reply["run"]["model"], "claude-sonnet");
    assert_eq!(reply["text"], "index.html\n\nnotes.md");
    assert_eq!(reply["parts"], json!([]));
    assert_eq!(reply["attachments"], json!([file, notes]));
    assert!(has_entry(reply, 2) && has_entry(reply, 3));
}

#[test]
fn a_fallback_opens_a_new_bubble_and_final_words_keep_the_old_stream() {
    let mut entries = vec![
        prompt(1, "t", "问题"),
        event(
            2,
            "t",
            "running",
            json!({"provider":"claude","model":"first"}),
        ),
        output(
            3,
            "t",
            json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"m"}}}),
        ),
        output(
            4,
            "t",
            json!({"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":"换模型前已写的进展"}}}),
        ),
        event(5, "t", "fallback", json!({"from":"claude","to":"codex"})),
    ];
    let running = bubbles(&entries, &["t"]);
    assert_eq!(running.len(), 3);
    assert_eq!(running[1]["text"], "换模型前已写的进展");
    assert_eq!(running[1]["streaming"], false);
    assert_eq!(running[2]["streaming"], true);
    assert_eq!(running[2]["run"]["provider"], "codex");
    assert!(running[2]["end_note"].is_string());
    entries.push(output(
        6,
        "t",
        json!({"type":"result","subtype":"success","result":"备用模型完成"}),
    ));
    let finished = bubbles(&entries, &[]);
    assert_eq!(finished.len(), 3);
    assert_eq!(finished[1]["text"], running[1]["text"]);
    assert_eq!(finished[2]["id"], running[2]["id"]);
    assert_eq!(finished[2]["text"], "备用模型完成");
}

#[test]
fn cli_to_same_engine_vendor_fallback_without_running_event_opens_a_new_bubble() {
    let mut entries = vec![
        prompt(1, "t", "问题"),
        output(
            2,
            "t",
            json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"m"}}}),
        ),
        output(
            3,
            "t",
            json!({"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":"换模型前已写的进展"}}}),
        ),
        event(
            4,
            "t",
            "fallback",
            json!({
                "from": "codex",
                "from_vendor": null,
                "to": "codex",
                "to_vendor": "Ollama",
                "provider": "codex",
                "vendor": "ollama",
                "reason": "limited"
            }),
        ),
    ];
    let running = bubbles(&entries, &["t"]);
    assert_eq!(running.len(), 3);
    assert_eq!(running[1]["id"], "reply:t:0");
    assert_eq!(running[1]["text"], "换模型前已写的进展");
    assert_eq!(running[1]["streaming"], false);
    assert_eq!(running[2]["id"], "reply:t:1");
    assert_eq!(running[2]["streaming"], true);
    assert_eq!(running[2]["run"]["provider"], "codex");
    assert_eq!(running[2]["run"]["vendor"], "ollama");
    entries.push(output(
        5,
        "t",
        json!({"type":"result","subtype":"success","result":"Ollama 完成"}),
    ));
    let finished = bubbles(&entries, &[]);
    assert_eq!(finished.len(), 3);
    assert_eq!(finished[1]["id"], "reply:t:0");
    assert_eq!(finished[1]["text"], "换模型前已写的进展");
    assert_eq!(finished[2]["id"], "reply:t:1");
    assert_eq!(finished[2]["text"], "Ollama 完成");
    assert_eq!(finished[2]["run"]["provider"], "codex");
    assert_eq!(finished[2]["run"]["vendor"], "ollama");
}

#[test]
fn the_queue_place_is_the_newest_queued_event_until_the_run_starts() {
    let queued = |id, ahead: u64| event(id, "t", "queued", json!({"ahead": ahead}));
    assert_eq!(queue_ahead(&[], "t"), None);
    let saved = event(1, "t", "queued", json!({"message": "Bot message saved"}));
    assert_eq!(queue_ahead(std::slice::from_ref(&saved), "t"), None);
    let waiting = [saved, queued(2, 4), queued(3, 0)];
    assert_eq!(queue_ahead(&waiting, "t"), Some(0));
    assert_eq!(queue_ahead(&waiting, "other"), None);
    let mut started = waiting.to_vec();
    started.push(event(4, "t", "running", json!({})));
    assert_eq!(queue_ahead(&started, "t"), None);
}

#[test]
fn cli_authentication_errors_point_to_the_device_without_printing_the_response() {
    let expired = t("这个模型还没有登录，或登录已经失效", &[]);
    for reason in [
        // Codex's last word after its reconnects, as the owner saw it.
        json!({"type":"error","message":"unexpected status 401 Unauthorized: Missing bearer or basic authentication in header, url: https://api.openai.com/v1/responses"}),
        json!({"type":"error","message":"Missing bearer token"}),
        json!({"type":"error","error":{"type":"authentication_error","message":"fixture-private-body"}}),
        json!({"type":"error","error":{"code":"invalid_api_key","message":"fixture-private-body"}}),
        json!({"type":"error","error":"authentication_error: fixture-private-body"}),
        json!({"type":"result","subtype":"error","is_error":true,"result":"Not logged in · Please run /login"}),
        json!({"type":"result","subtype":"error","is_error":true,"result":"authentication failed or timed out"}),
    ] {
        let records = [
            output(1, "t", reason),
            event(
                2,
                "t",
                "failed",
                json!({"message":"CLI did not emit a successful terminal result; inspect persisted events"}),
            ),
        ];
        let records = records.iter().collect::<Vec<_>>();
        let reasons = web_rules::ending(&records).unwrap().reasons;
        assert!(reasons.contains(&expired), "{reasons:?}");
        assert!(!reasons.join(" ").contains("fixture-private-body"));
    }
}

#[test]
fn vendor_model_denial_does_not_tell_the_user_to_replace_a_key() {
    let entries = [
        event(
            1,
            "t",
            "running",
            json!({"provider":"codex","vendor":"openai"}),
        ),
        output(
            2,
            "t",
            json!({"type":"error","message":"unexpected status 403 Forbidden: fixture-private-body"}),
        ),
        event(
            3,
            "t",
            "failed",
            json!({"failure_code":"model_unavailable","message":crate::turn_failure::MODEL_ACCESS_DENIED}),
        ),
    ];
    let ending = web_rules::ending(&entries.iter().collect::<Vec<_>>()).unwrap();
    assert_eq!(
        ending.reasons,
        [t(crate::turn_failure::MODEL_ACCESS_DENIED, &[])]
    );
    assert!(ending.detail.contains(&"HTTP 403".to_owned()));
}

#[test]
fn cli_access_denial_takes_precedence_over_a_generic_authentication_error() {
    for provider in ["codex", "claude"] {
        for kind in ["stderr", "output"] {
            let denial = if provider == "codex" {
                "unexpected status 403 Forbidden: fixture-private-body"
            } else {
                "API error: 403: not logged in fixture-private-body"
            };
            let entries = [
                event(1, "t", "running", json!({"provider":provider})),
                output(
                    2,
                    "t",
                    json!({"type":"assistant","error":"authentication_failed"}),
                ),
                if kind == "stderr" {
                    event(3, "t", kind, json!({"text":denial}))
                } else {
                    output(
                        3,
                        "t",
                        json!({"type":"result","is_error":true,"result":denial}),
                    )
                },
                event(
                    4,
                    "t",
                    "failed",
                    json!({"message":"CLI exited unsuccessfully"}),
                ),
            ];
            let records = entries.iter().collect::<Vec<_>>();
            let web_rules::Ending {
                reasons, detail, ..
            } = web_rules::ending(&records).unwrap();
            assert!(
                reasons.contains(&t(
                    "模型供应商拒绝了访问，请确认账号有权使用这个模型，或切换模型",
                    &[]
                )),
                "{reasons:?}"
            );
            assert!(!reasons.contains(&"HTTP 403".to_owned()), "{reasons:?}");
            assert!(detail.contains(&"HTTP 403".to_owned()), "{detail:?}");
            assert!(!reasons.contains(&t("这个模型还没有登录，或登录已经失效", &[])));
            assert!(!reasons.join(" ").contains("fixture-private-body"));
        }
    }
}

#[test]
fn a_vendor_refusal_guides_the_user_without_showing_the_raw_error() {
    let refusal = "API Error: 401 {\"error\":{\"message\":\"fixture private provider note with model claude-fable-5-2\"}}";
    let records = [
        event(
            1,
            "t",
            "running",
            json!({"provider":"claude","model":"opus-5-5","vendor":"relay"}),
        ),
        output(
            2,
            "t",
            json!({"type":"assistant","error":"authentication_failed","message":{"content":[{"type":"text","text":refusal}]}}),
        ),
        output(
            3,
            "t",
            json!({"type":"result","is_error":true,"result":refusal}),
        ),
        event(
            4,
            "t",
            "failed",
            json!({"message":"CLI did not emit a successful terminal result; inspect persisted events"}),
        ),
    ];
    let records = records.iter().collect::<Vec<_>>();
    let web_rules::Ending {
        reasons, detail, ..
    } = web_rules::ending(&records).unwrap();
    let said = reasons.join("\n");
    assert!(
        !said.contains(&t("这个模型还没有登录，或登录已经失效", &[])),
        "{reasons:?}"
    );
    assert!(
        said.contains(&t(
            "模型供应商拒绝了这次请求，可能是 API Key 失效，或不能用这个模型",
            &[]
        )),
        "{reasons:?}"
    );
    assert!(
        !said.contains("fixture private provider note"),
        "{reasons:?}"
    );
    assert!(!said.contains("HTTP 401"), "{reasons:?}");
    assert_eq!(detail, ["HTTP 401"]);
    // The server ends such a run on the same line (`runner::KEY_REFUSED`), and older ones on
    // the line it had before: said once, and said too when the CLI's own wording is not one
    // this side knows.
    let line = "模型供应商拒绝了这次请求，可能是 API Key 失效，或不能用这个模型";
    let before = "模型供应商拒绝了这次请求，到设置的模型供应商页检查 API Key 和模型";
    for (refusal, ended) in [
        (refusal, line),
        (refusal, before),
        ("the relay turned this key away", line),
    ] {
        let records = [
            event(
                1,
                "t",
                "running",
                json!({"provider":"claude","vendor":"relay"}),
            ),
            output(
                2,
                "t",
                json!({"type":"result","is_error":true,"result":refusal}),
            ),
            event(3, "t", "failed", json!({"message":ended})),
        ];
        let records = records.iter().collect::<Vec<_>>();
        let reasons = web_rules::ending(&records).unwrap().reasons;
        let said = reasons.iter().filter(|reason| **reason == t(line, &[]));
        assert_eq!(said.count(), 1, "{reasons:?}");
    }
    // The CLI's own sign-in still says to sign in again.
    let records = [
        event(
            1,
            "t",
            "running",
            json!({"provider":"claude","vendor":null}),
        ),
        output(
            2,
            "t",
            json!({"type":"assistant","error":"authentication_failed","message":{"content":[]}}),
        ),
        event(
            3,
            "t",
            "failed",
            json!({"message":"CLI did not emit a successful terminal result; inspect persisted events"}),
        ),
    ];
    let records = records.iter().collect::<Vec<_>>();
    let reasons = web_rules::ending(&records).unwrap().reasons;
    assert!(
        reasons.contains(&t("这个模型还没有登录，或登录已经失效", &[])),
        "{reasons:?}"
    );
}

#[test]
fn vendor_http_status_is_a_detail_without_the_raw_response() {
    for status in [403, 404, 405, 429, 502] {
        let rows = dialogue(&[
            event(
                1,
                "t",
                "running",
                json!({"provider":"codex","model":"opus-5-5","vendor":"relay"}),
            ),
            output(
                2,
                "t",
                json!({"type":"error","message":format!("unexpected status {status}: fixture private body mentioned not logged in, url: https://example.invalid/v1/responses")}),
            ),
            event(3, "t", "failed", json!({})),
        ]);
        let row = rows.iter().find(|row| row["failed"] == true).unwrap();
        let note = row["text"].as_str().unwrap();
        assert!(!note.contains("HTTP"), "{note}");
        assert_eq!(row["detail"], format!("HTTP {status}"));
        assert!(!note.contains("fixture private body"), "{note}");
        assert!(!note.contains("example.invalid"), "{note}");
        if status != 403 {
            assert!(!note.contains("API Key"), "{note}");
        }
    }
    let records = [
        event(
            1,
            "t",
            "running",
            json!({"provider":"codex","vendor":"relay"}),
        ),
        output(
            2,
            "t",
            json!({"type":"error","message":"authentication_failed for model 401"}),
        ),
        event(3, "t", "failed", json!({})),
    ];
    let detail = web_rules::ending(&records.iter().collect::<Vec<_>>())
        .unwrap()
        .detail;
    assert!(!detail.iter().any(|text| text.contains("HTTP 401")));

    let stderr = event(
        3,
        "t",
        "stderr",
        json!({"text":"API Error: 401 fixture private provider body"}),
    );
    let ending = web_rules::ending(&[&records[0], &records[1], &stderr, &records[2]]).unwrap();
    assert_eq!(ending.detail, ["HTTP 401"]);
    let reasons = ending.reasons.join("\n");
    assert!(
        !reasons.contains("fixture private provider body"),
        "{reasons}"
    );
}

#[test]
fn upstream_server_errors_and_5xx_explain_service_outage_without_raw_codes() {
    // Vendor 502 after Claude api_retry("server_error"): deduplicated into one clear Chinese
    // explanation, without raw `server_error`; HTTP 502 is the turn's detail.
    let rows = dialogue(&[
        event(
            1,
            "t",
            "running",
            json!({"provider":"claude","model":"opus-5-5","vendor":"relay"}),
        ),
        output(
            2,
            "t",
            json!({"type":"system","subtype":"api_retry","error":"server_error"}),
        ),
        output(
            3,
            "t",
            json!({"type":"result","is_error":true,"result":"API Error: 502 Bad Gateway"}),
        ),
        event(
            4,
            "t",
            "failed",
            json!({"message":"CLI did not emit a successful terminal result; inspect persisted events"}),
        ),
    ]);
    let row = rows.iter().find(|row| row["failed"] == true).unwrap();
    let note = row["text"].as_str().unwrap();
    assert!(
        note.contains(&t("模型供应商服务暂时异常，请稍后重试或切换其他模型", &[])),
        "{note}"
    );
    assert_eq!(row["detail"], "HTTP 502");
    assert!(!note.contains("server_error"), "{note}");

    // Direct CLI login (non-vendor) 529 overloaded / server_error explains upstream outage.
    let rows = dialogue(&[
        event(
            1,
            "t",
            "running",
            json!({"provider":"claude","vendor":null}),
        ),
        output(
            2,
            "t",
            json!({"type":"system","subtype":"api_retry","error":"overloaded_error"}),
        ),
        event(3, "t", "failed", json!({})),
    ]);
    let note = rows.iter().find(|row| row["failed"] == true).unwrap()["text"]
        .as_str()
        .unwrap();
    assert!(
        note.contains(&t("模型服务暂时异常，请稍后重试", &[])),
        "{note}"
    );
    assert!(!note.contains("overloaded_error"), "{note}");

    // Claude's catch-all codes name no cause, so its own words decide: a timeout says to check
    // the network and a spent balance names the spend limit. The bridges' round cap says the
    // turn ran out of steps. No code or English line is shown.
    let ended = json!({"message":"CLI did not emit a successful terminal result; inspect persisted events"});
    for (code, said, cause) in [
        (
            "unknown",
            "Request timed out",
            "连不上模型服务，检查网络后重试",
        ),
        (
            "billing_error",
            "Credit balance is too low",
            "当前 API 项目的额度或消费已达上限，请检查用量和账单",
        ),
    ] {
        let rows = dialogue(&[
            event(
                1,
                "t",
                "running",
                json!({"provider":"claude","vendor":null}),
            ),
            output(
                2,
                "t",
                json!({"type":"assistant","error":code,"message":{"content":[{"type":"text","text":said}]}}),
            ),
            output(
                3,
                "t",
                json!({"type":"result","is_error":true,"result":said}),
            ),
            event(4, "t", "failed", ended.clone()),
        ]);
        let note = rows.iter().find(|row| row["failed"] == true).unwrap()["text"]
            .as_str()
            .unwrap();
        assert!(note.contains(&t(cause, &[])), "{note}");
        assert!(!note.contains(code) && !note.contains(said), "{note}");
    }
    let rows = dialogue(&[
        event(
            1,
            "t",
            "running",
            json!({"provider":"claude","vendor":"relay"}),
        ),
        output(
            2,
            "t",
            json!({"type":"result","subtype":"error_max_turns","is_error":true,"result":"Reached maximum tool loop limit (40 iterations)"}),
        ),
        event(
            3,
            "t",
            "stderr",
            json!({"text":"Reached maximum tool loop limit (40 iterations)"}),
        ),
        event(4, "t", "failed", ended),
    ]);
    let note = rows.iter().find(|row| row["failed"] == true).unwrap()["text"]
        .as_str()
        .unwrap();
    assert_eq!(
        note,
        t(
            "执行没有完成{0}",
            &[&format!(
                "{}{}",
                t("：", &[]),
                t("这一轮的步数用完了，可以让 Bot 接着做", &[])
            )]
        )
    );
}

/// Every wording the CLIs and the HTTP bridges use for a full context, an output limit, a
/// timeout, a lost connection, a broken stream or a spent balance becomes a localized cause on
/// CLI and vendor runs, with or without an HTTP status, and whichever field of the failure
/// carries it.
#[test]
fn every_failure_needle_maps_to_a_localized_cause() {
    let context = t(CONTEXT_FULL, &[]);
    let too_long = t(web_rules::OUTPUT_LIMIT, &[]);
    let network = t("连不上模型服务，检查网络后重试", &[]);
    let glitch = t("模型服务暂时异常，请稍后重试", &[]);
    let vendor_glitch = t("模型供应商服务暂时异常，请稍后重试或切换其他模型", &[]);
    let spend = t("当前 API 项目的额度或消费已达上限，请检查用量和账单", &[]);
    let limit = t("模型的额度用完了或请求太频繁，过一会儿再试", &[]);
    let vendor_400 = t("模型供应商无法处理这次请求，请检查所选模型和参数", &[]);
    let known = [
        &context,
        &too_long,
        &network,
        &glitch,
        &vendor_glitch,
        &spend,
        &limit,
        &vendor_400,
    ];
    // A full context or a spent balance names itself whatever status comes with it.
    let full = [
        "Prompt is too long",
        "Context limit reached · /compact or /clear to continue",
        "Codex ran out of room in the model's context window. Start a new thread or clear earlier history before retrying.",
        "prompt is too long: 210000 tokens > 200000 maximum",
        "This model's maximum context length is 128000 tokens.",
        "Context length exceeded",
        "context_length_exceeded",
        "Request has too many tokens",
        "The input token count exceeds the maximum number of tokens allowed (1048576).",
        "Input token count exceeds the limit",
        "The prompt exceeds the context window",
        "Context window exceeded",
    ];
    let spent = ["Credit balance is too low", "billing_error"];
    // So does an answer longer than the model writes at once.
    let cut = [
        "max_output_tokens",
        "Claude's response exceeded the 32000 output token maximum. To configure this behavior, set the CLAUDE_CODE_MAX_OUTPUT_TOKENS environment variable.",
        "Claude's response exceeded the 21333 output token maximum for a request sent without streaming. The CLAUDE_CODE_MAX_OUTPUT_TOKENS environment variable cannot raise this limit.",
        "Incomplete response returned, reason: max_output_tokens",
        "stream disconnected before completion: Incomplete response returned, reason: max_output_tokens",
        "API Error: stream max_output_tokens",
        "Gemini stopped without a reply (finishReason: MAX_TOKENS)",
    ];
    // Any other cause yields to an HTTP status: (what was said, on a CLI run, on a vendor run).
    let other = [
        ("Request timed out", &network, &network),
        (
            "Request timed out. Check your internet connection and proxy settings",
            &network,
            &network,
        ),
        (
            "API Error: Unable to connect to API (ECONNREFUSED)",
            &network,
            &network,
        ),
        (
            "API Error: network Upstream connection failed",
            &network,
            &network,
        ),
        (
            "API Error: network Upstream request timed out",
            &network,
            &network,
        ),
        (
            "API Error: network Upstream network request failed",
            &network,
            &network,
        ),
        (
            "API Error: incomplete model stream",
            &glitch,
            &vendor_glitch,
        ),
        (
            "API Error: network Upstream response stream interrupted",
            &glitch,
            &vendor_glitch,
        ),
    ];
    let carriers: [fn(&str) -> Vec<Value>; 5] = [
        |said| vec![json!({"type":"result","is_error":true,"result":said})],
        |said| vec![json!({"type":"error","message":said})],
        |said| vec![json!({"type":"turn.failed","error":{"message":said}})],
        |said| {
            vec![
                json!({"type":"assistant","error":"unknown","message":{"content":[{"type":"text","text":said}]}}),
                json!({"type":"result","is_error":true,"result":said}),
            ]
        },
        |said| {
            vec![
                json!({"type":"assistant","error":"invalid_request","message":{"content":[{"type":"text","text":said}]}}),
                json!({"type":"result","is_error":true,"result":said}),
            ]
        },
    ];
    let cases = full
        .iter()
        .chain(&spent)
        .chain(&cut)
        .map(|said| (*said, None))
        .chain(
            other
                .iter()
                .map(|(said, cli, vendor)| (*said, Some((*cli, *vendor)))),
        );
    let mut checked = 0;
    for (said, yields) in cases {
        for vendor in [false, true] {
            for status in [None, Some(400), Some(429), Some(500)] {
                // The runner's own last word: nothing to add, or its generic limit marker.
                for ended in [
                    "CLI did not emit a successful terminal result; inspect persisted events",
                    "The engine's usage limit was reached",
                ] {
                    for carrier in carriers {
                        let raw = match status {
                            Some(code) => format!("API Error: {code} {said}"),
                            None => said.to_owned(),
                        };
                        let mut records = vec![event(
                            1,
                            "t",
                            "running",
                            json!({"provider":"claude","vendor":if vendor { json!("relay") } else { Value::Null }}),
                        )];
                        for (at, data) in carrier(&raw).into_iter().enumerate() {
                            records.push(output(2 + at as i64, "t", data));
                        }
                        records.push(event(9, "t", "failed", json!({"message":ended})));
                        let refs = records.iter().collect::<Vec<_>>();
                        let reasons = web_rules::ending(&refs).unwrap().reasons;
                        let expected = match (yields, status) {
                            (None, _) if spent.contains(&said) => &spend,
                            (None, _) if cut.contains(&said) => &too_long,
                            (None, _) => &context,
                            (Some((cli, vendor_cause)), None) => {
                                if vendor {
                                    vendor_cause
                                } else {
                                    cli
                                }
                            }
                            (Some(_), Some(400)) if vendor => &vendor_400,
                            (Some((cli, _)), Some(400)) => cli,
                            (Some(_), Some(429)) => &limit,
                            (Some(_), _) if vendor => &vendor_glitch,
                            (Some(_), _) => &glitch,
                        };
                        let case = format!("{said:?} vendor={vendor} status={status:?} {ended:?}");
                        assert!(reasons.contains(expected), "{case}: {reasons:?}");
                        if yields.is_none() {
                            assert!(!reasons.contains(&limit), "{case}: {reasons:?}");
                        }
                        assert!(
                            reasons
                                .iter()
                                .all(|reason| reason.is_empty() || known.contains(&reason)),
                            "{case}: {reasons:?}"
                        );
                        checked += 1;
                    }
                }
            }
        }
    }
    assert_eq!(checked, (12 + 2 + 7 + 8) * 2 * 4 * 2 * 5);
}

/// A final answer the runner cut at its output limit still completes the turn, and only that
/// reply says it was cut off: no other stop reason, and no failed run, does. A failed run that
/// was not capped offers no Continue.
#[test]
fn a_cut_answer_says_so_without_failing_the_turn() {
    let cut = t("回答写到长度上限被截断了，可以让 Bot 接着写", &[]);
    for stop in [None, Some("end_turn"), Some("max_tokens")] {
        for completed in [true, false] {
            let mut result = json!({"type":"result","subtype":"success","is_error":false,"result":"The first half"});
            if let Some(stop) = stop {
                result["stop_reason"] = json!(stop);
            }
            let end = if completed {
                event(5, "t", "completed", json!({}))
            } else {
                event(
                    5,
                    "t",
                    "failed",
                    json!({"message":"CLI did not emit a successful terminal result; inspect persisted events"}),
                )
            };
            let rows = bubbles(
                &[
                    prompt(1, "t", "Write it all"),
                    event(2, "t", "running", json!({"provider":"api"})),
                    assistant(3, "t", "The first half"),
                    output(4, "t", result),
                    end,
                ],
                &[],
            );
            let case = format!("{stop:?} completed={completed}");
            let reply = rows
                .iter()
                .find(|row| row["id"] == "reply:t:0")
                .unwrap_or_else(|| panic!("{case}: {rows:?}"));
            assert_eq!(reply["text"], "The first half", "{case}");
            if stop == Some("max_tokens") && completed {
                assert_eq!(reply["end_note"], json!(cut), "{case}");
                assert_eq!(reply["failed"], false, "{case}");
                assert_eq!(reply["retryable"], false, "{case}");
            } else if completed {
                assert!(reply["end_note"].is_null(), "{case}: {reply:?}");
                assert_ne!(reply["failed"], true, "{case}");
            } else {
                assert_ne!(reply["end_note"], json!(cut), "{case}");
                assert_eq!(reply["failed"], true, "{case}");
                // Only a run stopped at the round cap offers Continue.
                assert_ne!(reply["end_continue"], true, "{case}");
            }
        }
    }
}

/// A run the built-in runner stopped at its round cap says the turn ran out of steps and marks
/// its reply to carry on, on the owner's latest or older turn and on a room member's.
#[test]
fn a_capped_run_says_it_ran_out_of_steps_and_offers_continue() {
    let note = t(
        "执行没有完成{0}",
        &[&format!(
            "{}{}",
            t("：", &[]),
            t("这一轮的步数用完了，可以让 Bot 接着做", &[])
        )],
    );
    for latest in [true, false] {
        for room in [false, true] {
            // In a room the turn is a member's, apart from the owner's message.
            let turn = |mut entry: Value, task: &str, status: &str| {
                if room {
                    entry["origin"] = json!("room");
                    entry["task"] = json!({"id":task,"bot_id":"m","status":status});
                }
                entry
            };
            let mut entries = vec![
                if room {
                    prompt(1, "said", "Go on together")
                } else {
                    prompt(1, "t", "Tidy up the settings")
                },
                turn(
                    event(2, "t", "running", json!({"provider":"api"})),
                    "t",
                    "failed",
                ),
                turn(
                    output(
                        3,
                        "t",
                        json!({"type":"result","subtype":"error_max_turns","is_error":true,"result":"Reached maximum tool loop limit (40 iterations)"}),
                    ),
                    "t",
                    "failed",
                ),
                turn(
                    event(
                        4,
                        "t",
                        "failed",
                        json!({"message":"CLI did not emit a successful terminal result; inspect persisted events"}),
                    ),
                    "t",
                    "failed",
                ),
            ];
            if !latest {
                // A later turn of the same member, or the owner's next message.
                if !room {
                    entries.push(prompt(5, "u", "Next"));
                }
                entries.push(turn(assistant(6, "u", "Done"), "u", "completed"));
                entries.push(turn(
                    event(7, "u", "completed", json!({})),
                    "u",
                    "completed",
                ));
            }
            let rows = bubbles(&entries, &[]);
            let case = format!("latest={latest} room={room}");
            let reply = rows
                .iter()
                .find(|row| row["task_id"] == "t" && row["end_note"].is_string())
                .unwrap_or_else(|| panic!("{case}: {rows:?}"));
            assert_eq!(reply["end_note"], json!(note), "{case}");
            assert_eq!(reply["failed"], true, "{case}");
            assert_eq!(reply["end_continue"], true, "{case}");
            assert_eq!(reply["retryable"], latest, "{case}");
        }
    }
}

/// Claude Code's `compact_boundary` and Codex's finished `context_compaction` each put one
/// divider in their turn: under the reply when its prompt shows, before it when the turn is
/// quiet, and always before the next prompt. Nothing else an engine says does, and the divider
/// is never a compaction turn of its own.
#[test]
fn an_engines_own_compaction_marks_the_chat_once() {
    let markers = [
        (
            json!({"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"auto"}}),
            true,
        ),
        (
            json!({"type":"item.completed","item":{"type":"context_compaction","id":"c"}}),
            true,
        ),
        (
            json!({"type":"item.started","item":{"type":"context_compaction","id":"c"}}),
            false,
        ),
        (json!({"type":"system","subtype":"init"}), false),
        (
            json!({"type":"item.completed","item":{"type":"agent_message","id":"a","text":"Still on it"}}),
            false,
        ),
    ];
    let mut checked = 0;
    for (marker, marks) in &markers {
        for end in ["running", "completed", "failed"] {
            for quiet in [false, true] {
                let of_turn = |mut entry: Value| {
                    entry["origin"] = json!(if quiet { "quiet" } else { "user" });
                    entry
                };
                let mut entries = vec![
                    of_turn(prompt(1, "t", "Look into it")),
                    of_turn(event(2, "t", "running", json!({"provider":"claude"}))),
                    of_turn(output(3, "t", marker.clone())),
                    of_turn(assistant(4, "t", "Here is what I found")),
                ];
                match end {
                    "completed" => entries.push(of_turn(event(5, "t", "completed", json!({})))),
                    "failed" => entries.push(of_turn(event(
                        5,
                        "t",
                        "failed",
                        json!({"message":"CLI did not emit a successful terminal result; inspect persisted events"}),
                    ))),
                    _ => {}
                }
                entries.push(prompt(6, "next", "And then?"));
                let rows = bubbles(&entries, if end == "running" { &["t"] } else { &[] });
                let case = format!("{marker} {end} quiet={quiet}");
                let at = |found: &dyn Fn(&Value) -> bool| rows.iter().position(found);
                let dividers = rows
                    .iter()
                    .filter(|row| row["auto_compact"] == true)
                    .count();
                assert_eq!(dividers, usize::from(*marks), "{case}: {rows:?}");
                assert!(rows.iter().all(|row| row["origin"] != "compact"), "{case}");
                if let Some(divider) = at(&|row| row["auto_compact"] == true) {
                    assert_eq!(rows[divider]["role"], "system", "{case}");
                    assert_eq!(rows[divider]["task_id"], "t", "{case}");
                    let next = at(&|row| row["task_id"] == "next").unwrap();
                    let reply = at(&|row| row["id"] == "reply:t:0").unwrap();
                    let asked = at(&|row| row["role"] == "user" && row["task_id"] == "t");
                    assert_eq!(asked.is_some(), !quiet, "{case}");
                    assert!(divider < next, "{case}: {rows:?}");
                    if let Some(asked) = asked {
                        assert!(asked < reply && reply < divider, "{case}: {rows:?}");
                    } else {
                        assert!(divider < reply, "{case}: {rows:?}");
                    }
                }
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 30);
}

#[test]
fn a_run_s_steps_follow_every_engine_in_order_and_hide_secrets() {
    let prompt = json!({"id":1,"kind":"user_message","task_id":"t","content":"查一下"});
    let mut running = event(2, "t", "running", json!({"provider":"claude"}));
    running["created_at"] = json!("2026-12-03T00:00:00Z");
    let records = vec![
        prompt,
        running,
        output(
            3,
            "t",
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"a","name":"Read","brief":"src/main.rs"},
                {"type":"tool_use","id":"p","name":"TodoWrite","input":{"todos":[]}},
                {"type":"tool_use","id":"b","name":"Bash","brief":"curl -H 'Authorization: Bearer abc123'"}
            ]}}),
        ),
        output(
            4,
            "t",
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":"a","is_error":false},
                {"type":"tool_result","tool_use_id":"b","is_error":true,"failure":"exit 7"}
            ]}}),
        ),
        // OpenCode's lower-case names, retold as Claude's.
        output(
            5,
            "t",
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"c","name":"edit","brief":"a.txt"}
            ]}}),
        ),
        output(
            6,
            "t",
            json!({"type":"item.started","item":{"type":"command_execution","id":"x","brief":"cargo test"}}),
        ),
        output(
            7,
            "t",
            json!({"type":"item.completed","item":{"type":"command_execution","id":"x","brief":"cargo test","failed":true,"failure":"1 failed"}}),
        ),
        output(
            8,
            "t",
            json!({"type":"item.completed","item":{"type":"mcp_tool_call","id":"y","tool":"bot_ask","brief":"小张"}}),
        ),
        event(
            9,
            "t",
            "connector_action",
            json!({"action_id":"q","connector":"question","method":"ASK","path":"/"}),
        ),
        event(
            10,
            "t",
            "connector_action",
            json!({"action_id":"g","connector":"github","method":"POST","path":"/repos/a/b/pulls?x=1"}),
        ),
        event(
            11,
            "t",
            "connector_action_finished",
            json!({"action_id":"g","status":"rejected"}),
        ),
        output(
            12,
            "t",
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"d","name":"mcp__genmubot__connector_request","input":{"connector":"notion"},"brief":"notion GET /pages"}
            ]}}),
        ),
        event(13, "t", "completed", json!({})),
    ];
    let rows = dialogue(&records);
    let plan = rows.iter().find(|row| row["role"] == "plan").unwrap();
    let steps: Vec<(&str, &str, &str)> = plan["run_steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| {
            (
                string(step, "kind"),
                string(step, "text"),
                string(step, "status"),
            )
        })
        .collect();
    assert_eq!(
        steps,
        [
            ("read", "src/main.rs", "done"),
            (
                "command",
                "curl -H 'Authorization: Bearer [redacted]'",
                "failed"
            ),
            ("edit", "a.txt", "running"),
            ("command", "cargo test", "failed"),
            ("delegate", "小张", "done"),
            ("approval", "github POST /repos/a/b/pulls", "failed"),
            ("connector", "notion GET /pages", "running"),
        ]
    );
    let errors: Vec<&Value> = plan["run_steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| &step["error"])
        .collect();
    assert_eq!(errors[1], "exit 7");
    assert_eq!(errors[3], "1 failed");
    assert_eq!(errors[5], "rejected");
    assert!(errors[0].is_null());
}

#[test]
fn memory_receipt_is_preserved_and_merged_through_dialogue_and_reply_bubbles() {
    let mut part1 = assistant(1, "t-mem", "记住了，我会偏好简洁输出。");
    part1["memory_receipt"] = json!({
        "memory_updated": true,
        "shared_updated": false,
        "skills": ["deploy"]
    });
    let mut part2 = assistant(2, "t-mem", "同时同步到了共享记忆。");
    part2["memory_receipt"] = json!({
        "memory_updated": false,
        "shared_updated": true,
        "skills": ["deploy", "triage"]
    });
    let mut empty = assistant(3, "t-empty", "普通回复");
    empty["memory_receipt"] = json!({
        "memory_updated": false,
        "shared_updated": false,
        "skills": []
    });

    let (rows, models) = dialogue_with_models(&[part1, part2, empty]);
    let bubbles = reply_bubbles(rows, &[], &models);
    let mem_bubble = bubbles
        .iter()
        .find(|row| row["task_id"] == "t-mem")
        .expect("assistant reply with receipt");
    assert_eq!(
        mem_bubble["memory_receipt"],
        json!({
            "memory_updated": true,
            "shared_updated": true,
            "skills": ["deploy", "triage"]
        })
    );
    let empty_bubble = bubbles
        .iter()
        .find(|row| row["task_id"] == "t-empty")
        .expect("assistant reply without receipt");
    assert!(empty_bubble["memory_receipt"].is_null());
}

#[test]
fn safe_memory_receipt_rejects_invalid_skill_filenames() {
    let raw = json!({
        "memory_updated": false,
        "shared_updated": false,
        "skills": [
            "",
            "   ",
            "../secret",
            "a/b",
            "a\\b",
            "bad\0name",
            "foo..bar",
            ".hidden",
            "deploy",
            "triage.md"
        ]
    });
    let clean = safe_memory_receipt(&raw, &[]).expect("valid skills survive");
    assert_eq!(clean["skills"], json!(["deploy", "triage.md"]));

    let only_invalid = json!({
        "memory_updated": false,
        "shared_updated": false,
        "skills": ["../escape", "sub/skill", ".dot", "a\\b", "a\0b", "a..b"]
    });
    assert!(safe_memory_receipt(&only_invalid, &[]).is_none());
}

mod http_error_properties {
    use super::*;
    use proptest::prelude::*;

    fn prefix_strategy() -> impl Strategy<Value = &'static str> {
        prop_oneof![
            Just("unexpected status "),
            Just("API Error: "),
            Just("HTTP "),
        ]
    }

    fn trap_phrase_strategy() -> impl Strategy<Value = &'static str> {
        prop_oneof![
            Just(""),
            Just("not logged in"),
            Just("authentication_failed"),
            Just("API Key invalid"),
            Just("server_error"),
            Just("overloaded_error"),
            Just("rate limit 429"),
        ]
    }

    #[test]
    fn gemini_setup_and_provider_failures_give_safe_specific_next_steps() {
        for (source, raw, expected) in [
            (
                None,
                "A Gemini run requires a configured Google or Vertex AI vendor",
                "请在模型菜单中选择 Google 或 Vertex AI 下的 Gemini 模型",
            ),
            (
                Some("google"),
                "API Error: 400 invalid_api_key",
                "模型供应商拒绝了这次请求，可能是 API Key 失效，或不能用这个模型",
            ),
            (
                Some("google"),
                "API Error: 400 invalid_api_key quoted_secret",
                "模型供应商无法处理这次请求，请检查所选模型和参数",
            ),
            (
                Some("openai"),
                "API Error: 429 insufficient_quota",
                "当前 API 项目的额度或消费已达上限，请检查用量和账单",
            ),
            (
                Some("openai"),
                "API Error: 429 rate_limit_exceeded",
                "请求太频繁，请稍后重试",
            ),
        ] {
            let entries = [
                event(
                    1,
                    "t",
                    "running",
                    json!({"provider":if source == Some("openai") {"codex"} else {"gemini"}, "vendor":source}),
                ),
                output(
                    2,
                    "t",
                    json!({"type":"result","subtype":"error_during_execution","result":raw}),
                ),
                event(
                    3,
                    "t",
                    "failed",
                    json!({"message": if raw.contains("429") {"The engine's usage limit was reached"} else {"CLI exited unsuccessfully"}}),
                ),
            ];
            let rows = dialogue(&entries);
            let note = rows.iter().find(|row| row["failed"] == true).unwrap()["text"]
                .as_str()
                .unwrap();
            assert!(note.contains(&t(expected, &[])), "{raw} -> {note}");
            assert!(
                !note.contains("quoted_secret")
                    && !note.contains(&t("模型的额度用完了或请求太频繁，过一会儿再试", &[])),
                "{note}"
            );
        }
    }

    #[test]
    fn non_vendor_unclassified_4xx_preserves_localized_text_while_505_and_401_suppress_secrets() {
        let rate_limit_msg = t("模型的额度用完了或请求太频繁，过一会儿再试", &[]);
        let outage_msg = t("模型服务暂时异常，请稍后重试", &[]);
        let login_msg = t("这个模型还没有登录，或登录已经失效", &[]);

        for via_stderr in [false, true] {
            let run_non_vendor = |raw: &str| {
                let mut entries = vec![event(
                    1,
                    "t",
                    "running",
                    json!({"provider": "claude", "vendor": null}),
                )];
                if via_stderr {
                    entries.push(event(2, "t", "stderr", json!({"text": raw})));
                    entries.push(event(
                        3,
                        "t",
                        "failed",
                        json!({"message": "CLI exited unsuccessfully"}),
                    ));
                } else {
                    entries.push(output(2, "t", json!({"type": "error", "message": raw})));
                    entries.push(event(3, "t", "failed", json!({})));
                }
                let rows = dialogue(&entries);
                rows.iter()
                    .find(|row| row["failed"] == true)
                    .and_then(|row| row["text"].as_str())
                    .expect("failed turn produces a failure note")
                    .to_owned()
            };

            // Unclassified 4xx statuses (400, 409) on direct CLI runs keep body classification.
            for (raw, expected) in [
                ("API Error: 400: quota exceeded", &rate_limit_msg),
                ("HTTP 409: usage limit", &rate_limit_msg),
                ("unexpected status 400: server_error", &outage_msg),
            ] {
                let note = run_non_vendor(raw);
                assert!(
                    note.contains(expected),
                    "via_stderr={via_stderr} raw={raw:?} note={note:?}"
                );
            }

            // HTTP 402 maps to SPEND_LIMIT and HTTP 413 to REQUEST_TOO_LARGE, without raw bodies.
            let spend_msg = t("当前 API 项目的额度或消费已达上限，请检查用量和账单", &[]);
            let large_msg = t(REQUEST_TOO_LARGE, &[]);
            let note_402 =
                run_non_vendor("HTTP 402: usage limit privbody_402 https://secret.example/402");
            assert!(note_402.contains(&spend_msg), "{note_402}");
            assert!(!note_402.contains("privbody_402"), "{note_402}");
            let note_413 =
                run_non_vendor("HTTP 413: server_error privbody_413 https://secret.example/413");
            assert!(note_413.contains(&large_msg), "{note_413}");
            assert!(!note_413.contains("privbody_413"), "{note_413}");

            // Classified statuses (505, 401) still suppress raw provider bodies and trap phrases.
            let note_505 = run_non_vendor(
                "API Error: 505: authentication_failed privbody_505 https://secret.example/505",
            );
            assert!(
                note_505.contains(&outage_msg),
                "via_stderr={via_stderr} note_505={note_505:?}"
            );
            assert!(!note_505.contains(&login_msg), "{note_505}");
            assert!(!note_505.contains("privbody_505"), "{note_505}");
            assert!(!note_505.contains("secret.example"), "{note_505}");

            let note_401 =
                run_non_vendor("HTTP 401: rate limit privbody_401 https://secret.example/401");
            assert!(
                note_401.contains(&login_msg),
                "via_stderr={via_stderr} note_401={note_401:?}"
            );
            assert!(!note_401.contains("privbody_401"), "{note_401}");
            assert!(!note_401.contains("secret.example"), "{note_401}");
        }
    }

    proptest! {
        #[test]
        fn upstream_5xx_errors_never_leak_private_bodies_or_blame_api_key(
            status in 500u16..=599,
            vendor in any::<bool>(),
            via_stderr in any::<bool>(),
            with_retry_code in prop_oneof![
                Just(None),
                Just(Some("server_error")),
                Just(Some("overloaded_error")),
            ],
            prefix in prefix_strategy(),
            trap in trap_phrase_strategy(),
            secret_token in "[a-z0-9]{6,16}",
            url_slug in "[a-z0-9]{6,14}",
        ) {
            let private_body = format!("privbody_{secret_token}");
            let secret_url = format!("https://secret.example/{url_slug}");
            let raw = format!("{prefix}{status}: {trap} {private_body} {secret_url}");
            let mut entries = vec![event(
                1,
                "t",
                "running",
                json!({
                    "provider": "claude",
                    "model": "opus-5-5",
                    "vendor": if vendor { json!("relay") } else { Value::Null },
                }),
            )];
            let mut next_id = 2;
            if let Some(retry_err) = with_retry_code {
                entries.push(output(
                    next_id,
                    "t",
                    json!({"type":"system","subtype":"api_retry","error":retry_err}),
                ));
                next_id += 1;
            }
            if via_stderr {
                entries.push(event(next_id, "t", "stderr", json!({"text": raw})));
                next_id += 1;
                entries.push(event(
                    next_id,
                    "t",
                    "failed",
                    json!({"message":"CLI exited unsuccessfully"}),
                ));
            } else {
                entries.push(output(
                    next_id,
                    "t",
                    json!({"type":"error","message": raw}),
                ));
                next_id += 1;
                entries.push(event(next_id, "t", "failed", json!({})));
            }

            let rows = dialogue(&entries);
            let note = rows
                .iter()
                .find(|row| row["failed"] == true)
                .and_then(|row| row["text"].as_str())
                .expect("failed turn produces a failure note");
            let record_refs = entries.iter().collect::<Vec<_>>();
            let ending = web_rules::ending(&record_refs).expect("failed turn produces ending");
            let detail = rows.iter().find(|row| row["failed"] == true).unwrap()["detail"].as_str();
            let combined = format!("{note}\n{}\n{}", ending.reasons.join("\n"), detail.unwrap_or(""));

            prop_assert!(!combined.contains(&private_body), "leaked body: {combined}");
            prop_assert!(!combined.contains("secret.example"), "leaked url: {combined}");
            prop_assert!(!combined.contains("server_error"), "leaked server_error: {combined}");
            prop_assert!(!combined.contains("overloaded_error"), "leaked overloaded_error: {combined}");
            prop_assert!(!combined.contains("API Key"), "blamed API Key for 5xx: {combined}");

            if vendor {
                let expected_cause = t("模型供应商服务暂时异常，请稍后重试或切换其他模型", &[]);
                prop_assert!(
                    note.contains(&expected_cause),
                    "missing vendor outage explanation for HTTP {status}: {note}"
                );
                let http = format!("HTTP {status}");
                prop_assert_eq!(detail, Some(http.as_str()));
            } else {
                let expected_cause = t("模型服务暂时异常，请稍后重试", &[]);
                prop_assert!(
                    note.contains(&expected_cause),
                    "missing non-vendor outage explanation for HTTP {status}: {note}"
                );
            }
        }

        #[test]
        fn auth_and_rate_limit_http_errors_never_leak_and_distinguish_vendor_from_cli_login(
            status in prop_oneof![Just(401u16), Just(403u16), Just(429u16)],
            vendor in any::<bool>(),
            prefix in prefix_strategy(),
            trap in trap_phrase_strategy(),
            secret_token in "[a-z0-9]{6,16}",
            url_slug in "[a-z0-9]{6,14}",
        ) {
            let private_body = format!("privbody_{secret_token}");
            let secret_url = format!("https://secret.example/{url_slug}");
            let raw = format!("{prefix}{status}: {trap} {private_body} {secret_url}");
            let entries = vec![
                event(
                    1,
                    "t",
                    "running",
                    json!({
                        "provider": "codex",
                        "model": "gpt-5",
                        "vendor": if vendor { json!("relay") } else { Value::Null },
                    }),
                ),
                output(2, "t", json!({"type":"error","message": raw})),
                event(3, "t", "failed", json!({})),
            ];

            let rows = dialogue(&entries);
            let note = rows
                .iter()
                .find(|row| row["failed"] == true)
                .and_then(|row| row["text"].as_str())
                .expect("failed turn produces a failure note");
            let detail = rows.iter().find(|row| row["failed"] == true).unwrap()["detail"].as_str();

            prop_assert!(!note.contains(&private_body), "leaked body: {note}");
            prop_assert!(!note.contains("secret.example"), "leaked url: {note}");
            // Only the status, and only where `failure_reason` keeps one.
            let kept = (vendor || status != 429).then(|| format!("HTTP {status}"));
            prop_assert_eq!(detail, kept.as_deref());
            match status {
                401 | 403 => {
                    if vendor {
                        prop_assert!(
                            note.contains(&t("模型供应商拒绝了这次请求，可能是 API Key 失效，或不能用这个模型", &[])),
                            "expected vendor rejection for HTTP {status}: {note}"
                        );
                        prop_assert!(
                            !note.contains(&t("这个模型还没有登录，或登录已经失效", &[])),
                            "vendor 401/403 must not say CLI login expired: {note}"
                        );
                    } else {
                        prop_assert!(
                            note.contains(&t("这个模型还没有登录，或登录已经失效", &[])) == (status == 401),
                            "only CLI 401 should suggest checking the sign-in: {note}"
                        );
                        prop_assert!(
                            note.contains(&t("模型供应商拒绝了访问，请确认账号有权使用这个模型，或切换模型", &[])) == (status == 403),
                            "CLI 403 must distinguish denied access: {note}"
                        );
                        prop_assert!(
                            !note.contains(&t("模型供应商拒绝了这次请求，可能是 API Key 失效，或不能用这个模型", &[])),
                            "CLI 401/403 must not blame vendor: {note}"
                        );
                    }
                }
                429 => {
                    prop_assert!(
                        note.contains(&t("模型的额度用完了或请求太频繁，过一会儿再试", &[])),
                        "expected rate-limit explanation for HTTP 429: {note}"
                    );
                }
                _ => unreachable!(),
            }
        }

        /// A completed turn never surfaces a failure banner even if mid-run tool
        /// calls emitted error/failed tool results; and an active turn with empty reply text
        /// stays chronologically anchored immediately after its own user prompt.
        #[test]
        fn completed_turn_ignores_mid_run_tool_errors_and_anchors_empty_active_reply(
            prior_turns in 1usize..=4usize,
            tool_err in "[a-zA-Z0-9 :_-]{3,24}",
        ) {
            let mut entries = Vec::new();
            let mut id = 1i64;
            for i in 0..prior_turns {
                let tid = format!("t{i}");
                entries.push(prompt(id, &tid, &format!("q{i}")));
                id += 1;
                entries.push(output(
                    id,
                    &tid,
                    json!({"type":"tool_result","is_error":true,"content":tool_err}),
                ));
                id += 1;
                entries.push(assistant(id, &tid, &format!("a{i}")));
                id += 1;
                entries.push(event(id, &tid, "completed", json!({})));
                id += 1;
            }
            // Add an active turn with no assistant text yet.
            let active_tid = "t-active";
            let active_prompt_id = id;
            entries.push(prompt(active_prompt_id, active_tid, "current question"));
            let rows = bubbles(&entries, &[active_tid]);

            // No completed turn produced a failed notice.
            let failed_rows = rows.iter().filter(|r| r["failed"] == true).count();
            prop_assert_eq!(failed_rows, 0);

            // Active prompt is immediately followed by its streaming empty bubble.
            let prompt_pos = rows
                .iter()
                .position(|r| r["id"] == active_prompt_id)
                .expect("active prompt present");
            prop_assert!(prompt_pos + 1 < rows.len());
            prop_assert_eq!(rows[prompt_pos + 1]["task_id"].as_str(), Some(active_tid));
            prop_assert_eq!(rows[prompt_pos + 1]["streaming"].as_bool(), Some(true));
        }
    }
}

#[test]
fn a_connector_step_and_an_answered_connector_action_render_cleanly() {
    let mut running = event(2, "t", "running", json!({"provider":"antigravity"}));
    running["created_at"] = json!("2026-12-23T00:00:00Z");
    let records = vec![
        prompt(1, "t", "check ads"),
        running,
        output(
            3,
            "t",
            json!({"type":"assistant","message":{"content":[{
                "type":"tool_use",
                "id":"agy-1",
                "name":"mcp__genmubot__connector_request",
                "input":{"connector":"google-ads"},
                "brief":"google-ads POST /v1/search"
            }]}}),
        ),
        output(
            4,
            "t",
            json!({"type":"user","message":{"content":[{
                "type":"tool_result","tool_use_id":"agy-1","is_error":false
            }]}}),
        ),
        event(
            5,
            "t",
            "connector_action",
            json!({"action_id":"a1","connector":"github","method":"POST","path":"/repos/a/b"}),
        ),
        event(
            6,
            "t",
            "connector_action_finished",
            json!({"action_id":"a1","status":"answered"}),
        ),
        assistant(7, "t", "Done."),
        event(8, "t", "completed", json!({})),
    ];
    let rows = dialogue(&records);
    let plan = rows.iter().find(|row| row["role"] == "plan").unwrap();
    let steps = plan["run_steps"].as_array().unwrap();
    assert_eq!(steps[0]["kind"], "connector");
    assert_eq!(steps[0]["text"], "google-ads POST /v1/search");
    assert_eq!(steps[0]["status"], "done");
    assert_eq!(steps[1]["kind"], "approval");
    assert_eq!(steps[1]["status"], "done");
}

#[test]
fn one_pass_reads_the_plan_thinking_steps_and_results_of_a_run() {
    let entries = vec![
        json!({"id": 1, "task_id": "t1", "kind": "user_message", "content": "check repo"}),
        event(2, "t1", "running", json!({})),
        output(
            3,
            "t1",
            json!({
                "type": "assistant",
                "message": {
                    "id": "m1",
                    "content": [
                        {"type": "thinking", "thinking": "inspecting workspace"},
                        {"type": "tool_use", "id": "p1", "name": "TodoWrite", "input": {
                            "todos": [{"content": "run tests", "status": "in_progress"}]
                        }}
                    ]
                }
            }),
        ),
        output(
            4,
            "t1",
            json!({"type": "assistant", "message": {"id": "m1", "content": [
                {"type": "tool_use", "id": "c1", "name": "Bash", "brief": "cargo test", "result_check": "cargo test"}
            ]}}),
        ),
        output(
            5,
            "t1",
            json!({
                "type": "user",
                "message": {
                    "content": [{"type": "tool_result", "tool_use_id": "c1", "is_error": false}]
                }
            }),
        ),
        output(
            6,
            "t1",
            json!({
                "type": "item.completed",
                "item": {
                    "id": "cmd-1",
                    "type": "command_execution",
                    "brief": "git push",
                    "failed": false,
                    "result_evidence": {
                        "check": "pytest",
                        "passed": true,
                        "exit_code": 0,
                        "pull": "https://github.com/acme/repo/pull/42"
                    }
                }
            }),
        ),
        output(
            7,
            "t1",
            json!({
                "type": "assistant",
                "message": {
                    "id": "m2",
                    "content": [
                        {"type": "tool_use", "id": "p2", "name": "TodoWrite", "input": {
                            "todos": [{"content": "run tests", "status": "completed"}]
                        }},
                        {"type": "text", "text": "All green."}
                    ]
                }
            }),
        ),
        event(8, "t1", "completed", json!({})),
        json!({"id": 9, "task_id": "t2", "kind": "user_message", "content": "other task"}),
    ];

    let refs: Vec<&Value> = entries.iter().filter(|e| e["task_id"] == "t1").collect();
    let all_flags = web_rules::WANT_PLAN
        | web_rules::WANT_THINKING
        | web_rules::WANT_RUN_STEPS
        | web_rules::WANT_RESULTS;
    let combined = web_rules::collect_task_artifacts(refs.iter().copied(), all_flags);

    assert_eq!(
        combined.plan,
        [(
            "run tests".into(),
            "completed".into(),
            0,
            vec!["command".into()]
        )]
    );
    assert_eq!(combined.thinking.as_deref(), Some("inspecting workspace"));
    assert_eq!(
        json!(combined.run_steps),
        json!([
            {"id": "c1", "kind": "command", "status": "done", "text": "cargo test"},
            {"id": "cmd-1", "kind": "command", "status": "done", "text": "git push"}
        ])
    );
    assert_eq!(
        results::build_result(combined.checks, combined.pulls, Vec::new(), &[]),
        json!({
            "checks": [
                {"command": "cargo test", "passed": true},
                {"command": "pytest", "passed": true, "exit_code": 0}
            ],
            "pulls": [{"url": "https://github.com/acme/repo/pull/42"}],
            "delivered": []
        })
    );
    assert_eq!(combined.last_terminal, "completed");
    assert!(combined.has_user_origin);
    assert!(!combined.has_ending_signal);
}

#[test]
fn replies_under_one_prompt_keep_the_order_they_began_in() {
    // The follow-up joined "t1" while it ran, then also got a reply of its own.
    let mut rows = vec![json!({"id": 1, "role": "user", "task_id": "t1", "content": "first"})];
    rows.push(json!({"id": 2, "role": "assistant", "task_id": "t1", "content": "one"}));
    rows.push(json!({
        "id": 3, "role": "user", "task_id": "t2", "follow_up_to": "t1", "content": "second"
    }));
    rows.push(json!({"id": 4, "role": "assistant", "task_id": "t2", "content": "two"}));
    // A map's order differs from one call to the next.
    for _ in 0..32 {
        let shown = reply_bubbles(rows.clone(), &[], &ReplyModels::new());
        let ids: Vec<_> = shown.iter().map(|row| row["id"].clone()).collect();
        assert_eq!(
            ids,
            [json!(1), json!(3), json!("reply:t1:0"), json!("reply:t2:0")]
        );
    }
}

#[test]
fn bridge_error_rules_map_402_404_413_422_safety_non_sse_output_limit_and_stream_timeout() {
    let spend = t(web_rules::SPEND_LIMIT, &[]);
    let large = t(web_rules::REQUEST_TOO_LARGE, &[]);
    let output_limit = t(web_rules::OUTPUT_LIMIT, &[]);
    let not_found = t(web_rules::VENDOR_NOT_FOUND, &[]);
    let bad_params = t("模型供应商无法处理这次请求，请检查所选模型和参数", &[]);
    let filtered = t(web_rules::CONTENT_FILTERED, &[]);
    let non_sse = t(web_rules::NON_SSE_RESPONSE, &[]);
    let vendor_glitch = t("模型供应商服务暂时异常，请稍后重试或切换其他模型", &[]);
    let cli_glitch = t("模型服务暂时异常，请稍后重试", &[]);

    let run_case = |vendor: bool, raw: &str| -> Vec<String> {
        let records = [
            event(
                1,
                "t",
                "running",
                json!({
                    "provider": "claude",
                    "model": "claude-sonnet-4-6",
                    "vendor": if vendor { json!("relay") } else { Value::Null },
                }),
            ),
            output(
                2,
                "t",
                json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "result": raw}),
            ),
            event(3, "t", "failed", json!({})),
        ];
        let refs: Vec<&Value> = records.iter().collect();
        let ending = web_rules::ending(&refs).expect("ending");
        assert!(!ending.reasons.iter().any(|reason| reason.contains("HTTP")));
        ending.reasons
    };

    for vendor in [false, true] {
        for raw in [
            "API Error: 402 Payment Required",
            "API Error: 400 Insufficient balance in account",
            "API Error: insufficient_balance",
        ] {
            let reasons = run_case(vendor, raw);
            assert!(
                reasons.contains(&spend),
                "vendor={vendor} {raw} -> {reasons:?}"
            );
        }

        let r413 = run_case(vendor, "API Error: 413 Request Entity Too Large");
        assert!(r413.contains(&large), "vendor={vendor} 413 -> {r413:?}");

        let rout = run_case(
            vendor,
            "Output limit reached before the tool input finished; write it in smaller parts.",
        );
        assert!(
            rout.contains(&output_limit),
            "vendor={vendor} out -> {rout:?}"
        );

        let rtimeout = run_case(vendor, "API Error: stream timed out");
        let expected_glitch = if vendor { &vendor_glitch } else { &cli_glitch };
        assert!(
            rtimeout.contains(expected_glitch),
            "vendor={vendor} stream timed out -> {rtimeout:?}"
        );

        for safety_raw in [
            "API Error: response stopped by upstream (content_filter)",
            "API Error: response refused by upstream: cannot assist",
            "Response blocked by Gemini (SAFETY)",
            "Gemini response stopped by upstream (finishReason: SAFETY)",
            "API Error: 400 content_filter",
        ] {
            let reasons = run_case(vendor, safety_raw);
            assert!(
                reasons.contains(&filtered),
                "vendor={vendor} {safety_raw} -> {reasons:?}"
            );
        }

        let html_raw =
            "API Error: unexpected non-SSE response: <!DOCTYPE html><html>Sign in</html>";
        let reasons = run_case(vendor, html_raw);
        assert!(
            reasons.contains(&non_sse),
            "vendor={vendor} {html_raw} -> {reasons:?}"
        );

        for (raw, cause) in [
            (
                "API Error: upstream returned an empty response",
                "模型没有返回内容，请重试",
            ),
            (
                "Could not create the bot's tool connection: Cannot launch claude; install it",
                "这个模型的程序还没装好",
            ),
        ] {
            let reasons = run_case(vendor, raw);
            assert!(reasons.contains(&t(cause, &[])), "{raw} -> {reasons:?}");
        }

        // A hiccup at the vendor is neither the owner's prompt nor a wrong address.
        for hiccup in [
            "API Error: upstream returned an empty or non-SSE stream",
            "Gemini response stopped by upstream (finishReason: MALFORMED_FUNCTION_CALL)",
            "API Error: response stopped by upstream (insufficient_system_resource)",
        ] {
            let reasons = run_case(vendor, hiccup);
            assert!(
                reasons.contains(expected_glitch)
                    && !reasons.contains(&filtered)
                    && !reasons.contains(&non_sse),
                "vendor={vendor} {hiccup} -> {reasons:?}"
            );
        }
    }

    let r404 = run_case(true, "API Error: 404 model_not_found priv_secret");
    assert!(r404.contains(&not_found), "{r404:?}");
    assert!(
        !r404
            .iter()
            .any(|s| s.contains("API Key") || s.contains("priv_secret"))
    );

    let r422 = run_case(true, "API Error: 422 unprocessable entity priv_secret");
    assert!(r422.contains(&bad_params), "{r422:?}");
    assert!(!r422.iter().any(|s| s.contains("priv_secret")));
}

#[test]
fn receipt_links_do_not_expose_a_request_or_a_partially_redacted_path() {
    let url = "genmubot-space:company/Studio/Banner.png";
    let mut card = json!({"id":"a","status":"executed","approval_notice":"requester",
        "receipt_link":url,"request":{"body":"private"},"payload_hash":"hidden","result":{"body":"private"}});
    let result = safe_action(&card, &[]);
    assert_eq!(result["receipt_link"], url);
    for key in ["request", "payload_hash", "result"] {
        assert!(result.get(key).is_none());
    }
    assert!(
        safe_action(&card, &["Studio".to_string()])
            .get("receipt_link")
            .is_none()
    );
    card["status"] = "unknown".into();
    assert!(safe_action(&card, &[]).get("receipt_link").is_none());
}

#[test]
fn external_actions_match_inline_attached_actions_without_cloning_clean_entries() {
    let raw_entries = vec![
        prompt(1, "t1", "deploy release"),
        event(2, "t1", "running", json!({})),
        event(
            3,
            "t1",
            "connector_action",
            json!({"action_id": "act-1", "connector": "github", "waits_for_approval": true}),
        ),
        assistant(
            4,
            "t1",
            "Approved deployment with token sk-live-secret9999.",
        ),
        event(5, "t1", "completed", json!({})),
        prompt(6, "t2", "review follow-up"),
    ];
    let external_actions = vec![
        json!({
            "id": "act-1",
            "task_id": "t1",
            "connector": "github",
            "status": "approved",
            "created_at": "2026-12-28T09:00:00Z",
            "payload_hash": "hash-1",
            "request": {
                "method": "POST",
                "path": "/repos/org/demo/releases",
                "body": {"api_key": "sk-live-secret9999", "tag": "v1.0.0"}
            }
        }),
        json!({
            "id": "act-unattached",
            "task_id": "t2",
            "connector": "github",
            "status": "pending",
            "created_at": "2026-12-28T09:05:00Z",
            "payload_hash": "hash-2",
            "request": {
                "method": "POST",
                "path": "/repos/org/demo/merges",
                "body": {"branch": "main"}
            }
        }),
    ];
    let tasks = HashMap::from([
        (
            "t1".to_owned(),
            json!({"id": "t1", "bot_id": "alpha", "status": "completed"}),
        ),
        (
            "t2".to_owned(),
            json!({"id": "t2", "bot_id": "alpha", "status": "running"}),
        ),
    ]);

    // Build the legacy inline-attached equivalent for exact comparison.
    let mut inline_entries = raw_entries.clone();
    inline_entries[2]["action"] = external_actions[0].clone();
    inline_entries.push(json!({
        "id": "action-act-unattached",
        "kind": "action",
        "action": external_actions[1].clone(),
    }));

    let prepared = super::prepare_dialogue_entries(&raw_entries, &external_actions, Some(&tasks));
    assert_eq!(prepared.entries.len(), raw_entries.len());
    assert!(
        prepared
            .entries
            .iter()
            .all(|entry| matches!(entry, std::borrow::Cow::Borrowed(_))),
        "clean historical entries with persistent ids must stay borrowed without cloning"
    );

    let from_external =
        dialogue_with_models_and_tasks(&raw_entries, &external_actions, Some(&tasks));
    let from_inline = dialogue_with_models_and_tasks(&inline_entries, &[], Some(&tasks));
    assert_eq!(from_external, from_inline);
}
