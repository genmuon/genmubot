use super::*;
fn fixture(access: Access, connectors: Option<Vec<String>>) -> (App, Executor) {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp')",
        [],
    )
    .unwrap();
    c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','p','running','k')",[]).unwrap();
    let a = app(c);
    let run = executor(
        a.clone(),
        "b".into(),
        "t".into(),
        access,
        connectors,
        true,
        None,
    );
    (a, run)
}

#[tokio::test]
async fn ssh_deployment_isnt_available_to_personal_bots_or_generic_connectors() {
    let (a, run) = fixture(Access::Workspace, None);
    let denied = run(
        deployment::TOOL.into(),
        json!({"operation":"list","target":"测试","remote":"/qa"}),
    )
    .await
    .unwrap_err();
    assert_eq!(denied, "这个任务没有 SSH / SFTP 权限。");
    assert!(a.hooks.vault().is_none());
    assert!(run(deployment::SETUP_TOOL.into(), json!({})).await.is_err());
    assert!(run(deployment::IMPORT_TOOL.into(), json!({}))
        .await
        .is_err());
    let denied = run(
        "connector_request".into(),
        json!({"connector":deployment::CONNECTOR,"method":"SSH","path":"/ssh"}),
    )
    .await
    .unwrap_err();
    assert_eq!(denied, "请使用这个 Bot 的 SSH 部署操作。");
    assert_eq!(
        a.db()
            .query_row("SELECT count(*) FROM connector_actions", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn a_file_lands_in_the_chat_as_a_copy_and_stays_inside_the_project() {
    let (a, run) = fixture(Access::Workspace, None);
    let d = tempfile::tempdir().unwrap();
    a.db.lock()
        .unwrap()
        .execute("UPDATE bots SET project=?1", [d.path().to_str().unwrap()])
        .unwrap();
    let path = d.path().join("报告.pdf");
    std::fs::write(&path, "first").unwrap();
    for given in ["报告.pdf", path.to_str().unwrap()] {
        let reply = run("send_file".into(), json!({"path":given}))
            .await
            .unwrap();
        assert_eq!(reply["filename"], "报告.pdf");
    }
    std::fs::write(&path, "changed").unwrap();
    {
        let c = a.db.lock().unwrap();
        let shown: i64 = c
            .query_row(
                "SELECT count(*) FROM bot_chat_entries ce JOIN events e ON e.id=ce.event_id WHERE ce.bot_id='b' AND e.kind='bot_file'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        // The same bytes twice in one run show once.
        assert_eq!(shown, 1);
        let stored: String = c
            .query_row("SELECT stored_path FROM attachments LIMIT 1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(d.path().join(stored)).unwrap(),
            "first"
        );
    }
    for outside in ["../x", "/etc/hosts"] {
        assert!(run("send_file".into(), json!({"path":outside}))
            .await
            .is_err());
    }
}
#[tokio::test]
async fn a_picture_from_a_connected_vendor_lands_in_the_chat() {
    let (a, run) = fixture(Access::Workspace, None);
    let d = tempfile::tempdir().unwrap();
    a.db()
        .execute(
            "UPDATE bots SET project=?1,provider='claude'",
            [d.path().to_str().unwrap()],
        )
        .unwrap();
    let ask = |asked: Value| run(crate::pictures::TOOL.into(), asked);
    // Nothing connected can draw, so the tool is neither offered nor of use.
    assert!(crate::pictures::definition(&a, &a.db(), "b").is_none());
    assert!(ask(json!({"prompt":"a cat"})).await.is_err());

    let png = [0x89, b'P', b'N', b'G', 13, 10, 26, 10, 1];
    let picture = json!({"data":[{"b64_json":base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png)}]});
    let router = axum::Router::new()
        .route(
            "/v1/models",
            axum::routing::get(|| async { Json(json!({"data":[{"id":"gpt-image-2"}]})) }),
        )
        .route(
            "/v1/images/generations",
            axum::routing::post(move |Json(body): Json<Value>| async move {
                assert_eq!(body["model"], "gpt-image-2");
                Json(picture)
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let id = "0b0e8f0c-7f59-4a65-9d57-2b8a5e4f8a11";
    a.db()
        .execute(
            "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES(?1,'Relay','codex',?2,'[]')",
            [id, &base],
        )
        .unwrap();
    let tool = crate::pictures::definition(&a, &a.db(), "b").unwrap();
    assert_eq!(
        tool["inputSchema"]["properties"]["from"]["enum"],
        json!([id])
    );

    let missing_source = ask(json!({"prompt":"a cat","model":"gpt-image-2"})).await;
    assert!(missing_source.unwrap_err().contains("from"));
    let sent = ask(json!({"prompt":"a cat"})).await.unwrap();
    assert_eq!(
        (&sent["status"], &sent["model"]),
        (&json!("sent"), &json!("gpt-image-2"))
    );
    assert_eq!(
        std::fs::read(d.path().join(sent["path"].as_str().unwrap())).unwrap(),
        png
    );
    let shown: i64 = a
        .db()
        .query_row(
            "SELECT count(*) FROM events WHERE kind='bot_file'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(shown, 1);
    ask(json!({"prompt":"a cat","model":"gpt-image-2","from":id}))
        .await
        .unwrap();
    // An edit reads only what the Bot itself may send.
    assert!(ask(json!({"prompt":"a hat","references":["../x.png"]}))
        .await
        .is_err());
    assert!(ask(json!({"prompt":"a cat","from":"openai"}))
        .await
        .is_err());
    assert!(!allowed_in_direct_plan(a.company, crate::pictures::TOOL));
    let (_, read_only) = fixture(Access::ReadOnly, None);
    let refused = read_only(crate::pictures::TOOL.into(), json!({"prompt":"a cat"})).await;
    assert!(refused.unwrap_err().contains("read-only"));
}
#[tokio::test(flavor = "multi_thread")]
async fn the_same_file_sent_twice_at_once_shows_once() {
    let (a, run) = fixture(Access::Workspace, None);
    let d = tempfile::tempdir().unwrap();
    a.db.lock()
        .unwrap()
        .execute("UPDATE bots SET project=?1", [d.path().to_str().unwrap()])
        .unwrap();
    std::fs::write(d.path().join("cat.png"), "png").unwrap();
    let send = || {
        let a = a.clone();
        tokio::spawn(async move { attachments::share(&a, "b", "t", "cat.png").await })
    };
    let (one, two) = (send(), send());
    let (one, two) = (one.await.unwrap(), two.await.unwrap());
    assert_eq!(one.unwrap()["id"], two.unwrap()["id"]);
    let shown: i64 =
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM events WHERE kind='bot_file'",
                [],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(shown, 1);
    drop(run);
}
#[tokio::test]
async fn the_library_says_which_files_the_bot_sent() {
    let (a, run) = fixture(Access::Workspace, None);
    let d = tempfile::tempdir().unwrap();
    a.db.lock()
        .unwrap()
        .execute("UPDATE bots SET project=?1", [d.path().to_str().unwrap()])
        .unwrap();
    std::fs::write(d.path().join("cat.png"), "png").unwrap();
    run("send_file".into(), json!({"path":"cat.png"}))
        .await
        .unwrap();
    a.db.lock().unwrap().execute("INSERT INTO attachments(id,bot_id,filename,content,size_bytes,sha256,status) VALUES('mine','b','note.txt',x'',1,'h','sent')",[]).unwrap();
    let listed = attachments::list(
        axum::extract::State(a.clone()),
        axum::extract::Path("b".into()),
        axum::extract::Query(attachments::ListQuery::default()),
    )
    .await
    .unwrap();
    let from: Vec<(String, String)> = listed["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["filename"].as_str().unwrap().into(),
                f["from"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert!(from.contains(&("cat.png".into(), "bot".into())));
    assert!(from.contains(&("note.txt".into(), "owner".into())));
}
fn write() -> Value {
    json!({"connector":"gmail","method":"POST","path":"/users/me/messages/send","body":{"raw":"x"}})
}
#[tokio::test]
async fn writes_wait_for_the_owner_at_every_tier_that_may_ask() {
    for access in [Access::Workspace, Access::Full] {
        let (a, run) = fixture(access, None);
        let reply = run("connector_request".into(), write()).await.unwrap();
        assert_eq!(reply["status"], "pending_approval");
        let c = a.db.lock().unwrap();
        assert_eq!(approvals::pending_count(&c, "b").unwrap(), 1);
    }
}
#[tokio::test]
async fn the_approval_mode_lets_writes_go_without_a_card() {
    let (a, run) = fixture(Access::Workspace, None);
    approvals::set_mode(&a.db.lock().unwrap(), "b", "auto").unwrap();
    let merge = json!({"connector":"github","method":"PUT","path":"/repos/o/r/pulls/1/merge"});
    let _ = run("connector_request".into(), merge).await;
    assert_eq!(
        approvals::pending_count(&a.db.lock().unwrap(), "b").unwrap(),
        0
    );
    let reply = run("connector_request".into(), write()).await.unwrap();
    assert_eq!(reply["status"], "pending_approval");
    approvals::set_mode(&a.db.lock().unwrap(), "b", "never").unwrap();
    let _ = run("connector_request".into(), write()).await;
    assert_eq!(
        approvals::pending_count(&a.db.lock().unwrap(), "b").unwrap(),
        1
    );
}
#[tokio::test]
async fn only_bots_with_full_access_change_the_space() {
    for access in [Access::ReadOnly, Access::Workspace, Access::Full] {
        let (mut a, _) = fixture(access, None);
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Genmubot")).unwrap();
        a.space = Arc::new(crate::space::Hub::new(
            dir.path().join("Genmubot"),
            dir.path().join("files"),
        ));
        let run = executor(a.clone(), "b".into(), "t".into(), access, None, true, None);
        let wrote = run(
            "space_write".into(),
            json!({"path": "笔记.md", "text": "你好"}),
        )
        .await;
        assert_eq!(
            wrote.is_ok(),
            access == Access::Full,
            "{access:?}: {wrote:?}"
        );
        std::fs::write(dir.path().join("Genmubot/旧.md"), "x").unwrap();
        for (tool, args) in [
            ("space_move", json!({"path": "旧.md", "name": "新"})),
            ("space_delete", json!({"path": "新.md"})),
        ] {
            let changed = run(tool.into(), args).await;
            assert_eq!(changed.is_ok(), access == Access::Full, "{tool} {access:?}");
        }
    }
}
#[tokio::test]
async fn a_folder_s_agents_md_comes_with_its_files_once_a_run() {
    let (mut a, _) = fixture(Access::Full, None);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Genmubot");
    std::fs::create_dir_all(root.join("合同/草稿")).unwrap();
    std::fs::write(root.join("AGENTS.md"), "称呼客户用全名").unwrap();
    std::fs::write(root.join("合同/AGENTS.md"), "只改草稿").unwrap();
    std::fs::write(root.join("合同/草稿/A社.md"), "条款").unwrap();
    a.space = Arc::new(crate::space::Hub::new(root, dir.path().join("files")));
    let run = executor(
        a.clone(),
        "b".into(),
        "t".into(),
        Access::Full,
        None,
        true,
        None,
    );
    let read = run("space_read".into(), json!({"path": "合同/草稿/A社.md"}))
        .await
        .unwrap();
    let notes: Vec<&str> = read["folder_notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["text"].as_str().unwrap())
        .collect();
    assert_eq!(notes, ["称呼客户用全名", "只改草稿"]);
    // Given once a run: the same folders say nothing the second time.
    let again = run("space_list".into(), json!({"path": "合同"}))
        .await
        .unwrap();
    assert!(again.get("folder_notes").is_none(), "{again}");
}

#[test]
fn read_cache_tracks_renames_from_partial_moves_and_clears_deletes() {
    let mut read = std::collections::HashMap::from([
        ("mine/周报/第1周.md".to_owned(), "一".to_owned()),
        ("mine/周报/第2周.md".to_owned(), "二".to_owned()),
    ]);
    let err = "已改名为 归档，但没能移动：不能移进自己里面";
    let now = renamed_before_move_error(err).unwrap();
    reread(&mut read, "mine/周报", &format!("mine/{now}"));
    assert!(!read.contains_key("mine/周报/第1周.md"));
    assert_eq!(
        read.get("mine/归档/第1周.md").map(String::as_str),
        Some("一")
    );
    forget(&mut read, "mine/归档");
    assert!(read.is_empty());
}

#[test]
fn only_connected_workbenches_offer_the_company_scope() {
    for company in [false, true] {
        let tools = definitions(false, true, company.then(Vec::new), true);
        let spaces: Vec<_> = tools
            .as_array()
            .unwrap()
            .iter()
            .filter(|tool| space_tool(tool["name"].as_str().unwrap()))
            .collect();
        assert_eq!(spaces.len(), 7);
        for tool in spaces {
            let scope = tool.pointer("/inputSchema/properties/scope");
            if company {
                assert_eq!(scope.unwrap()["enum"], json!(["personal", "company"]));
            } else {
                assert!(scope.is_none());
                assert!(!tool.to_string().contains("公司空间"));
            }
        }
    }
}

#[tokio::test]
async fn read_only_bots_cannot_even_ask() {
    let (a, run) = fixture(Access::ReadOnly, None);
    assert!(run("connector_request".into(), write()).await.is_err());
    let c = a.db.lock().unwrap();
    assert_eq!(approvals::pending_count(&c, "b").unwrap(), 0);
}
#[tokio::test]
async fn saving_a_mail_attachment_requires_write_access_and_owner_approval() {
    for access in [Access::ReadOnly, Access::Workspace, Access::Full] {
        let (a, run) = fixture(access, None);
        // Grant the mailbox without a server login: requesting the write must not fetch it yet.
        a.connectors
            .store
            .update("mail:inbox", |entry| {
                entry.fields.insert("bots".into(), "b".into());
            })
            .unwrap();
        let request = json!({
            "connector":"mail",
            "method":"POST",
            "path":"/inbox/messages/7/attachments/0/save"
        });
        let result = run("connector_request".into(), request.clone()).await;
        let c = a.db.lock().unwrap();
        if access == Access::ReadOnly {
            assert!(result.unwrap_err().contains("只读权限"));
            assert_eq!(approvals::pending_count(&c, "b").unwrap(), 0);
        } else {
            assert_eq!(result.unwrap()["status"], "pending_approval");
            assert_eq!(approvals::pending_count(&c, "b").unwrap(), 1);
            let stored: String = c
                .query_row("SELECT request FROM connector_actions", [], |r| r.get(0))
                .unwrap();
            let stored: Value = serde_json::from_str(&stored).unwrap();
            assert_eq!(stored["method"], request["method"]);
            assert_eq!(stored["path"], request["path"]);
        }
    }
}
#[tokio::test]
async fn connector_scope_and_arguments_are_enforced() {
    let (_a, run) = fixture(Access::Workspace, Some(vec!["github".into()]));
    assert!(run("connector_request".into(), write()).await.is_err());
    let extra =
        json!({"connector":"github","method":"GET","path":"/user","url":"https://evil.test"});
    assert!(run("connector_request".into(), extra).await.is_err());
    assert!(run("unknown".into(), json!({})).await.is_err());
    let listed = run("connector_list".into(), json!({})).await.unwrap();
    assert_eq!(listed["connectors"], json!([]));
}
#[tokio::test]
async fn a_running_bot_cannot_use_a_revoked_connector_or_gain_one_outside_its_starting_scope() {
    let (a, run) = fixture(Access::Workspace, Some(vec!["gmail".into()]));
    a.connectors
        .store
        .update("google", |entry| {
            entry.fields.insert("access_token".into(), "fixture".into());
        })
        .unwrap();
    a.connectors
        .store
        .update("gmail", |entry| {
            entry.verified_at = Some("2026-11-28T00:00:00Z".into());
        })
        .unwrap();
    assert_eq!(
        run("connector_list".into(), json!({})).await.unwrap()["connectors"][0]["id"],
        "gmail"
    );
    a.db.lock()
        .unwrap()
        .execute(
            "INSERT INTO bot_metadata(bot_id,connectors) VALUES('b',json_array('github'))",
            [],
        )
        .unwrap();
    for connector in ["gmail", "github"] {
        let error = run("connector_tools".into(), json!({"connector":connector}))
            .await
            .unwrap_err();
        assert_eq!(error, "This bot has not been given that connector");
    }
    assert_eq!(
        run("connector_list".into(), json!({})).await.unwrap()["connectors"],
        json!([])
    );
}

#[tokio::test]
async fn a_delegated_connector_request_and_its_approval_follow_the_entire_lineage() {
    let (a, run) = fixture(Access::Workspace, Some(vec!["gmail".into()]));
    a.db.lock()
        .unwrap()
        .execute_batch(
            "INSERT INTO bots(id,name,provider,project)
                 VALUES('root','root','codex','/tmp'),('middle','middle','codex','/tmp');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                 VALUES('source','root','delegate','completed','source'),
                       ('handoff','middle','delegate','completed','handoff');
             INSERT INTO delegations(task_id,parent_task,from_bot,hops)
                 VALUES('handoff','source','root',1),('t','handoff','middle',2);
             INSERT INTO task_access(task_id,access,connectors,computer_use)
                 SELECT id,'workspace',json_array('gmail'),0 FROM tasks;
             INSERT INTO bot_metadata(bot_id,connectors)
                 VALUES('root',json_array('gmail','github'));",
        )
        .unwrap();
    let denied = "This bot has not been given that connector";
    let pending = run("connector_request".into(), write()).await.unwrap();
    assert_eq!(pending["status"], "pending_approval");
    assert_eq!(
        run("connector_tools".into(), json!({"connector":"github"}))
            .await
            .unwrap_err(),
        denied
    );

    let Json(updated) = bot_config::patch(
        State(a.clone()),
        Path("root".into()),
        Json(json!({"connectors":["github"]})),
    )
    .await
    .unwrap();
    assert_eq!(updated["connectors"], json!(["github"]));
    assert_eq!(
        run("connector_request".into(), write()).await.unwrap_err(),
        denied
    );

    let id = pending["action_id"].as_str().unwrap();
    let card = approvals::in_thread(&a, &a.db.lock().unwrap(), "b", "")
        .unwrap()
        .into_iter()
        .find(|card| card["id"] == id)
        .unwrap();
    a.shutting_down.store(true, Ordering::SeqCst);
    let Json(done) = approvals::approve(
        State(a),
        Path(id.into()),
        Json(
            serde_json::from_value(json!({
                "payload_hash":card["payload_hash"],
                "always":false
            }))
            .unwrap(),
        ),
    )
    .await
    .unwrap();
    assert_eq!(done["status"], "failed");
    assert_eq!(done["result"]["error"], denied);
}

#[tokio::test]
async fn widget_tools_follow_the_current_bot_permission() {
    let tools = definitions(false, false, None, false);
    assert!(tools
        .as_array()
        .unwrap()
        .iter()
        .all(|tool| { !widget_tool(tool["name"].as_str().unwrap()) }));
    let (a, run) = fixture(Access::Workspace, None);
    assert!(run("island_list".into(), json!({})).await.is_ok());
    a.db.lock()
        .unwrap()
        .execute(
            "INSERT INTO bot_metadata(bot_id,widgets_enabled) VALUES('b',0)",
            [],
        )
        .unwrap();
    // Reply cards need no widget permission, and this is where their format is written down.
    assert!(run("island_guide".into(), json!({})).await.is_ok());
    for name in [
        "island_list",
        "island_read",
        "island_save",
        "island_patch_data",
        "island_delete",
    ] {
        assert_eq!(
            run(name.into(), json!({})).await.unwrap_err(),
            "这个 Bot 未获准使用挂件"
        );
    }
    a.db.lock().unwrap().execute_batch(
        "UPDATE bot_metadata SET widgets_enabled=1 WHERE bot_id='b';
         INSERT INTO bots(id,name,provider,project) VALUES('parent','parent','codex','/tmp');
         INSERT INTO bot_metadata(bot_id,widgets_enabled) VALUES('parent',0);
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
             VALUES('source','parent','delegate','running','source');
         INSERT INTO delegations(task_id,parent_task,from_bot,hops) VALUES('t','source','parent',1);",
    ).unwrap();
    assert_eq!(
        run("island_list".into(), json!({})).await.unwrap_err(),
        "这个 Bot 未获准使用挂件"
    );
}

#[tokio::test]
async fn a_stopped_task_cannot_use_its_remaining_tool_lease() {
    let (a, run) = fixture(Access::Full, None);
    a.db.lock()
        .unwrap()
        .execute("UPDATE tasks SET status='stopped'", [])
        .unwrap();
    assert!(run(
        "routine_create".into(),
        json!({"name":"late","schedule":"0 9 * * *","prompt":"work"})
    )
    .await
    .is_err());
    assert_eq!(
        routines::list(&a.db.lock().unwrap(), "b").unwrap()["routines"],
        json!([])
    );
}
#[tokio::test]
async fn controlled_calls_record_outcomes_without_arguments_or_responses() {
    let (a, run) = fixture(Access::Workspace, Some(vec!["gmail".into()]));
    run("routine_list".into(), json!({"secret":"never-log-this"}))
        .await
        .unwrap();
    let pending = run("connector_request".into(), write()).await.unwrap();
    assert!(
        run("connector_tools".into(), json!({"connector":"forbidden"}))
            .await
            .is_err()
    );
    let c = a.db.lock().unwrap();
    let rows: Vec<String> = c
        .prepare("SELECT data FROM events WHERE kind='tool_result' ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let outcomes: Vec<Value> = rows
        .iter()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(outcomes.len(), 3);
    assert_eq!(outcomes[0]["status"], "succeeded");
    assert_eq!(outcomes[1]["status"], "pending_approval");
    assert_eq!(outcomes[1]["action_id"], pending["action_id"]);
    assert_eq!(outcomes[2]["status"], "denied");
    assert!(!rows.join("").contains("never-log-this"));
    assert!(!rows.join("").contains("messages/send"));
}
#[tokio::test]
async fn audit_storage_failure_refuses_unrecorded_work() {
    let (a, run) = fixture(Access::Full, None);
    a.db.lock().unwrap().execute_batch("CREATE TRIGGER fail_audit BEFORE INSERT ON events WHEN NEW.kind='tool_call' BEGIN SELECT RAISE(ABORT,'disk fixture'); END;").unwrap();
    assert!(run(
        "routine_create".into(),
        json!({"name":"unrecorded","schedule":"0 9 * * *","prompt":"work"})
    )
    .await
    .is_err());
    assert!(a.storage_failed.load(Ordering::SeqCst));
    assert_eq!(
        routines::list(&a.db.lock().unwrap(), "b").unwrap()["routines"],
        json!([])
    );
}
#[tokio::test]
async fn routines_are_managed_within_the_bot() {
    let (_a, run) = fixture(Access::ReadOnly, None);
    let made = run(
        "routine_create".into(),
        json!({"name":"晨报","schedule":"0 9 * * *","prompt":"看邮件"}),
    )
    .await
    .unwrap();
    assert!(run(
        "routine_create".into(),
        json!({"name":"坏的","schedule":"nope","prompt":"x"})
    )
    .await
    .is_err());
    assert_eq!(
        run("routine_list".into(), json!({})).await.unwrap()["routines"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    run("routine_delete".into(), json!({"id":made["id"]}))
        .await
        .unwrap();
    assert_eq!(
        run("routine_list".into(), json!({})).await.unwrap()["routines"],
        json!([])
    );
}
/// A cloud or NAS server's clock is seldom its owner's, and a Bot reads that clock.
#[tokio::test]
async fn a_bots_routine_is_in_its_owners_time_zone_or_the_one_it_names() {
    let (a, run) = fixture(Access::ReadOnly, None);
    let make = |fields: Value| {
        let mut arguments = json!({"name":"晨报","prompt":"看邮件"});
        arguments
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        run("routine_create".into(), arguments)
    };
    let hint = || async {
        let (tools, _) = crate::turn_tools(&a, "b", "t", Access::ReadOnly, None, false, true).await;
        let tools = tools.as_array().unwrap();
        let tool = tools.iter().find(|tool| tool["name"] == "routine_create");
        tool.unwrap()["inputSchema"]["properties"]["time_zone"]["description"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    // No app has told where its owner is: this machine's clock, as before.
    assert!(hint().await.contains("不填按本机时钟"));
    let made = make(json!({"schedule":"0 9 * * *"})).await.unwrap();
    assert_eq!(made["time_zone"], Value::Null);

    routines::see_zone(&a, &a.db.lock().unwrap(), "b", "", "America/Bogota").unwrap();
    assert!(hint().await.contains("America/Bogota"));
    let nine_is = |made: &Value| made["next_run_at"].as_i64().unwrap() % 86400 / 3600;
    let made = make(json!({"schedule":"0 9 * * *"})).await.unwrap();
    assert_eq!(made["time_zone"], "America/Bogota");
    assert_eq!(nine_is(&made), 14);
    let made = make(json!({"schedule":"0 9 * * *","time_zone":"Asia/Tokyo"}))
        .await
        .unwrap();
    assert_eq!(made["time_zone"], "Asia/Tokyo");
    assert_eq!(nine_is(&made), 0);
    // A list names each zone, so a routine made anew can stay in it.
    let listed = run("routine_list".into(), json!({})).await.unwrap();
    assert_eq!(listed["routines"][2]["time_zone"], "Asia/Tokyo");

    // What went wrong is told on the clock the Bot is asked to use.
    let past = make(json!({"at":"2001-01-01 09:00"})).await.unwrap_err();
    assert!(past.contains("in America/Bogota"), "{past}");
    let malformed = make(json!({"at":"9:00"})).await.unwrap_err();
    assert!(malformed.contains("America/Bogota"), "{malformed}");
    let unknown = json!({"schedule":"0 9 * * *","time_zone":"Mars/Olympus"});
    let unknown = make(unknown).await.unwrap_err();
    assert!(unknown.contains("IANA"), "{unknown}");
}
#[tokio::test]
async fn a_delegated_run_makes_no_routine_that_outgrows_the_bot_that_asked() {
    let ways = [
        json!({"name":"n","prompt":"p","at":"2099-01-01 09:00"}),
        json!({"name":"n","prompt":"p","schedule":"0 9 * * *"}),
        json!({"name":"n","prompt":"p","watch":"notes"}),
    ];
    // What the asking Bot may do less than the Bot it asked.
    for (level, less) in [
        ("read_only", ""),
        ("full", "UPDATE task_access SET connectors='[\"gmail\"]'"),
        (
            "full",
            "UPDATE bot_metadata SET computer_use=1 WHERE bot_id='b'",
        ),
        (
            "full",
            "INSERT INTO bot_github_repos(bot_id,repos) VALUES('root','[\"o/r\"]')",
        ),
        ("full", "INSERT INTO bot_approval_modes VALUES('b','never')"),
        (
            "full",
            "INSERT INTO connector_grants VALUES('b','gmail','send','m')",
        ),
        (
            "full",
            "INSERT INTO computer_grants VALUES('b','mac','app','App',NULL)",
        ),
        ("full", "DELETE FROM task_access"),
    ] {
        let (a, run) = fixture(Access::Full, None);
        a.db.lock()
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO bots(id,name,provider,project) VALUES('root','root','codex','/tmp');
                 INSERT INTO bot_metadata(bot_id,access) VALUES('b','full'),('root','{level}');
                 INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                     VALUES('source','root','p','completed','source');
                 INSERT INTO task_access(task_id,access,connectors,computer_use)
                     VALUES('source','{level}',NULL,0);
                 INSERT INTO delegations(task_id,parent_task,from_bot,hops)
                     VALUES('t','source','root',1);
                 {less}"
            ))
            .unwrap();
        for way in &ways {
            assert!(
                run("routine_create".into(), way.clone()).await.is_err(),
                "{level} {less} {way}"
            );
        }
        assert_eq!(
            run("routine_list".into(), json!({})).await.unwrap()["routines"],
            json!([])
        );
        // Handed out by the same Bot, the run is its own.
        a.db.lock()
            .unwrap()
            .execute("UPDATE tasks SET bot_id='b' WHERE id='source'", [])
            .unwrap();
        run("routine_create".into(), ways[1].clone()).await.unwrap();
    }
}

#[tokio::test]
async fn a_delegated_run_between_equal_bots_can_make_a_routine() {
    let (a, run) = fixture(Access::Full, None);
    a.db.lock()
        .unwrap()
        .execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES('root','root','codex','/tmp');
             INSERT INTO bot_metadata(bot_id,access) VALUES('b','full'),('root','full');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                 VALUES('source','root','p','completed','source');
             INSERT INTO task_access(task_id,access,connectors,computer_use)
                 VALUES('source','full',NULL,0);
             INSERT INTO delegations(task_id,parent_task,from_bot,hops)
                 VALUES('t','source','root',1);
             -- A yes for one hour, long over, is no wider limit.
             INSERT INTO computer_grants VALUES('b','mac','app','App',1);",
        )
        .unwrap();
    run(
        "routine_create".into(),
        json!({"name":"n","prompt":"p","schedule":"0 9 * * *"}),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_task_list_is_taken_whole_and_a_malformed_one_is_refused() {
    let (_a, tools) = fixture(Access::ReadOnly, None);
    let shown = tools(
        "task_plan".into(),
        json!({"steps":[{"text":"查","status":"completed"},{"text":"改","status":"in_progress"},{"text":"测","status":"pending"}]}),
    )
    .await
    .unwrap();
    assert_eq!(shown["status"], "shown");
    let many: Vec<Value> = (0..13)
        .map(|n| json!({"text":n.to_string(),"status":"pending"}))
        .collect();
    for bad in [
        json!({}),
        json!({"steps":[]}),
        json!({"steps":[{"text":" ","status":"pending"}]}),
        json!({"steps":[{"text":"查","status":"done"}]}),
        json!({ "steps": many }),
    ] {
        assert!(tools("task_plan".into(), bad).await.is_err());
    }
}
#[tokio::test]
async fn a_read_only_bot_can_ask_and_a_bad_question_is_refused() {
    let (a, tools) = fixture(Access::ReadOnly, None);
    let question = json!({"question":"看什么比赛","options":["NBA","英超"],"multiple":true});
    let asked = tools(
        "ask_user".into(),
        json!({"questions":[question, {"question":"关注谁"}]}),
    )
    .await
    .unwrap();
    assert_eq!(asked["status"], "asked");
    let actions = approvals::in_thread(&a, &a.db.lock().unwrap(), "b", "").unwrap();
    assert_eq!(actions[0]["connector"], "question");
    assert_eq!(actions[0]["request"]["body"]["questions"][0], question);
    assert_eq!(
        actions[0]["request"]["body"]["questions"][1]["options"],
        json!([])
    );
    for bad in [
        json!({}),
        json!({"questions":[]}),
        json!({"questions":[{"question":" "}]}),
        json!({"questions":[{"question":"密钥","secret":"weather key"}]}),
        json!({"questions":[{"question":"密钥","secret":"KEY"}, {"question":"还有"}]}),
        json!({"questions":[{"question":"ID","secret":"OPEN_KEY"}, {"question":"Key","secret":"open_key"}]}),
    ] {
        assert!(tools("ask_user".into(), bad).await.is_err());
    }
    let key = json!({"question":"天气服务的密钥","options":[],"multiple":false,"secret":"WEATHER_API_KEY"});
    let result = tools("ask_user".into(), json!({ "questions": [key] })).await;
    let after = approvals::in_thread(&a, &a.db.lock().unwrap(), "b", "").unwrap();
    assert_eq!(result.unwrap()["status"], "asked");
    assert_eq!(after[0]["request"]["body"]["questions"][0], key);

    let open_id = json!({"question":"Enter the account ID","options":[],"multiple":false,"secret":"EXAMPLE_OPEN_ID"});
    let open_key = json!({"question":"Enter the API key","options":[],"multiple":false,"secret":"EXAMPLE_OPEN_KEY"});
    let multi = tools(
        "ask_user".into(),
        json!({ "questions": [open_id.clone(), open_key.clone()] }),
    )
    .await
    .unwrap();
    assert_eq!(multi["status"], "asked");
    let latest = approvals::in_thread(&a, &a.db.lock().unwrap(), "b", "").unwrap();
    assert_eq!(
        latest
            .iter()
            .find(|row| row["id"] == multi["action_id"])
            .unwrap()["request"]["body"]["questions"],
        json!([open_id, open_key])
    );
}

#[tokio::test]
async fn ask_user_preserves_only_ordered_credential_field_names_in_one_card() {
    let (a, tools) = fixture(Access::ReadOnly, None);
    let question = json!({
        "question":"接入所需凭据", "secret":"SERVICE", "options":[], "multiple":false,
        "secret_fields":["openId", "appKey", "base_url", "productCode"]
    });
    let ask = |args| tools("ask_user".into(), args);
    let asked = ask(json!({"questions":[question]})).await.unwrap();
    assert_eq!(asked["status"], "asked");

    let too_many = (0..17).map(|i| format!("field{i}")).collect::<Vec<_>>();
    for names in [
        json!([]),
        json!(too_many),
        json!(["appKey", "APPKEY"]),
        json!(["appKey=fixture-value"]),
        json!([{"name":"appKey", "value":"fixture-value"}]),
        json!("fixture-value"),
    ] {
        let mut invalid = question.clone();
        invalid["secret_fields"] = names;
        let error = ask(json!({"questions":[invalid]})).await.unwrap_err();
        assert!(!error.contains("fixture-value"));
    }
    for (field, value) in [
        ("secret", Value::Null),
        ("options", json!(["option"])),
        ("multiple", json!(true)),
        ("command", json!("pwd")),
        ("values", json!({"appKey":"fixture-value"})),
    ] {
        let mut invalid = question.clone();
        invalid[field] = value;
        assert!(ask(json!({"questions":[invalid]})).await.is_err());
    }
    assert!(ask(json!({"questions":[question, {"question":"其他"}]}))
        .await
        .is_err());
    assert!(
        ask(json!({"questions":[question],"values":{"appKey":"fixture-value"}}))
            .await
            .is_err()
    );
    let cards = approvals::in_thread(&a, &a.db.lock().unwrap(), "b", "").unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["id"], asked["action_id"]);
    assert_eq!(cards[0]["status"], "pending");
    assert_eq!(cards[0]["request"]["body"]["questions"], json!([question]));
}

/// A Bot names a service in its own words. Only one that merely needs signing in gets a card; any
/// other answer says what to do instead, and never guesses at a similar name.
#[tokio::test]
async fn ask_user_offers_a_connection_only_where_signing_in_is_all_that_is_missing() {
    let (a, tools) = fixture(Access::Full, None);
    let ask = |service: &str| {
        tools(
            "ask_user".into(),
            json!({"questions":[{"question":"连上才能查","options":[],"connector":service}]}),
        )
    };
    for (said, id) in [("Notion", "notion"), ("谷歌日历", "calendar")] {
        let asked = ask(said).await.unwrap();
        let card = approvals::in_thread(&a, &a.db.lock().unwrap(), "b", "").unwrap();
        let card = card.iter().find(|c| c["id"] == asked["action_id"]).unwrap();
        assert_eq!(card["request"]["body"]["questions"][0]["connector"], id);
    }
    for (said, instead) in [
        ("Adjust", "secret"),
        ("Google Calendar", "calendar（Google 日历）"),
        ("谷歌云盘", "drive（Google 云端硬盘）"),
        ("邮件", "权限和连接"),
        ("mail", "权限和连接"),
    ] {
        let error = ask(said).await.unwrap_err();
        assert!(error.contains(instead), "{said}: {error}");
    }
    for (field, value) in [
        ("secret", json!("KEY")),
        ("command", json!("pwd")),
        ("options", json!(["好"])),
        ("multiple", json!(true)),
    ] {
        let mut mixed = json!({"question":"连上才能查","options":[],"connector":"notion"});
        mixed[field] = value;
        assert!(tools("ask_user".into(), json!({"questions":[mixed]}))
            .await
            .is_err());
    }
    let missing = tools("connector_list".into(), json!({"connector":"notion"}))
        .await
        .unwrap_err();
    assert!(missing.contains("还没有连接"), "{missing}");

    connect_notion(&a);
    let error = ask("notion").await.unwrap_err();
    assert!(error.contains("已经连接"), "{error}");
    let named = tools("connector_list".into(), json!({"connector":"Notion"}))
        .await
        .unwrap();
    assert_eq!(named["connectors"][0]["id"], "notion");
    // The owner picked this Bot's connectors, and signing in would not add one.
    let (_a, tools) = fixture(Access::Full, Some(vec!["github".into()]));
    let picked = json!({"questions":[{"question":"连上才能查","connector":"notion"}]});
    assert_eq!(
        tools("ask_user".into(), picked).await.unwrap_err(),
        "This bot has not been given that connector"
    );
}

/// A company's added services are named only to a run that may use them, here as in the list.
#[tokio::test]
async fn a_team_bot_is_not_told_of_an_added_service_it_was_not_given() {
    struct Team;
    impl crate::hooks::PolicyHooks for Team {
        fn caps(&self, _: &App) -> Option<std::sync::Arc<crate::hooks::Caps>> {
            Some(Default::default())
        }
    }
    impl crate::hooks::ServerHooks for Team {
        fn policy(&self) -> &dyn crate::hooks::PolicyHooks {
            self
        }
    }
    for shared in [false, true] {
        let (mut a, _) = fixture(Access::Full, None);
        let store = credentials::Store::memory();
        store
            .update("custom-0123456789ab", |entry| {
                entry.fields.insert("name".into(), "Harbor".into());
                entry
                    .fields
                    .insert("url".into(), "https://example.invalid/mcp".into());
            })
            .unwrap();
        a.connectors = Arc::new(connectors::Hub::new(store));
        if shared {
            a.hooks = Arc::new(Team);
            a.team_user = Some(crate::hooks::CENTRAL_WORKBENCH.into());
        }
        let tools = executor(a, "b".into(), "t".into(), Access::Full, None, true, None);
        for said in ["custom", "Harbor", "harbor service"] {
            let error = tools("connector_list".into(), json!({"connector":said}))
                .await
                .unwrap_err();
            let named = error.replace(&format!("「{said}」"), "").contains("Harbor");
            assert_eq!(named, !shared, "{said}: {error}");
        }
    }
}

/// A server the owner added can carry a built-in service's name; the one that works is meant.
#[tokio::test]
async fn a_name_two_services_share_means_the_connected_one() {
    let (mut a, _) = fixture(Access::Full, None);
    let store = credentials::Store::memory();
    store
        .update("custom-0123456789ab", |entry| {
            entry.fields.insert("name".into(), "Notion".into());
            entry
                .fields
                .insert("url".into(), "https://example.invalid/mcp".into());
            entry.fields.insert("access_token".into(), "fixture".into());
            entry.verified_at = Some("2026-12-25T00:00:00Z".into());
        })
        .unwrap();
    a.connectors = Arc::new(connectors::Hub::new(store));
    let list = || {
        let tools = executor(
            a.clone(),
            "b".into(),
            "t".into(),
            Access::Full,
            None,
            true,
            None,
        );
        tools("connector_list".into(), json!({"connector":"Notion"}))
    };
    let named = list().await.unwrap();
    assert_eq!(named["connectors"][0]["id"], "custom-0123456789ab");
    // With neither signed in it is the built-in one.
    a.connectors
        .store
        .update("custom-0123456789ab", |entry| entry.verified_at = None)
        .unwrap();
    let missing = list().await.unwrap_err();
    assert!(missing.contains("填 notion"), "{missing}");
}

fn connect_notion(a: &App) {
    let store = &a.connectors.store;
    store
        .update("notion", |entry| {
            entry.fields.insert("access_token".into(), "fixture".into());
            entry.verified_at = Some("2026-12-25T00:00:00Z".into());
        })
        .unwrap();
}

/// Connecting is the answer: the Bot goes on once, as the turn that asked, and nothing the owner
/// types in the meantime closes the card.
#[tokio::test]
async fn a_bot_goes_on_by_itself_once_its_service_is_connected() {
    let (a, tools) = fixture(Access::Full, None);
    let asked = tools(
        "ask_user".into(),
        json!({"questions":[{"question":"连上才能查","connector":"notion"}]}),
    )
    .await
    .unwrap();
    a.shutting_down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let status = || {
        let c = a.db.lock().unwrap();
        let cards = approvals::in_thread(&a, &c, "b", "").unwrap();
        let card = cards
            .iter()
            .find(|c| c["id"] == asked["action_id"])
            .unwrap();
        card["status"].as_str().unwrap().to_owned()
    };
    let told = || -> Vec<(String, bool)> {
        let c = a.db.lock().unwrap();
        let mut rows = c
            .prepare("SELECT t.prompt,json_extract(m.payload,'$.hidden') IS 1 FROM bot_messages m JOIN tasks t ON t.id=m.task_id")
            .unwrap();
        let rows = rows.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        rows.collect::<rusqlite::Result<_>>().unwrap()
    };
    assert!(matches!(
        approvals::answer_in_chat(&a.db.lock().unwrap(), "b", "", None).unwrap(),
        approvals::ChatQuestion::Ambiguous
    ));
    crate::connection_changed(&a);
    assert_eq!((status().as_str(), told().len()), ("pending", 0));

    connect_notion(&a);
    crate::connection_changed(&a);
    approvals::resume_connected(&a);
    assert_eq!(status(), "answered");
    let told = told();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        told[0].0.contains("已连接 Notion（notion）") && told[0].1,
        "{told:?}"
    );
}

/// Nobody spoke, so nothing that runs is cut short, and a turn asked only to plan still only plans.
#[tokio::test]
async fn a_connection_interrupts_nothing_and_keeps_plan_mode() {
    let (a, tools) = fixture(Access::Full, None);
    {
        let c = a.db.lock().unwrap();
        c.execute_batch(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,origin,continuation,continuation_reason)
             VALUES('m1','b','r1','t','{\"mode\":\"plan\"}','user','fresh','');",
        )
        .unwrap();
    }
    tools(
        "ask_user".into(),
        json!({"questions":[{"question":"连上才能查","connector":"notion"}]}),
    )
    .await
    .unwrap();
    a.shutting_down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    connect_notion(&a);
    crate::connection_changed(&a);
    let c = a.db.lock().unwrap();
    let running: String = c
        .query_row("SELECT status FROM tasks WHERE id='t'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(running, "running");
    let (status, mode): (String, String) = c
        .query_row(
            "SELECT t.status,json_extract(m.payload,'$.mode') FROM bot_messages m
             JOIN tasks t ON t.id=m.task_id WHERE m.id<>'m1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((status.as_str(), mode.as_str()), ("queued", "plan"));
}

#[tokio::test]
async fn ask_user_terminal_command_validates_and_normalizes() {
    let (a, tools) = fixture(Access::Full, None);
    let oversized = "a".repeat(4097);
    for bad in [
        json!({"questions":[{"question":"需要安装依赖","command":"   "}]}),
        json!({"questions":[{"question":"需要安装依赖","command":oversized}]}),
        json!({"questions":[{"question":"需要安装依赖","command":"sudo echo hi\rrm -rf /"}]}),
        json!({"questions":[{"question":"需要安装依赖","command":"sudo \x1b[31mhi\x1b[0m"}]}),
        json!({"questions":[{"question":"需要安装依赖","command":"sudo echo \u{202E}evil"}]}),
        json!({"questions":[{"question":"需要安装依赖","command":concat!("sudo echo sk-ant-", "api03-1234567890abcdefghijklmnopqrstuvwxyz1234567890")}]}),
        json!({"questions":[{"question":"需要安装依赖","cwd":"/tmp"}]}),
        json!({"questions":[{"question":"需要安装依赖","command":"sudo brew install jq","cwd":"relative/dir"}]}),
        json!({"questions":[{"question":"需要安装依赖","command":"sudo brew install jq","cwd":"/tmp\nrm -rf /"}]}),
        json!({"questions":[{"question":"需要安装依赖","command":"sudo brew install jq","secret":"KEY"}]}),
        json!({"questions":[{"question":"需要安装依赖","command":"sudo brew install jq"},{"question":"还有"}]}),
    ] {
        assert!(
            tools("ask_user".into(), bad.clone()).await.is_err(),
            "expected error for {bad}"
        );
    }
    let asked = tools(
        "ask_user".into(),
        json!({
            "questions": [{
                "question": "需要在本机终端执行 sudo 安装 ripgrep",
                "options": [],
                "command": "  sudo brew install ripgrep\n  rg --version  ",
                "cwd": "  /Users/demo/project  "
            }]
        }),
    )
    .await
    .unwrap();
    assert_eq!(asked["status"], "asked");
    let actions = approvals::in_thread(&a, &a.db.lock().unwrap(), "b", "").unwrap();
    assert_eq!(
        actions[0]["request"]["body"]["questions"][0],
        json!({
            "question": "需要在本机终端执行 sudo 安装 ripgrep",
            "options": [],
            "multiple": false,
            "command": "sudo brew install ripgrep\n  rg --version",
            "cwd": "/Users/demo/project"
        })
    );
}
#[tokio::test]
async fn islands_are_built_within_the_bot_even_when_read_only() {
    let (_a, run) = fixture(Access::ReadOnly, None);
    let made = run(
        "island_save".into(),
        json!({"name":"看板","code":"widget({ view: () => card({ title: '内容' }) })"}),
    )
    .await
    .unwrap();
    assert_eq!(made["preview"], "card · 内容");
    let broken = run(
        "island_save".into(),
        json!({"name":"看板","code":"widget({ view: ({ data }) => text(data.x.y) })"}),
    )
    .await
    .unwrap_err();
    assert!(broken.starts_with("widget.js:1 "), "{broken}");
    let id = json!({"id":made["id"]});
    assert_eq!(
        run("island_read".into(), id.clone()).await.unwrap()["code"],
        "widget({ view: () => card({ title: '内容' }) })"
    );
    assert_eq!(
        run("island_list".into(), json!({})).await.unwrap()["islands"][0]["id"],
        made["id"]
    );
    assert!(run("island_save".into(), json!({"name":"看板"}))
        .await
        .is_err());
    run("island_delete".into(), id.clone()).await.unwrap();
    assert!(run("island_read".into(), id).await.is_err());
}
#[tokio::test]
async fn delegated_widget_previews_skip_private_github_sources() {
    let (a, run) = fixture(Access::ReadOnly, None);
    a.db()
        .execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES('root','root','codex','/tmp');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
             VALUES('source','root','delegate','completed','source');
         INSERT INTO bot_github_repos(bot_id,repos) VALUES('root','[\"org/two\"]');
         INSERT INTO delegations(task_id,parent_task,from_bot,hops) VALUES('t','source','root',1);",
        )
        .unwrap();
    let saved = run(
        "island_save".into(),
        json!({
            "name": "看板",
            "code": "widget({ sources: { repo: { connector: 'github', get: '/repos/org/one' } }, view: ({ data }) => text(data.repo ? data.repo.name : 'Empty') })"
        }),
    ).await.unwrap();
    assert_eq!(saved["empty_in_try_out"], json!(["repo"]));
    assert!(saved.get("source_errors").is_none());
    assert_eq!(saved["preview"], "text · Empty");
}

#[tokio::test]
async fn a_widget_can_only_be_saved_with_the_apps_own_custom_connector() {
    let (mut configured, _) = fixture(Access::ReadOnly, None);
    let store = credentials::Store::memory();
    store
        .update("custom-0123456789ab", |entry| {
            entry.fields.insert("name".into(), "Fixture".into());
            entry
                .fields
                .insert("url".into(), "https://example.invalid/mcp".into());
        })
        .unwrap();
    configured.connectors = Arc::new(connectors::Hub::new(store));
    let run_configured = executor(
        configured,
        "b".into(),
        "t".into(),
        Access::ReadOnly,
        None,
        true,
        None,
    );

    let (_, run_unconfigured) = fixture(Access::ReadOnly, None);
    let widget = json!({
        "name": "看板",
        "code": "widget({ sources: { sample: { connector: 'custom-0123456789ab', get: '/sample' } }, view: () => text('Preview') })",
    });
    let error = run_unconfigured("island_save".into(), widget.clone())
        .await
        .unwrap_err();
    assert_eq!(
        error,
        "There is no connector custom-0123456789ab; connector_list names them"
    );
    let listed = run_unconfigured("island_list".into(), json!({}))
        .await
        .unwrap();
    assert_eq!(listed["islands"], json!([]));

    let saved = run_configured("island_save".into(), widget).await.unwrap();
    assert!(saved["id"].is_string());
    assert_eq!(saved["preview"], "text · Preview");
    assert_eq!(saved["empty_in_try_out"], json!(["sample"]));
}

#[test]
fn every_tool_declares_an_input_schema() {
    assert_eq!(
        definitions(false, false, None, true)
            .as_array()
            .unwrap()
            .len(),
        21
    );
    assert_eq!(
        definitions(false, true, None, true)
            .as_array()
            .unwrap()
            .len(),
        33
    );
    let tools = definitions(true, true, None, true);
    assert_eq!(tools.as_array().unwrap().len(), 48);
    assert!(tools
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["name"] != "room_invite"));
    let ask = tools
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "ask_user")
        .unwrap();
    let secret = ask
        .pointer("/inputSchema/properties/questions/items/properties/secret/description")
        .and_then(Value::as_str)
        .unwrap();
    // Windows bots may run PowerShell, which cannot `.` a shell file.
    assert_eq!(secret.contains("PowerShell"), cfg!(windows));
    for tool in tools.as_array().unwrap() {
        assert_eq!(tool["inputSchema"]["type"], "object");
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
    }
}

/// Exhaustive over every tool list a Bot can be given, and the cat's: `ask_user` confirms only
/// what no approval card asks about, a quiet routine is never pitched as fine to run often, and
/// the MCP instructions ask first only for what is done through `computer_` tools.
#[test]
fn tool_texts_never_confirm_twice_or_invite_frequent_checks() {
    const QUIET: &str = "/inputSchema/properties/quiet/description";
    let text = |tools: &Value, name: &str, pointer: &str| {
        let tools = tools.as_array().unwrap();
        let tool = tools.iter().find(|tool| tool["name"] == name)?;
        tool.pointer(pointer)?.as_str().map(str::to_owned)
    };
    let mut lists = vec![(cat_definitions(), false)];
    for shape in 0..16 {
        let on = |bit: u32| shape & (1 << bit) != 0;
        lists.push((definitions(on(0), on(1), on(2).then(Vec::new), on(3)), true));
    }
    for (tools, routines) in &lists {
        let ask = text(tools, "ask_user", "/description").unwrap();
        assert!(!ask.contains("要发送、发布、删除或付款之前"), "{ask}");
        if *routines {
            assert!(ask.contains("没有批准卡片"), "{ask}");
            assert!(ask.contains("不要先用它再问一遍"), "{ask}");
            assert_eq!(
                text(
                    tools,
                    "ask_user",
                    "/inputSchema/properties/questions/items/properties/secret_fields/items/type"
                )
                .as_deref(),
                Some("string")
            );
        } else {
            for omitted in ["secret", "secret_fields", "command", "cwd", "connector"] {
                let ptr = format!("/inputSchema/properties/questions/items/properties/{omitted}");
                assert!(
                    tools
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|t| t["name"] == "ask_user")
                        .unwrap()
                        .pointer(&ptr)
                        .is_none(),
                    "cat ask_user must omit {omitted}"
                );
            }
        }
        let quiet = text(tools, "routine_create", QUIET);
        assert_eq!(quiet.is_some(), *routines);
        let quiet = quiet.unwrap_or_default();
        assert!(!quiet.contains("频繁"), "{quiet}");
    }
    let ask_first: Vec<&str> = crate::mcp::INSTRUCTIONS
        .split(['。', '；'])
        .filter(|clause| clause.contains("先问用户"))
        .collect();
    assert!(!ask_first.is_empty(), "{}", crate::mcp::INSTRUCTIONS);
    for clause in ask_first {
        assert!(clause.contains("computer_"), "{clause}");
    }
}

#[tokio::test]
async fn a_save_draws_every_state_and_presses_every_control_first() {
    let (_a, run) = fixture(Access::ReadOnly, None);
    // Loopback address is refused immediately in the try-out without external DNS/network.
    let source = "sources: { x: { get: 'https://127.0.0.1:9/v' } }";
    for (code, want) in [
        (
            format!("widget({{ {source}, view: ({{ data }}) => text(data.x.length) }})"),
            "The view fails before the sources answer",
        ),
        (
            format!("widget({{ {source}, view: ({{ data, errors }}) => errors.x ? text(errors.x.y.z) : empty('读取中') }})"),
            "The view fails when a source fails",
        ),
        (
            "widget({ view: () => button('签到', () => nope()) })".into(),
            "pressing button \"签到\" failed",
        ),
    ] {
        let e = run("island_save".into(), json!({"name":"看板","code":code}))
            .await
            .unwrap_err();
        assert!(e.contains(want), "{e}");
    }
    assert!(
        run("island_list".into(), json!({})).await.unwrap()["islands"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    // The guide returned by `island_guide` passes the same try-out, while `island_save` stays compact.
    let save_desc = definitions(false, false, None, true)
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "island_save")
        .unwrap()["description"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        save_desc.len() < 1024,
        "island_save description should stay under 1 KB, got {} bytes",
        save_desc.len()
    );
    let guide = run("island_guide".into(), json!({})).await.unwrap()["guide"]
        .as_str()
        .unwrap()
        .to_owned();
    for expected in [
        "fold",
        "lined",
        "notes",
        "clock",
        "volume",
        "bot_id",
        "island_id",
        "island_patch_data",
    ] {
        assert!(guide.contains(expected), "guide missing {expected}");
    }
    let marker = "示例：\n";
    let start = guide.find(marker).unwrap() + marker.len();
    let end = start + guide[start..].find("});").unwrap() + 3;
    let saved = run(
        "island_save".into(),
        json!({"name":"账单","code":&guide[start..end]}),
    )
    .await
    .unwrap();
    assert!(
        saved["preview"].as_str().unwrap().contains("读不到账单"),
        "{saved}"
    );
    let board_saved = run(
        "island_save".into(),
        json!({
            "name": "棋盘",
            "code": "let at = [0, 0]; widget({ view: () => board({ rows: 3, cols: 3, grid: 'squares', pieces: [{ at, tone: 'dark', label: 'X' }], press: p => { at = p; } }) });"
        }),
    )
    .await
    .unwrap();
    assert!(
        board_saved["preview"].as_str().unwrap().contains("draw"),
        "{board_saved}"
    );

    // `island_patch_data` updates kept data without rewriting JS or changing version.
    let patched = run(
        "island_patch_data".into(),
        json!({"id": saved["id"], "patch": {"score": 10}}),
    )
    .await
    .unwrap();
    assert_eq!(patched["ok"], true);
    assert_eq!(patched["id"], saved["id"]);
    assert_eq!(patched["data_version"].as_str().unwrap().len(), 16);
    assert_eq!(
        run("island_read".into(), json!({"id": saved["id"]}))
            .await
            .unwrap()["data"],
        json!({"score": 10})
    );
}

#[tokio::test]
async fn island_read_enforces_widget_context_mention_and_bot_isolation() {
    let (a, run) = fixture(Access::ReadOnly, None);
    let (mentioned_id, unmentioned_id) = {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('other','Other','codex','/tmp')",
            [],
        )
        .unwrap();
        let w1 = islands::save(
            &a,
            &c,
            "other",
            None,
            "公开看板",
            "widget({ view: () => empty('one') })",
        )
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let w2 = islands::save(
            &a,
            &c,
            "other",
            None,
            "私密看板",
            "widget({ view: () => empty('two') })",
        )
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        (w1, w2)
    };
    // Without widget_context mentioning w1 on task 't', cross-bot island_read is rejected.
    assert!(run("island_read".into(), json!({"id": mentioned_id}))
        .await
        .is_err());

    // Record validated widget_context mentioning only w1 for task 't'.
    a.db.lock()
        .unwrap()
        .execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin)
             VALUES('m1','b','r1','t',?1,'new','first','user')",
            [json!({"widget_context":[{"id": mentioned_id}]}).to_string()],
        )
        .unwrap();

    // Mentioned personal-to-personal cross-bot read succeeds; unmentioned UUID stays blocked.
    let cross = run("island_read".into(), json!({"id": mentioned_id}))
        .await
        .unwrap();
    assert_eq!(cross["owner_bot_id"], "other");
    assert_eq!(cross["owned_by_self"], false);
    assert!(run("island_read".into(), json!({"id": unmentioned_id}))
        .await
        .is_err());

    // Marking target owner as a special bot blocks cross-bot read even with the mention.
    {
        let c = a.db.lock().unwrap();
        crate::settings::set(&c, "cat_bot", "other").unwrap();
    }
    assert!(run("island_read".into(), json!({"id": mentioned_id}))
        .await
        .is_err());
}

#[test]
fn what_was_read_follows_a_move() {
    let mut read: std::collections::HashMap<String, String> = [
        ("mine/a/x.md", "1"),
        ("mine/a/b/y.md", "2"),
        ("mine/ab.md", "3"),
        ("company/a/x.md", "4"),
    ]
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .into();
    reread(&mut read, "mine/a", "mine/归档/a 2");
    reread(&mut read, "company/a/x.md", "company/a/z.md");
    let mut keys: Vec<&str> = read.keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "company/a/z.md",
            "mine/ab.md",
            "mine/归档/a 2/b/y.md",
            "mine/归档/a 2/x.md"
        ]
    );
    assert_eq!(read["mine/归档/a 2/b/y.md"], "2");
}

#[tokio::test]
async fn github_requests_stay_inside_every_lineage_bot_s_chosen_repositories() {
    let (a, _) = fixture(Access::Workspace, None);
    let get = |path: &str| ConnectorRequest {
        connector: "github".into(),
        method: "GET".into(),
        path: path.into(),
        query: Default::default(),
        body: None,
    };
    let open = |a: &App, path: &str| repos_open(&a.db.lock().unwrap(), "t", &get(path));
    assert!(
        open(&a, "/search/code").is_ok(),
        "no choice is every repository"
    );

    let patch = |bot: &str, repos: Value| {
        bot_config::patch(
            State(a.clone()),
            Path(bot.into()),
            Json(json!({"github_repos": repos})),
        )
    };
    assert!(patch("b", json!(["org/../x"])).await.is_err());
    let many: Vec<String> = (0..1001).map(|i| format!("org/r{i}")).collect();
    assert!(patch("b", json!(many)).await.is_err());
    assert!(patch("b", json!(many[..1000])).await.is_ok());
    let Json(bot) = patch("b", json!(["Org/One", "org/one", "org/two"]))
        .await
        .unwrap();
    assert_eq!(bot["github_repos"], json!(["Org/One", "org/two"]));
    assert!(open(&a, "/repos/org/one/pulls").is_ok());
    assert!(open(&a, "/repos/ORG/TWO").is_ok());
    for refused in [
        "/repos/org/three/pulls",
        "/repos/org",
        "/search/code",
        "/graphql",
        "/user/repos",
    ] {
        assert!(open(&a, refused).is_err(), "{refused}");
    }
    let mail = ConnectorRequest {
        connector: "gmail".into(),
        ..get("/anything")
    };
    assert!(repos_open(&a.db.lock().unwrap(), "t", &mail).is_ok());

    // A Bot that handed the work over narrows it further.
    a.db.lock()
        .unwrap()
        .execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES('root','root','codex','/tmp');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                 VALUES('source','root','delegate','completed','source');
             INSERT INTO delegations(task_id,parent_task,from_bot,hops) VALUES('t','source','root',1);",
        )
        .unwrap();
    let _ = patch("root", json!(["org/two"])).await.unwrap();
    assert!(open(&a, "/repos/org/one/pulls").is_err());
    assert!(open(&a, "/repos/org/two/pulls").is_ok());

    let Json(bot) = patch("b", Value::Null).await.unwrap();
    assert_eq!(bot["github_repos"], Value::Null);
    assert!(
        open(&a, "/repos/org/one/pulls").is_err(),
        "the delegating Bot still narrows it"
    );
    let _ = patch("root", json!([])).await.unwrap();
    assert!(open(&a, "/repos/org/two/pulls")
        .unwrap_err()
        .contains("没有可用的 GitHub 仓库"));
}
#[tokio::test]
async fn a_file_goes_into_a_request_byte_for_byte_without_the_model_copying_it() {
    use base64::Engine;
    let (a, run) = fixture(Access::Workspace, None);
    let d = tempfile::tempdir().unwrap();
    a.db.lock()
        .unwrap()
        .execute("UPDATE bots SET project=?1", [d.path().to_str().unwrap()])
        .unwrap();
    let picture: Vec<u8> = (0..=255u8).cycle().take(9080).collect();
    std::fs::create_dir(d.path().join("assets")).unwrap();
    std::fs::write(d.path().join("assets/badge.png"), &picture).unwrap();
    let upload = |files: Value| {
        json!({"connector":"gmail","method":"POST","path":"/users/me/messages/send",
            "body":{"message":{"subject":"badge"}},"files":files})
    };
    let reply = run(
        "connector_request".into(),
        upload(json!({"/message/raw":"assets/badge.png"})),
    )
    .await
    .unwrap();
    assert_eq!(reply["status"], "pending_approval");
    let stored: String =
        a.db.lock()
            .unwrap()
            .query_row("SELECT request FROM connector_actions", [], |r| r.get(0))
            .unwrap();
    let stored: Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(stored["body"]["message"]["subject"], "badge");
    let sent = base64::engine::general_purpose::STANDARD
        .decode(stored["body"]["message"]["raw"].as_str().unwrap())
        .unwrap();
    assert_eq!(sent, picture);
    assert!(stored.get("files").is_none());
    // API projections show filename, size and sha256 instead of raw base64.
    let waiting = approvals::waiting_actions(&a, &a.db.lock().unwrap()).unwrap();
    assert_eq!(waiting.len(), 1);
    let shown = waiting[0]["request"]["body"]["message"]["raw"]
        .as_str()
        .unwrap();
    assert!(shown.starts_with("badge.png (8.9 KB, sha256:"), "{shown}");
    assert!(shown.len() < 80, "waiting list must not ship raw base64");
    assert_eq!(waiting[0]["attached_files"], json!(["/body/message/raw"]));
    // Only the Bot's own files, at a place in the body.
    for files in [
        json!({"/raw":"../secret"}),
        json!({"raw":"assets/badge.png"}),
        json!({"/raw":"missing.png"}),
    ] {
        assert!(run("connector_request".into(), upload(files))
            .await
            .is_err());
    }
}
#[cfg(unix)]
#[tokio::test]
async fn a_downloaded_file_is_saved_whole_inside_the_folder_and_never_read_as_text() {
    use axum::{routing::get, Router};
    let (a, run) = fixture(Access::Workspace, None);
    let d = tempfile::tempdir().unwrap();
    let project = d.path().join("project");
    std::fs::create_dir(&project).unwrap();
    a.db.lock()
        .unwrap()
        .execute("UPDATE bots SET project=?1", [project.to_str().unwrap()])
        .unwrap();
    a.connectors
        .store
        .update("google", |entry| {
            entry.fields.insert("access_token".into(), "fixture".into());
            entry.fields.insert("expires_at".into(), "0".into());
        })
        .unwrap();
    let pdf: Vec<u8> = b"%PDF-1.7\n"
        .iter()
        .copied()
        .chain((0..=255u8).cycle().take(70_000))
        .collect();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    a.connectors
        .oauth_test_base(format!("http://{}", listener.local_addr().unwrap()));
    let body = pdf.clone();
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let held = {
        let (started, release) = (started.clone(), release.clone());
        move || async move {
            started.notify_one();
            release.notified().await;
            b"sample report"
        }
    };
    let upstream = Router::new()
        .route(
            "/files/f",
            get(move || async move { ([("content-type", "application/pdf")], body) }),
        )
        .route("/files/held", get(held));
    tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let request = |method: &str, save_to: &str| {
        let mut request = json!({"connector":"drive","method":method,"path":"/files/f"});
        if !save_to.is_empty() {
            request["save_to"] = save_to.into();
        }
        request
    };
    // Without save_to the Bot hears what came, not the bytes decoded as text.
    let reply = run("connector_request".into(), request("GET", ""))
        .await
        .unwrap();
    let note = reply["data"].as_str().unwrap();
    assert!(
        note.contains("application/pdf") && note.contains("save_to"),
        "{note}"
    );
    // With it the bytes land whole, in folders made on the way.
    let reply = run("connector_request".into(), request("GET", "下载/报告.pdf"))
        .await
        .unwrap();
    assert_eq!(reply["bytes"], pdf.len());
    assert_eq!(reply["content_type"], "application/pdf");
    assert!(reply["saved"].as_str().unwrap().ends_with("下载/报告.pdf"));
    assert_eq!(std::fs::read(project.join("下载/报告.pdf")).unwrap(), pdf);
    // A link already at the name is replaced, never written through.
    std::fs::write(d.path().join("outside.pdf"), "kept").unwrap();
    std::os::unix::fs::symlink(d.path().join("outside.pdf"), project.join("link.pdf")).unwrap();
    run("connector_request".into(), request("GET", "link.pdf"))
        .await
        .unwrap();
    assert_eq!(std::fs::read(project.join("link.pdf")).unwrap(), pdf);
    assert_eq!(
        std::fs::read(d.path().join("outside.pdf")).unwrap(),
        b"kept"
    );
    // Nothing out of the folder, through a linked folder, or on a write.
    std::os::unix::fs::symlink(d.path(), project.join("out")).unwrap();
    for (method, path) in [
        ("GET", "../escape.pdf"),
        ("GET", "out/escape.pdf"),
        ("GET", d.path().join("escape.pdf").to_str().unwrap()),
        ("POST", "escape.pdf"),
    ] {
        assert!(run("connector_request".into(), request(method, path))
            .await
            .is_err());
    }
    assert!(!d.path().join("escape.pdf").exists());
    assert!(!project.join("escape.pdf").exists());
    // Managed storage is off-limits even on a case-insensitive volume.
    for path in [".genmubot/secrets.env", ".GENMUBOT/secrets.env"] {
        assert!(run("connector_request".into(), request("GET", path))
            .await
            .unwrap_err()
            .contains(".genmubot is managed"));
    }
    std::fs::write(project.join("keep.txt"), b"original").unwrap();
    std::os::unix::fs::symlink(project.join("keep.txt"), project.join("alias.pdf")).unwrap();
    run(
        "connector_request".into(),
        request("GET", project.join("alias.pdf").to_str().unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(project.join("keep.txt")).unwrap(),
        b"original"
    );
    assert_eq!(std::fs::read(project.join("alias.pdf")).unwrap(), pdf);

    let pending = tokio::spawn(run(
        "connector_request".into(),
        json!({"connector":"drive","method":"GET","path":"/files/held","save_to":"stopped.pdf"}),
    ));
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    a.db()
        .execute("UPDATE tasks SET status='stopped' WHERE id='t'", [])
        .unwrap();
    release.notify_one();
    assert_eq!(
        pending.await.unwrap().unwrap_err(),
        "This task is no longer running"
    );
    assert!(!project.join("stopped.pdf").exists());
}

/// git for a test's own repositories, as a person runs it, without their settings.
fn person_git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// GitHub's REST for org/app: the repository, whose default branch is main, and a PR it opens.
/// It hangs up over one from `lost`, and the sign-in is renewed over one from `renewed`.
async fn github_api(a: &App) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    a.connectors
        .oauth_test_base(format!("http://{}", listener.local_addr().unwrap()));
    let store = a.connectors.store.clone();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 8192];
            let n = stream.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..n]);
            if request.contains(r#""head":"lost""#) {
                continue;
            }
            if request.contains(r#""head":"renewed""#) {
                let renewed = |e: &mut crate::credentials::Entry| {
                    e.fields.insert("access_token".into(), "renewed".into());
                };
                store.update("github", renewed).unwrap();
            }
            let (status, body) = if request.starts_with("POST /repos/org/app/pulls ") {
                (
                    "201 Created",
                    r#"{"html_url":"https://github.com/org/app/pull/7","number":7}"#,
                )
            } else {
                (
                    "200 OK",
                    r#"{"id":123,"full_name":"org/app","default_branch":"main"}"#,
                )
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
        }
    });
}

