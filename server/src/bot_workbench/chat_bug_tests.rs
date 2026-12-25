use super::*;
use crate::hooks::{
    CentralHeaders, CentralTaskCheck, CentralThreadLookup, CentralThreadQuery, ExecutionHooks,
    LifecycleHooks, PolicyHooks, ServerHooks, VaultHooks, CENTRAL_BOT_HEADER, CENTRAL_MAIN_HEADER,
    TEAM_USER_HEADER,
};
use axum::http::HeaderMap;
use std::sync::Arc;

struct TeamIsolationHooks;

impl LifecycleHooks for TeamIsolationHooks {}
impl crate::hooks::EnrichmentHooks for TeamIsolationHooks {}
impl ExecutionHooks for TeamIsolationHooks {}
impl VaultHooks for TeamIsolationHooks {}

impl PolicyHooks for TeamIsolationHooks {
    fn shared(&self, _a: &App) -> bool {
        true
    }

    fn admin(&self, headers: &HeaderMap) -> bool {
        headers.get("x-test-admin").is_some()
    }

    fn author(&self, _a: &App, headers: &HeaderMap) -> Option<(String, String)> {
        let user = headers.get(TEAM_USER_HEADER)?.to_str().ok()?.to_owned();
        Some((user.clone(), user))
    }

    fn central_headers<'a>(&self, headers: &'a HeaderMap) -> Option<CentralHeaders<'a>> {
        Some(CentralHeaders {
            bot: headers
                .get(CENTRAL_BOT_HEADER)
                .and_then(|v| v.to_str().ok()),
            main: headers
                .get(CENTRAL_MAIN_HEADER)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("main-2"),
            private: true,
            approver: false,
        })
    }

    fn central_private_thread_owner<'a>(&self, bot: &str, thread: &'a str) -> Option<&'a str> {
        let rest = thread.strip_prefix("u-")?;
        let suffix = format!("-{bot}");
        rest.strip_suffix(&suffix)
    }

    fn central_lookup_thread(&self, lookup: CentralThreadLookup<'_>) -> rusqlite::Result<String> {
        match lookup {
            CentralThreadLookup::MainForBot { .. } => Ok("main-2".into()),
            CentralThreadLookup::ForTask { db, task } => threads::thread_of(db, task),
        }
    }

    fn central_thread_matches(&self, thread: &str, query: CentralThreadQuery<'_>) -> bool {
        match query {
            CentralThreadQuery::ArchivedMain { main } => {
                thread.starts_with("main-") && thread != main
            }
            CentralThreadQuery::CanSee { headers, .. } => {
                if self.admin(headers) {
                    return true;
                }
                let Some(user) = headers.get(TEAM_USER_HEADER).and_then(|v| v.to_str().ok()) else {
                    return false;
                };
                thread.starts_with("main-") || thread == format!("u-{user}-b")
            }
            _ => false,
        }
    }

    fn central_check_task(
        &self,
        check: CentralTaskCheck,
        c: &Connection,
        headers: &HeaderMap,
        task: &str,
    ) -> Result<(), ApiError> {
        if matches!(check, CentralTaskCheck::SameBot) {
            if let Some(pinned) = headers
                .get(CENTRAL_BOT_HEADER)
                .and_then(|v| v.to_str().ok())
            {
                let bot: Option<String> = c
                    .query_row("SELECT bot_id FROM tasks WHERE id=?1", [task], |r| r.get(0))
                    .optional()?;
                if bot.as_deref() != Some(pinned) {
                    return Err(unknown("找不到这条消息"));
                }
            }
        }
        Ok(())
    }

    fn central_watch_only(
        &self,
        _a: &App,
        caller: (Option<&str>, bool),
        _bot: &str,
        thread: &str,
    ) -> Result<(), ApiError> {
        // Non-admins can only write in private threads, not in the shared main thread.
        if !caller.1 && thread == "main-2" {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "只有管理员能管理团队".into(),
            ));
        }
        Ok(())
    }
}

