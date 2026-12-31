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
    crate::settings::set(&c, cat::KEY, "b").unwrap();
    assert!(collect_other_rows(&c, "a").unwrap()[0].4.is_none());
    assert_eq!(others(&c, "a").unwrap()[0]["about"], "");
    crate::settings::set(&c, cat::KEY, "a").unwrap();
    assert_eq!(others(&c, "a").unwrap(), bots);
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
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&job])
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
    // The client finds the settings button by these exact lines.
    assert_eq!(
        over_cap(&c, "a", false).unwrap(),
        "今天的用量到上限了，明天自动恢复，也可以在 Bot 设置里调高上限"
    );
    assert_eq!(
        over_cap(&c, "a", true).unwrap(),
        "今天的用量到上限了，明天自动恢复，也可以请管理员在 公司 → 用量 里调高上限"
    );
    // others_names returns pure SQL (id, name) pairs without reading AGENTS.md.
    let names = others_names(&c, "a").unwrap();
    assert_eq!(names, vec![json!({"id": "b", "name": "Bob"})]);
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
    for request in ["action:ask", "action:ch:telegram:ask"] {
        c.execute(
            "UPDATE bot_messages SET request_id=?1 WHERE id='reply'",
            [request],
        )
        .unwrap();
        assert!(ready("reply"));
        assert!(!ready(&report), "{request}");
    }
    c.execute("UPDATE tasks SET status='completed' WHERE id='reply'", [])
        .unwrap();
    assert!(ready(&report));
}
#[tokio::test]
async fn an_unreadable_turn_fails_alone_and_only_an_unwritable_database_pauses_work() {
    let a = crew();
    let queued = |to: &str| -> String {
        let (bot, _) = ask(&a, &mut a.db(), "a", "t", to, "Do your part").unwrap();
        a.db()
            .query_row("SELECT id FROM tasks WHERE bot_id=?1", [bot], |r| r.get(0))
            .unwrap()
    };
    let (bob, carol, dave) = (queued("Bob"), queued("Carol"), queued("Dave"));
    let claim = |task: &str, bot: &str| {
        let mut meta = crate::load_worker_task_meta(&a, task, bot).unwrap();
        let (_stop, rx) = tokio::sync::watch::channel(false);
        crate::claim_and_plan_turn(&a, task, bot, &mut meta, &rx).is_some()
    };
    a.db()
        .execute_batch("CREATE TABLE kept AS SELECT * FROM task_access; DELETE FROM task_access;")
        .unwrap();
    assert!(!claim(&bob, "b"));
    assert_eq!(status(&a, &bob), "failed");
    assert!(!a.storage_failed.load(Ordering::SeqCst));
    assert_eq!(reports(&a, "a").len(), 1, "the Bot that asked hears of it");

    a.db()
        .execute_batch("INSERT INTO task_access SELECT * FROM kept;")
        .unwrap();
    assert!(claim(&carol, "c"));
    assert_eq!(status(&a, &carol), "running");

    a.db()
        .execute_batch(
            "CREATE TRIGGER full BEFORE INSERT ON events BEGIN SELECT RAISE(ABORT,'disk full'); END;",
        )
        .unwrap();
    assert!(!claim(&dave, "d"));
    assert!(a.storage_failed.load(Ordering::SeqCst));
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
        bot_workbench::steer_as(&c, "b", "", "Another job", None).unwrap(),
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

/// Alice's running turn `t` in `tab-1`, and Bob, Carol and Dave to hand work to.
fn crew() -> App {
    let c = fixture();
    for (id, name) in [("c", "Carol"), ("d", "Dave")] {
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES(?1,?2,'claude','/tmp')",
            [id, name],
        )
        .unwrap();
        c.execute("INSERT INTO bot_metadata(bot_id) VALUES(?1)", [id])
            .unwrap();
    }
    c.execute(
        "INSERT INTO thread_tasks(task_id,thread_id) VALUES('t','tab-1')",
        [],
    )
    .unwrap();
    app(c)
}
fn begin(a: &App, task: &str) {
    let c = a.db();
    c.execute("UPDATE tasks SET status='running' WHERE id=?1", [task])
        .unwrap();
    c.execute("INSERT INTO task_access(task_id,access,connectors,computer_use) VALUES(?1,'workspace','[\"github\"]',0)", [task]).unwrap();
}
/// `bot`'s running turn `task` asks `to`, whose turn begins.
fn hand(a: &App, bot: &str, task: &str, to: &str) -> String {
    let (to, _) = ask(a, &mut a.db(), bot, task, to, "Do your part").unwrap();
    let job: String = a
        .db()
        .query_row(
            "SELECT task_id FROM bot_messages WHERE bot_id=?1 ORDER BY rowid DESC LIMIT 1",
            [to],
            |r| r.get(0),
        )
        .unwrap();
    begin(a, &job);
    job
}
fn end(a: &App, task: &str, text: &str) -> Option<String> {
    let c = a.db();
    output(&c, task, json!({"type":"result","result":text}));
    finish_task(a, &c, task, Ok(())).unwrap().unwrap().1
}
/// The reports `bot` got outside a background run, oldest first: the turn and what it shows.
fn reports(a: &App, bot: &str) -> Vec<(String, String)> {
    let c = a.db();
    let mut q = c
        .prepare(
            "SELECT t.id,t.prompt FROM tasks t JOIN bot_messages m ON m.task_id=t.id
             WHERE t.bot_id=?1 AND m.origin='report'
               AND t.id NOT IN (SELECT task_id FROM background_runs) ORDER BY t.rowid",
        )
        .unwrap();
    let rows = q
        .query_map([bot], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    rows
}
/// The next turn of the background run `run`, once a helper's answer has queued it.
fn resumed(a: &App, run: &str) -> String {
    a.db()
        .query_row(
            "SELECT task_id FROM background_runs WHERE task_id<>?1 ORDER BY rowid DESC LIMIT 1",
            [run],
            |r| r.get(0),
        )
        .unwrap()
}
fn status(a: &App, id: &str) -> Value {
    task(&a.db(), id).unwrap()["status"].clone()
}

#[test]
fn a_fanned_out_job_reports_once_when_every_part_is_done() {
    // A turn that fails halfway doesn't end the job either.
    for halfway in [Ok(()), Err("rate limited".to_owned())] {
        let a = crew();
        let bob = hand(&a, "a", "t", "Bob");
        a.db().execute("INSERT INTO team_relays(task_id,workbench,bot,source,job,hops) VALUES(?1,'dept-bots','tb1','src','x',1)", [&bob]).unwrap();
        let carol = hand(&a, "b", &bob, "Carol");
        let dave = hand(&a, "b", &bob, "Dave");
        assert_eq!(end(&a, &bob, "Asked both"), None);

        assert_eq!(end(&a, &carol, "Carol's part").as_deref(), Some("b"));
        let first = reports(&a, "b")[0].0.clone();
        begin(&a, &first);
        output(
            &a.db(),
            &first,
            json!({"type":"result","result":"Carol answered, still waiting on Dave"}),
        );
        let finished = finish_task(&a, &a.db(), &first, halfway).unwrap();
        assert_eq!(finished.unwrap().1, None, "Dave is still at it");
        assert!(relay::finished(&a.db(), &first, "completed")
            .unwrap()
            .is_none());
        assert!(reports(&a, "a").is_empty());

        assert_eq!(end(&a, &dave, "Dave's part").as_deref(), Some("b"));
        let last = reports(&a, "b")[1].0.clone();
        begin(&a, &last);
        assert_eq!(end(&a, &last, "Both parts done").as_deref(), Some("a"));
        release(&a);
        let got = reports(&a, "a");
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].1, "> Do your part\n\nBoth parts done");
    }
}

