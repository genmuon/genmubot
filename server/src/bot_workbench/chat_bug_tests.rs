use super::*;
use crate::hooks::{
    CentralHeaders, PolicyHooks, ServerHooks, CENTRAL_BOT_HEADER, CENTRAL_MAIN_HEADER,
    TEAM_USER_HEADER,
};
use axum::http::HeaderMap;
use std::sync::Arc;

struct TeamIsolationHooks;

impl PolicyHooks for TeamIsolationHooks {
    fn caps(&self, _: &App) -> Option<std::sync::Arc<crate::hooks::Caps>> {
        Some(Default::default())
    }

    fn admin(&self, headers: &HeaderMap) -> bool {
        headers.get("x-test-admin").is_some()
    }

    // Messages wait in the queue: no engine starts.
    fn ready(&self, _a: &App) -> bool {
        false
    }

    fn author(&self, _a: &App, headers: &HeaderMap) -> Option<(String, String)> {
        let user = headers.get(TEAM_USER_HEADER)?.to_str().ok()?.to_owned();
        Some((user.clone(), user))
    }

    fn not_someone_elses(
        &self,
        a: &App,
        c: &Connection,
        headers: &HeaderMap,
        task: &str,
        refusal: &str,
    ) -> Result<(), ApiError> {
        let author: Option<String> = c.query_row(
            "SELECT author FROM bot_messages WHERE task_id=?1",
            [task],
            |r| r.get(0),
        )?;
        if self.admin(headers) || author == self.author(a, headers).map(|(user, _)| user) {
            return Ok(());
        }
        Err(ApiError(StatusCode::FORBIDDEN, refusal.into()))
    }

    fn central_headers<'a>(&self, headers: &'a HeaderMap) -> CentralHeaders<'a> {
        CentralHeaders {
            bot: headers
                .get(CENTRAL_BOT_HEADER)
                .and_then(|v| v.to_str().ok()),
            main: headers
                .get(CENTRAL_MAIN_HEADER)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("main-2"),
            private: true,
            approver: false,
        }
    }

    fn central_private_thread_owner<'a>(&self, bot: &str, thread: &'a str) -> Option<&'a str> {
        let rest = thread.strip_prefix("u-")?;
        let suffix = format!("-{bot}");
        rest.strip_suffix(&suffix)
    }

    fn central_main_thread(&self, _a: &App, _bot: &str) -> rusqlite::Result<String> {
        Ok("main-2".into())
    }

    fn central_archived_main(&self, thread: &str, main: &str) -> bool {
        thread.starts_with("main-") && thread != main
    }

    fn central_can_see_thread(&self, _a: &App, headers: &HeaderMap, thread: &str) -> bool {
        if self.admin(headers) {
            return true;
        }
        let Some(user) = headers.get(TEAM_USER_HEADER).and_then(|v| v.to_str().ok()) else {
            return false;
        };
        thread.starts_with("main-") || thread == format!("u-{user}-b")
    }

    fn central_same_bot(
        &self,
        c: &Connection,
        headers: &HeaderMap,
        task: &str,
    ) -> Result<(), ApiError> {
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
        Ok(())
    }

    fn central_watch_only(
        &self,
        _a: &App,
        (user, admin): (Option<&str>, bool),
        bot: &str,
        thread: &str,
    ) -> Result<(), ApiError> {
        // An admin only reads a member's private thread.
        let owner = self.central_private_thread_owner(bot, thread);
        if admin && owner.is_some() && owner != user {
            return Err(ApiError(StatusCode::FORBIDDEN, "这里的资料只能看".into()));
        }
        Ok(())
    }
}

impl ServerHooks for TeamIsolationHooks {
    fn policy(&self) -> &dyn PolicyHooks {
        self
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
         DELETE FROM bot_chat_entries WHERE task_id='a1';
         UPDATE bot_messages SET author='alice' WHERE task_id IN ('a1','a2');",
    )
    .unwrap();

    let mut app = crate::app(c);
    app.hooks = Arc::new(TeamIsolationHooks);
    app.team_user = Some(crate::hooks::CENTRAL_WORKBENCH.into());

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

/// A team Bot whose shared main conversation, `main-2`, starts with what `seed` puts in it.
fn team_chat(seed: impl FnOnce(&Connection)) -> (App, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let c = Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','TeamBot','codex',?1)",
        [dir.path().to_str().unwrap()],
    )
    .unwrap();
    seed(&c);
    let mut app = crate::app(c);
    app.hooks = Arc::new(TeamIsolationHooks);
    app.team_user = Some(crate::hooks::CENTRAL_WORKBENCH.into());
    (app, dir)
}

fn member(user: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(TEAM_USER_HEADER, user.parse().unwrap());
    headers.insert(CENTRAL_BOT_HEADER, "b".parse().unwrap());
    headers
}

async fn say(app: &App, headers: &HeaderMap, message: Value) -> ApiResult {
    messages::send_route(
        State(app.clone()),
        Path("b".into()),
        headers.clone(),
        Ok(Json(serde_json::from_value(message).unwrap())),
    )
    .await
}

fn in_chat(app: &App, task: &str) -> bool {
    app.db()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM bot_chat_entries WHERE task_id=?1)",
            [task],
            |r| r.get(0),
        )
        .unwrap()
}