#[tokio::test]
async fn a_bot_clones_and_pushes_with_git_without_the_token_or_its_own_hooks() {
    const TOKEN: &str = "ghs_never_shown";
    let (a, run) = fixture(Access::Workspace, None);
    let d = tempfile::tempdir().unwrap();
    let (remotes, project, seed) = (
        d.path().join("remotes"),
        d.path().join("project"),
        d.path().join("seed"),
    );
    for dir in [remotes.join("org"), project.clone(), seed.clone()] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let origin = remotes.join("org/app.git");
    let elsewhere = remotes.join("org/else.git");
    for bare in [&origin, &elsewhere] {
        person_git(d.path(), &["init", "-q", "--bare", bare.to_str().unwrap()]);
    }
    person_git(&seed, &["init", "-q", "-b", "main"]);
    std::fs::write(seed.join("README.md"), "app\n").unwrap();
    std::fs::write(seed.join("notes.md"), "old\n").unwrap();
    person_git(&seed, &["add", "."]);
    person_git(&seed, &["commit", "-qm", "old"]);
    std::fs::write(seed.join("notes.md"), "base\n").unwrap();
    person_git(&seed, &["add", "notes.md"]);
    person_git(&seed, &["commit", "-qm", "start"]);
    person_git(&seed, &["push", "-q", origin.to_str().unwrap(), "main"]);
    a.db.lock()
        .unwrap()
        .execute_batch(&format!(
            "UPDATE bots SET project='{}' WHERE id='b';
             INSERT INTO task_access(task_id,access,connectors,computer_use) VALUES('t','workspace',NULL,0);",
            project.display()
        ))
        .unwrap();
    *a.connectors.test_git.lock().unwrap() = Some(remotes.display().to_string());
    a.connectors
        .store
        .update("github", |e| {
            e.fields.insert("access_token".into(), TOKEN.into());
            e.fields.insert("expires_at".into(), "0".into());
        })
        .unwrap();
    github_api(&a).await;

    let cloned = run("github_clone".into(), json!({"repo":"org/app"}))
        .await
        .unwrap();
    assert!(!cloned.to_string().contains(TOKEN));
    let path = cloned["path"].as_str().unwrap().to_owned();
    let folder = PathBuf::from(&path);
    // Git ignores --depth for a local path. Match the shallow clone from GitHub.
    let shallow = folder.join(".git/shallow");
    let boundary = format!("{}\n", cloned["commit"].as_str().unwrap());
    std::fs::write(&shallow, &boundary).unwrap();
    let config = std::fs::read_to_string(folder.join(".git/config")).unwrap();
    assert!(
        !config.contains(TOKEN) && !config.to_lowercase().contains("extraheader"),
        "{config}"
    );
    assert!(run("github_clone".into(), json!({"repo":"org/app"}))
        .await
        .unwrap_err()
        .contains("已经有了"));

    // The Bot commits on a branch, points its clone elsewhere, and plants what would run here.
    let ran = d.path().join("ran");
    person_git(&folder, &["checkout", "-q", "-b", "feat"]);
    std::fs::write(folder.join("notes.md"), "notes\n").unwrap();
    person_git(&folder, &["add", "."]);
    person_git(&folder, &["commit", "-qm", "feat: add notes"]);
    person_git(
        &folder,
        &["remote", "set-url", "origin", elsewhere.to_str().unwrap()],
    );
    let touch = format!("#!/bin/sh\ntouch '{}'\n", ran.display());
    for hook in [
        "pre-push",
        "post-checkout",
        "reference-transaction",
        "pre-receive",
    ] {
        let file = folder.join(".git/hooks").join(hook);
        std::fs::write(&file, &touch).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }
    person_git(
        &folder,
        &[
            "config",
            "core.fsmonitor",
            &format!("touch '{}'", ran.display()),
        ],
    );

    let push = |branch: &str, path: &str| {
        run(
            "github_push".into(),
            json!({"path":path,"branch":branch,"title":"Add notes"}),
        )
    };
    assert!(push("main", &path).await.unwrap_err().contains("默认分支"));
    assert!(push("MAIN", &path).await.unwrap_err().contains("默认分支"));
    let unrecorded = project.join("mine");
    std::fs::create_dir(&unrecorded).unwrap();
    person_git(&unrecorded, &["init", "-q"]);
    assert!(push("feat", unrecorded.to_str().unwrap())
        .await
        .unwrap_err()
        .contains("github_clone"));
    // Only the dedicated tool can submit the exact push.
    assert!(run(
        "connector_request".into(),
        json!({"connector":"github","method":"PUSH","path":"/repos/org/app/git/refs/heads/feat",
               "body":{"repo":"org/app","branch":"feat","folder":path,"commit":"0"}})
    )
    .await
    .is_err());
    a.db.lock()
        .unwrap()
        .execute(
            "INSERT INTO bot_github_repos(bot_id,repos) VALUES('b','[\"org/else\"]')",
            [],
        )
        .unwrap();
    assert!(push("feat", &path)
        .await
        .unwrap_err()
        .contains("不在 GitHub 授权范围内"));
    a.db.lock()
        .unwrap()
        .execute("DELETE FROM bot_github_repos", [])
        .unwrap();

    let pending = push("feat", "app").await.unwrap();
    assert_eq!(pending["status"], "pending_approval");
    let id = pending["action_id"].as_str().unwrap();
    let card_for = |id: &str| {
        approvals::in_thread(&a, &a.db.lock().unwrap(), "b", "")
            .unwrap()
            .into_iter()
            .find(|card| card["id"] == id)
            .unwrap()
    };
    let card = card_for(id);
    let body = &card["request"]["body"];
    assert_eq!(body["repo"], "org/app");
    assert_eq!(body["branch"], "feat");
    assert!(body["commits"][0]
        .as_str()
        .unwrap()
        .ends_with(" feat: add notes"));
    assert_eq!(body["commits"].as_array().unwrap().len(), 1);
    // The card names who the push publishes: author and committer are one person here.
    assert_eq!(body["authors"], json!(["t <t@example.com>"]));
    assert_eq!(body["files"], json!(["notes.md +1 -1"]));
    assert!(body["changes"].as_str().unwrap().contains("1 file changed"));
    assert_eq!(body["pull_request"]["title"], "Add notes");

    assert!(body.get("base").is_none());
    let task = card["task_id"].as_str().unwrap();
    let mut request: ConnectorRequest = serde_json::from_value(card["request"].clone()).unwrap();
    // Older approvals had no pinned base. They cannot establish which range to check.
    let legacy = git::push(&a, task, &request, || Ok(())).await;
    assert!(legacy.unwrap_err().contains("original base"));
    let base: String = a
        .db()
        .query_row(
            "SELECT json_extract(request,'$.body.base') FROM connector_actions WHERE id=?1",
            [id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(cloned["commit"], base);
    request.body.as_mut().unwrap()["base"] = base.into();
    let denied = git::push(&a, task, &request, || {
        Err("fixture permission changed".into())
    })
    .await;
    assert_eq!(denied.unwrap_err(), "fixture permission changed");
    assert!(person_git(&origin, &["branch", "--list", "feat"]).is_empty());

    let edit = |args: &[&str]| {
        let mut command = vec![
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
        ];
        command.extend_from_slice(args);
        person_git(&folder, &command)
    };
    // A later commit on the same branch must neither ship nor invalidate this approval.
    edit(&[
        "commit",
        "--allow-empty",
        "--author=Later <later@example.test>",
        "-m",
        "later",
    ]);
    // The remote may advance after cloning, including for a shallow clone.
    person_git(&seed, &["commit", "--allow-empty", "-qm", "upstream"]);
    person_git(&seed, &["push", "-q", origin.to_str().unwrap(), "main"]);
    let Json(done) = approvals::approve(
        State(a.clone()),
        Path(id.into()),
        Json(serde_json::from_value(json!({"payload_hash":card["payload_hash"]})).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(done["status"], "executed", "{done}");
    assert!(!done.to_string().contains(TOKEN));
    assert_eq!(done["result"]["pushed"]["branch"], "feat");
    assert_eq!(
        person_git(&origin, &["rev-parse", "refs/heads/feat"]),
        body["commit"].as_str().unwrap()
    );
    assert!(person_git(&elsewhere, &["branch", "--list"]).is_empty());
    assert!(
        !ran.exists(),
        "the Bot's hook or fsmonitor ran on the server"
    );

    // Restoring the clone's boundary would now expose the omitted author under the same tip.
    edit(&["checkout", "-qb", "history"]);
    edit(&["commit", "--allow-empty", "-qm", "tip"]);
    let tip = edit(&["rev-parse", "HEAD"]);
    std::fs::write(&shallow, format!("{tip}\n")).unwrap();
    let pending = push("history", "app").await.unwrap();
    let history = card_for(pending["action_id"].as_str().unwrap());
    assert_eq!(history["request"]["body"]["commit"], tip);
    assert_eq!(
        history["request"]["body"]["authors"],
        json!(["t <t@example.com>"])
    );
    std::fs::write(&shallow, &boundary).unwrap();
    let Json(blocked) = approvals::approve(
        State(a.clone()),
        Path(history["id"].as_str().unwrap().into()),
        Json(serde_json::from_value(json!({"payload_hash":history["payload_hash"]})).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(blocked["status"], "failed", "{blocked}");
    assert!(blocked["result"]["error"]
        .as_str()
        .unwrap()
        .contains("different identities"));
    assert!(person_git(&origin, &["branch", "--list", "history"]).is_empty());

    for branch in ["lost", "renewed", "automatic"] {
        edit(&["branch", branch, body["commit"].as_str().unwrap()]);
    }
    // GitHub may have opened the PR though its answer never came, or came for another sign-in.
    for branch in ["lost", "renewed"] {
        let pending = push(branch, "app").await.unwrap();
        let id = pending["action_id"].as_str().unwrap();
        let hash: String = a
            .db()
            .query_row(
                "SELECT payload_hash FROM connector_actions WHERE id=?1",
                [id],
                |row| row.get(0),
            )
            .unwrap();
        let Json(done) = approvals::approve(
            State(a.clone()),
            Path(id.into()),
            Json(serde_json::from_value(json!({"payload_hash":hash})).unwrap()),
        )
        .await
        .unwrap();
        assert_eq!(done["status"], "unknown", "{done}");
        assert_eq!(done["result"]["pushed"]["branch"], branch);
    }

    approvals::set_mode(&a.db(), "b", "never").unwrap();
    let submitted = push("automatic", "app").await.unwrap();
    assert_eq!(submitted["status"], "approved");
    let automatic = submitted["action_id"].as_str().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        loop {
            let status: String = a
                .db()
                .query_row(
                    "SELECT status FROM connector_actions WHERE id=?1",
                    [automatic],
                    |row| row.get(0),
                )
                .unwrap();
            if status != "approved" {
                assert_eq!(status, "executed");
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        person_git(&origin, &["rev-parse", "refs/heads/automatic"]),
        body["commit"].as_str().unwrap()
    );
    assert!(approvals::in_thread(&a, &a.db(), "b", "")
        .unwrap()
        .iter()
        .all(|action| action["id"] != automatic));
    assert_eq!(
        push("automatic", "app").await.unwrap()["action_id"],
        automatic
    );

    std::fs::remove_file(&shallow).unwrap();
    let base = cloned["commit"].as_str().unwrap();
    let approved = body["commit"].as_str().unwrap();
    // Neither the approved ID nor the remote tip can be shadowed by a local branch.
    let upstream = person_git(&seed, &["rev-parse", "main"]);
    let selected = format!("{approved}^{{commit}}");
    for id in [approved, &upstream] {
        edit(&["update-ref", &format!("refs/heads/{id}"), "HEAD"]);
    }
    // When updating the source branch itself, its pinned tip must still fast-forward.
    edit(&["update-ref", "-d", "refs/remotes/origin/main"]);
    for branch in ["continued", "diverged", "removed"] {
        let tip = if branch == "diverged" { "main" } else { base };
        let reference = format!("refs/heads/{branch}");
        let tracking = format!("refs/remotes/origin/{branch}");
        edit(&["branch", branch, &selected]);
        edit(&["update-ref", &tracking, base]);
        person_git(&origin, &["update-ref", &reference, tip]);
        request.body.as_mut().unwrap()["branch"] = branch.into();
        let checked = std::cell::Cell::new(false);
        let result = git::push(&a, task, &request, || {
            if branch == "removed" && checked.replace(true) {
                person_git(&origin, &["update-ref", "-d", &reference, base]);
            }
            Ok(())
        })
        .await;
        match branch {
            "continued" => {
                result.unwrap();
                assert_eq!(person_git(&origin, &["rev-parse", &reference]), approved);
            }
            "diverged" => {
                assert!(result.unwrap_err().contains("diverged"));
                assert_eq!(
                    person_git(&origin, &["rev-parse", &reference]),
                    person_git(&seed, &["rev-parse", "main"])
                );
            }
            _ => {
                assert!(result.is_err());
                assert!(person_git(&origin, &["branch", "--list", branch]).is_empty());
            }
        }
        edit(&["update-ref", "-d", &tracking]);
    }

    // Inspect the receiving side *before* it decides whether to accept a branch. A
    // rejected shallow update can still have sent the clone's old file contents.
    edit(&["branch", "whole", &selected]);
    request.body.as_mut().unwrap()["branch"] = "whole".into();
    let blob = edit(&["rev-parse", &format!("{base}:notes.md")]);
    let watch = || {
        let hook = origin.join("hooks/pre-receive");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(
            &hook,
            format!("#!/bin/sh\ngit cat-file -e {blob} && echo seen > seen\nexit 0\n"),
        )
        .unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    };
    watch();
    git::push(&a, task, &request, || Ok(())).await.unwrap();
    assert_eq!(
        person_git(&origin, &["rev-parse", "refs/heads/whole"]),
        approved
    );
    assert!(origin.join("seen").exists());
    assert_eq!(person_git(&origin, &["rev-parse", "main"]), upstream);

    // Replace the remote between the history check and the actual push.
    let checked = std::cell::Cell::new(false);
    let replaced = git::push(&a, task, &request, || {
        if checked.replace(true) {
            std::fs::rename(&origin, remotes.join("org/old.git")).unwrap();
            person_git(
                d.path(),
                &["init", "-q", "--bare", origin.to_str().unwrap()],
            );
            watch();
        }
        Ok(())
    })
    .await;
    assert!(replaced.is_err());
    assert!(!origin.join("seen").exists());
    for empty in [true, false] {
        if !empty {
            person_git(&seed, &["checkout", "--orphan", "fresh"]);
            std::fs::write(seed.join("notes.md"), "fresh\n").unwrap();
            person_git(&seed, &["add", "notes.md"]);
            person_git(&seed, &["commit", "-qm", "start again"]);
            person_git(
                &seed,
                &["push", "-q", origin.to_str().unwrap(), "fresh:main"],
            );
        }
        let gone = git::push(&a, task, &request, || Ok(())).await.unwrap_err();
        assert!(gone.contains("没有克隆时的提交"), "{gone}");
        assert!(!origin.join("seen").exists());
        assert!(person_git(&origin, &["branch", "--list", "whole"]).is_empty());
    }

    // Nor can it hand the server objects of another repository on this machine.
    std::fs::write(
        folder.join(".git/objects/info/alternates"),
        format!("{}/objects\n", elsewhere.display()),
    )
    .unwrap();
    assert!(push("feat", &path).await.unwrap_err().contains("推不了"));
}

#[tokio::test]
async fn editing_another_bots_outputs_requires_memory_sync_first() {
    let dir = tempfile::tempdir().unwrap();
    let other_ws = dir.path().join("other-bot");
    std::fs::create_dir_all(other_ws.join("outputs")).unwrap();
    std::fs::write(other_ws.join("MEMORY.md"), "产品术语：始终称「示例助手」。").unwrap();
    std::fs::write(other_ws.join("AGENTS.md"), "你是官网维护 Bot，语气简洁。").unwrap();
    std::fs::write(other_ws.join("outputs/brief.md"), "旧版简介").unwrap();

    let (a, run) = fixture(Access::Full, None);
    {
        let c = a.db();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('other','官网Bot','codex',?1)",
            [other_ws.to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('other',?1)",
            [other_ws.to_str().unwrap()],
        )
        .unwrap();
    }

    // Path A: first blind write to another Bot's outputs is blocked and returns that Bot's memory.
    let err = run(
        "space_write".into(),
        json!({"path": "bots/other/outputs/brief.md", "text": "新版简介"}),
    )
    .await
    .unwrap_err();
    assert!(
        err.contains("示例助手") && err.contains("官网维护 Bot"),
        "expected owner memory alignment prompt, got: {err}"
    );
    assert_eq!(
        std::fs::read_to_string(other_ws.join("outputs/brief.md")).unwrap(),
        "旧版简介"
    );

    // Retrying after receiving the owner Bot's memory succeeds.
    run(
        "space_write".into(),
        json!({"path": "bots/other/outputs/brief.md", "text": "示例助手新版简介"}),
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(other_ws.join("outputs/brief.md")).unwrap(),
        "示例助手新版简介"
    );

    // Path B: on a fresh turn, reading the other Bot's outputs first injects `owner_memory`
    // and allows editing on the first write without being blocked.
    a.db()
        .execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t2','b','p2','running','k2')",
            [],
        )
        .unwrap();
    let run2 = executor(
        a.clone(),
        "b".into(),
        "t2".into(),
        Access::Full,
        None,
        true,
        None,
    );
    let read = run2(
        "space_read".into(),
        json!({"path": "bots/other/outputs/brief.md"}),
    )
    .await
    .unwrap();
    assert!(
        read["owner_memory"][0]["memory"]
            .as_str()
            .unwrap_or_default()
            .contains("示例助手"),
        "expected owner_memory in space_read: {read}"
    );
    run2(
        "space_write".into(),
        json!({"path": "bots/other/outputs/brief.md", "text": "示例助手二版简介"}),
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(other_ws.join("outputs/brief.md")).unwrap(),
        "示例助手二版简介"
    );
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

    /// Delegated task capabilities (`connectors_for_task` and `widgets_for_task`) are
    /// monotonically narrowed across the delegation lineage: a child bot can never gain a
    /// connector or widget capability that any ancestor in its delegation chain lacks.
    #[test]
    fn delegated_connectors_and_widgets_never_exceed_lineage_intersection(
        depth in 1usize..=4usize,
        connector_masks in proptest::collection::vec(0u8..=7u8, 4),
        widget_flags in proptest::collection::vec(proptest::prelude::any::<bool>(), 4),
    ) {
        let all_conns = ["github", "gmail", "slack"];
        let c = Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        let a = crate::solo_app();

        for i in 0..depth {
            let bot_id = format!("bot-{i}");
            let task_id = format!("task-{i}");
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES(?1,?1,'claude','')",
                [&bot_id],
            )
            .unwrap();
            let chosen: Vec<&str> = all_conns
                .iter()
                .enumerate()
                .filter(|(bit, _)| (connector_masks[i] & (1u8 << (*bit as u8))) != 0)
                .map(|(_, name)| *name)
                .collect();
            let widgets = if widget_flags[i] { 1 } else { 0 };
            c.execute(
                "INSERT INTO bot_metadata(bot_id,connectors,widgets_enabled) VALUES(?1,?2,?3)",
                params![&bot_id, json!(chosen).to_string(), widgets],
            )
            .unwrap();
            c.execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,?2,'p','running',?1)",
                params![&task_id, &bot_id],
            )
            .unwrap();
            if i > 0 {
                let parent_task = format!("task-{}", i - 1);
                let parent_bot = format!("bot-{}", i - 1);
                c.execute(
                    "INSERT INTO delegations(task_id,parent_task,from_bot,hops) VALUES(?1,?2,?3,?4)",
                    params![&task_id, &parent_task, &parent_bot, i as i64],
                )
                .unwrap();
            }
        }

        let leaf_task = format!("task-{}", depth - 1);
        let expected_mask = (0..depth).fold(7u8, |acc, i| acc & connector_masks[i]);
        let expected_conns: Vec<String> = all_conns
            .iter()
            .enumerate()
            .filter(|(bit, _)| (expected_mask & (1u8 << (*bit as u8))) != 0)
            .map(|(_, name)| (*name).to_owned())
            .collect();
        let mut actual_conns = connectors_for_task(&a, &c, &leaf_task, None)
            .unwrap()
            .unwrap_or_default();
        actual_conns.sort();
        proptest::prop_assert_eq!(actual_conns, expected_conns);

        let expected_widgets = (0..depth).all(|i| widget_flags[i]);
        proptest::prop_assert_eq!(widgets_for_task(&c, &leaf_task), expected_widgets);
    }
}

#[test]
fn slim_mcp_tool_schemas_preserve_required_keywords_and_stay_compact() {
    let tools = definitions(true, true, Some(Vec::new()), true);
    let list = tools.as_array().unwrap();
    let find_desc = |name: &str| -> &str {
        list.iter().find(|t| t["name"] == name).unwrap()["description"]
            .as_str()
            .unwrap()
    };

    assert!(find_desc("connector_request").contains("pending_approval"));
    assert!(find_desc("connector_call").contains("pending_approval"));
    assert!(find_desc("computer_get_app_state").contains("pending_approval"));
    assert!(find_desc("computer_run_command").contains("pending_approval"));
    assert!(find_desc("space_list").contains("[名字](<genmubot-space:mine/路径>)"));
    assert!(find_desc("island_save").contains("island_guide"));

    let space_write_scope = list
        .iter()
        .find(|t| t["name"] == "space_write")
        .unwrap()
        .pointer("/inputSchema/properties/scope/description")
        .and_then(Value::as_str)
        .unwrap();
    assert!(space_write_scope.contains("<genmubot-space:company/路径>"));
    assert!(space_write_scope.contains("pending_approval"));

    let browser = crate::virtual_browser::bridge::browser_tool_schemas();
    let total_bytes = tools.to_string().len() + json!(browser).to_string().len();
    assert!(
        total_bytes < 28 * 1024,
        "full MCP schema bundle should stay compact (< 28 KiB), got {total_bytes} bytes"
    );
}

#[tokio::test]
async fn shared_skill_read_returns_enabled_skill_and_enforces_disabled_and_cat_blocks() {
    assert!(allowed_in_coordinated_plan(None, "shared_skill_read"));

    let (a, run) = fixture(Access::ReadOnly, None);
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO shared_skills(name,content,enabled) VALUES
             ('deploy-guide','# Deploy Guide\nStep 1: run checks.',1),
             ('WeeklyReview','# Weekly\nSummarize metrics.',1),
             ('paused-skill','# Paused\nNot active.',0)",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_disabled_skills(bot_id,skill) VALUES('b','weeklyreview')",
            [],
        )
        .unwrap();
    }

    // Read-only bot can read an enabled shared skill.
    let ok = run("shared_skill_read".into(), json!({"name": "deploy-guide"}))
        .await
        .unwrap();
    assert_eq!(ok["name"], "deploy-guide");
    assert_eq!(ok["content"], "# Deploy Guide\nStep 1: run checks.");

    // Disabled-for-bot check is case-insensitive.
    let disabled_err = run("shared_skill_read".into(), json!({"name": "WeeklyReview"}))
        .await
        .unwrap_err();
    assert!(
        disabled_err.contains("停用"),
        "expected disabled-for-bot error, got: {disabled_err}"
    );

    // Globally disabled or missing shared skills are rejected.
    assert!(
        run("shared_skill_read".into(), json!({"name": "paused-skill"}),)
            .await
            .is_err()
    );
    assert!(run("shared_skill_read".into(), json!({"name": "missing"}))
        .await
        .is_err());

    // Special cat bot cannot call shared_skill_read.
    {
        let c = a.db.lock().unwrap();
        crate::settings::set(&c, "cat_bot", "b").unwrap();
    }
    let cat_err = run("shared_skill_read".into(), json!({"name": "deploy-guide"}))
        .await
        .unwrap_err();
    assert_eq!(cat_err, "Unknown tool");
}

#[tokio::test]
async fn ask_user_wakes_sync_hub_and_uses_language_neutral_guidance() {
    let (a, run) = fixture(Access::ReadOnly, None);
    let before = a.sync.snapshot(Some("b"));

    let res = run(
        "ask_user".into(),
        json!({
            "questions": [{
                "question": "Which target should we deploy to?",
                "options": ["Staging", "Production"]
            }]
        }),
    )
    .await
    .unwrap();

    assert_eq!(res["status"], "asked");
    let message = res["message"].as_str().unwrap();
    assert!(
        !message.contains("收到。"),
        "ask_user guidance must not hardcode a Chinese reply token: {message}"
    );

    let after = a.sync.snapshot(Some("b"));
    assert!(after.waiting > before.waiting, "waiting revision must bump");
    assert!(after.bots > before.bots, "bots revision must bump");
    assert!(after.chat > before.chat, "chat revision must bump");
}

#[tokio::test]
async fn main_thread_bot_ask_unlocks_owner_outputs_writes_without_cross_bot_leak() {
    let dir = tempfile::tempdir().unwrap();
    let other_ws = dir.path().join("other-bot");
    std::fs::create_dir_all(other_ws.join("outputs")).unwrap();
    std::fs::write(other_ws.join("MEMORY.md"), "Terms: always say Acme.").unwrap();
    std::fs::write(other_ws.join("outputs/brief.md"), "Old brief").unwrap();

    let (a, _run) = fixture(Access::Full, None);
    {
        let c = a.db();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES
             ('other','OtherBot','codex',?1),
             ('b2','SecondBot','codex','/tmp')",
            [other_ws.to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('other',?1)",
            [other_ws.to_str().unwrap()],
        )
        .unwrap();
        // Main-thread (no thread_tasks row) prior turn on bot 'b' delegated to 'other' and completed.
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES
             ('t_parent','b','ask other','completed','kp'),
             ('t_child','other','answer b','completed','kc'),
             ('t_next','b','update brief','running','kn'),
             ('t_b2','b2','unrelated write','running','kb2')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO delegations(task_id,parent_task,from_bot,hops) VALUES('t_child','t_parent','b',1)",
            [],
        )
        .unwrap();
    }

    // Bot 'b' on main thread "" already consulted 'other' via bot_ask, so first write succeeds.
    let run_b = executor(
        a.clone(),
        "b".into(),
        "t_next".into(),
        Access::Full,
        None,
        true,
        None,
    );
    run_b(
        "space_write".into(),
        json!({"path": "bots/other/outputs/brief.md", "text": "Acme updated brief"}),
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(other_ws.join("outputs/brief.md")).unwrap(),
        "Acme updated brief"
    );

    // Unrelated bot 'b2' on its own main thread "" is NOT unlocked by 'b''s delegation.
    let run_b2 = executor(
        a.clone(),
        "b2".into(),
        "t_b2".into(),
        Access::Full,
        None,
        true,
        None,
    );
    let err = run_b2(
        "space_write".into(),
        json!({"path": "bots/other/outputs/brief.md", "text": "Unauthorized overwrite"}),
    )
    .await
    .unwrap_err();
    assert!(
        err.contains("always say Acme"),
        "expected memory alignment block for unrelated bot, got: {err}"
    );
}