#[test]
fn a_background_report_that_waits_for_a_card_holds_up_nothing_else() {
    for request in ["action:ask", "action:ch:telegram:ask"] {
        let a = crew();
        let run = background::start(&a, &mut a.db(), "a", "t", "Audit the logs", "Audit").unwrap();
        begin(&a, &run);
        let bob = hand(&a, "a", &run, "Bob");
        a.db()
            .execute(
                "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
                 VALUES('ask','a',?1,'github','{}','hash','pending',4102444800)",
                [&run],
            )
            .unwrap();
        assert_eq!(end(&a, &run, "Asked Bob, waiting for approval"), None);
        end(&a, &bob, "Bob's part");
        let report = resumed(&a, &run);
        let next = || background::next(&a.db(), "a", &[]).unwrap();
        // `launch` would refuse the report, so other conversations must get their turn.
        assert_eq!(next(), None);

        let reply = {
            let c = a.db();
            c.execute("UPDATE connector_actions SET status='executed'", [])
                .unwrap();
            let reply =
                bot_workbench::insert_from(&a, &c, "a", request, "Done", "Done", "{}", "system")
                    .unwrap();
            let message: String = c
                .query_row(
                    "SELECT id FROM bot_messages WHERE task_id=?1",
                    [&reply],
                    |r| r.get(0),
                )
                .unwrap();
            continue_in(&c, &run, &message).unwrap();
            reply
        };
        assert_eq!(next(), Some(reply.clone()), "{request}");
        begin(&a, &reply);
        end(&a, &reply, "Sent");
        assert_eq!(next(), Some(report));
    }
}

