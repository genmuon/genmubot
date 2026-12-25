mod commander;
use super::*;
async fn room_fixture() -> (App, tempfile::TempDir, String) {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    let dir = tempfile::tempdir().unwrap();
    for id in ["a", "b", "c"] {
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES(?1,?1,'codex',?2)",
            params![id, dir.path().to_str().unwrap()],
        )
        .unwrap();
    }
    let app = app(c);
    let room = create(
        State(app.clone()),
        Json(NewRoom {
            name: "room".into(),
            members: vec!["a".into(), "b".into(), "c".into()],
            mode: None,
        }),
    )
    .await
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    (app, dir, room)
}
fn task_for(c: &Connection, message: &str) -> String {
    c.query_row(
        "SELECT task_id FROM bot_messages WHERE id=?1",
        [message],
        |r| r.get(0),
    )
    .unwrap()
}
#[tokio::test]
async fn stopping_a_room_stops_pending_routes_and_member_turns() {
    let (a, _dir, room) = room_fixture().await;
    let mut c = a.db.lock().unwrap();
    let first =
        bot_workbench::enqueue(&a, &mut c, &room, "first", "hello", "hello", "user").unwrap();
    let second =
        bot_workbench::enqueue(&a, &mut c, &room, "second", "again", "again", "user").unwrap();
    let member = bot_workbench::room_turn(&a, &c, "a", &room, 0, "").unwrap();
    let private =
        bot_workbench::enqueue(&a, &mut c, "b", "private", "private", "private", "user").unwrap();
    let stopped = [
        task_for(&c, &first),
        task_for(&c, &second),
        task_for(&c, &member),
    ];
    let private = task_for(&c, &private);
    c.execute("UPDATE tasks SET status='running'", []).unwrap();
    hush(&a, &c, &stopped[2]).unwrap();
    for task_id in stopped {
        assert_eq!(
            task(&c, &task_id).unwrap()["status"],
            "stopped",
            "{task_id}"
        );
    }
    assert_eq!(task(&c, &private).unwrap()["status"], "running");
}
#[tokio::test]
async fn roster_changes_wait_for_running_and_queued_assignments() {
    let (a, _dir, room) = room_fixture().await;
    let (running, queued, private) = {
        let mut c = a.db();
        let running = queue_turn(&a, &c, &room, "b", "").unwrap();
        let queued = queue_turn(&a, &c, &room, "b", "").unwrap();
        let private =
            bot_workbench::enqueue(&a, &mut c, "b", "private", "private", "private", "user")
                .unwrap();
        c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&running])
            .unwrap();
        (running, queued, task_for(&c, &private))
    };
    let remove = || {
        set_members(
            State(a.clone()),
            Path(room.clone()),
            Json(Seats {
                members: vec!["a".into(), "c".into()],
                commander: Some("a".into()),
            }),
        )
    };
    assert_eq!(remove().await.unwrap_err().0, StatusCode::CONFLICT);
    assert_eq!(task(&a.db(), &running).unwrap()["status"], "running");
    a.db()
        .execute(
            "UPDATE tasks SET status='completed' WHERE id=?1",
            [&running],
        )
        .unwrap();
    assert_eq!(remove().await.unwrap_err().0, StatusCode::CONFLICT);
    assert_eq!(task(&a.db(), &queued).unwrap()["status"], "queued");
    a.db()
        .execute("UPDATE tasks SET status='completed' WHERE id=?1", [&queued])
        .unwrap();
    let _ = remove().await.unwrap();
    let c = a.db();
    assert_eq!(task(&c, &private).unwrap()["status"], "queued");
    assert_eq!(
        super::conversation::wake(&a, &c, &room, "b", true)
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    assert!(active(&c, &room).unwrap().is_empty());
    assert!(super::conversation::wake(&a, &c, &room, "a", true).unwrap());
    assert_eq!(active(&c, &room).unwrap().len(), 1);
}

