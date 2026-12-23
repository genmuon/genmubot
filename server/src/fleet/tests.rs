use super::delegation::MAX_HOPS;
use super::*;
fn fixture() -> Connection {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    for (id, name) in [("a", "Alice"), ("b", "Bob")] {
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES(?1,?2,'claude','/tmp')",
            params![id, name],
        )
        .unwrap();
        c.execute("INSERT INTO bot_metadata(bot_id) VALUES(?1)", [id])
            .unwrap();
    }
    c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','a','p','running','k')",[]).unwrap();
    c.execute("INSERT INTO task_access(task_id,access,connectors,computer_use) VALUES('t','workspace','[\"github\"]',0)", []).unwrap();
    c
}
fn output(c: &Connection, task: &str, data: Value) {
    c.execute(
        "INSERT INTO events(task_id,kind,data) VALUES(?1,'output',?2)",
        params![task, data.to_string()],
    )
    .unwrap();
}
#[test]
fn a_job_goes_out_and_the_reply_comes_back() {
    let a = crate::solo_app();
    let mut c = fixture();
    assert!(ask(&a, &mut c, "a", "t", "nobody", "x")
        .unwrap_err()
        .contains("Bob"));
    assert!(
        ask(&a, &mut c, "a", "t", "alice", "x").is_err(),
        "not itself"
    );
    let (to, name) = ask(&a, &mut c, "a", "t", "bob", "写个函数").unwrap();
    assert_eq!((to.as_str(), name.as_str()), ("b", "Bob"));
    let (job, prompt, origin): (String, String, String) = c.query_row("SELECT t.id,p.prompt,m.origin FROM tasks t JOIN task_execution_prompts p ON p.task_id=t.id JOIN bot_messages m ON m.task_id=t.id WHERE t.bot_id='b'",[],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    assert!(prompt.contains("Alice 派给你的活") && prompt.ends_with("写个函数"));
    assert_eq!(origin, "delegate");
    assert!(delegated(&c, &job));
    c.execute(
        "INSERT INTO thread_tasks(task_id,thread_id) VALUES('t','tab-1')",
        [],
    )
    .unwrap();

    output(
        &c,
        &job,
        json!({"type":"result","subtype":"success","result":"写好了"}),
    );
    assert_eq!(
        back(&a, &c, &job, "completed", "claude")
            .unwrap()
            .as_deref(),
        Some("a")
    );
    assert_eq!(
        back(&a, &c, &job, "completed", "claude")
            .unwrap()
            .as_deref(),
        Some("a")
    );
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM bot_messages WHERE origin='report'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    let (report, prompt, payload): (String, String, String) = c.query_row("SELECT t.id,p.prompt,m.payload FROM tasks t JOIN task_execution_prompts p ON p.task_id=t.id JOIN bot_messages m ON m.task_id=t.id WHERE t.bot_id='a' AND m.origin='report'",[],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    assert!(prompt.contains("Bob 做完了") && prompt.ends_with("写好了"));
    // The owner sees the question above the answer.
    let shown: String = c
        .query_row("SELECT prompt FROM tasks WHERE id=?1", [&report], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(shown, "> 写个函数\n\n写好了");
    assert_eq!(
        serde_json::from_str::<Value>(&payload).unwrap()["from"],
        "Bob"
    );
    assert_eq!(bot_workbench::thread_of(&c, &report).unwrap(), "tab-1");
    // The reply itself is not a job: nothing goes back from it.
    assert!(!delegated(&c, &report));
    assert_eq!(back(&a, &c, &report, "completed", "claude").unwrap(), None);
    // A chain keeps its length through the reply, and stops at the ceiling.
    c.execute(
        "UPDATE delegations SET hops=?2 WHERE task_id=?1",
        params![report, MAX_HOPS - 1],
    )
    .unwrap();
    c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&report])
        .unwrap();
    c.execute("INSERT INTO task_access(task_id,access,connectors,computer_use) VALUES(?1,'workspace','[\"github\"]',0)", [&report]).unwrap();
    assert!(ask(&a, &mut c, "a", &report, "bob", "再来")
        .unwrap_err()
        .contains("太多手"));
}
#[test]
fn the_list_says_what_each_bot_is_for() {
    let c = fixture();
    let d = tempfile::tempdir().unwrap();
    let persona = crate::personality::apply(
        "# 人格\n\n你负责记账和报销。\n\n- 先说结论。\n",
        Some("plain"),
        "zh",
    );
    std::fs::write(d.path().join("AGENTS.md"), persona).unwrap();
    c.execute(
        "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b',?1)",
        [d.path().to_str().unwrap()],
    )
    .unwrap();
    let bots = others(&c, "a").unwrap();
    assert_eq!(bots[0]["about"], "你负责记账和报销。 - 先说结论。");
    // A bot without a workspace Genmubot made says nothing about itself.
    assert_eq!(others(&c, "b").unwrap()[0]["about"], "");
    // Nor does the cat, whose persona nobody else may read.
    crate::settings::set(&c, "cat_bot", "b").unwrap();
    assert_eq!(others(&c, "a").unwrap()[0]["about"], "");
}
#[test]
fn a_report_after_an_answer_still_quotes_the_job_in_its_original_tab() {
    let a = crate::solo_app();
    let mut c = fixture();
    c.execute(
        "INSERT INTO thread_tasks(task_id,thread_id) VALUES('t','tab-1')",
        [],
    )
    .unwrap();
    ask(&a, &mut c, "a", "t", "bob", "写个函数").unwrap();
    let job: String = c
        .query_row("SELECT id FROM tasks WHERE bot_id='b'", [], |r| r.get(0))
        .unwrap();
    // The user answers Bob's question; Bob goes on in a new run.
    let next =
        bot_workbench::insert_from(&a, &c, "b", "answer:1", "Yes", "Yes", "{}", "answer").unwrap();
    let message: String = c
        .query_row(
            "SELECT id FROM bot_messages WHERE task_id=?1",
            [&next],
            |r| r.get(0),
        )
        .unwrap();
    continue_in(&c, &job, &message).unwrap();
    output(
        &c,
        &next,
        json!({"type":"result","subtype":"success","result":"写好了"}),
    );
    back(&a, &c, &next, "completed", "claude").unwrap();
    let (report, shown): (String, String) = c
        .query_row("SELECT t.id,t.prompt FROM tasks t JOIN bot_messages m ON m.task_id=t.id WHERE t.bot_id='a' AND m.origin='report'", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(shown, "> 写个函数\n\n写好了");
    assert_eq!(bot_workbench::thread_of(&c, &report).unwrap(), "tab-1");
}
#[test]
fn a_bot_stops_at_its_daily_cap() {
    let c = fixture();
    assert_eq!(over_cap(&c, "a", false), None);
    output(
        &c,
        "t",
        json!({"type":"result","usage":{"input_tokens":100,"cache_creation_input_tokens":50,"cache_read_input_tokens":9000,"output_tokens":20}}),
    );
    output(
        &c,
        "t",
        json!({"type":"turn.completed","usage":{"input_tokens":1000,"cached_input_tokens":900,"output_tokens":30}}),
    );
    output(&c, "t", json!({"type":"assistant"}));
    assert_eq!(tokens_today(&c, "a"), 300);
    assert_eq!(tokens_today(&c, "b"), 0);
    c.execute(
        "UPDATE bot_metadata SET daily_tokens=300 WHERE bot_id='a'",
        [],
    )
    .unwrap();
    assert!(over_cap(&c, "a", false).unwrap().contains("Bot 设置"));
    assert!(over_cap(&c, "a", true).unwrap().contains("公司 → 用量"));
    // Antigravity reports its tokens too (agy 1.5.25), so its cap holds the same way.
    c.execute("UPDATE bots SET provider='antigravity' WHERE id='a'", [])
        .unwrap();
    assert!(over_cap(&c, "a", false).is_some());
    c.execute(
        "UPDATE bot_metadata SET daily_tokens=301 WHERE bot_id='a'",
        [],
    )
    .unwrap();
    assert_eq!(over_cap(&c, "a", false), None);
}
#[test]
fn delegated_failures_report_the_actual_error() {
    let a = crate::solo_app();
    let mut c = fixture();
    ask(&a, &mut c, "a", "t", "Bob", "Check the build").unwrap();
    let job: String = c
        .query_row("SELECT id FROM tasks WHERE bot_id='b'", [], |r| r.get(0))
        .unwrap();
    c.execute("UPDATE tasks SET status='failed' WHERE id=?1", [&job])
        .unwrap();
    event(
        &c,
        &job,
        "failed",
        json!({"message":"fixture build permission denied"}),
    )
    .unwrap();
    output(&c, &job, json!({"type":"result","result":"partial output"}));
    assert_eq!(
        back(&a, &c, &job, "failed", "claude").unwrap().as_deref(),
        Some("a")
    );
    let prompt: String = c.query_row("SELECT p.prompt FROM task_execution_prompts p JOIN bot_messages m ON m.task_id=p.task_id WHERE m.origin='report'", [], |r| r.get(0)).unwrap();
    assert!(
        prompt.contains("fixture build permission denied"),
        "{prompt}"
    );
    assert!(!prompt.contains("做完了你派的活"), "{prompt}");
}
#[test]
fn a_department_turn_keeps_its_author_through_the_job_and_its_report() {
    let a = crate::solo_app();
    let mut c = fixture();
    c.execute("INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin,author,author_name) VALUES('m','a','r','t','{}','queued','','user','tanaka','田中')", []).unwrap();
    ask(&a, &mut c, "a", "t", "Bob", "Check the build").unwrap();
    let authors = |c: &Connection, origin: &str| -> (Option<String>, Option<String>) {
        c.query_row(
            "SELECT author,author_name FROM bot_messages WHERE origin=?1",
            [origin],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    };
    let tanaka = (Some("tanaka".to_owned()), Some("田中".to_owned()));
    assert_eq!(authors(&c, "delegate"), tanaka);
    let job: String = c
        .query_row("SELECT id FROM tasks WHERE bot_id='b'", [], |r| r.get(0))
        .unwrap();
    back(&a, &c, &job, "failed", "claude").unwrap();
    assert_eq!(authors(&c, "report"), tanaka);
}
#[tokio::test]
async fn a_finished_parent_can_cancel_descendants_and_their_approvals() {
    let a = crate::solo_app();
    let mut c = fixture();
    c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('c','Carol','claude','/tmp'); INSERT INTO bot_metadata(bot_id) VALUES('c');").unwrap();
    ask(&a, &mut c, "a", "t", "Bob", "Delegate onward").unwrap();
    let child: String = c
        .query_row("SELECT id FROM tasks WHERE bot_id='b'", [], |r| r.get(0))
        .unwrap();
    c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&child])
        .unwrap();
    c.execute("INSERT INTO task_access(task_id,access,connectors,computer_use) VALUES(?1,'workspace','[\"github\"]',0)", [&child]).unwrap();
    ask(&a, &mut c, "b", &child, "Carol", "Still working").unwrap();
    let grandchild: String = c
        .query_row("SELECT id FROM tasks WHERE bot_id='c'", [], |r| r.get(0))
        .unwrap();
    let request = serde_json::from_value(
        json!({"connector":"github","method":"POST","path":"/repos/a/b/issues"}),
    )
    .unwrap();
    let action = approvals::create(&a, &c, "c", &grandchild, &request).unwrap();
    let counts = approvals::pending_counts(&c).unwrap();
    for bot in ["a", "b", "c"] {
        assert_eq!(counts[bot], 1);
        assert_eq!(approvals::pending_count(&c, bot).unwrap(), 1);
        let cards = approvals::in_thread(&a, &c, bot, "").unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["id"], action["id"]);
        assert!(approvals::in_thread(&a, &c, bot, "other")
            .unwrap()
            .is_empty());
    }
    c.execute("UPDATE tasks SET status='completed' WHERE id='t'", [])
        .unwrap();
    let a = app(c);
    a.shutting_down.store(true, Ordering::SeqCst);
    let result = stop(State(a.clone()), Path("t".into()), HeaderMap::new())
        .await
        .unwrap();
    assert_eq!(result["status"], "completed");
    let c = a.db.lock().unwrap();
    assert_eq!(task(&c, &child).unwrap()["status"], "stopped");
    assert_eq!(task(&c, &grandchild).unwrap()["status"], "stopped");
    let status: String = c
        .query_row(
            "SELECT status FROM connector_actions WHERE id=?1",
            [action["id"].as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(status, "cancelled");
}
#[test]
fn a_delegated_approval_is_visible_to_its_source() {
    let a = crate::solo_app();
    let mut c = fixture();
    ask(&a, &mut c, "a", "t", "Bob", "Ask before writing").unwrap();
    let child: String = c
        .query_row("SELECT id FROM tasks WHERE bot_id='b'", [], |r| r.get(0))
        .unwrap();
    approvals::ask(
        &a,
        &c,
        "b",
        &child,
        json!([{"question":"Continue?","options":[]}]),
    )
    .unwrap();
    assert_eq!(approvals::pending_count(&c, "a").unwrap(), 1);
    let cards = approvals::in_thread(&a, &c, "a", "").unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["task_id"], child);
    assert_eq!(cards[0]["source"]["task_id"], "t");
    assert_eq!(cards[0]["requester"]["name"], "Bob");
    let mirrored: i64 = c
        .query_row(
            "SELECT count(*) FROM events WHERE task_id='t' AND kind='connector_action'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(mirrored, 1);
}
#[test]
fn delegation_uses_the_source_snapshot_and_intersects_target_permissions() {
    let a = crate::solo_app();
    let mut c = fixture();
    ask(&a, &mut c, "a", "t", "Bob", "Use only the granted tools").unwrap();
    let child: String = c
        .query_row("SELECT id FROM tasks WHERE bot_id='b'", [], |r| r.get(0))
        .unwrap();
    c.execute(
        "UPDATE bot_metadata SET access='full',connectors=NULL,computer_use=1 WHERE bot_id='a'",
        [],
    )
    .unwrap();
    assert_eq!(
        scope(&c, &child, runner::Access::Full, None, true).unwrap(),
        (
            runner::Access::Workspace,
            Some(vec!["github".into()]),
            false
        )
    );
    assert_eq!(
        scope(
            &c,
            &child,
            runner::Access::ReadOnly,
            Some(vec!["notion".into()]),
            true
        )
        .unwrap(),
        (runner::Access::ReadOnly, Some(Vec::new()), false)
    );
    assert!(ask(&a, &mut c, "b", "t", "Alice", "Wrong source owner").is_err());
}
#[test]
fn an_idle_child_does_not_hold_the_parent_and_its_report_waits_for_the_answer() {
    let a = crate::solo_app();
    let mut c = fixture();
    ask(&a, &mut c, "a", "t", "Bob", "Build").unwrap();
    let child: String = c
        .query_row("SELECT id FROM tasks WHERE bot_id='b'", [], |r| r.get(0))
        .unwrap();
    c.execute_batch(
        "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
         VALUES('ask','a','t','question','{}','hash','pending',4102444800);"
    ).unwrap();
    assert_eq!(
        finish_task(&a, &c, "t", Ok(())).unwrap(),
        Some(("completed", None))
    );
    output(&c, &child, json!({"type":"result","result":"done"}));
    assert_eq!(
        finish_task(&a, &c, &child, Ok(())).unwrap(),
        Some(("completed", Some("a".into())))
    );
    let report: String = c
        .query_row(
            "SELECT task_id FROM bot_messages WHERE origin='report'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let ready = |id: &str| bot_workbench::ready_bot(&c, id).unwrap().is_some();
    for status in [
        "pending",
        "approved",
        "expired",
        "cancelled",
        "rejected",
        "answered",
        "failed",
        "executed",
    ] {
        c.execute("UPDATE connector_actions SET status=?1", [status])
            .unwrap();
        assert_eq!(
            ready(&report),
            !matches!(status, "pending" | "approved"),
            "{status}"
        );
    }
    c.execute_batch(
        "UPDATE connector_actions SET status='answered';
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('reply','a','ok','queued','new');
         INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
         VALUES('reply','a','action:ask','reply','{}','','');"
    ).unwrap();
    assert!(ready("reply"));
    assert!(!ready(&report));
    c.execute("UPDATE tasks SET status='completed' WHERE id='reply'", [])
        .unwrap();
    assert!(ready(&report));
}
#[test]
fn a_report_and_task_completion_commit_together() {
    let a = crate::solo_app();
    let mut c = fixture();
    ask(&a, &mut c, "a", "t", "Bob", "Build").unwrap();
    let child: String = c
        .query_row("SELECT id FROM tasks WHERE bot_id='b'", [], |r| r.get(0))
        .unwrap();
    output(&c, &child, json!({"type":"result","result":"done"}));
    c.execute_batch("CREATE TRIGGER reject_report BEFORE INSERT ON bot_messages WHEN NEW.origin='report' BEGIN SELECT RAISE(ABORT,'report storage failed'); END;").unwrap();
    assert!(finish_task(&a, &c, &child, Ok(())).is_err());
    assert_eq!(task(&c, &child).unwrap()["status"], "queued");
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM events WHERE task_id=?1 AND kind='completed'",
            [&child],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    c.execute_batch("DROP TRIGGER reject_report").unwrap();
    assert_eq!(
        finish_task(&a, &c, &child, Ok(())).unwrap(),
        Some(("completed", Some("a".into())))
    );
    assert_eq!(finish_task(&a, &c, &child, Ok(())).unwrap(), None);
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM bot_messages WHERE origin='report'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[tokio::test]
async fn an_answer_continues_the_delegated_job_without_raising_its_scope() {
    let a = crate::solo_app();
    let mut c = fixture();
    ask(&a, &mut c, "a", "t", "Bob", "Ask a question").unwrap();
    let child: String = c
        .query_row("SELECT id FROM tasks WHERE bot_id='b'", [], |r| r.get(0))
        .unwrap();
    c.execute("INSERT INTO task_access(task_id,access,connectors,computer_use) VALUES(?1,'read_only','[]',0)", [&child]).unwrap();
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&child])
        .unwrap();
    let question = approvals::ask(
        &a,
        &c,
        "b",
        &child,
        json!([{"question":"Continue?","options":[]}]),
    )
    .unwrap();
    // An unrelated direct conversation must not silently answer this delegated question.
    approvals::answer_in_chat(&c, "b", "", None).unwrap();
    assert_eq!(approvals::pending_count(&c, "a").unwrap(), 1);
    let a = app(c);
    a.shutting_down.store(true, Ordering::SeqCst);
    let form =
        serde_json::from_value(json!({"payload_hash":question["payload_hash"],"text":"Yes"}))
            .unwrap();
    let _ = approvals::answer(
        State(a.clone()),
        Path(question["id"].as_str().unwrap().into()),
        Json(form),
    )
    .await
    .unwrap();
    let c = a.db.lock().unwrap();
    let continued: String = c
        .query_row(
            "SELECT task_id FROM bot_messages WHERE request_id=?1",
            [format!("action:{}", question["id"].as_str().unwrap())],
            |r| r.get(0),
        )
        .unwrap();
    assert!(delegated(&c, &continued));
    assert_eq!(source(&c, &continued).unwrap().unwrap()["task_id"], "t");
    assert_eq!(
        scope(&c, &continued, runner::Access::Full, None, true).unwrap(),
        (runner::Access::ReadOnly, Some(Vec::new()), false)
    );
    assert_eq!(approvals::pending_count(&c, "a").unwrap(), 0);
    c.execute(
        "UPDATE tasks SET status='running' WHERE id=?1",
        [&continued],
    )
    .unwrap();
    assert_eq!(
        bot_workbench::steer_as(&a, &c, "b", "", "Another job", None).unwrap(),
        ("Another job".to_owned(), None)
    );
    assert_eq!(task(&c, &continued).unwrap()["status"], "running");
}

#[test]
fn a_report_reads_a_card_as_words_and_a_secret_inside_it_does_not_cross() {
    let a = crate::solo_app();
    let mut c = fixture();
    ask(&a, &mut c, "a", "t", "bob", "Check the build").unwrap();
    let job: String = c
        .query_row("SELECT id FROM tasks WHERE bot_id='b'", [], |r| r.get(0))
        .unwrap();
    let reply = |part: &str| {
        let text = format!("Done.\n```genmubot-card\n{part}\n```");
        output(
            &c,
            &job,
            json!({"type":"result","subtype":"success","result":text}),
        );
    };
    reply(r#"{"t":"stat","p":{"label":"Tests","value":"42"}}"#);
    // The note the owner reads has the words; the asking Bot still gets the card.
    let (_, content, prompt) =
        delegation::outcome(&c, &job, "completed", "claude", "Bob", "here").unwrap();
    assert_eq!(content, "Done.\nTests: 42");
    assert!(prompt.contains("genmubot-card"));
    // A token in a part the note leaves out is still in the prompt: nothing crosses.
    c.execute("INSERT INTO team_relays(task_id,workbench,bot,source,job,hops) VALUES(?1,'dept-bots','tb1','private','x',1)", [&job]).unwrap();
    let token = ["ghp_", "Ab5cdef0123456789abcd777"].concat();
    reply(&format!(
        r#"{{"t":"row","p":{{"title":"Repo","open":"https://{token}@example.test/a"}}}}"#
    ));
    let (_, content, prompt) =
        delegation::outcome(&c, &job, "completed", "claude", "Bob", "here").unwrap();
    assert!(!content.contains(&token) && prompt.contains(&token));
    let report = relay::finished(&c, &job, "completed").unwrap().unwrap();
    assert!(!format!("{report:?}").contains(&token));
}

#[test]
fn a_job_from_the_other_workbench_reports_there_after_a_local_job_of_its_own() {
    let a = crate::solo_app();
    let mut c = fixture();
    c.execute("INSERT INTO team_relays(task_id,workbench,bot,source,job,hops) VALUES('t','dept-bots','tb1','private','x',2)", []).unwrap();
    ask(&a, &mut c, "a", "t", "Bob", "Check the build").unwrap();
    let job: String = c
        .query_row("SELECT id FROM tasks WHERE bot_id='b'", [], |r| r.get(0))
        .unwrap();
    // The hands on the other side count here too.
    assert_eq!(delegation::hops(&c, &job), 3);
    back(&a, &c, &job, "completed", "claude").unwrap();
    let carried: (String, String) = c
        .query_row(
            "SELECT r.source,r.workbench FROM bot_messages m JOIN team_relays r ON r.task_id=m.task_id
             WHERE m.origin='report'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(carried, ("private".into(), "dept-bots".into()));
}

#[test]
fn chained_bot_ask_waits_for_grandchild_and_reports_synthesized_answer_to_origin() {
    let a = crate::solo_app();
    let mut c = fixture();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('c','Carol','claude','/tmp');
         INSERT INTO bot_metadata(bot_id) VALUES('c');
         INSERT INTO thread_tasks(task_id,thread_id) VALUES('t','tab-1');",
    )
    .unwrap();

    // A ('t') asks B ('b1'), and B ('b1') asks C ('c1').
    ask(&a, &mut c, "a", "t", "Bob", "Coordinate with Carol").unwrap();
    let b1: String = c
        .query_row("SELECT id FROM tasks WHERE bot_id='b'", [], |r| r.get(0))
        .unwrap();
    c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&b1])
        .unwrap();
    c.execute(
        "INSERT INTO task_access(task_id,access,connectors,computer_use) VALUES(?1,'workspace','[\"github\"]',0)",
        [&b1],
    )
    .unwrap();
    // Also attach a team_relays row on b1 to verify relay::finished waits for C too.
    c.execute(
        "INSERT INTO team_relays(task_id,workbench,bot,source,job,hops) VALUES(?1,'dept-bots','tb1','rel-src','relay job',1)",
        [&b1],
    )
    .unwrap();

    ask(&a, &mut c, "b", &b1, "Carol", "Compute 6 * 7").unwrap();
    let c1: String = c
        .query_row("SELECT id FROM tasks WHERE bot_id='c'", [], |r| r.get(0))
        .unwrap();

    // B finishes its transitional turn while C is still queued/running: must NOT report to A yet.
    output(
        &c,
        &b1,
        json!({"type":"result","result":"Waiting on Carol..."}),
    );
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&b1])
        .unwrap();
    assert_eq!(back(&a, &c, &b1, "completed", "claude").unwrap(), None);
    assert!(relay::finished(&c, &b1, "completed").unwrap().is_none());
    let a_reports: i64 = c
        .query_row(
            "SELECT count(*) FROM bot_messages WHERE bot_id='a' AND origin='report'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(a_reports, 0);

    // Now C completes -> queues continuation report b2 on B (inheriting from_bot='a' and team_relays).
    output(&c, &c1, json!({"type":"result","result":"42"}));
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&c1])
        .unwrap();
    assert_eq!(
        back(&a, &c, &c1, "completed", "claude").unwrap().as_deref(),
        Some("b")
    );
    let b2: String = c
        .query_row(
            "SELECT task_id FROM bot_messages WHERE bot_id='b' AND origin='report'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(delegated(&c, &b2));
    assert_eq!(active_descendants(&c, "t").unwrap(), 1);

    // B's continuation turn b2 synthesizes the final answer and completes -> reports back to A ('t').
    output(
        &c,
        &b2,
        json!({"type":"result","result":"Carol confirmed the answer is 42."}),
    );
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&b2])
        .unwrap();
    assert!(relay::finished(&c, &b2, "completed").unwrap().is_some());
    assert_eq!(
        back(&a, &c, &b2, "completed", "claude").unwrap().as_deref(),
        Some("a")
    );

    let (a_report, shown): (String, String) = c
        .query_row(
            "SELECT t.id, t.prompt FROM tasks t JOIN bot_messages m ON m.task_id=t.id WHERE t.bot_id='a' AND m.origin='report'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        shown,
        "> Coordinate with Carol\n\nCarol confirmed the answer is 42."
    );
    assert_eq!(bot_workbench::thread_of(&c, &a_report).unwrap(), "tab-1");
}