#[test]
fn a_background_run_with_helpers_reports_once_and_sends_each_file_once() {
    let a = crew();
    let run = background::start(&a, &mut a.db(), "a", "t", "Audit the logs", "Audit").unwrap();
    begin(&a, &run);
    let file = |task: &str, id: &str| {
        event(
            &a.db(),
            task,
            "bot_file",
            json!({"file":{"id":id,"bot_id":"a","filename":"audit.csv"}}),
        )
        .unwrap()
    };
    file(&run, "one");
    let bob = hand(&a, "a", &run, "Bob");
    let carol = hand(&a, "a", &run, "Carol");

    // Bob answers while the turn that asked is still going: his answer waits for it to end.
    end(&a, &bob, "Bob's part");
    let second = resumed(&a, &run);
    assert_eq!(background::next(&a.db(), "a", &[]).unwrap(), None);
    assert_eq!(end(&a, &run, "Asked Bob and Carol"), None);
    assert_eq!(
        background::next(&a.db(), "a", &[]).unwrap().as_ref(),
        Some(&second)
    );
    begin(&a, &second);
    file(&second, "two");
    assert_eq!(end(&a, &second, "Bob answered, waiting on Carol"), None);
    assert!(reports(&a, "a").is_empty());
    assert_eq!(
        background::going(&a.db(), "a", "tab-1", None)
            .unwrap()
            .len(),
        1,
        "the run is still going"
    );

    end(&a, &carol, "Carol's part");
    let third = resumed(&a, &run);
    begin(&a, &third);
    assert_eq!(end(&a, &third, "All clean").as_deref(), Some("a"));
    release(&a);
    let got = reports(&a, "a");
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].1, "All clean");
    let files = |task: &str| -> Vec<String> {
        let c = a.db();
        let mut q = c
            .prepare("SELECT json_extract(data,'$.file.id') FROM events WHERE task_id=?1 AND kind='bot_file' ORDER BY id")
            .unwrap();
        let rows = q.query_map([task], |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    assert_eq!(files(&got[0].0), ["one", "two"]);

    // A later turn of the same run reports again, without the files already sent.
    let later = {
        let c = a.db();
        let later = bot_workbench::insert_from(&a, &c, "a", "later", "News", "News", "{}", "pulls")
            .unwrap();
        let message: String = c
            .query_row(
                "SELECT id FROM bot_messages WHERE task_id=?1",
                [&later],
                |r| r.get(0),
            )
            .unwrap();
        continue_in(&c, &third, &message).unwrap();
        later
    };
    begin(&a, &later);
    assert_eq!(end(&a, &later, "Checks passed").as_deref(), Some("a"));
    let got = reports(&a, "a");
    assert_eq!(got.len(), 2);
    assert!(files(&got[1].0).is_empty());
}

#[tokio::test]
async fn a_held_job_reports_when_its_last_helper_ends_without_a_report() {
    for how in ["stopped", "interrupted", "refused", "withdrawn"] {
        let a = crew();
        let bob = hand(&a, "a", "t", "Bob");
        a.db().execute("INSERT INTO team_relays(task_id,workbench,bot,source,job,hops) VALUES(?1,'dept-bots','tb1','src','x',1)", [&bob]).unwrap();
        let carol = hand(&a, "b", &bob, "Carol");
        assert_eq!(end(&a, &bob, "Carol is on it"), None);
        // Nothing is due while Carol works.
        release(&a);
        assert!(reports(&a, "a").is_empty(), "{how}");

        match how {
            "stopped" => {
                let _ = stop(State(a.clone()), Path(carol.clone()), HeaderMap::new())
                    .await
                    .unwrap();
            }
            "interrupted" => {
                interrupt_unfinished(&a.db(), "Server restarted", true).unwrap();
                assert_eq!(status(&a, &carol), "interrupted");
                // Alice stays busy, so her report waits in the queue.
                a.db()
                    .execute("UPDATE tasks SET status='running' WHERE id='t'", [])
                    .unwrap();
                bot_workbench::resume_waiting(&a).unwrap();
            }
            "withdrawn" => {
                {
                    let c = a.db();
                    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&carol])
                        .unwrap();
                    let question = json!([{"question":"Continue?","options":[]}]);
                    approvals::ask(&a, &c, "c", &carol, question).unwrap();
                }
                release(&a);
                assert!(reports(&a, "a").is_empty(), "Carol waits for an answer");
                // No turn stops here, so no queue is drained: the scheduler's sweep finds it.
                assert!(halt(&a, &a.db(), &carol).unwrap().is_empty());
                approvals::sweep_app(&a).unwrap();
            }
            _ => {
                // Bob can take no turn, as when his allowance refuses it.
                a.db()
                    .execute(
                        "UPDATE bot_metadata SET deleted_at='2030-01-01' WHERE bot_id='b'",
                        [],
                    )
                    .unwrap();
                assert_eq!(end(&a, &carol, "Carol's part"), None);
                bot_workbench::drain(&a, "c");
            }
        }
        let got = reports(&a, "a");
        assert_eq!(got.len(), 1, "{how}: {got:?}");
        assert_eq!(got[0].1, "> Do your part\n\nCarol is on it");
        release(&a);
        assert_eq!(reports(&a, "a").len(), 1, "{how}: once");
        // The job came from the other workbench too: it gets the one report as well. There is
        // none here to take it, which leaves a note.
        let sent = || -> i64 {
            a.db()
                .query_row(
                    "SELECT count(*) FROM events WHERE kind='relay_report_failed'",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while sent() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(sent(), 1, "{how}");
    }
}

#[tokio::test]
async fn a_chain_of_held_jobs_reports_from_the_inside_out() {
    let a = crew();
    let bob = hand(&a, "a", "t", "Bob");
    let carol = hand(&a, "b", &bob, "Carol");
    let dave = hand(&a, "c", &carol, "Dave");
    assert_eq!(end(&a, &carol, "Dave is on it"), None);
    assert_eq!(end(&a, &bob, "Carol is on it"), None);
    halt(&a, &a.db(), &dave).unwrap();
    // Bob's next turn stays queued behind one of his own.
    a.db().execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('own','b','p','running','own')", []).unwrap();
    release(&a);
    assert!(reports(&a, "a").is_empty(), "Bob has yet to read Carol's");
    let answer = reports(&a, "b");
    assert_eq!(answer.len(), 1);
    begin(&a, &answer[0].0);
    assert_eq!(
        end(&a, &answer[0].0, "Dave was stopped").as_deref(),
        Some("a")
    );
    release(&a);
    assert_eq!(reports(&a, "a").len(), 1);
}

#[test]
fn stopping_or_adding_to_a_background_run_stops_the_helpers_of_its_earlier_turns() {
    for how in ["stop", "add", "card"] {
        let a = crew();
        let run = background::start(&a, &mut a.db(), "a", "t", "Audit the logs", "Audit").unwrap();
        begin(&a, &run);
        let bob = hand(&a, "a", &run, "Bob");
        let carol = hand(&a, "a", &run, "Carol");
        end(&a, &run, "Asked Bob and Carol");
        end(&a, &bob, "Bob's part");
        let second = resumed(&a, &run);
        begin(&a, &second);
        let cards = background::going(&a.db(), "a", "tab-1", None).unwrap();
        assert_eq!(cards, [json!({"task_id":second,"title":"Audit"})]);
        match how {
            "stop" => {
                background::stop(&a, &mut a.db(), "a", "t", "Audit").unwrap();
            }
            "add" => {
                background::add(&a, &mut a.db(), "a", "t", "Audit", "Only today").unwrap();
            }
            _ => {
                halt(&a, &a.db(), cards[0]["task_id"].as_str().unwrap()).unwrap();
            }
        }
        assert_eq!(status(&a, &second), "stopped", "{how}");
        assert_eq!(status(&a, &carol), "stopped", "{how}");
        let going = background::going(&a.db(), "a", "tab-1", None).unwrap();
        assert_eq!(going.len(), usize::from(how == "add"), "{how}");
        release(&a);
        assert!(reports(&a, "a").is_empty(), "{how}");
    }
}

#[test]
fn a_job_stopped_in_a_later_turn_does_not_report_an_earlier_one() {
    let a = crew();
    let bob = hand(&a, "a", "t", "Bob");
    let carol = hand(&a, "b", &bob, "Carol");
    assert_eq!(end(&a, &bob, "Asked Carol"), None);
    end(&a, &carol, "Carol's part");
    let second = reports(&a, "b").pop().unwrap().0;
    begin(&a, &second);
    halt(&a, &a.db(), &second).unwrap();
    release(&a);
    assert!(reports(&a, "a").is_empty());
    let held: i64 = a
        .db()
        .query_row(
            "SELECT count(*) FROM events WHERE kind='delegation_held'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(held, 0);
}

#[test]
fn a_part_stopped_before_the_last_turn_ended_does_not_drop_its_report() {
    let a = crew();
    let bob = hand(&a, "a", "t", "Bob");
    let carol = hand(&a, "b", &bob, "Carol");
    let dave = hand(&a, "b", &bob, "Dave");
    end(&a, &bob, "Asked both");
    end(&a, &carol, "Carol's part");
    let second = reports(&a, "b").pop().unwrap().0;
    begin(&a, &second);
    end(&a, &dave, "Dave's part");
    let third = reports(&a, "b").pop().unwrap().0;
    assert_ne!(second, third);
    halt(&a, &a.db(), &third).unwrap();
    let more = hand(&a, "b", &second, "Carol");
    assert_eq!(end(&a, &second, "The result"), None);
    halt(&a, &a.db(), &more).unwrap();
    release(&a);
    let got = reports(&a, "a");
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].1, "> Do your part\n\nThe result");
    // The window says what the report said, not that the part queued last was stopped.
    let read = said_back(&a);
    assert_eq!(read["status"], "completed");
    assert_eq!(read["text"], "The result");
}