#[tokio::test]
async fn a_removed_member_cannot_receive_a_queued_room_brief() {
    let (a, _dir, room) = room_fixture().await;
    let c = a.db.lock().unwrap();
    let message = bot_workbench::room_turn(&a, &c, "b", &room, 0, "").unwrap();
    let task_id = task_for(&c, &message);
    c.execute(
        "DELETE FROM room_members WHERE room_id=?1 AND bot_id='b'",
        [&room],
    )
    .unwrap();
    assert!(brief(&a, &c, &task_id).unwrap().is_none());
    assert_eq!(task(&c, &task_id).unwrap()["status"], "stopped");
}
#[tokio::test]
async fn group_attachment_paths_survive_a_long_message() {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    let d = tempfile::tempdir().unwrap();
    for id in ["a", "b"] {
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES(?1,?1,'codex',?2)",
            params![id, d.path().to_str().unwrap()],
        )
        .unwrap();
    }
    let a = app(c);
    let room = create(
        State(a.clone()),
        Json(NewRoom {
            name: "群".into(),
            members: vec!["a".into(), "b".into()],
            mode: None,
        }),
    )
    .await
    .unwrap();
    let room = room["id"].as_str().unwrap().to_owned();
    let mut c = a.db.lock().unwrap();
    let text = "看这个".repeat(700);
    let sent = bot_workbench::enqueue(&a, &mut c, &room, "said", &text, &text, "user").unwrap();
    let sent_task: String = c
        .query_row(
            "SELECT task_id FROM bot_messages WHERE id=?1",
            [&sent],
            |r| r.get(0),
        )
        .unwrap();
    c.execute(
        "UPDATE tasks SET status='completed' WHERE id=?1",
        [&sent_task],
    )
    .unwrap();
    c.execute("INSERT INTO attachments(id,bot_id,filename,content,size_bytes,sha256,status) VALUES('f',?1,'a.txt',x'6869',2,'x','draft')", [&room]).unwrap();
    c.execute("UPDATE attachments SET status='sent' WHERE id='f'", [])
        .unwrap();
    c.execute(
        "INSERT INTO task_attachments(task_id,attachment_id,position) VALUES(?1,'f',0)",
        [&sent_task],
    )
    .unwrap();
    let tx = c.transaction().unwrap();
    let message = bot_workbench::room_turn(&a, &tx, "a", &room, 0, "").unwrap();
    tx.commit().unwrap();
    let task: String = c
        .query_row(
            "SELECT task_id FROM bot_messages WHERE id=?1",
            [message],
            |r| r.get(0),
        )
        .unwrap();
    let brief = brief(&a, &c, &task).unwrap().unwrap();
    let path = ".genmubot/attachments/f/a.txt";
    assert!(brief.contains("看这个") && brief.contains(path), "{brief}");
    assert_eq!(std::fs::read(d.path().join(path)).unwrap(), b"hi");
}
#[tokio::test]
async fn room_history_lists_paths_without_copying_files() {
    let (a, dir, room) = room_fixture().await;
    let mut c = a.db();
    let text = "Look at this file.";
    let said = bot_workbench::enqueue(&a, &mut c, &room, "said", text, text, "user").unwrap();
    let said = task_for(&c, &said);
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&said])
        .unwrap();
    c.execute("INSERT INTO attachments(id,bot_id,filename,content,size_bytes,sha256,status) VALUES('f',?1,'a.txt',x'6869',2,'x','draft')", [&room]).unwrap();
    c.execute("UPDATE attachments SET status='sent' WHERE id='f'", [])
        .unwrap();
    c.execute(
        "INSERT INTO task_attachments(task_id,attachment_id,position) VALUES(?1,'f',0)",
        [&said],
    )
    .unwrap();
    // The commander hears the message once and is handed the file then.
    let first = task_for(
        &c,
        &bot_workbench::room_turn(&a, &c, "a", &room, 0, "").unwrap(),
    );
    brief(&a, &c, &first).unwrap().unwrap();
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&first])
        .unwrap();
    let path = ".genmubot/attachments/f/a.txt";
    let file = dir.path().join(path);
    assert!(file.exists());
    // Starting over, it hears the message again with the file it already has.
    let next = task_for(
        &c,
        &bot_workbench::room_turn(&a, &c, "a", &room, 0, "").unwrap(),
    );
    brief(&a, &c, &next).unwrap().unwrap();
    let fresh = bot_workbench::RunPlan::default();
    let heard = earlier(&a, &c, &next, &fresh).unwrap();
    assert!(heard.contains(text) && heard.contains(path), "{heard}");
    // A file gone with its folder is neither named nor copied back.
    std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    let heard = earlier(&a, &c, &next, &fresh).unwrap();
    assert!(heard.contains(text) && !heard.contains(path), "{heard}");
    assert!(!file.exists());
}
#[tokio::test]
async fn a_members_own_chat_and_its_group_turns_run_apart_and_never_stop_each_other() {
    let (a, _dir, room) = room_fixture().await;
    let mut c = a.db.lock().unwrap();
    let group = task_for(
        &c,
        &bot_workbench::room_turn(&a, &c, "a", &room, 0, "").unwrap(),
    );
    let own = bot_workbench::enqueue(&a, &mut c, "a", "own", "own", "own", "user").unwrap();
    let own = task_for(&c, &own);
    // A session of its own, run like another tab: neither picks the other's up or waits for it.
    assert_eq!(
        bot_workbench::personal_chat(&c, &group).unwrap(),
        Some(thread(&room))
    );
    assert_eq!(
        bot_workbench::personal_chat(&c, &own).unwrap(),
        Some(String::new())
    );
    c.execute(
        "UPDATE tasks SET status='running' WHERE id IN (?1,?2)",
        [&group, &own],
    )
    .unwrap();
    // Writing to the member alone stops only its own chat: the group's round goes on.
    let (_, halted) = bot_workbench::steer_as(&c, "a", "", "hi", None).unwrap();
    assert_eq!(halted.as_deref(), Some(own.as_str()));
    assert_eq!(task(&c, &group).unwrap()["status"], "running");
    // A new round in the group cuts short only what the member is saying there.
    c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&own])
        .unwrap();
    assert!(super::conversation::wake(&a, &c, &room, "a", true).unwrap());
    assert_eq!(task(&c, &group).unwrap()["status"], "stopped");
    assert_eq!(task(&c, &own).unwrap()["status"], "running");
}
#[tokio::test]
async fn a_long_group_message_reaches_the_members_whole() {
    let (a, _dir, room) = room_fixture().await;
    let mut c = a.db.lock().unwrap();
    let text = format!("{}结尾", "长".repeat(5000));
    let said = bot_workbench::enqueue(&a, &mut c, &room, "said", &text, &text, "user").unwrap();
    let said = task_for(&c, &said);
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&said])
        .unwrap();
    let turn = task_for(
        &c,
        &bot_workbench::room_turn(&a, &c, "a", &room, 0, "").unwrap(),
    );
    let brief = brief(&a, &c, &turn).unwrap().unwrap();
    assert!(brief.contains("结尾"));
}
#[tokio::test]
async fn a_member_starting_over_hears_the_room_from_the_start() {
    let (a, _dir, room) = room_fixture().await;
    let question = "Which colour should the logo be?";
    {
        let mut c = a.db();
        let said =
            bot_workbench::enqueue(&a, &mut c, &room, "ask", question, question, "user").unwrap();
        let said = task_for(&c, &said);
        c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&said])
            .unwrap();
        // Only the commander's session contains the public conversation.
        for reply in ["Blue, like the sky.", "Green works too."] {
            let turn = queue_turn(&a, &c, &room, "a", "").unwrap();
            brief(&a, &c, &turn).unwrap().unwrap();
            let session = Uuid::new_v4().to_string();
            event(
                &c,
                &turn,
                "output",
                json!({"type":"thread.started","thread_id":session}),
            )
            .unwrap();
            event(
                &c,
                &turn,
                "output",
                json!({"type":"item.completed","item":{"type":"agent_message","text":reply}}),
            )
            .unwrap();
            c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&turn])
                .unwrap();
        }
        // A's engine changes: its room session can't be resumed.
        c.execute(
            "INSERT INTO bot_execution_versions VALUES('a',1) ON CONFLICT(bot_id) DO UPDATE SET generation=generation+1",
            [],
        )
        .unwrap();
    }
    let next = {
        let c = a.db();
        task_for(
            &c,
            &bot_workbench::room_turn(&a, &c, "a", &room, 0, "").unwrap(),
        )
    };
    let mut meta = load_worker_task_meta(&a, &next, "a").unwrap();
    let (_stop, rx) = watch::channel(false);
    let claimed = claim_and_plan_turn(&a, &next, "a", &mut meta, &rx).unwrap();
    assert!(claimed.plan.resume_id.is_none());
    // A session it resumes has heard the room already.
    let resumed = bot_workbench::RunPlan {
        resume_id: Some("session".into()),
        ..Default::default()
    };
    assert!(earlier(&a, &a.db(), &next, &resumed).is_none());
    // A backup engine taking the turn over starts from a fresh plan too.
    let takeover = bot_workbench::plan_without_cli_session(&a.db(), "a", &next).unwrap();
    for plan in [&claimed.plan, &takeover] {
        let earlier = earlier(&a, &a.db(), &next, plan);
        let prompt = turn_prompt(
            &a,
            &a.db(),
            &next,
            "codex",
            &claimed.asked,
            earlier.as_deref(),
            false,
            true,
        );
        for line in [
            format!("用户：{question}"),
            "a：Blue, like the sky.".into(),
            "a：Green works too.".into(),
        ] {
            assert_eq!(prompt.matches(&line).count(), 1, "{line}\n{prompt}");
        }
        assert!(!prompt.contains("协作消息"), "{prompt}");
        assert!(prompt.contains(bot_workbench::HANDOFF_HEADER), "{prompt}");
    }
}
proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(32))]
    /// A commander starting over hears each user message and each public
    /// reply once across its brief and the history, even after a failed run.
    #[test]
    fn a_member_starting_over_hears_each_earlier_line_once(
        said in proptest::collection::vec((proptest::bool::ANY, proptest::bool::ANY), 1..10),
    ) {
        block_on_current_thread(async {
            let (a, _dir, room) = room_fixture().await;
            let mut c = a.db();
            let mut lines = Vec::new();
            for (n, (user, finished)) in said.into_iter().enumerate() {
                let text = format!("line-{n}-end");
                if user {
                    let message =
                        bot_workbench::enqueue(&a, &mut c, &room, &text, &text, &text, "user")
                            .unwrap();
                    let message = task_for(&c, &message);
                    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&message])
                        .unwrap();
                    lines.push(format!("用户：{text}"));
                    continue;
                }
                let turn = queue_turn(&a, &c, &room, "a", "").unwrap();
                brief(&a, &c, &turn).unwrap().unwrap();
                event(
                    &c,
                    &turn,
                    "output",
                    json!({"type":"item.completed","item":{"type":"agent_message","text":text}}),
                )
                .unwrap();
                let status = if finished { "completed" } else { "failed" };
                c.execute("UPDATE tasks SET status=?2 WHERE id=?1", params![turn, status])
                    .unwrap();
                lines.push(format!("a：{text}"));
            }
            let turn = queue_turn(&a, &c, &room, "a", "").unwrap();
            let told = brief(&a, &c, &turn).unwrap().unwrap();
            let heard = earlier(&a, &c, &turn, &bot_workbench::RunPlan::default()).unwrap();
            for line in &lines {
                let times = heard.matches(line.as_str()).count()
                    + told.matches(line.as_str()).count();
                proptest::prop_assert_eq!(times, 1, "{}\n{}\n{}", line, heard, told);
            }
            let at = lines
                .iter()
                .filter_map(|line| heard.find(line.as_str()))
                .collect::<Vec<_>>();
            proptest::prop_assert!(at.windows(2).all(|w| w[0] < w[1]), "{}", heard);
            Ok::<_, proptest::test_runner::TestCaseError>(())
        })
        .unwrap()?;
    }
}
#[tokio::test]
async fn retry_wakes_the_commander_once_and_never_dispatches_an_unapproved_worker() {
    let (a, _dir, room) = room_fixture().await;
    hold_lanes(&a);
    let (failed, worker) = {
        let c = a.db();
        let failed = queue_turn(&a, &c, &room, "a", "").unwrap();
        let worker = queue_turn(&a, &c, &room, "b", "").unwrap();
        c.execute(
            "UPDATE tasks SET status='failed' WHERE id IN (?1,?2)",
            params![failed, worker],
        )
        .unwrap();
        (failed, worker)
    };
    assert_eq!(
        retry(State(a.clone()), Path((room.clone(), worker)))
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    let again = || retry(State(a.clone()), Path((room.clone(), failed.clone())));
    let Json(woken) = again().await.unwrap();
    assert_eq!(woken["bot_id"], "a");
    let turns: i64 = a
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM room_runs r JOIN tasks t ON t.id=r.task_id WHERE r.room_id=?1 AND t.bot_id='a'",
            [&room],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(turns, 2);
    assert_eq!(again().await.unwrap_err().0, StatusCode::CONFLICT);
    // Shutting down rejects retry before mutating room_runs.
    a.shutting_down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        again().await.unwrap_err().0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    a.shutting_down
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let mut c = a.db();
    let pending = active(&c, &room).unwrap();
    assert_eq!(pending.len(), 1);
    c.execute(
        "UPDATE tasks SET status='running' WHERE id=?1",
        [&pending[0]],
    )
    .unwrap();
    let denied = crate::fleet::ask(&a, &mut c, "a", &pending[0], "c", "Check this").unwrap_err();
    assert!(denied.contains("confirmed plan"), "{denied}");
    assert_eq!(active(&c, &room).unwrap(), pending);
}

#[tokio::test]
async fn a_member_starting_over_after_a_failed_reply_keeps_its_receipts() {
    let (a, _dir, room) = room_fixture().await;
    let c = a.db();
    let starts = |c: &Connection| {
        let turn = task_for(
            c,
            &bot_workbench::room_turn(&a, c, "a", &room, 0, "").unwrap(),
        );
        brief(&a, c, &turn).unwrap().unwrap();
        turn
    };
    let failed = starts(&c);
    c.execute("INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,result,expires_at) VALUES('sent-id','a',?1,'mail','{}','hash','executed','hidden-result',123)", [&failed]).unwrap();
    c.execute("UPDATE tasks SET status='failed' WHERE id=?1", [&failed])
        .unwrap();
    let fresh = bot_workbench::RunPlan::default();
    let again = starts(&c);
    let heard = earlier(&a, &c, &again, &fresh).unwrap();
    assert!(
        heard.contains("sent-id") && !heard.contains("hidden-result"),
        "{heard}"
    );
    // Once a later run finished, they are behind it.
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&again])
        .unwrap();
    let later = starts(&c);
    assert!(!earlier(&a, &c, &later, &fresh).unwrap().contains("sent-id"));
    // However the last run ended, a failed or cut one is marked unconfirmed in the handoff's
    // words, though it left neither a plan nor a receipt.
    let next = starts(&c);
    for end in ["completed", "failed", "stopped", "interrupted"] {
        c.execute(
            "UPDATE tasks SET status=?2 WHERE id=?1",
            params![later, end],
        )
        .unwrap();
        let heard = earlier(&a, &c, &next, &fresh).unwrap();
        for marked in ["failed", "interrupted"] {
            let mark = bot_workbench::unconfirmed(marked).trim_end();
            assert_eq!(
                heard.contains(mark),
                end == marked,
                "{end} {marked}\n{heard}"
            );
        }
    }
}
/// Exhaustive over how a run ends in what it said (a reply; an error result; Claude's failure
/// notice alone in a stopped run, with its error result, and with both before a backup engine's
/// reply; and the Gemini runner's last reply, repeated as the error result at its iteration cap)
/// when replaying the commander's history. An error reads as one, once.
#[tokio::test]
async fn room_lines_label_an_error_as_one() {
    let notice = json!({"type":"assistant","error":"rate_limit","message":{"content":[{"type":"text","text":"error-text"}]}});
    let error = json!({"type":"result","is_error":true,"result":"error-text"});
    let reply = [
        json!({"type":"item.completed","item":{"type":"agent_message","text":"reply-text"}}),
        json!({"type":"result","is_error":false,"result":"reply-text"}),
    ];
    let capped = |text: &str| {
        vec![
            json!({"type":"assistant","message":{"content":[{"type":"text","text":text},{"type":"tool_use","id":"t1","name":"read","input":{}}]}}),
            json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok","is_error":false}]}}),
            json!({"type":"result","subtype":"error_max_turns","is_error":true,"result":text}),
        ]
    };
    // A reply as long as a line is cut on its own with and without the label, so its capped
    // repeat still merges.
    let long = "r".repeat(LINE_CHARS);
    let cut = |line: String| line.chars().take(LINE_CHARS).collect::<String>();
    let (long_failed, long_said) = (cut(format!("a（出错）：{long}")), cut(format!("a：{long}")));
    let shapes = [
        (reply.to_vec(), "completed", vec!["a：reply-text"]),
        (vec![error.clone()], "failed", vec!["a（出错）：error-text"]),
        (
            vec![notice.clone()],
            "stopped",
            vec!["a（出错）：error-text"],
        ),
        (
            vec![notice.clone(), error.clone()],
            "failed",
            vec!["a（出错）：error-text"],
        ),
        // A failed notice repeated by a result that did not fail keeps its label.
        (
            vec![
                notice.clone(),
                json!({"type":"result","is_error":false,"result":"error-text"}),
            ],
            "completed",
            vec!["a（出错）：error-text"],
        ),
        (
            [vec![notice, error], reply.to_vec()].concat(),
            "completed",
            vec!["a（出错）：error-text", "a：reply-text"],
        ),
        (
            capped("reply-text"),
            "failed",
            vec!["a（出错）：reply-text"],
        ),
        (capped(&long), "failed", vec![long_failed.as_str()]),
    ];
    for (events, status, said) in shapes {
        let case = format!("{events:?} {status}");
        let (a, _dir, room) = room_fixture().await;
        let c = a.db();
        let starts = || {
            let turn = queue_turn(&a, &c, &room, "a", "").unwrap();
            brief(&a, &c, &turn).unwrap().unwrap();
            turn
        };
        let run = starts();
        for data in &events {
            event(&c, &run, "output", data.clone()).unwrap();
        }
        c.execute(
            "UPDATE tasks SET status=?2 WHERE id=?1",
            params![run, status],
        )
        .unwrap();
        let next = starts();
        let heard = earlier(&a, &c, &next, &bot_workbench::RunPlan::default()).unwrap();
        // Each of these lines appears once if the shape lists it, and otherwise never.
        for line in [
            "a：reply-text",
            "a（出错）：reply-text",
            "a：error-text",
            "a（出错）：error-text",
            long_said.as_str(),
            long_failed.as_str(),
        ] {
            assert_eq!(
                heard.matches(line).count(),
                usize::from(said.contains(&line)),
                "{case} {line}\n{heard}"
            );
        }
    }
}