#[tokio::test]
async fn a_team_turn_is_switched_deleted_or_replaced_only_by_its_sender() {
    // Bob's question, answered twice: `b2` is shown.
    let (app, _dir) = team_chat(|c| {
        seed_turn(c, "b", "b1", "main-2", "completed", "ask");
        seed_turn(c, "b", "b2", "main-2", "completed", "ask");
        c.execute_batch(
            "UPDATE bot_messages SET author='bob';
             INSERT INTO answer_versions(task_id,question) VALUES('b1','b1'),('b2','b1');
             INSERT INTO forgotten_turns(task_id,bot_id) VALUES('b1','b');
             DELETE FROM bot_chat_entries WHERE task_id='b1';",
        )
        .unwrap();
    });
    let show = |headers: &HeaderMap, task: &str, answer: &str| {
        answers::show(
            State(app.clone()),
            Path(("b".into(), task.into())),
            headers.clone(),
            Json(serde_json::from_value(json!({"answer": answer})).unwrap()),
        )
    };
    let instead = json!({
        "content": "ask", "request_id": "instead", "thread": "main-2", "answer_of": "b2"
    });
    let (alice, bob) = (member("alice"), member("bob"));
    let mut admin = member("carol");
    admin.insert("x-test-admin", "1".parse().unwrap());

    let refused = show(&alice, "b2", "b1").await.unwrap_err();
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
    let refused = forget(
        State(app.clone()),
        Path(("b".into(), "b2".into())),
        Query(Forget::default()),
        alice.clone(),
    );
    assert_eq!(refused.await.unwrap_err().0, StatusCode::FORBIDDEN);
    let refused = say(&app, &alice, instead.clone()).await.unwrap_err();
    assert_eq!(refused.0, StatusCode::CONFLICT);
    assert!(in_chat(&app, "b2") && !in_chat(&app, "b1"));

    // An admin may switch it too.
    let _ = show(&admin, "b2", "b1").await.unwrap();
    assert!(in_chat(&app, "b1") && !in_chat(&app, "b2"));
    let _ = show(&bob, "b1", "b2").await.unwrap();
    let _ = say(&app, &bob, instead).await.unwrap();
    assert!(!in_chat(&app, "b2"));
}

/// Only the sender's Retry takes a failed turn's place. Anyone else's is a message of its own, and
/// the Bot still hears of the turn and that what it did is unconfirmed.
#[tokio::test]
async fn a_failed_team_turn_stays_when_someone_else_sends_it_again() {
    let (app, _dir) = team_chat(|c| {
        seed_turn(c, "b", "f1", "main-2", "failed", "file the issue");
        c.execute("UPDATE bot_messages SET author='bob'", [])
            .unwrap();
    });
    let again = |key: &str| {
        json!({
            "content": "file the issue", "request_id": key, "thread": "main-2", "retry_of": "f1"
        })
    };
    let sent = say(&app, &member("alice"), again("alice")).await.unwrap();
    assert!(in_chat(&app, "f1"));
    let told = handoff(&app.db(), "b", sent["task"]["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert!(
        told.contains("file the issue") && told.contains(execution::unconfirmed("failed")),
        "{told}"
    );

    let _ = say(&app, &member("bob"), again("bob")).await.unwrap();
    assert!(!in_chat(&app, "f1"));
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

/// Members of a shared workbench may live in different time zones, each in a tab of their own.
#[tokio::test]
async fn a_message_tells_which_time_zone_the_routines_of_its_tab_are_in() {
    for shared in [false, true] {
        let c = Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex','')",
            [],
        )
        .unwrap();
        // Each tab is busy, so nothing sent here starts a run.
        for (task, thread) in [("busy-alice", "u-alice-b"), ("busy-bob", "u-bob-b")] {
            seed_turn(&c, "b", task, thread, "running", "busy");
        }
        let mut a = crate::app(c);
        if shared {
            a.hooks = Arc::new(TeamIsolationHooks);
            a.team_user = Some(crate::hooks::CENTRAL_WORKBENCH.into());
        }
        for task in ["busy-alice", "busy-bob"] {
            let stop = tokio::sync::watch::channel(false).0;
            a.stops.lock().unwrap().insert(task.into(), stop);
        }
        let say = |user: &str, request: &str, zone: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(TEAM_USER_HEADER, user.parse().unwrap());
            let message = json!({"content":"hi","request_id":request,"thread":format!("u-{user}-b"),"queue":true,"time_zone":zone});
            messages::send_route(
                State(a.clone()),
                Path("b".into()),
                headers,
                Ok(Json(serde_json::from_value(message).unwrap())),
            )
        };
        let seen = |user: &str| {
            crate::routines::seen_zone(&a, &a.db(), "b", &format!("u-{user}-b"))
                .and_then(|zone| zone.iana_name().map(str::to_owned))
        };
        let _ = say("alice", "1", "Asia/Tokyo").await.unwrap();
        assert_eq!(seen("alice").as_deref(), Some("Asia/Tokyo"));
        assert_eq!(seen("bob").is_none(), shared);
        let _ = say("bob", "2", "America/Bogota").await.unwrap();
        assert_eq!(seen("bob").as_deref(), Some("America/Bogota"));
        assert_eq!(
            seen("alice").as_deref(),
            Some(["America/Bogota", "Asia/Tokyo"][usize::from(shared)])
        );
        // A zone this server does not know is no reason to refuse what was said.
        let _ = say("bob", "3", "Mars/Olympus").await.unwrap();
        // The same message sent again from elsewhere is still that message.
        let _ = say("bob", "2", "Asia/Tokyo").await.unwrap();
        assert_eq!(seen("bob").as_deref(), Some("America/Bogota"));
    }
}