/// The last thing Bob said to Alice, as the window of the two shows it.
fn said_back(a: &App) -> Value {
    let page = exchange(a, "a", "b", "");
    let Json(read) = futures_util::FutureExt::now_or_never(page)
        .unwrap()
        .unwrap();
    read["messages"].as_array().unwrap().last().unwrap().clone()
}

#[test]
fn a_job_goes_on_after_a_turn_that_failed_and_waits_while_a_card_does() {
    let a = crew();
    let job = hand(&a, "a", "t", "Bob");
    let helper = hand(&a, "b", &job, "Carol");
    a.db()
        .execute_batch(&format!(
            "UPDATE tasks SET status='failed' WHERE id='{job}';
             INSERT INTO events(task_id,kind,data) VALUES('{job}','failed','{{\"message\":\"No network\"}}');"
        ))
        .unwrap();
    // Carol's answer starts another turn of it.
    let read = said_back(&a);
    assert_eq!(read["status"], "running");
    assert!(read["reason"].is_null());

    let a = crew();
    let job = hand(&a, "a", "t", "Bob");
    let helper_too = hand(&a, "b", &job, "Carol");
    assert_ne!(helper, helper_too);
    a.db()
        .execute(
            "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
             VALUES('ask','b',?1,'question','{}','hash','pending',4102444800)",
            [&job],
        )
        .unwrap();
    end(&a, &job, "Asked Carol, and you");
    assert_eq!(said_back(&a)["status"], "waiting");
    // Her answer queues a turn that cannot start before the card is answered.
    end(&a, &helper_too, "Carol's part");
    assert_eq!(said_back(&a)["status"], "waiting");
}