impl ServerHooks for TeamIsolationHooks {
    fn lifecycle(&self) -> &dyn LifecycleHooks {
        self
    }
    fn enrichment(&self) -> &dyn crate::hooks::EnrichmentHooks {
        self
    }
    fn policy(&self) -> &dyn PolicyHooks {
        self
    }
    fn execution(&self) -> &dyn ExecutionHooks {
        self
    }
    fn vault(&self) -> &dyn VaultHooks {
        self
    }
    fn fork_fresh(&self) -> Arc<dyn ServerHooks> {
        Arc::new(TeamIsolationHooks)
    }
}

fn seed_turn(c: &Connection, bot: &str, task: &str, thread: &str, status: &str, prompt: &str) {
    c.execute(
        "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,?2,?3,?4,?1)",
        params![task, bot, prompt, status],
    )
    .unwrap();
    c.execute(
        "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin)
         VALUES(?1,?2,?1,?1,'{}','fresh','','user')",
        params![task, bot],
    )
    .unwrap();
    if !thread.is_empty() {
        c.execute(
            "INSERT OR IGNORE INTO bot_threads(id,bot_id) VALUES(?1,?2)",
            params![thread, bot],
        )
        .unwrap();
        c.execute(
            "INSERT INTO thread_tasks(task_id,thread_id) VALUES(?1,?2)",
            params![task, thread],
        )
        .unwrap();
    }
    let ev_id: i64 = c
        .query_row("SELECT COALESCE(MAX(id),0)+1 FROM events", [], |r| r.get(0))
        .unwrap();
    c.execute(
        "INSERT INTO events(id,task_id,kind,data) VALUES(?1,?2,'output',?3)",
        params![
            ev_id,
            task,
            json!({"type":"item.completed","item":{"type":"agent_message","text":"ok"}})
                .to_string()
        ],
    )
    .unwrap();
    record(c, task, ev_id).unwrap();
}