#[tokio::test]
async fn a_group_cannot_become_the_main_bot_or_take_an_engine() {
    let (a, _dir, room) = room_fixture().await;
    let set = |fields: Value| bot_config::patch(State(a.clone()), Path(room.clone()), Json(fields));
    assert!(set(json!({"main":true})).await.is_err());
    assert!(set(json!({"provider":"claude"})).await.is_err());
    let renamed = set(json!({"name":"x","pinned":true})).await.unwrap();
    assert_eq!(renamed["provider"], PROVIDER);
    assert_eq!(renamed["name"], "x");
    // The client's permissions page still saves these for a group.
    assert!(set(json!({"access":"read_only"})).await.is_ok());
}

#[tokio::test]
async fn personal_receipts_for_a_group_reply_belong_to_the_room() {
    let (a, _dir, room) = room_fixture().await;
    let c = a.db();
    let message = bot_workbench::room_turn(&a, &c, "a", &room, 0, "").unwrap();
    let task = task_for(&c, &message);
    event(
        &c,
        &task,
        "output",
        json!({"type":"item.completed","item":{"type":"agent_message","text":"Group message"}}),
    )
    .unwrap();
    crate::finish_task(&a, &c, &task, Ok(())).unwrap();
    assert_eq!(bot_workbench::receipts::latest(&c, "a").unwrap(), 0);
    let cursor = bot_workbench::receipts::latest(&c, &room).unwrap();
    assert!(cursor > 0);
    assert_eq!(
        bot_workbench::receipts::notice(&c, cursor).unwrap()["preview"],
        "Group message"
    );
}