#[test]
fn a_held_job_that_cannot_be_reported_does_not_keep_the_others() {
    for broken in [0, 1] {
        let a = crew();
        let jobs = ["Bob", "Dave"].map(|name| {
            let job = hand(&a, "a", "t", name);
            let bot = if name == "Bob" { "b" } else { "d" };
            let carol = hand(&a, bot, &job, "Carol");
            assert_eq!(end(&a, &job, name), None);
            (job, carol)
        });
        for (_, carol) in &jobs {
            halt(&a, &a.db(), carol).unwrap();
        }
        a.db()
            .execute(
                "DELETE FROM task_context WHERE task_id=?1",
                [&jobs[broken].0],
            )
            .unwrap();
        release(&a);
        assert_eq!(reports(&a, "a").len(), 1, "{broken}");
    }
}

#[tokio::test]
async fn a_tab_stays_open_while_only_a_helper_of_its_background_run_works() {
    let a = crew();
    let run = background::start(&a, &mut a.db(), "a", "t", "Audit the logs", "Audit").unwrap();
    begin(&a, &run);
    let bob = hand(&a, "a", &run, "Bob");
    a.db()
        .execute_batch(
            "UPDATE tasks SET status='completed' WHERE id='t';
             INSERT INTO bot_threads(id,bot_id) VALUES('tab-1','a');",
        )
        .unwrap();
    assert_eq!(end(&a, &run, "Asked Bob"), None);
    let close = || {
        bot_workbench::threads::close(
            State(a.clone()),
            Path(("a".into(), "tab-1".into())),
            HeaderMap::new(),
        )
    };
    assert_eq!(close().await.unwrap_err().0, StatusCode::CONFLICT);
    // Bob leaves his own part to a background run of his.
    let inner = background::start(&a, &mut a.db(), "b", &bob, "Count", "Count").unwrap();
    begin(&a, &inner);
    assert_eq!(end(&a, &bob, "Counting"), None);
    assert_eq!(close().await.unwrap_err().0, StatusCode::CONFLICT);
    halt(&a, &a.db(), &inner).unwrap();
    a.db()
        .execute("DELETE FROM events WHERE kind='delegation_held'", [])
        .unwrap();
    let _ = close().await.unwrap();
}