#[tokio::test]
async fn team_forget_and_answers_show_enforce_thread_isolation_and_archived_main() {
    let dir = tempfile::tempdir().unwrap();
    let c = Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','TeamBot','codex',?1),('other','OtherBot','codex',?1)",
        [dir.path().to_str().unwrap()],
    )
    .unwrap();

    // Bob's private thread with two answer versions (b1 hidden, b2 shown).
    seed_turn(&c, "b", "b1", "u-bob-b", "completed", "bob secret");
    seed_turn(&c, "b", "b2", "u-bob-b", "completed", "bob secret");
    c.execute_batch(
        "INSERT INTO answer_versions(task_id,question) VALUES('b1','b1'),('b2','b1');
         INSERT INTO forgotten_turns(task_id,bot_id) VALUES('b1','b');
         DELETE FROM bot_chat_entries WHERE task_id='b1';",
    )
    .unwrap();

    // Archived main thread (`main-1`, while active main is `main-2`).
    seed_turn(&c, "b", "arch1", "main-1", "completed", "archived msg");
    seed_turn(&c, "b", "arch2", "main-1", "completed", "archived msg");
    c.execute_batch(
        "INSERT INTO answer_versions(task_id,question) VALUES('arch1','arch1'),('arch2','arch1');
         INSERT INTO forgotten_turns(task_id,bot_id) VALUES('arch1','b');
         DELETE FROM bot_chat_entries WHERE task_id='arch1';",
    )
    .unwrap();

    // Another bot's turn.
    seed_turn(&c, "other", "o1", "u-alice-other", "completed", "other bot");

    // Alice's own private thread with two answer versions (a1 hidden, a2 shown).
    seed_turn(&c, "b", "a1", "u-alice-b", "completed", "alice msg");
    seed_turn(&c, "b", "a2", "u-alice-b", "completed", "alice msg");
    c.execute_batch(
        "INSERT INTO answer_versions(task_id,question) VALUES('a1','a1'),('a2','a1');
         INSERT INTO forgotten_turns(task_id,bot_id) VALUES('a1','b');
         DELETE FROM bot_chat_entries WHERE task_id='a1';",
    )
    .unwrap();

    let mut app = crate::app(c);
    app.hooks = Arc::new(TeamIsolationHooks);

    let mut alice = HeaderMap::new();
    alice.insert(TEAM_USER_HEADER, "alice".parse().unwrap());
    alice.insert(CENTRAL_BOT_HEADER, "b".parse().unwrap());

    // 1. Alice cannot forget or swap answers in Bob's private thread.
    let err = forget(
        State(app.clone()),
        Path(("b".into(), "b2".into())),
        Query(Forget::default()),
        alice.clone(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::NOT_FOUND);

    let err = answers::show(
        State(app.clone()),
        Path(("b".into(), "b2".into())),
        alice.clone(),
        Json(serde_json::from_value(json!({"answer": "b1"})).unwrap()),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::NOT_FOUND);

    // 2. Neither Alice nor an admin can forget or swap answers in an archived main thread.
    let mut admin = alice.clone();
    admin.insert("x-test-admin", "1".parse().unwrap());
    for headers in [&alice, &admin] {
        let err = forget(
            State(app.clone()),
            Path(("b".into(), "arch2".into())),
            Query(Forget::default()),
            headers.clone(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT);

        let err = answers::show(
            State(app.clone()),
            Path(("b".into(), "arch2".into())),
            headers.clone(),
            Json(serde_json::from_value(json!({"answer": "arch1"})).unwrap()),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT);
    }

    // 3. Cross-bot request pinned to `b` cannot touch `other`.
    let err = forget(
        State(app.clone()),
        Path(("other".into(), "o1".into())),
        Query(Forget::default()),
        alice.clone(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::NOT_FOUND);

    // 4. Alice can swap answers and forget turns in her own private thread,
    // and forget scopes the chat sync bump to her private thread.
    let _ = answers::show(
        State(app.clone()),
        Path(("b".into(), "a2".into())),
        alice.clone(),
        Json(serde_json::from_value(json!({"answer": "a1"})).unwrap()),
    )
    .await
    .unwrap();

    let shared_before = app.sync.chat_revision("b");
    let alice_key = crate::sync_hub::SyncHub::user_chat_key("b", "alice");
    let private_before = app.sync.scoped_chat_revision(&alice_key);

    let _ = forget(
        State(app.clone()),
        Path(("b".into(), "a1".into())),
        Query(Forget::default()),
        alice,
    )
    .await
    .unwrap();

    assert_eq!(app.sync.chat_revision("b"), shared_before);
    assert!(app.sync.scoped_chat_revision(&alice_key) > private_before);
}

#[tokio::test]
async fn forget_blocks_executing_actions_or_descendants_and_cancels_pending_cards() {
    let dir = tempfile::tempdir().unwrap();
    let c = Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex',?1),('sub','Sub','codex',?1)",
        [dir.path().to_str().unwrap()],
    )
    .unwrap();

    // 1. Executing connector action (`status='approved'`) blocks forget.
    seed_turn(&c, "b", "t-exec", "", "completed", "deploy");
    c.execute(
        "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
         VALUES('act-exec','b','t-exec','gmail','{}','h','approved',?1)",
        [crate::time_util::now() + 3600],
    )
    .unwrap();

    // 2. Active delegated descendant blocks forget.
    seed_turn(&c, "b", "t-parent", "", "completed", "delegate");
    c.execute(
        "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t-child','sub','work','running','kc')",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO delegations(task_id,parent_task,from_bot,hops) VALUES('t-child','t-parent','b',1)",
        [],
    )
    .unwrap();

    // 3. Pending approval and pending ask_user question on a completed turn are cancelled on forget.
    seed_turn(&c, "b", "t-pending", "", "completed", "ask me");
    let app = crate::app(c);
    {
        let c = app.db();
        let req = crate::connectors::Request {
            connector: "gmail".into(),
            method: "POST".into(),
            path: "/send".into(),
            query: Default::default(),
            body: Some(json!({"to": "a@example.com"})),
        };
        crate::approvals::create(&app, &c, "b", "t-pending", &req).unwrap();
        crate::approvals::ask(
            &app,
            &c,
            "b",
            "t-pending",
            json!([{"question": "Which branch?"}]),
        )
        .unwrap();
    }

    let err = forget(
        State(app.clone()),
        Path(("b".into(), "t-exec".into())),
        Query(Forget::default()),
        HeaderMap::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::CONFLICT);

    let err = forget(
        State(app.clone()),
        Path(("b".into(), "t-parent".into())),
        Query(Forget::default()),
        HeaderMap::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::CONFLICT);

    let waiting_before = app.sync.snapshot(Some("b")).waiting;
    assert_eq!(crate::approvals::pending_count(&app.db(), "b").unwrap(), 2);
    assert_eq!(
        crate::approvals::workbench_questions(&app.db(), "b", "", None)
            .unwrap()
            .len(),
        1
    );

    let _ = forget(
        State(app.clone()),
        Path(("b".into(), "t-pending".into())),
        Query(Forget::default()),
        HeaderMap::new(),
    )
    .await
    .unwrap();

    assert!(app.sync.snapshot(Some("b")).waiting > waiting_before);
    let c = app.db();
    let remaining_pending: i64 = c
        .query_row(
            "SELECT count(*) FROM connector_actions WHERE task_id='t-pending' AND status='pending'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(remaining_pending, 0);
    assert_eq!(crate::approvals::pending_count(&c, "b").unwrap(), 0);
    assert!(crate::approvals::waiting_actions(&app, &c)
        .unwrap()
        .is_empty());
    assert!(crate::approvals::waiting_questions(&app, &c)
        .unwrap()
        .is_empty());
    assert!(crate::approvals::workbench_questions(&c, "b", "", None)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn retry_and_regenerate_do_not_hijack_open_ask_user_card() {
    let dir = tempfile::tempdir().unwrap();
    let c = Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex',?1)",
        [dir.path().to_str().unwrap()],
    )
    .unwrap();
    seed_turn(&c, "b", "t-failed", "", "failed", "first try");
    seed_turn(&c, "b", "t-asked", "", "completed", "second turn");

    let app = crate::app(c);
    let question_id = {
        let c = app.db();
        let card = crate::approvals::ask(
            &app,
            &c,
            "b",
            "t-asked",
            json!([{"question": "Confirm environment?"}]),
        )
        .unwrap();
        card["id"].as_str().unwrap().to_owned()
    };

    // 1. Retrying the earlier failed turn must NOT answer/close the open question on `t-asked`.
    let retry_body: BotMessage = serde_json::from_value(json!({
        "content": "first try",
        "request_id": "req-retry-1",
        "retry_of": "t-failed"
    }))
    .unwrap();
    let _ = messages::send_route(
        State(app.clone()),
        Path("b".into()),
        HeaderMap::new(),
        Ok(Json(retry_body)),
    )
    .await
    .unwrap();

    let status: String = app
        .db()
        .query_row(
            "SELECT status FROM connector_actions WHERE id=?1",
            [&question_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(status, "pending");

    // Finish the retried turn so `t-asked` can be regenerated next (mark retry as completed and
    // ask a fresh question on the newest turn).
    let newest_task: String = app
        .db()
        .query_row(
            "SELECT task_id FROM bot_messages WHERE request_id='req-retry-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    app.db()
        .execute(
            "UPDATE tasks SET status='completed' WHERE id=?1",
            [&newest_task],
        )
        .unwrap();

    // 2. Regenerating (`answer_of`) the newest turn must NOT hijack/mark the open question as "answered".
    let regen_body: BotMessage = serde_json::from_value(json!({
        "content": "first try",
        "request_id": "req-regen-1",
        "answer_of": newest_task
    }))
    .unwrap();
    let _ = messages::send_route(
        State(app.clone()),
        Path("b".into()),
        HeaderMap::new(),
        Ok(Json(regen_body)),
    )
    .await
    .unwrap();

    let status: String = app
        .db()
        .query_row(
            "SELECT status FROM connector_actions WHERE id=?1",
            [&question_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(status, "pending");
}
