mod commander;
use super::conversation::{handoffs, mentioned, route, turn, wake};
use super::*;
fn pair(id: &str, name: &str) -> (String, String) {
    (id.into(), name.into())
}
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
    let member = bot_workbench::room_turn(&a, &c, "a", &room, 0).unwrap();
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
async fn removing_a_member_stops_its_room_runs_and_rejects_stale_routes() {
    let (a, _dir, room) = room_fixture().await;
    let (chosen, _) = route(&a, &room, "@b help", None);
    assert_eq!(chosen, ["b"]);
    let (running, queued, private) = {
        let mut c = a.db.lock().unwrap();
        let running = bot_workbench::room_turn(&a, &c, "b", &room, 0).unwrap();
        let queued = bot_workbench::room_turn(&a, &c, "b", &room, 0).unwrap();
        let private =
            bot_workbench::enqueue(&a, &mut c, "b", "private", "private", "private", "user")
                .unwrap();
        let running = task_for(&c, &running);
        c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&running])
            .unwrap();
        (running, task_for(&c, &queued), task_for(&c, &private))
    };
    let (cancel, cancellation) = watch::channel(false);
    a.stops.lock().unwrap().insert(running.clone(), cancel);
    let _ = set_members(
        State(a.clone()),
        Path(room.clone()),
        Json(Seats {
            members: vec!["a".into(), "c".into()],
        }),
    )
    .await
    .unwrap();
    let mut c = a.db.lock().unwrap();
    assert_eq!(task(&c, &running).unwrap()["status"], "stopped");
    assert_eq!(task(&c, &queued).unwrap()["status"], "stopped");
    assert!(*cancellation.borrow());
    assert_eq!(task(&c, &private).unwrap()["status"], "queued");
    wake(&a, &mut c, &room, &chosen[0], 0, true, "").unwrap();
    assert!(active(&c, &room).unwrap().is_empty());
    wake(&a, &mut c, &room, "a", 0, true, "").unwrap();
    assert_eq!(active(&c, &room).unwrap().len(), 1);
}
#[tokio::test]
async fn a_removed_member_cannot_receive_a_queued_room_brief() {
    let (a, _dir, room) = room_fixture().await;
    let c = a.db.lock().unwrap();
    let message = bot_workbench::room_turn(&a, &c, "b", &room, 0).unwrap();
    let task_id = task_for(&c, &message);
    c.execute(
        "DELETE FROM room_members WHERE room_id=?1 AND bot_id='b'",
        [&room],
    )
    .unwrap();
    assert!(brief(&a, &c, &task_id).unwrap().is_none());
    assert_eq!(task(&c, &task_id).unwrap()["status"], "stopped");
}
#[test]
fn a_mention_finds_the_right_name_even_inside_a_longer_one() {
    let members = [pair("a", "小明"), pair("b", "小明二号"), pair("c", "Rin")];
    assert_eq!(mentioned("@小明二号 看看", &members), ["b"]);
    assert_eq!(mentioned("@小明 和 @Rin", &members), ["a", "c"]);
    assert!(mentioned("小明你好", &members).is_empty());
}
#[tokio::test]
async fn a_mention_wakes_only_that_member_and_a_chain_has_an_end() {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    let d = tempfile::tempdir().unwrap();
    for (id, name) in [("a", "甲"), ("b", "乙")] {
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES(?1,?2,'codex',?3)",
            params![id, name, d.path().to_str().unwrap()],
        )
        .unwrap();
    }
    let a = app(c);
    let room = create(
        State(a.clone()),
        Json(NewRoom {
            name: String::new(),
            members: vec!["a".into(), "b".into()],
            mode: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(room["name"], "甲、乙");
    assert_eq!(room["members"], json!(["a", "b"]));
    let room = room["id"].as_str().unwrap().to_owned();
    let turn = {
        let mut c = a.db.lock().unwrap();
        let tx = c.transaction().unwrap();
        let message = bot_workbench::room_turn(&a, &tx, "b", &room, 0).unwrap();
        tx.commit().unwrap();
        let task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE id=?1",
                [message],
                |r| r.get(0),
            )
            .unwrap();
        task
    };
    let c = a.db.lock().unwrap();
    // The turn belongs to the room's page, not to the member's own chat, even after a restart.
    bot_workbench::init(&c).unwrap();
    let entries: Vec<String> = c
        .prepare("SELECT bot_id FROM bot_chat_entries WHERE task_id=?1")
        .unwrap()
        .query_map([&turn], |r| r.get(0))
        .unwrap()
        .flatten()
        .collect();
    assert!(!entries.is_empty() && entries.iter().all(|bot| *bot == room));
    let brief = brief(&a, &c, &turn).unwrap().unwrap();
    assert!(brief.contains("参与协作的还有用户和：甲"));
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&turn])
        .unwrap();
    event(&c, &turn, "output", json!({"text":"@甲 接手 @乙"})).unwrap();
    event(&c, &turn, "output", json!({"type":"turn.completed"})).unwrap();
    assert_eq!(
        handoffs(&c, &turn),
        Some((room.clone(), vec!["a".to_owned()], 1)),
        "a bot can't call itself"
    );
    c.execute("UPDATE room_runs SET hops=?1", [MAX_HOPS - 1])
        .unwrap();
    assert_eq!(handoffs(&c, &turn), None);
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
    let message = bot_workbench::room_turn(&a, &tx, "b", &room, 0).unwrap();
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
    // b hears the message once and is handed the file then.
    let first = task_for(
        &c,
        &bot_workbench::room_turn(&a, &c, "b", &room, 0).unwrap(),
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
        &bot_workbench::room_turn(&a, &c, "b", &room, 0).unwrap(),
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
        &bot_workbench::room_turn(&a, &c, "a", &room, 0).unwrap(),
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
    let (_, halted) = bot_workbench::steer_as(&a, &c, "a", "", "hi", None).unwrap();
    assert_eq!(halted.as_deref(), Some(own.as_str()));
    assert_eq!(task(&c, &group).unwrap()["status"], "running");
    // A new round in the group cuts short only what the member is saying there.
    c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&own])
        .unwrap();
    wake(&a, &mut c, &room, "a", 0, true, "").unwrap();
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
        &bot_workbench::room_turn(&a, &c, "b", &room, 0).unwrap(),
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
        // Each member hears the room as its turn starts, answers in its own session and is done.
        for (member, reply) in [
            ("a", "Blue, like the sky."),
            ("b", "Green feels calmer."),
            ("a", "Green works too."),
        ] {
            let turn = task_for(
                &c,
                &bot_workbench::room_turn(&a, &c, member, &room, 0).unwrap(),
            );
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
            &bot_workbench::room_turn(&a, &c, "a", &room, 0).unwrap(),
        )
    };
    let mut meta = load_worker_task_meta(&a, &next, "a");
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
            "b：Green feels calmer.".into(),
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
    /// Whoever speaks and however their runs end, a member starting over hears every line said
    /// before its turn exactly once and in order: in the room's earlier lines or in its brief.
    #[test]
    fn a_member_starting_over_hears_each_earlier_line_once(
        said in proptest::collection::vec((0usize..4, proptest::bool::ANY), 1..10),
        listener in 0usize..3,
    ) {
        let members = ["a", "b", "c"];
        block_on_current_thread(async {
            let (a, _dir, room) = room_fixture().await;
            let mut c = a.db();
            let mut lines = Vec::new();
            for (n, (speaker, finished)) in said.into_iter().enumerate() {
                let text = format!("line-{n}-end");
                if speaker == 3 {
                    let message =
                        bot_workbench::enqueue(&a, &mut c, &room, &text, &text, &text, "user")
                            .unwrap();
                    let message = task_for(&c, &message);
                    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&message])
                        .unwrap();
                    lines.push(format!("用户：{text}"));
                    continue;
                }
                let member = members[speaker];
                let turn = task_for(
                    &c,
                    &bot_workbench::room_turn(&a, &c, member, &room, 0).unwrap(),
                );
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
                lines.push(format!("{member}：{text}"));
            }
            let turn = task_for(
                &c,
                &bot_workbench::room_turn(&a, &c, members[listener], &room, 0).unwrap(),
            );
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
async fn retry_wakes_the_member_whose_group_reply_failed_once() {
    let (a, _dir, room) = room_fixture().await;
    let failed = {
        let c = a.db.lock().unwrap();
        let failed = task_for(
            &c,
            &bot_workbench::room_turn(&a, &c, "b", &room, 0).unwrap(),
        );
        c.execute("UPDATE tasks SET status='failed' WHERE id=?1", [&failed])
            .unwrap();
        failed
    };
    let again = || retry(State(a.clone()), Path((room.clone(), failed.clone())));
    let Json(woken) = again().await.unwrap();
    assert_eq!(woken["bot_id"], "b");
    let turns: i64 = a
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM room_runs r JOIN tasks t ON t.id=r.task_id WHERE r.room_id=?1 AND t.bot_id='b'",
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
    // A delegation report from a room member turn stays attached to room_runs (never leaking a hidden DM tab).
    let (room_parent, delegate_task) = {
        let mut c = a.db.lock().unwrap();
        let parent = task_for(
            &c,
            &bot_workbench::room_turn(&a, &c, "a", &room, 0).unwrap(),
        );
        c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&parent])
            .unwrap();
        c.execute(
            "INSERT INTO task_access(task_id,access,connectors,computer_use) VALUES(?1,'workspace',NULL,0)",
            [&parent],
        )
        .unwrap();
        c.execute(
            "INSERT OR IGNORE INTO bot_metadata(bot_id) VALUES('a'),('c')",
            [],
        )
        .unwrap();
        let _ = crate::fleet::ask(&a, &mut c, "a", &parent, "c", "帮我查一下").unwrap();
        let child: String = c
            .query_row(
                "SELECT task_id FROM delegations WHERE parent_task=?1",
                [&parent],
                |r| r.get(0),
            )
            .unwrap();
        event(
            &c,
            &child,
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","text":"查好了"}}),
        )
        .unwrap();
        (parent, child)
    };
    let returned = crate::fleet::back(&a, &a.db(), &delegate_task, "completed", "codex").unwrap();
    assert_eq!(returned.as_deref(), Some("a"));
    let c = a.db();
    let report_room: Option<String> = c
        .query_row(
            "SELECT r.room_id FROM delegations d JOIN room_runs r ON r.task_id=d.task_id
             WHERE d.parent_task=?1 AND d.from_bot IS NULL",
            [&room_parent],
            |r| r.get(0),
        )
        .optional()
        .unwrap();
    assert_eq!(report_room.as_deref(), Some(room.as_str()));
}
#[tokio::test]
async fn a_member_starting_over_after_a_failed_reply_keeps_its_receipts() {
    let (a, _dir, room) = room_fixture().await;
    let c = a.db();
    let starts = |c: &Connection| {
        let turn = task_for(c, &bot_workbench::room_turn(&a, c, "a", &room, 0).unwrap());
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
/// and over who hears it: another member's brief and the member's own history. An error reads as
/// one, once.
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
    let (long_failed, long_said) = (cut(format!("b（出错）：{long}")), cut(format!("b：{long}")));
    let shapes = [
        (reply.to_vec(), "completed", vec!["b：reply-text"]),
        (vec![error.clone()], "failed", vec!["b（出错）：error-text"]),
        (
            vec![notice.clone()],
            "stopped",
            vec!["b（出错）：error-text"],
        ),
        (
            vec![notice.clone(), error.clone()],
            "failed",
            vec!["b（出错）：error-text"],
        ),
        // A failed notice repeated by a result that did not fail keeps its label.
        (
            vec![
                notice.clone(),
                json!({"type":"result","is_error":false,"result":"error-text"}),
            ],
            "completed",
            vec!["b（出错）：error-text"],
        ),
        (
            [vec![notice, error], reply.to_vec()].concat(),
            "completed",
            vec!["b（出错）：error-text", "b：reply-text"],
        ),
        (
            capped("reply-text"),
            "failed",
            vec!["b（出错）：reply-text"],
        ),
        (capped(&long), "failed", vec![long_failed.as_str()]),
    ];
    for (events, status, said) in shapes {
        for own in [false, true] {
            let case = format!("{events:?} {status} own={own}");
            let (a, _dir, room) = room_fixture().await;
            let c = a.db();
            let starts = |member: &str| {
                let turn = task_for(
                    &c,
                    &bot_workbench::room_turn(&a, &c, member, &room, 0).unwrap(),
                );
                let told = brief(&a, &c, &turn).unwrap().unwrap();
                (turn, told)
            };
            let (run, _) = starts("b");
            for data in &events {
                event(&c, &run, "output", data.clone()).unwrap();
            }
            c.execute(
                "UPDATE tasks SET status=?2 WHERE id=?1",
                params![run, status],
            )
            .unwrap();
            let heard = if own {
                let (next, _) = starts("b");
                earlier(&a, &c, &next, &bot_workbench::RunPlan::default()).unwrap()
            } else {
                starts("a").1
            };
            // Each of these lines appears once if the shape lists it, and otherwise never.
            for line in [
                "b：reply-text",
                "b（出错）：reply-text",
                "b：error-text",
                "b（出错）：error-text",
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
}
#[tokio::test]
async fn a_message_without_a_name_goes_to_everyone() {
    let (a, _dir, room) = room_fixture().await;
    let everyone = (vec!["a".into(), "b".into(), "c".into()], true);
    assert_eq!(route(&a, &room, "你好", None), everyone);
    assert_eq!(route(&a, &room, "@所有人 @b", None), everyone);
    assert_eq!(route(&a, &room, "@b 看看", None), (vec!["b".into()], false));
}
#[tokio::test]
async fn a_turn_cannot_start_without_its_waiting_speakers() {
    let (a, _dir, room) = room_fixture().await;
    let mut c = a.db();
    c.execute_batch(
        "CREATE TRIGGER reject_queue BEFORE UPDATE OF queue ON room_runs
         BEGIN SELECT RAISE(FAIL, 'queue write failed'); END;",
    )
    .unwrap();
    assert!(wake(&a, &mut c, &room, "a", 0, false, "b,c").is_err());
    assert!(active(&c, &room).unwrap().is_empty());
    let tasks: i64 = c
        .query_row("SELECT count(*) FROM tasks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(tasks, 0);
}

#[tokio::test]
async fn a_round_goes_one_at_a_time_and_a_member_may_pass_or_just_react() {
    let (a, _dir, room) = room_fixture().await;
    let mut c = a.db.lock().unwrap();
    let said = bot_workbench::enqueue(&a, &mut c, &room, "hi", "你好", "你好", "user").unwrap();
    let said = task_for(&c, &said);
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&said])
        .unwrap();
    let order = ["b".to_owned(), "a".to_owned(), "c".to_owned()];
    assert_eq!(turn(&a, &mut c, &room, &order, 0).as_deref(), Some("b"));
    let (task, queue): (String, String) = c
        .query_row(
            "SELECT task_id,queue FROM room_runs WHERE room_id=?1",
            [&room],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(queue, "a,c", "the others wait their turn");
    assert_eq!(active(&c, &room).unwrap().len(), 1);
    let turn_of = |c: &Connection, member: &str| -> String {
        c.query_row(
            "SELECT r.task_id FROM room_runs r JOIN tasks t ON t.id=r.task_id WHERE t.bot_id=?1",
            [member],
            |r| r.get(0),
        )
        .unwrap()
    };
    // b's brief has the user's message; it only agrees, so that goes on the message.
    assert!(brief(&a, &c, &task)
        .unwrap()
        .unwrap()
        .contains("用户：你好"));
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&task])
        .unwrap();
    event(
        &c,
        &task,
        "output",
        json!({"type":"item.completed","item":{"type":"agent_message","text":"👍"}}),
    )
    .unwrap();
    assert!(react(&c, &task, "codex"));
    let entry: i64 = c
        .query_row(
            "SELECT id FROM bot_chat_entries WHERE task_id=?1",
            [&said],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        reactions::for_bot(&c, &room, None).unwrap(),
        json!([{"entry":entry,"who":"b","emoji":"👍"}])
    );
    let left: i64 = c
        .query_row(
            "SELECT count(*) FROM bot_chat_entries WHERE task_id=?1",
            [&task],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
    // Then a, who hears everything b said; it has nothing to add and says nothing.
    let next = handoffs(&c, &task).unwrap();
    assert_eq!(
        next,
        (room.clone(), vec!["a".to_owned(), "c".to_owned()], 0)
    );
    assert_eq!(turn(&a, &mut c, &room, &next.1, 0).as_deref(), Some("a"));
    let second = turn_of(&c, "a");
    brief(&a, &c, &second).unwrap().unwrap();
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&second])
        .unwrap();
    event(
        &c,
        &second,
        "output",
        json!({"type":"item.completed","item":{"type":"agent_message","text":routines::SILENT}}),
    )
    .unwrap();
    assert!(routines::settle(&c, &second, "codex"));
    assert!(!react(&c, &second, "codex"));
    assert_eq!(
        handoffs(&c, &second),
        Some((room.clone(), vec!["c".to_owned()], 0))
    );
    // A new message from the user ends the old round.
    c.execute("UPDATE room_runs SET queue='' WHERE room_id=?1", [&room])
        .unwrap();
    assert_eq!(handoffs(&c, &second), None);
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
    let message = bot_workbench::room_turn(&a, &c, "a", &room, 0).unwrap();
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
        let message = bot_workbench::room_turn(&a, &c, "a", &room, 0).unwrap();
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

#[tokio::test]
async fn a_room_invitation_requires_the_owners_exact_single_approval() {
    let (a, dir, room) = room_fixture().await;
    let task_id = {
        let c = a.db();
        for id in ["d", "e", "f", "g"] {
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES(?1,?1,'codex',?2)",
                params![id, dir.path().to_str().unwrap()],
            )
            .unwrap();
            c.execute("INSERT INTO bot_metadata(bot_id) VALUES(?1)", [id])
                .unwrap();
        }
        let turn = bot_workbench::room_turn(&a, &c, "a", &room, 0).unwrap();
        let task_id = task_for(&c, &turn);
        c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&task_id])
            .unwrap();
        approvals::set_mode(&c, "a", "never").unwrap();
        task_id
    };
    let request = |name| request_invite(&a, "a", &task_id, name);
    assert!(request("b").unwrap_err().1.contains("已加入协作"));
    assert!(request("room").is_err());
    assert!(request_invite(&a, "b", &task_id, "d").is_err());

    let Json(draft) = request("d").unwrap();
    let Json(same_draft) = request("d").unwrap();
    assert_eq!(draft["status"], "pending_approval");
    assert_eq!(draft["action_id"], same_draft["action_id"]);
    assert_eq!(members(&a.db(), &room).unwrap().len(), 3);
    let mut cards = approvals::in_thread(&a, &a.db(), &room, "").unwrap();
    let card = cards.remove(0);
    assert_eq!(card["id"], draft["action_id"]);
    assert!(card["request"]["body"]["群聊"].is_string());
    assert_eq!(card["request"]["body"]["受邀 Bot"], "d");
    assert!(card["request"]["body"]["邀请范围"]
        .as_str()
        .unwrap()
        .contains("协作的历史消息"));
    assert_ne!(card["standing"], true);
    let decision = |hash: Value| serde_json::from_value(json!({"payload_hash":hash})).unwrap();
    let path = || Path(card["id"].as_str().unwrap().to_owned());
    let state = || State(a.clone());
    assert!(
        approvals::approve(state(), path(), Json(decision(json!("different"))))
            .await
            .is_err()
    );
    assert_eq!(members(&a.db(), &room).unwrap().len(), 3);
    let permanent =
        serde_json::from_value(json!({"payload_hash":card["payload_hash"],"always":true})).unwrap();
    assert!(
        approvals::approve_route(state(), path(), HeaderMap::new(), Json(permanent))
            .await
            .is_err()
    );

    for _ in 0..2 {
        let Json(done) = approvals::approve(
            state(),
            path(),
            Json(decision(card["payload_hash"].clone())),
        )
        .await
        .unwrap();
        assert_eq!(done["status"], "executed");
    }
    assert_eq!(
        members(&a.db(), &room).unwrap().last().unwrap(),
        &pair("d", "d")
    );
    assert_eq!(members(&a.db(), &room).unwrap().len(), 4);

    let Json(draft) = request("e").unwrap();
    let card = approvals::in_thread(&a, &a.db(), &room, "")
        .unwrap()
        .into_iter()
        .find(|action| action["id"] == draft["action_id"])
        .unwrap();
    a.db()
        .execute("UPDATE bot_metadata SET hidden=1 WHERE bot_id='e'", [])
        .unwrap();
    let Json(done) = approvals::approve(
        state(),
        Path(card["id"].as_str().unwrap().into()),
        Json(decision(card["payload_hash"].clone())),
    )
    .await
    .unwrap();
    assert_eq!(done["status"], "failed");
    assert_eq!(members(&a.db(), &room).unwrap().len(), 4);

    a.db()
        .execute("UPDATE bot_metadata SET hidden=0 WHERE bot_id='e'", [])
        .unwrap();
    let _ = set_members(
        State(a.clone()),
        Path(room.clone()),
        Json(Seats {
            members: ["a", "b", "c", "d", "e", "f"].map(str::to_owned).to_vec(),
        }),
    )
    .await
    .unwrap();
    assert!(request("g").unwrap_err().1.contains("2 到 6"));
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
        &bot_workbench::room_turn(a, &c, member, room, 0).unwrap(),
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
async fn a_queued_group_message_waits_for_the_whole_round_and_can_be_withdrawn() {
    let (a, _dir, room) = room_fixture().await;
    let first = speaks(&a, &room, "a");
    a.db()
        .execute("UPDATE room_runs SET queue='b' WHERE task_id=?1", [&first])
        .unwrap();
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
    let turns = || -> Vec<(String, String, String)> {
        a.db()
            .prepare(
                "SELECT t.bot_id,t.status,r.queue FROM room_runs r JOIN tasks t ON t.id=r.task_id
                 WHERE r.room_id=?1 ORDER BY t.rowid",
            )
            .unwrap()
            .query_map([&room], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    // It waits in the list, out of the conversation, and cuts nobody short.
    let shown = page(&a, &room).await;
    assert_eq!(
        shown["queued"],
        json!([{"task":later,"text":"等大家说完再问","has_attachments":false}])
    );
    assert!(!shown["entries"].to_string().contains("等大家说完再问"));
    assert_eq!(status(&first), "running");
    assert_eq!(turns().len(), 1);
    // The speaker is done, but b was waiting its turn: the round is not over.
    finishes(&a, "a", &first);
    assert_eq!(status(&later), "queued");
    let waiting = turns();
    assert_eq!(waiting.len(), 2);
    assert_eq!(
        (waiting[1].0.as_str(), waiting[1].1.as_str()),
        ("b", "queued")
    );
    let second: String = a
        .db()
        .query_row(
            "SELECT r.task_id FROM room_runs r JOIN tasks t ON t.id=r.task_id WHERE t.bot_id='b'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    // Now it is: the message enters the room and starts a round of its own.
    finishes(&a, "b", &second);
    assert_eq!(status(&later), "running");
    // Route it, without starting the member it wakes.
    a.shutting_down.store(true, Ordering::SeqCst);
    for _ in 0..100 {
        if status(&later) == "completed" {
            break;
        }
        tokio::task::yield_now().await;
    }
    a.shutting_down.store(false, Ordering::SeqCst);
    let shown = page(&a, &room).await;
    assert_eq!(shown["queued"], json!([]));
    assert!(shown["entries"].to_string().contains("等大家说完再问"));
    assert!(!shown["entries"].to_string().contains("这句不说了"));
    assert_eq!(status(&withdrawn), "stopped");
    let woken = turns();
    assert_eq!(woken.len(), 3, "one member at a time: {woken:?}");
    assert_eq!(woken[2].1, "queued");
    assert_eq!(woken[2].2.split(',').count(), 2, "the other two wait");
}
#[tokio::test]
async fn a_supplement_reaches_the_speaker_in_the_same_hop_and_keeps_the_order() {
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
    let speaking = speaks(&a, &room, "a");
    a.db()
        .execute(
            "UPDATE room_runs SET hops=3,queue='c' WHERE task_id=?1",
            [&speaking],
        )
        .unwrap();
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
    // Only the speaker goes on, in the hop it was in, and c still waits behind it.
    let (again, member, hops, queue, note): (String, String, i64, String, String) = c
        .query_row(
            "SELECT t.id,t.bot_id,r.hops,r.queue,p.prompt FROM room_runs r
             JOIN tasks t ON t.id=r.task_id JOIN task_execution_prompts p ON p.task_id=t.id
             WHERE r.room_id=?1 AND t.status='queued'",
            [&room],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!((member.as_str(), hops, queue.as_str()), ("a", 3, "c"));
    assert!(note.contains("补充"));
    assert!(brief(&a, &c, &again)
        .unwrap()
        .unwrap()
        .contains("用户：顺便看下价格"));
    // Whoever speaks next reads it in the room too.
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&again])
        .unwrap();
    assert_eq!(
        handoffs(&c, &again),
        Some((room.clone(), vec!["c".to_owned()], 3))
    );
    let next = task_for(
        &c,
        &bot_workbench::room_turn(&a, &c, "c", &room, 3).unwrap(),
    );
    assert!(brief(&a, &c, &next)
        .unwrap()
        .unwrap()
        .contains("用户：顺便看下价格"));
    drop(c);
    a.stops.lock().unwrap().clear();
}

#[tokio::test]
async fn room_speaking_modes_persist_and_control_routing_handoffs_and_brief() {
    let (a, _dir, room) = room_fixture().await;

    // Default room mode is "auto" and exposed on Bot JSON.
    let bot = bot_workbench::bot(&a, &a.db(), &room).unwrap();
    assert_eq!(bot["room_mode"], MODE_AUTO);

    // Invalid mode and non-room targets are rejected.
    assert!(set_mode(
        State(a.clone()),
        Path(room.clone()),
        Json(RoomModeRequest {
            mode: "bogus".into(),
        }),
    )
    .await
    .is_err());
    assert!(set_mode(
        State(a.clone()),
        Path("a".into()),
        Json(RoomModeRequest {
            mode: MODE_MENTIONS_ONLY.into(),
        }),
    )
    .await
    .is_err());

    // Switch to mentions_only via PATCH /api/rooms/{id}/mode.
    let updated = set_mode(
        State(a.clone()),
        Path(room.clone()),
        Json(RoomModeRequest {
            mode: MODE_MENTIONS_ONLY.into(),
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(
        updated,
        json!({"id": room, "room_mode": MODE_MENTIONS_ONLY})
    );
    assert_eq!(
        bot_workbench::bot(&a, &a.db(), &room).unwrap()["room_mode"],
        MODE_MENTIONS_ONLY
    );

    // mentions_only: unmentioned -> only first member; @mentioned -> only mentioned members.
    assert_eq!(route(&a, &room, "大家好", None), (vec!["a".into()], true));
    assert_eq!(
        route(&a, &room, "@b @c 看下", None),
        (vec!["b".into(), "c".into()], true)
    );

    // mentions_only: brief explains the mode and handoffs do not spawn extra @ hops,
    // while still draining remaining initially queued members.
    let b_turn = {
        let c = a.db.lock().unwrap();
        let msg = bot_workbench::room_turn(&a, &c, "b", &room, 0).unwrap();
        let tid = task_for(&c, &msg);
        c.execute("UPDATE room_runs SET queue='c' WHERE task_id=?1", [&tid])
            .unwrap();
        assert!(brief(&a, &c, &tid).unwrap().unwrap().contains("仅 @ 发言"));
        c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&tid])
            .unwrap();
        // Even though b @a, handoffs must NOT call a; it only drains c from queue.
        event(&c, &tid, "output", json!({"text": "@a 来看看"})).unwrap();
        assert_eq!(
            handoffs(&c, &tid),
            Some((room.clone(), vec!["c".to_owned()], 0))
        );
        // Once queue is empty, even with @a, handoffs stops.
        c.execute("UPDATE room_runs SET queue='' WHERE task_id=?1", [&tid])
            .unwrap();
        assert_eq!(handoffs(&c, &tid), None);
        tid
    };
    let _ = b_turn;

    // Switch to round_robin.
    let rr = set_mode(
        State(a.clone()),
        Path(room.clone()),
        Json(RoomModeRequest {
            mode: MODE_ROUND_ROBIN.into(),
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(rr["room_mode"], MODE_ROUND_ROBIN);

    // round_robin: unmentioned queues all in position order; @mentioned puts mentioned first then rest.
    assert_eq!(
        route(&a, &room, "依次说说想法", None),
        (vec!["a".into(), "b".into(), "c".into()], true)
    );
    assert_eq!(
        route(&a, &room, "@c 先说", None),
        (vec!["c".into(), "a".into(), "b".into()], true)
    );

    // round_robin: brief explains mode, handoffs drains queue in order without extra @ hops.
    {
        let c = a.db.lock().unwrap();
        let msg = bot_workbench::room_turn(&a, &c, "a", &room, 0).unwrap();
        let tid = task_for(&c, &msg);
        c.execute("UPDATE room_runs SET queue='b,c' WHERE task_id=?1", [&tid])
            .unwrap();
        assert!(brief(&a, &c, &tid).unwrap().unwrap().contains("依次发言"));
        c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&tid])
            .unwrap();
        event(&c, &tid, "output", json!({"text": "@c 跳过 b"})).unwrap();
        assert_eq!(
            handoffs(&c, &tid),
            Some((room.clone(), vec!["b".to_owned(), "c".to_owned()], 0))
        );
    }

    // End-to-end heard() in round_robin preserves exact position order (no shuffle).
    let rr_room = room.clone();
    let msg_task = {
        let mut c = a.db.lock().unwrap();
        let m =
            bot_workbench::enqueue(&a, &mut c, &rr_room, "rr-1", "讨论", "讨论", "user").unwrap();
        let tid = task_for(&c, &m);
        c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&tid])
            .unwrap();
        tid
    };
    // Keep workers idle while verifying what heard() enqueued.
    a.shutting_down.store(true, Ordering::SeqCst);
    heard(
        a.clone(),
        rr_room.clone(),
        msg_task.clone(),
        "讨论".into(),
        None,
    );
    for _ in 0..100 {
        if task(&a.db(), &msg_task).unwrap()["status"] == "completed" {
            break;
        }
        tokio::task::yield_now().await;
    }
    a.shutting_down.store(false, Ordering::SeqCst);
    let (first_bot, rest_queue): (String, String) = a
        .db()
        .query_row(
            "SELECT t.bot_id, r.queue FROM room_runs r JOIN tasks t ON t.id=r.task_id
             WHERE r.room_id=?1 ORDER BY t.rowid DESC LIMIT 1",
            [&rr_room],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(first_bot, "a");
    assert_eq!(rest_queue, "b,c");

    // A second room on the same workbench can have its own initial mode.
    let req: NewRoom = serde_json::from_value(json!({
        "name": "有序群",
        "members": ["a", "b"],
        "mode": MODE_ROUND_ROBIN,
    }))
    .unwrap();
    let created = create(State(a.clone()), Json(req)).await.unwrap().0;
    assert_eq!(created["room_mode"], MODE_ROUND_ROBIN);
    let listed = bot_workbench::all(&a, &a.db()).unwrap();
    let room_entry = listed
        .iter()
        .find(|item| item["id"] == created["id"])
        .unwrap();
    assert_eq!(room_entry["room_mode"], MODE_ROUND_ROBIN);
}

#[tokio::test]
async fn room_summarize_targets_chosen_member_with_max_hops_and_validates_inputs() {
    let (a, _dir, room) = room_fixture().await;
    // Prevent background workers from actually spawning a CLI process during test.
    a.shutting_down.store(false, Ordering::SeqCst);

    // Reject invalid target, non-room, and non-member bot_id.
    assert!(summarize(
        State(a.clone()),
        Path(room.clone()),
        Json(SummarizeRequest {
            target: Some("invalid".into()),
            bot_id: None,
        }),
    )
    .await
    .is_err());
    assert!(summarize(
        State(a.clone()),
        Path("a".into()),
        Json(SummarizeRequest {
            target: None,
            bot_id: None,
        }),
    )
    .await
    .is_err());
    assert!(summarize(
        State(a.clone()),
        Path(room.clone()),
        Json(SummarizeRequest {
            target: Some("chat".into()),
            bot_id: Some("not-a-member".into()),
        }),
    )
    .await
    .is_err());

    // Default target ("chat") from empty JSON picks first member ("a") and sets hops = MAX_HOPS.
    let default_req: SummarizeRequest = serde_json::from_value(json!({})).unwrap();
    let res = summarize(State(a.clone()), Path(room.clone()), Json(default_req))
        .await
        .unwrap()
        .0;
    assert_eq!(
        res,
        json!({"started": true, "bot_id": "a", "target": "chat"})
    );

    {
        let c = a.db.lock().unwrap();
        let (tid, bot_id, hops, queue, prompt): (String, String, i64, String, String) = c
            .query_row(
                "SELECT t.id,t.bot_id,r.hops,r.queue,p.prompt FROM room_runs r
                 JOIN tasks t ON t.id=r.task_id JOIN task_execution_prompts p ON p.task_id=t.id
                 WHERE r.room_id=?1 ORDER BY t.rowid DESC LIMIT 1",
                [&room],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(bot_id, "a");
        assert_eq!(hops, MAX_HOPS);
        assert!(queue.is_empty());
        assert!(prompt.contains("核心结论"));
        // Even if the summary reply mentions @b, hops = MAX_HOPS stops any follow-up chain.
        c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&tid])
            .unwrap();
        event(
            &c,
            &tid,
            "output",
            json!({"text": "总结完毕，请 @b 关注待办"}),
        )
        .unwrap();
        assert_eq!(handoffs(&c, &tid), None);
    }

    // Explicit bot_id + "shared_memory" and "space" targets carry the right prompts.
    let full_access = if cfg!(windows) {
        bot_config::WINDOWS_CONFIRMED_FULL
    } else {
        "full"
    };
    a.db.lock()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO bot_metadata(bot_id,access) VALUES('b',?1)",
            [full_access],
        )
        .unwrap();
    wait_workers(&a).await;
    a.db.lock()
        .unwrap()
        .execute("UPDATE tasks SET status='completed'", [])
        .unwrap();

    for target in ["shared_memory", "space"] {
        let res = summarize(
            State(a.clone()),
            Path(room.clone()),
            Json(SummarizeRequest {
                target: Some(target.into()),
                bot_id: Some("b".into()),
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(
            res,
            json!({"started": true, "bot_id": "b", "target": target})
        );
        let prompt: String =
            a.db.lock()
                .unwrap()
                .query_row(
                    "SELECT p.prompt FROM room_runs r
                 JOIN tasks t ON t.id=r.task_id JOIN task_execution_prompts p ON p.task_id=t.id
                 WHERE r.room_id=?1 ORDER BY t.rowid DESC LIMIT 1",
                    [&room],
                    |r| r.get(0),
                )
                .unwrap();
        if target == "shared_memory" {
            assert!(
                prompt.contains("memory_share"),
                "expected memory_share in {prompt}"
            );
        } else {
            assert!(
                prompt.contains("space_write")
                    && prompt.contains("协作纪要/<文件名>.md")
                    && prompt.contains("<genmubot-space:mine/协作纪要/")
                    && !prompt.contains("`mine/协作纪要/`"),
                "unexpected space prompt: {prompt}"
            );
        }
        wait_workers(&a).await;
        a.db.lock()
            .unwrap()
            .execute("UPDATE tasks SET status='completed'", [])
            .unwrap();
    }
    wait_workers(&a).await;
}

#[tokio::test]
async fn auto_mode_routes_domain_specific_messages_to_matching_specialists_and_falls_back_on_open_prompts(
) {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let specs = [
        (
            "fe",
            "前端工匠",
            "负责 React 组件、CSS 布局、前端页面样式与交互。",
        ),
        (
            "be",
            "BackendArch",
            "Responsible for Rust services, SQLite queries, API latency, and migrations.",
        ),
        (
            "sec",
            "安全卫士",
            "负责安全审计、SSRF 与注入漏洞排查、OAuth 鉴权权限。",
        ),
        (
            "legal",
            "法务顾问",
            "负责 NDA 保密协议、合同条款审查、隐私合规与开源许可证。",
        ),
        (
            "docs",
            "TechWriter",
            "Writes README documentation, changelogs, release notes, and translations.",
        ),
    ];
    for (idx, (id, name, soul)) in specs.into_iter().enumerate() {
        let ws = dir.path().join(id);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("AGENTS.md"), format!("# Role\n{soul}\n")).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES(?1,?2,'codex',?3)",
            params![id, name, ws.to_str().unwrap()],
        )
        .unwrap();
        if idx % 2 == 0 {
            c.execute(
                "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES(?1,?2)",
                params![id, ws.to_str().unwrap()],
            )
            .unwrap();
        }
        c.execute("INSERT INTO bot_metadata(bot_id) VALUES(?1)", [id])
            .unwrap();
    }
    let a = app(c);
    let room = create(
        State(a.clone()),
        Json(NewRoom {
            name: "Flagship Team".into(),
            members: specs.iter().map(|(id, _, _)| (*id).to_owned()).collect(),
            mode: Some(MODE_AUTO.into()),
        }),
    )
    .await
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let all_five = (
        vec![
            "fe".to_owned(),
            "be".to_owned(),
            "sec".to_owned(),
            "legal".to_owned(),
            "docs".to_owned(),
        ],
        true,
    );

    // 1. Single specialist match via AGENTS.md role keywords (Chinese and English).
    assert_eq!(
        route(&a, &room, "帮我审查一下这份 NDA 合同的隐私合规条款", None),
        (vec!["legal".to_owned()], true)
    );
    assert_eq!(
        route(
            &a,
            &room,
            "Please optimize this slow SQLite query migration",
            None
        ),
        (vec!["be".to_owned()], true)
    );
    assert_eq!(
        route(&a, &room, "这个 React 页面的 CSS 布局在窄屏下错位了", None),
        (vec!["fe".to_owned()], true)
    );
    assert_eq!(
        route(
            &a,
            &room,
            "Draft the README and changelog release notes",
            None
        ),
        (vec!["docs".to_owned()], true)
    );

    // 2. Un-@'d plain name call routes directly to the named specialist.
    assert_eq!(
        route(&a, &room, "安全卫士 帮我看一眼这段逻辑", None),
        (vec!["sec".to_owned()], true)
    );

    // 3. Dual specialist query wakes only the 2 relevant bots instead of all 5.
    let (dual, dual_round) = route(
        &a,
        &room,
        "Check the React CSS layout and the SQLite database query latency",
        None,
    );
    assert!(dual_round);
    assert_eq!(dual.len(), 2, "expected 2 specialists, got {dual:?}");
    assert!(dual.contains(&"fe".to_owned()) && dual.contains(&"be".to_owned()));

    // 4. Open-ended broadcast prompts and generic greetings still wake everyone.
    for open_prompt in [
        "大家怎么看下个季度的方向？",
        "各位对这次改版有什么建议",
        "What do you think everyone?",
        "你好",
    ] {
        assert_eq!(
            route(&a, &room, open_prompt, None),
            all_five,
            "open prompt should wake all members: {open_prompt}"
        );
    }

    // 5. End-to-end heard() dispatches only the matched specialist with an empty waiting queue.
    let msg_task = {
        let mut c = a.db.lock().unwrap();
        let m = bot_workbench::enqueue(
            &a,
            &mut c,
            &room,
            "auto-smart-1",
            "排查一下 SSRF 鉴权漏洞",
            "排查一下 SSRF 鉴权漏洞",
            "user",
        )
        .unwrap();
        let tid = task_for(&c, &m);
        c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&tid])
            .unwrap();
        tid
    };
    a.shutting_down.store(true, Ordering::SeqCst);
    heard(
        a.clone(),
        room.clone(),
        msg_task.clone(),
        "排查一下 SSRF 鉴权漏洞".into(),
        None,
    );
    for _ in 0..100 {
        if task(&a.db(), &msg_task).unwrap()["status"] == "completed" {
            break;
        }
        tokio::task::yield_now().await;
    }
    a.shutting_down.store(false, Ordering::SeqCst);
    let (woken_bot, waiting_queue): (String, String) = a
        .db()
        .query_row(
            "SELECT t.bot_id, r.queue FROM room_runs r JOIN tasks t ON t.id=r.task_id
             WHERE r.room_id=?1 ORDER BY t.rowid DESC LIMIT 1",
            [&room],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(woken_bot, "sec");
    assert!(waiting_queue.is_empty());
}