#[test]
fn listing_background_runs_starts_from_the_live_turns() {
    let a = crew();
    let c = a.db();
    let mut q = c
        .prepare(&format!("EXPLAIN QUERY PLAN {}", background::live_sql()))
        .unwrap();
    let plan: Vec<String> = q
        .query_map(params!["a", "tab-1", None::<String>], |r| r.get(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let at = |step: &str| plan.iter().position(|line| line.starts_with(step));
    let (live, turn) = (at("SCAN live"), at("SEARCH t USING"));
    assert!(live.is_some() && live < turn, "{plan:#?}");
}

async fn exchange(a: &App, bot: &str, peer: &str, query: &str) -> ApiResult {
    let uri: axum::http::Uri = format!("http://x/?{query}").parse().unwrap();
    get_exchange(
        State(a.clone()),
        Path((bot.into(), peer.into())),
        Query::try_from_uri(&uri).unwrap(),
        Default::default(),
    )
    .await
}
fn field(messages: &Value, key: &str) -> Vec<String> {
    let all = messages.as_array().unwrap();
    all.iter()
        .map(|m| m[key].as_str().unwrap_or("-").to_owned())
        .collect()
}

#[tokio::test]
async fn what_two_bots_say_to_each_other_is_read_apart_from_the_owners_chat() {
    let a = crew();
    let first = hand(&a, "a", "t", "Bob");
    // Bob needs Carol for it, which is not between Alice and Bob.
    let helper = hand(&a, "b", &first, "Carol");
    end(&a, &first, "Waiting for Carol");
    let Json(read) = exchange(&a, "a", "b", "").await.unwrap();
    assert_eq!(field(&read["messages"], "bot"), ["a", "b"]);
    assert_eq!(read["messages"][0]["text"], "Do your part");
    assert_eq!(read["messages"][1]["status"], "running");
    assert!(
        read["messages"][1]["text"].is_null(),
        "not the last word yet"
    );
    end(&a, &helper, "Carol's part");
    let resumed = reports(&a, "b").pop().unwrap().0;
    begin(&a, &resumed);
    a.db()
        .execute(
            "INSERT INTO events(task_id,kind,data) VALUES(?1,'bot_file',?2)",
            params![
                resumed,
                json!({"file":{"id":"f","filename":"a.md"}}).to_string()
            ],
        )
        .unwrap();
    end(&a, &resumed, "All done");
    let second = hand(&a, "a", "t", "Bob");
    a.db()
        .execute_batch(&format!(
            "UPDATE tasks SET status='failed' WHERE id='{second}';
             INSERT INTO events(task_id,kind,data) VALUES('{second}','failed','{{\"message\":\"No network\"}}');"
        ))
        .unwrap();
    // The same from either side.
    for (one, other) in [("a", "b"), ("b", "a")] {
        let Json(read) = exchange(&a, one, other, "").await.unwrap();
        assert_eq!(read["bots"][0]["id"], one);
        let messages = &read["messages"];
        assert_eq!(field(messages, "bot"), ["a", "b", "a", "b"]);
        assert_eq!(
            field(messages, "job"),
            [&*first, &*first, &*second, &*second]
        );
        assert_eq!(field(messages, "status"), ["-", "completed", "-", "failed"]);
        assert_eq!(messages[1]["text"], "All done");
        assert_eq!(messages[1]["files"][0]["bot_id"], "b");
        assert_eq!(messages[3]["reason"], "No network");
        assert_eq!(read["older"], false);
    }
    let Json(read) = exchange(&a, "b", "c", "").await.unwrap();
    assert_eq!(field(&read["messages"], "bot"), ["b", "c"]);
    // One job a page, and an old one brings what came after it.
    let Json(read) = exchange(&a, "a", "b", "limit=1").await.unwrap();
    assert_eq!(field(&read["messages"], "job"), [&*second, &*second]);
    assert_eq!(read["older"], true);
    let query = format!("limit=1&job={first}");
    let Json(read) = exchange(&a, "a", "b", &query).await.unwrap();
    assert_eq!(read["messages"].as_array().unwrap().len(), 4);
    // A deleted Bot keeps its name in what it said; its own chat is gone.
    a.db()
        .execute(
            "UPDATE bot_metadata SET deleted_at='2026-01-01' WHERE bot_id='b'",
            [],
        )
        .unwrap();
    let Json(read) = exchange(&a, "a", "b", "").await.unwrap();
    assert_eq!(read["bots"][1]["name"], "Bob");
    assert!(exchange(&a, "b", "a", "").await.is_err());
}

fn chat_crew() -> App {
    let a = crew();
    a.db()
        .execute_batch(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
             VALUES('m','a','k','t','{}','fresh','');
             INSERT INTO bot_threads(id,bot_id) VALUES('tab-1','a');",
        )
        .unwrap();
    a
}

async fn chat_page(a: &App, bot: &str, thread: &str, after: i64) -> Value {
    let query = Query(serde_json::from_value(json!({"thread":thread,"after":after})).unwrap());
    let Json(page) = bot_workbench::chat(State(a.clone()), Path(bot.into()), query)
        .await
        .unwrap();
    page
}

fn of<'a>(page: &'a Value, task: &str) -> &'a Value {
    page["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == task)
        .unwrap()
}

#[tokio::test]
async fn a_nested_report_finishes_the_older_chat_turn() {
    let a = chat_crew();
    let page = |cursor| chat_page(&a, "a", "tab-1", cursor);
    let job = hand(&a, "a", "t", "Bob");
    end(&a, "t", "Waiting for Bob");
    let helper = hand(&a, "b", &job, "Carol");
    end(&a, &job, "Waiting for Carol");
    let waiting = page(0).await;
    assert_eq!(of(&waiting, "t")["active_descendants"], 1);
    end(&a, &helper, "Carol's part");
    let resumed = reports(&a, "b").pop().unwrap().0;
    begin(&a, &resumed);
    end(&a, &resumed, "All done");
    let report = reports(&a, "a").pop().unwrap().0;
    begin(&a, &report);
    let reporting = page(waiting["next_cursor"].as_i64().unwrap()).await;
    assert_eq!(of(&reporting, "t")["active_descendants"], 1);
    assert!(reporting["entries"].as_array().unwrap().iter().any(|row| {
        row["event"]["kind"] == "delegation_result"
            && row["event"]["data"]["task_id"] == job
            && row["event"]["data"]["report_task_id"] == report
    }));
    // Polling during a live report should not resend the whole chain.
    let cursor = reporting["next_cursor"].as_i64().unwrap();
    let live = page(cursor).await;
    assert_eq!(live["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(of(&live, &report)["status"], "running");
    end(&a, &report, "Here is the result");
    let done = page(cursor).await;
    assert_eq!(of(&done, "t")["active_descendants"], 0);
    let quiet = page(done["next_cursor"].as_i64().unwrap()).await;
    assert!(quiet["entries"].as_array().unwrap().is_empty());
    assert_eq!(of(&quiet, "t")["active_descendants"], 0);
}

#[tokio::test]
async fn reports_keep_siblings_live_and_refresh_only_their_own_chat() {
    let a = chat_crew();
    let page = |cursor| chat_page(&a, "a", "tab-1", cursor);
    let bob = hand(&a, "a", "t", "Bob");
    let carol = hand(&a, "a", "t", "Carol");
    end(&a, "t", "Waiting");
    let asked = page(0).await;
    end(&a, &bob, "First");
    let report = reports(&a, "a").pop().unwrap().0;
    begin(&a, &report);
    end(&a, &report, "One part left");
    let part = page(asked["next_cursor"].as_i64().unwrap()).await;
    assert_eq!(of(&part, "t")["active_descendants"], 1);
    assert!(part["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|v| v["bot_id"] == "a"));
    let worker = chat_page(&a, "b", "", 1).await;
    assert!(worker["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|v| v["bot_id"] == "b"));
    halt(&a, &a.db(), &carol).unwrap();
    let stopped = page(part["next_cursor"].as_i64().unwrap()).await;
    assert_eq!(of(&stopped, "t")["active_descendants"], 0);

    let c = a.db();
    let ids = std::collections::BTreeSet::from([report.as_str()]);
    assert!(chat_parents(&c, "a", "", &ids).unwrap().is_empty());
    c.execute(
        "INSERT INTO forgotten_turns(task_id,bot_id) VALUES('t','a')",
        [],
    )
    .unwrap();
    assert!(chat_parents(&c, "a", "tab-1", &ids).unwrap().is_empty());
}

#[tokio::test]
async fn stopping_a_continued_delegated_job_reports_the_original_handoff() {
    let a = chat_crew();
    let page = |cursor| chat_page(&a, "a", "tab-1", cursor);
    let job = hand(&a, "a", "t", "Bob");
    end(&a, "t", "Waiting for Bob");
    let helper = hand(&a, "b", &job, "Carol");
    end(&a, &job, "Waiting for Carol");
    let waiting = page(0).await;
    assert_eq!(of(&waiting, "t")["active_descendants"], 1);
    end(&a, &helper, "Carol's part");
    let resumed = reports(&a, "b").pop().unwrap().0;
    begin(&a, &resumed);
    halt(&a, &a.db(), &resumed).unwrap();
    let stopped = page(waiting["next_cursor"].as_i64().unwrap()).await;
    assert_eq!(of(&stopped, "t")["active_descendants"], 0);
    assert!(stopped["entries"].as_array().unwrap().iter().any(|row| {
        row["task_id"] == "t"
            && row["event"]["kind"] == "delegation_result"
            && row["event"]["data"]["task_id"] == job
            && row["event"]["data"]["status"] == "stopped"
    }));
    let self_events: i64 = a
        .db()
        .query_row(
            "SELECT count(*) FROM events WHERE task_id=?1 AND kind='delegation_result' AND json_extract(data,'$.task_id')=?1",
            [&job],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(self_events, 0);
}

#[test]
fn a_relay_continued_after_a_question_still_answers_the_original_job() {
    let a = crew();
    let c = a.db();
    c.execute("INSERT INTO team_relays(task_id,workbench,bot,source,job,hops) VALUES('t','source','peer','request','check',1)", []).unwrap();
    let next =
        bot_workbench::insert_from(&a, &c, "a", "reply", "Yes", "Yes", "{}", "answer").unwrap();
    relay::continue_in(&c, "t", &next).unwrap();
    assert_eq!(delegation::root(&c, &next).unwrap(), "t");
    assert!(!delegated(&c, &next));
    assert!(relay::relayed(&c, &next).unwrap());
}

#[tokio::test]
async fn a_chat_page_says_which_turns_are_between_bots() {
    let a = chat_crew();
    let job = hand(&a, "a", "t", "Bob");
    let helper = hand(&a, "b", &job, "Carol");
    end(&a, &job, "Waiting for Carol");
    end(&a, &helper, "Carol's part");
    let resumed = reports(&a, "b").pop().unwrap().0;
    begin(&a, &resumed);
    end(&a, &resumed, "All done");
    let report = reports(&a, "a").pop().unwrap().0;
    let bob = chat_page(&a, "b", "", 0).await;
    // Every turn of the job, the one that brought Carol's answer too.
    for turn in [&job, &resumed] {
        let turn = of(&bob, turn);
        assert_eq!(
            turn["exchange"],
            json!({"bot":"a","name":"Alice","job":job})
        );
    }
    assert_eq!(of(&bob, &job)["asked"][0]["job"], *helper);
    assert_eq!(of(&bob, &resumed)["reported"]["bot"], "c");
    let alice = chat_page(&a, "a", "tab-1", 0).await;
    assert!(of(&alice, "t")["exchange"].is_null());
    assert_eq!(
        of(&alice, "t")["asked"],
        json!([{"bot":"b","name":"Bob","job":job}])
    );
    let report = of(&alice, &report);
    assert_eq!(
        report["reported"],
        json!({"bot":"b","name":"Bob","job":job})
    );
    assert!(
        report["exchange"].is_null(),
        "Alice's own answer to the owner"
    );
}

#[tokio::test]
async fn a_job_from_another_bot_is_neither_news_nor_the_last_word_in_the_list() {
    let a = crew();
    a.db()
        .execute_batch(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('own','b','Hi','completed','own');
             INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
             VALUES('m','b','own','own','{}','fresh','');
             INSERT INTO bot_chat_entries(bot_id,task_id,source_key,kind,content,created_at)
             VALUES('b','own','own','user_message','Hi','2026-01-01T00:00:00.000Z');",
        )
        .unwrap();
    let job = hand(&a, "a", "t", "Bob");
    // Nor is what it writes on the way.
    a.db()
        .execute("UPDATE tasks SET status='running' WHERE id=?1", [&job])
        .unwrap();
    a.live_previews.register(&job);
    a.live_previews.publish(&job, 1, "Dear Alice");
    let Json(list) = bot_workbench::list(State(a.clone())).await.unwrap();
    assert!(!list.to_string().contains("Dear Alice"));
    a.live_previews.finish(&job);
    end(&a, &job, "A long report for Alice");
    let Json(list) = bot_workbench::list(State(a.clone())).await.unwrap();
    let bots = list["bots"].as_array().unwrap();
    let bob = bots.iter().find(|b| b["id"] == "b").unwrap();
    assert_eq!(bob["last_message_preview"], "Hi");
    assert_eq!(bob["last_preview"], "Hi");
    assert_ne!(bob["unread"], true);
    assert_eq!(bot_workbench::receipts::latest(&a.db(), "b").unwrap(), 0);
    // What Alice then has to say about it is news.
    let report = reports(&a, "a").pop().unwrap().0;
    begin(&a, &report);
    end(&a, &report, "Bob is done");
    assert_ne!(bot_workbench::receipts::latest(&a.db(), "a").unwrap(), 0);
}