#[test]
fn background_run_sub_delegation_and_lifecycle_keep_reports_files_and_preambles_clean() {
    let a = crate::solo_app();
    let mut c = fixture();
    c.execute(
        "INSERT INTO thread_tasks(task_id,thread_id) VALUES('t','tab-1')",
        [],
    )
    .unwrap();

    // 1. foreground ('t') -> background_start(bg1 on 'a') -> bot_ask(c1 on 'b').
    let bg1 = background::start(&a, &mut c, "a", "t", "Audit logs with Bob", "Log Audit").unwrap();
    c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&bg1])
        .unwrap();
    c.execute(
        "INSERT INTO task_access(task_id,access,connectors,computer_use) VALUES(?1,'workspace','[\"github\"]',0)",
        [&bg1],
    )
    .unwrap();
    // Emit a bot_file on bg1 to verify forwarding when the background run finishes.
    event(
        &c,
        &bg1,
        "bot_file",
        json!({"file":{"id":"bg-file-1","bot_id":"a","filename":"audit.csv"}}),
    )
    .unwrap();

    ask(&a, &mut c, "a", &bg1, "Bob", "Inspect shard 2").unwrap();
    let worker_task: String = c
        .query_row("SELECT id FROM tasks WHERE bot_id='b'", [], |r| r.get(0))
        .unwrap();

    // bg1 finishes its initial turn while Bob is still queued: must NOT report to 't' yet,
    // and must STILL appear in background::going() and count toward LIMIT.
    output(&c, &bg1, json!({"type":"result","result":"Waiting on Bob"}));
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&bg1])
        .unwrap();
    assert_eq!(back(&a, &c, &bg1, "completed", "claude").unwrap(), None);
    assert_eq!(
        background::going(&c, "a", "tab-1", None).unwrap().len(),
        1,
        "sub-delegating background run stays active"
    );

    // Bob finishes -> reports back to bg2 in the background tab (NOT foreground 't'!).
    output(
        &c,
        &worker_task,
        json!({"type":"result","result":"Shard 2 clean"}),
    );
    c.execute(
        "UPDATE tasks SET status='completed' WHERE id=?1",
        [&worker_task],
    )
    .unwrap();
    assert_eq!(
        back(&a, &c, &worker_task, "completed", "claude")
            .unwrap()
            .as_deref(),
        Some("a")
    );
    let bg2: String = c
        .query_row(
            "SELECT task_id FROM bot_messages WHERE bot_id='a' AND origin='report'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(bot_workbench::thread_of(&c, &bg2)
        .unwrap()
        .starts_with(background::THREAD_PREFIX));
    assert_eq!(
        background::title(&c, &bg2).unwrap().as_deref(),
        Some("Log Audit")
    );

    // bg2 finishes -> now reports synthesized result + forwarded bot_file to foreground 'tab-1'!
    output(
        &c,
        &bg2,
        json!({"type":"result","result":"Full audit complete: all shards clean."}),
    );
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&bg2])
        .unwrap();
    assert_eq!(
        back(&a, &c, &bg2, "completed", "claude")
            .unwrap()
            .as_deref(),
        Some("a")
    );
    let fg_report: String = c
        .query_row(
            "SELECT m.task_id FROM bot_messages m JOIN thread_tasks tt ON tt.task_id=m.task_id
             WHERE m.bot_id='a' AND m.origin='report' AND tt.thread_id='tab-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let forwarded_files: i64 = c
        .query_row(
            "SELECT count(*) FROM events WHERE task_id=?1 AND kind='bot_file'
             AND json_extract(data,'$.file.id')='bg-file-1'",
            [&fg_report],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(forwarded_files, 1);
    assert!(background::going(&c, "a", "tab-1", None)
        .unwrap()
        .is_empty());

    // 2. Paused-approval background runs count toward going() & LIMIT, and add() keeps user
    //    content free of nested system preambles.
    let p1 = background::start(&a, &mut c, "a", "t", "Job one", "One").unwrap();
    let p2 = background::start(&a, &mut c, "a", "t", "Job two", "Two").unwrap();
    let p3 = background::start(&a, &mut c, "a", "t", "Job three", "Three").unwrap();
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&p1])
        .unwrap();
    c.execute(
        "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
         VALUES('act-bg','a',?1,'github','{}','h','pending',4102444800)",
        [&p1],
    )
    .unwrap();
    assert_eq!(background::going(&c, "a", "tab-1", None).unwrap().len(), 3);
    assert!(
        background::start(&a, &mut c, "a", "t", "Job four", "Four").is_err(),
        "paused-approval background run must count against LIMIT"
    );

    // Stop p2 and p3, then supplement p1 twice and verify tasks.prompt has no system preamble.
    background::stop(&a, &mut c, "a", "t", "Two").unwrap();
    background::stop(&a, &mut c, "a", "t", "Three").unwrap();
    assert_eq!(task(&c, &p2).unwrap()["status"], "stopped");
    assert_eq!(task(&c, &p3).unwrap()["status"], "stopped");
    background::add(&a, &mut c, "a", "t", "One", "Include metrics").unwrap();
    background::add(&a, &mut c, "a", "t", "One", "Export summary").unwrap();
    let active_one = background::going(&c, "a", "tab-1", None).unwrap()[0]["task_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (user_content, exec_prompt): (String, String) = c
        .query_row(
            "SELECT t.prompt, ep.prompt FROM tasks t
             JOIN task_execution_prompts ep ON ep.task_id=t.id WHERE t.id=?1",
            [&active_one],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(user_content, "Job one\n\nInclude metrics\n\nExport summary");
    assert!(!user_content.contains("上一轮做这件事时"));
    assert!(!user_content.contains("这是你在一段对话里交给后台的活"));
    assert!(exec_prompt.contains("Export summary") && exec_prompt.contains("上一轮做这件事时"));

    // Verify background::stop defers signal_stop until commit succeeds.
    c.execute(
        "UPDATE tasks SET status='running' WHERE id=?1",
        [&active_one],
    )
    .unwrap();
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    a.stops
        .lock()
        .unwrap()
        .insert(active_one.clone(), cancel_tx);
    background::stop(&a, &mut c, "a", "t", "One").unwrap();
    assert!(*cancel_rx.borrow());
}