#[tokio::test]
async fn direct_plan_mode_blocks_mutating_tools_while_keeping_read_and_planning_tools() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("README.md"), "hello").unwrap();
    let (a, _run) = fixture(Access::Full, None);
    {
        let c = a.db();
        c.execute(
            "UPDATE bots SET project=?1 WHERE id='b'",
            [d.path().to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b',?1)",
            [d.path().to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('peer','PeerBot','codex','/tmp')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
             VALUES('t_plan','b','draft plan','running','k_plan')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin)
             VALUES('m_plan','b','r_plan','t_plan','{\"mode\":\"plan\"}','queued','','user')",
            [],
        )
        .unwrap();
    }
    a.connectors
        .store
        .update("github", |entry| {
            entry.fields.insert("token".into(), "ghs_plan_test".into());
            entry.verified_at = Some("2026-12-25T00:00:00Z".into());
        })
        .unwrap();

    let run = executor(
        a.clone(),
        "b".into(),
        "t_plan".into(),
        Access::Full,
        None,
        true,
        None,
    );

    // Planning, user clarification, and read-only inspection tools remain allowed in 1:1 plan mode.
    assert!(run("island_guide".into(), json!({})).await.is_ok());
    assert!(run("bot_list".into(), json!({})).await.is_ok());
    assert!(run("routine_list".into(), json!({})).await.is_ok());
    assert!(run("island_list".into(), json!({})).await.is_ok());
    assert!(run("space_list".into(), json!({})).await.is_ok());
    assert!(run(
        "task_plan".into(),
        json!({"steps":[{"text":"Inspect","status":"in_progress"}]})
    )
    .await
    .is_ok());
    assert!(run(
        "ask_user".into(),
        json!({"questions":[{"question":"Target format?","options":["PDF","CSV"]}]})
    )
    .await
    .is_ok());

    // Every mutating tool and connector write/save_to is blocked in 1:1 plan mode.
    for (tool, args) in [
        (
            "routine_create",
            json!({"name":"Daily","cron":"0 9 * * *","prompt":"ping"}),
        ),
        ("routine_delete", json!({"id":"r1"})),
        (
            "island_save",
            json!({"title":"W","html":"<div/>","data":{}}),
        ),
        ("island_patch_data", json!({"id":"w1","patch":{}})),
        ("island_delete", json!({"id":"w1"})),
        ("memory_share", json!({"note":"team fact"})),
        (
            "bot_ask",
            json!({"bot":"PeerBot","question":"do work for me"}),
        ),
        ("background_start", json!({"title":"bg","steps":["step 1"]})),
        ("background_add", json!({"id":"bg1","instruction":"more"})),
        ("background_stop", json!({"id":"bg1"})),
        (
            "space_write",
            json!({"path":"bots/b/outputs/out.md","text":"nope"}),
        ),
        ("space_delete", json!({"path":"bots/b/outputs/out.md"})),
        (
            "space_move",
            json!({"path":"bots/b/outputs/a.md","to":"bots/b/outputs/b.md"}),
        ),
        (
            "table_edit",
            json!({"path":"bots/b/outputs/t.table.json","ops":[]}),
        ),
        ("github_clone", json!({"repo":"org/app"})),
        ("github_push", json!({"path":"app"})),
        (
            "connector_request",
            json!({"connector":"github","method":"POST","path":"/repos/org/app/issues","body":{}}),
        ),
        (
            "connector_request",
            json!({"connector":"github","method":"GET","path":"/repos/org/app","save_to":"repo.json"}),
        ),
    ] {
        let err = run(tool.into(), args)
            .await
            .expect_err(&format!("{tool} must be blocked in 1:1 plan mode"));
        assert!(
            err.contains("方案模式"),
            "{tool} returned unexpected error: {err}"
        );
    }
}