#[tokio::test]
async fn a_members_group_reply_shows_in_the_rooms_conversation() {
    let (a, _dir, room) = room_fixture().await;
    {
        let c = a.db();
        let message = bot_workbench::room_turn(&a, &c, "a", &room, 0, "").unwrap();
        let task = task_for(&c, &message);
        event(
            &c,
            &task,
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","text":"Group message"}}),
        )
        .unwrap();
        crate::finish_task(&a, &c, &task, Ok(())).unwrap();
    }
    let shown = bot_workbench::chat(
        State(a.clone()),
        Path(room.clone()),
        Query(serde_json::from_value(json!({})).unwrap()),
    )
    .await
    .unwrap()
    .0;
    assert!(
        shown["entries"].to_string().contains("Group message"),
        "{shown}"
    );
    // Its unread dot leads to the room's one conversation, not the member's hidden tab.
    assert_eq!(shown["bot"]["unread_tab"], "");
}

// Keep real providers out of tests that exercise scheduler admission.
fn hold_lanes(a: &App) {
    a.db()
        .execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
         SELECT 'hold-'||id,id,'','running','hold-'||id FROM bots WHERE provider='codex'",
            [],
        )
        .unwrap();
}

fn to_room(fields: Value) -> Json<bot_workbench::BotMessage> {
    Json(serde_json::from_value(fields).unwrap())
}
async fn page(a: &App, room: &str) -> Value {
    bot_workbench::chat(
        State(a.clone()),
        Path(room.to_owned()),
        Query(serde_json::from_value(json!({})).unwrap()),
    )
    .await
    .unwrap()
    .0
}
/// A member's turn in `room` that is being said now.
fn speaks(a: &App, room: &str, member: &str) -> String {
    let c = a.db();
    let turn = task_for(
        &c,
        &bot_workbench::room_turn(a, &c, member, room, 0, "").unwrap(),
    );
    c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&turn])
        .unwrap();
    turn
}
/// The turn is said, the room goes on, and its worker leaves, as when a run finishes.
fn finishes(a: &App, member: &str, turn: &str) {
    {
        let mut c = a.db();
        c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [turn])
            .unwrap();
        pass(a, &mut c, turn);
    }
    drop(crate::WorkerRegistration {
        app: a.clone(),
        id: turn.to_owned(),
        bot: member.to_owned(),
    });
}
#[tokio::test]
async fn a_queued_message_waits_for_all_workers_then_wakes_only_the_commander() {
    let (a, _dir, room) = room_fixture().await;
    hold_lanes(&a);
    let first = speaks(&a, &room, "b");
    let second = speaks(&a, &room, "c");
    let queue = |id: &str, text: &str| {
        bot_workbench::send(
            State(a.clone()),
            Path(room.clone()),
            to_room(json!({"content":text,"request_id":id,"queue":true})),
        )
    };
    let later = queue("later", "等大家说完再问").await.unwrap().0;
    let again = queue("later", "等大家说完再问").await.unwrap().0;
    assert_eq!(later["message"]["id"], again["message"]["id"]);
    let later = later["task"]["id"].as_str().unwrap().to_owned();
    let withdrawn = queue("withdrawn", "这句不说了").await.unwrap().0["task"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let _ = bot_workbench::cancel_queued(
        State(a.clone()),
        Path((room.clone(), withdrawn.clone())),
        Query(serde_json::from_value(json!({})).unwrap()),
        HeaderMap::new(),
        Json(serde_json::from_value(json!({"expected":"这句不说了"})).unwrap()),
    )
    .await
    .unwrap();
    let status = |id: &str| task(&a.db(), id).unwrap()["status"].clone();
    // It waits in the list, out of the conversation, and cuts nobody short.
    let shown = page(&a, &room).await;
    assert_eq!(
        shown["queued"],
        json!([{"task":later,"text":"等大家说完再问","has_attachments":false}])
    );
    assert!(!shown["entries"].to_string().contains("等大家说完再问"));
    assert_eq!(status(&first), "running");
    assert_eq!(active(&a.db(), &room).unwrap().len(), 2);
    finishes(&a, "b", &first);
    assert_eq!(status(&later), "queued");
    assert_eq!(status(&second), "running");
    finishes(&a, "c", &second);
    assert_eq!(status(&later), "completed");
    let shown = page(&a, &room).await;
    assert_eq!(shown["queued"], json!([]));
    assert!(shown["entries"].to_string().contains("等大家说完再问"));
    assert!(!shown["entries"].to_string().contains("这句不说了"));
    assert_eq!(status(&withdrawn), "stopped");
    let c = a.db();
    let waiting = active(&c, &room).unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(task(&c, &waiting[0]).unwrap()["bot_id"], "a");
    let prompt = brief(&a, &c, &waiting[0]).unwrap().unwrap();
    assert!(prompt.contains("等大家说完再问"));
    assert!(!prompt.contains("这句不说了"));
}
#[tokio::test]
async fn supplements_reach_only_the_commander_and_leave_workers_running() {
    let (a, _dir, room) = room_fixture().await;
    let supplement = |id: &str, target: &str| {
        bot_workbench::send(
            State(a.clone()),
            Path(room.clone()),
            to_room(json!({"content":"顺便看下价格","request_id":id,"supplement":target})),
        )
    };
    // Nobody is speaking: there is nothing to add to.
    assert!(page(&a, &room).await["supplement_task"].is_null());
    assert_eq!(
        supplement("idle", "none").await.unwrap_err().0,
        StatusCode::CONFLICT
    );
    let worker = speaks(&a, &room, "c");
    assert!(page(&a, &room).await["supplement_task"].is_null());
    assert_eq!(
        supplement("worker", &worker).await.unwrap_err().0,
        StatusCode::CONFLICT
    );
    let speaking = speaks(&a, &room, "a");
    // Its worker is still there, so the turn that takes over waits for it.
    let (cancel, cancelled) = watch::channel(false);
    a.stops.lock().unwrap().insert(speaking.clone(), cancel);
    assert_eq!(page(&a, &room).await["supplement_task"], speaking);
    assert_eq!(
        supplement("stale", "an-earlier-turn").await.unwrap_err().0,
        StatusCode::CONFLICT
    );
    assert!(!*cancelled.borrow());
    let said = supplement("more", &speaking).await.unwrap().0;
    assert_eq!(said["task"]["status"], "completed");
    assert!(*cancelled.borrow());
    assert!(page(&a, &room).await["entries"]
        .to_string()
        .contains("顺便看下价格"));
    let c = a.db();
    assert_eq!(task(&c, &speaking).unwrap()["status"], "stopped");
    assert_eq!(task(&c, &worker).unwrap()["status"], "running");
    let (again, member, note): (String, String, String) = c
        .query_row(
            "SELECT t.id,t.bot_id,p.prompt FROM room_runs r
             JOIN tasks t ON t.id=r.task_id JOIN task_execution_prompts p ON p.task_id=t.id
             WHERE r.room_id=?1 AND t.status='queued'",
            [&room],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(member, "a");
    assert!(note.contains("补充"));
    assert!(brief(&a, &c, &again)
        .unwrap()
        .unwrap()
        .contains("用户：顺便看下价格"));
    drop(c);
    a.stops.lock().unwrap().clear();
}

#[tokio::test]
async fn new_rooms_use_the_first_member_as_commander_and_reject_discussion_modes() {
    let (a, _dir, room) = room_fixture().await;
    assert_eq!(mode(&a.db(), &room).unwrap(), MODE_COMMANDER);
    assert_eq!(coordination::lead(&a.db(), &room).unwrap(), "a");
    let make = |mode: &str| {
        create(
            State(a.clone()),
            Json(NewRoom {
                name: String::new(),
                members: vec!["c".into(), "b".into()],
                mode: Some(mode.to_owned()),
            }),
        )
    };
    for previous in ["auto", "round_robin", "mentions_only", "unknown"] {
        assert_eq!(make(previous).await.unwrap_err().0, StatusCode::BAD_REQUEST);
    }
    let created = make(MODE_COMMANDER).await.unwrap().0;
    assert_eq!(created["room_mode"], MODE_COMMANDER);
    assert_eq!(created["coordination"]["commander"], "c");
    assert_eq!(created["coordination"]["phase"], "idle");
}

#[tokio::test]
async fn legacy_room_keeps_history_until_owner_picks_a_commander() {
    let (a, _dir, room) = room_fixture().await;
    hold_lanes(&a);
    let send = |id: &str, text: &str, queue: bool| {
        bot_workbench::send(
            State(a.clone()),
            Path(room.clone()),
            to_room(json!({"content":text,"request_id":id,"queue":queue})),
        )
    };
    let ongoing = speaks(&a, &room, "a");
    let queued = send("pending", "old unsent prompt", true).await.unwrap().0;
    let waiting = queued["task"]["id"].as_str().unwrap();
    {
        // A pre-coordination room with no settings row, a history and a pending prompt.
        let mut c = a.db();
        c.execute("DELETE FROM room_coordination WHERE room_id=?1", [&room])
            .unwrap();
        c.execute("DELETE FROM room_settings WHERE room_id=?1", [&room])
            .unwrap();
        let message = bot_workbench::enqueue(
            &a,
            &mut c,
            &room,
            "past",
            "old question",
            "old question",
            "user",
        )
        .unwrap();
        let past = task_for(&c, &message);
        c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&past])
            .unwrap();
        event(
            &c,
            &ongoing,
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","text":"old reply"}}),
        )
        .unwrap();
    }
    let before = page(&a, &room).await;
    assert!(before["entries"].to_string().contains("old question"));
    assert!(before["entries"].to_string().contains("old reply"));
    for queue in [false, true] {
        assert_eq!(
            send("blocked", "do not dispatch", queue)
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
    }
    let select = |body: Value| {
        set_members(
            State(a.clone()),
            Path(room.clone()),
            Json(serde_json::from_value(body).unwrap()),
        )
    };
    let choice = json!({"members":["b","a","c"],"commander":"b"});
    assert_eq!(
        select(choice.clone()).await.unwrap_err().0,
        StatusCode::CONFLICT
    );
    a.db()
        .execute(
            "UPDATE tasks SET status='completed' WHERE id=?1",
            [&ongoing],
        )
        .unwrap();
    // Reordering members on an old client is not a commander selection.
    for body in [
        json!({"members":["b","a","c"]}),
        json!({"members":["b","a","c"],"commander":"a"}),
    ] {
        assert_eq!(select(body).await.unwrap_err().0, StatusCode::CONFLICT);
        assert_eq!(members(&a.db(), &room).unwrap()[0].0, "a");
        assert!(coordination::lead(&a.db(), &room).is_err());
        assert_eq!(task(&a.db(), waiting).unwrap()["status"], "queued");
    }
    let selected = select(choice).await.unwrap().0;
    assert_eq!(selected["room_mode"], MODE_COMMANDER);
    assert_eq!(selected["coordination"]["commander"], "b");
    assert_eq!(task(&a.db(), waiting).unwrap()["status"], "stopped");
    assert!(active(&a.db(), &room).unwrap().is_empty());
    let history = page(&a, &room).await["entries"].to_string();
    assert!(history.contains("old question") && history.contains("old reply"));
    assert!(!history.contains("do not dispatch") && !history.contains("old unsent prompt"));
    let _ = send("new", "@a @c plan the update", false).await.unwrap();
    let _ = send("more", "@所有人 include tests", false).await.unwrap();
    let c = a.db();
    let turns = active(&c, &room).unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(task(&c, &turns[0]).unwrap()["bot_id"], "b");
    let prompt = brief(&a, &c, &turns[0]).unwrap().unwrap();
    assert!(
        prompt.contains("@a @c plan the update") && prompt.contains("@所有人 include tests"),
        "{prompt}"
    );
    assert!(!prompt.contains("old unsent prompt") && !prompt.contains("do not dispatch"));
}

#[tokio::test]
async fn room_earlier_bounds_descending_scan_to_recent_backlog_and_merges_error_labels() {
    let (a, _dir, room) = room_fixture().await;
    let next_turn = {
        let mut c = a.db();
        // Seed more than BACKLOG (100) completed user messages so older entries must be skipped.
        for idx in 0..108 {
            let text = format!("msg-{idx:03}");
            let req = format!("req-{idx:03}");
            let msg_id =
                bot_workbench::enqueue(&a, &mut c, &room, &req, &text, &text, "user").unwrap();
            let tid = task_for(&c, &msg_id);
            c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&tid])
                .unwrap();
        }
        // Complete one room turn for `a` so `heard_until` marks the 108 messages as prior history.
        let prior_done = queue_turn(&a, &c, &room, "a", "").unwrap();
        brief(&a, &c, &prior_done).unwrap().unwrap();
        c.execute(
            "UPDATE tasks SET status='completed' WHERE id=?1",
            [&prior_done],
        )
        .unwrap();

        // Add a Commander reply emitted twice: once plain and once marked as failed result.
        let failed_turn = queue_turn(&a, &c, &room, "a", "").unwrap();
        brief(&a, &c, &failed_turn).unwrap().unwrap();
        event(
            &c,
            &failed_turn,
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","text":"stopped at cap"}}),
        )
        .unwrap();
        event(
            &c,
            &failed_turn,
            "output",
            json!({"type":"result","is_error":true,"result":"stopped at cap"}),
        )
        .unwrap();
        c.execute(
            "UPDATE tasks SET status='failed' WHERE id=?1",
            [&failed_turn],
        )
        .unwrap();

        let next = queue_turn(&a, &c, &room, "a", "").unwrap();
        brief(&a, &c, &next).unwrap().unwrap();
        next
    };

    let fresh = bot_workbench::RunPlan::default();
    let heard = earlier(&a, &a.db(), &next_turn, &fresh).unwrap();
    // Bounded to BACKLOG (100 = 98 user messages 010..=107 + 1 failed output + 1 unconfirmed notice):
    // earliest messages (000..=009) are omitted, newest are kept in chronological order.
    assert!(!heard.contains("msg-000"), "{heard}");
    assert!(!heard.contains("msg-009"), "{heard}");
    assert!(heard.contains("msg-010"), "{heard}");
    assert!(heard.contains("msg-107"), "{heard}");
    assert!(
        heard.find("msg-010").unwrap() < heard.find("msg-107").unwrap(),
        "expected chronological order in earlier history"
    );
    // Duplicate plain + error output merged into a single failed-output line.
    assert_eq!(heard.matches("stopped at cap").count(), 1, "{heard}");
    assert!(heard.contains("a（出错）：stopped at cap"), "{heard}");
}