#[test]
fn queued_resource_limits_are_captured_before_a_bot_changes_targets() {
    let (a, _) = fixture(Access::Workspace, None);
    let c = a.db();
    c.execute_batch(
        "INSERT INTO bot_resource_limits(bot_id,source,targets_json,revision)
         VALUES('b','company','[]',1);
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('queued','b','','queued','q');
         UPDATE bot_resource_limits SET targets_json='[{\"path\":\"Reports\",\"identity\":\"123\"}]',revision=2;
         INSERT INTO task_access(task_id,access,computer_use) VALUES('queued','workspace',0);
         INSERT OR REPLACE INTO task_access(task_id,access,computer_use) VALUES('queued','full',0);",
    ).unwrap();
    let initial: String = c.query_row(
        "SELECT targets_json FROM task_resource_limits WHERE task_id='queued' AND source='company'",
        [], |r|r.get(0)
    ).unwrap();
    assert_eq!(initial, "[]");
}

#[tokio::test]
async fn disabled_link_formats_only_allow_removing_saved_links() {
    let (mut a, _) = fixture(Access::Workspace, None);
    let first = json!({"name":"News","address":"https://docs.example.org/news"});
    let other = json!({"name":"Help","address":"https://docs.example.org/help"});
    let last = json!({"name":"Notes","address":"https://docs.example.org/notes"});
    a.db()
        .execute(
            "INSERT INTO bot_resource_limits VALUES('b','links',?1,1)",
            [json!([first, other, last]).to_string()],
        )
        .unwrap();
    let read = |a: &App| {
        crate::bot_resources::options(
            State(a.clone()),
            Path("b".into()),
            Query(serde_json::from_value(json!({"source":"links"})).unwrap()),
        )
    };
    let patch = |a: &App, revision, targets| {
        bot_config::patch(
            State(a.clone()),
            Path("b".into()),
            Json(
                json!({"resource_limit":{"source":"links","base_revision":revision,"targets":targets}}),
            ),
        )
    };
    assert!(read(&a).await.is_err());
    assert!(patch(&a, 1, json!([])).await.is_err());
    a.team_user = Some(crate::hooks::CENTRAL_WORKBENCH.into());
    assert_eq!(
        read(&a).await.unwrap().0["targets"],
        json!([first, other, last])
    );
    for invalid in [
        json!([first, other, last]),
        json!([last, first]),
        json!([first,other,last,{"name":"New","address":"https://docs.example.org/new"}]),
        json!([{"name":"Renamed","address":first["address"]}]),
        json!([{"name":first["name"],"address":other["address"]}]),
    ] {
        assert!(patch(&a, 1, invalid).await.is_err());
    }
    let Json(bot) = patch(&a, 1, json!([first, last])).await.unwrap();
    assert_eq!(bot["resource_formats"], json!([]));
    assert_eq!(bot["link_removal_supported"], true);
    assert!(patch(&a, 1, json!([])).await.is_err());
    assert_eq!(read(&a).await.unwrap().0["targets"], json!([first, last]));
    let private = |task: &str| {
        let c = a.db();
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,'b','','queued',?1)",
            [task],
        ).unwrap();
        crate::bot_resources::private_data(&c, task).unwrap()
    };
    assert!(private("before"));
    let _ = patch(&a, 2, json!([])).await.unwrap();
    assert!(!private("after"));
    assert_eq!(read(&a).await.unwrap().0["targets"], json!([]));
    assert!(patch(&a, 3, json!([first])).await.is_err());
    assert!(patch(&a, 3, json!([])).await.is_err());
}

#[tokio::test]
async fn resource_limits_only_narrow_across_queued_turns_retries_and_delegation() {
    use crate::bot_resources::{allowed, Target, ADS};
    let (a, run) = fixture(Access::Workspace, None);
    {
        let c = a.db();
        let initial = Target::Account {
            customer_id: "1000000001".into(),
            login_customer_id: None,
        };
        let other = Target::Account {
            customer_id: "1000000002".into(),
            login_customer_id: None,
        };
        let picked = |mask: u8| {
            [initial.clone(), other.clone()]
                .into_iter()
                .enumerate()
                .filter_map(|(i, t)| (mask & (1 << i) != 0).then_some(t))
                .collect::<Vec<_>>()
        };
        let set = |bot: &str, mask: u8| {
            c.execute(
                "INSERT OR REPLACE INTO bot_resource_limits VALUES(?1,?2,?3,1)",
                params![bot, ADS, json!(picked(mask)).to_string()],
            )
            .unwrap();
        };
        let task = |bot: &str, id: &str| {
            c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,?2,'','queued',?1)",[id,bot]).unwrap();
        };
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('p','parent','codex','/')",
            [],
        )
        .unwrap();
        assert_eq!(allowed(&c, "t", ADS).unwrap(), None);
        set("b", 3);
        assert_eq!(allowed(&c, "t", ADS).unwrap(), Some(vec![]));
        for parent in 0..4 {
            for start in 0..4 {
                let root = format!("root-{parent}-{start}");
                let child = format!("child-{parent}-{start}");
                set("p", parent);
                set("b", start);
                task("p", &root);
                task("b", &child);
                c.execute(
                "INSERT INTO delegations(task_id,parent_task,from_bot,hops) VALUES(?1,?2,'p',1)",
                [&child, &root],
            )
            .unwrap();
                for current in 0..4 {
                    for upstream in 0..4 {
                        set("b", current);
                        set("p", upstream);
                        let expected = picked(parent & start & current & upstream);
                        assert_eq!(allowed(&c, &child, ADS).unwrap(), Some(expected.clone()));
                        let retry = format!("retry-{parent}-{start}-{current}-{upstream}");
                        task("b", &retry);
                        crate::bot_resources::continue_in(&c, &child, &retry).unwrap();
                        assert_eq!(allowed(&c, &retry, ADS).unwrap(), Some(expected));
                    }
                }
            }
        }
        c.execute(
            "UPDATE bot_resource_limits SET targets_json='bad' WHERE bot_id='b'",
            [],
        )
        .unwrap();
        assert!(allowed(&c, "t", ADS).is_err());
    }
    assert!(run("google_ads_report".into(), json!({})).await.is_err());
    for args in [
        json!({"connector":ADS,"method":"GET","path":"/customers:listAccessibleCustomers"}),
        json!({"connector":ADS,"method":"GET","path":"/customers:listAccessibleCustomers","save_to":"report.json"}),
        json!({"connector":ADS,"method":"POST","path":"/customers/1000000001/campaigns:mutate","body":{}}),
    ] {
        assert!(run("connector_request".into(), args).await.is_err());
    }
    assert_eq!(
        a.db()
            .query_row("SELECT count(*) FROM connector_actions", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn connecting_an_ad_platform_starts_empty_without_changing_an_existing_grant() {
    use crate::bot_resources::{generic, limited, newly_enabled};
    let (a, _) = fixture(Access::Workspace, None);
    let c = a.db();
    let before = json!(["google_ads"]);
    let after = json!(["google_ads", "x_ads", "meta_ads"]);
    newly_enabled(&c, "b", &before, &after).unwrap();
    assert!(!limited(&c, "b", "google_ads").unwrap());
    c.execute_batch("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('ad-test','b','','queued','ad-test');").unwrap();
    for id in ["x_ads", "meta_ads"] {
        assert!(limited(&c, "b", id).unwrap(), "{id}");
        assert!(generic(&c, "ad-test", id).is_err());
    }
}
