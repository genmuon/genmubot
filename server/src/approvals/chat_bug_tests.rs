use super::*;

#[test]
fn expired_question_is_rejected_by_words_answer_and_answer_in_chat() {
    let c = Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex','/tmp')",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t1','b','hi','completed','k1')",
        [],
    )
    .unwrap();
    let app = crate::app(c);
    let expired_id = {
        let c = app.db();
        let card = ask(&app, &c, "b", "t1", json!([{"question": "Proceed?"}])).unwrap();
        let id = card["id"].as_str().unwrap().to_owned();
        c.execute(
            "UPDATE connector_actions SET expires_at=?2 WHERE id=?1",
            params![id, crate::time_util::now() - 10],
        )
        .unwrap();
        id
    };

    let c = app.db();
    // Notification direct-reply and in-chat reply both refuse an expired question before sweep runs.
    assert!(!words_answer(&c, "b", "", None, &expired_id).unwrap());
    assert!(matches!(
        answer_in_chat(&c, "b", "", None).unwrap(),
        ChatQuestion::None
    ));
    let status: String = c
        .query_row(
            "SELECT status FROM connector_actions WHERE id=?1",
            [&expired_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(status, "pending");

    // An unexpired question is still accepted.
    let fresh = ask(&app, &c, "b", "t1", json!([{"question": "Still open?"}])).unwrap();
    let fresh_id = fresh["id"].as_str().unwrap();
    assert!(words_answer(&c, "b", "", None, fresh_id).unwrap());
    assert!(matches!(
        answer_in_chat(&c, "b", "", None).unwrap(),
        ChatQuestion::Answered(task) if task == "t1"
    ));
}

#[test]
fn forgotten_turn_hides_pending_approvals_and_questions_from_all_queries() {
    let c = Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex','/tmp')",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t1','b','hi','completed','k1')",
        [],
    )
    .unwrap();
    let app = crate::app(c);
    {
        let c = app.db();
        let req = ConnectorRequest {
            connector: "gmail".into(),
            method: "POST".into(),
            path: "/send".into(),
            query: Default::default(),
            body: Some(json!({"to": "a@example.com"})),
        };
        create(&app, &c, "b", "t1", &req).unwrap();
        ask(&app, &c, "b", "t1", json!([{"question": "Ready?"}])).unwrap();
        assert_eq!(pending_count(&c, "b").unwrap(), 2);
        assert_eq!(in_thread(&app, &c, "b", "").unwrap().len(), 2);

        // Even if a turn was moved to `forgotten_turns` (e.g. step_aside), its cards stay hidden.
        c.execute(
            "INSERT INTO forgotten_turns(task_id,bot_id) VALUES('t1','b')",
            [],
        )
        .unwrap();

        assert_eq!(pending_count(&c, "b").unwrap(), 0);
        assert!(pending_counts(&c).unwrap().is_empty());
        assert!(waiting_actions(&app, &c).unwrap().is_empty());
        assert!(waiting_questions(&app, &c).unwrap().is_empty());
        assert!(in_thread(&app, &c, "b", "").unwrap().is_empty());
        assert!(workbench_questions(&c, "b", "", None).unwrap().is_empty());
        assert!(matches!(
            answer_in_chat(&c, "b", "", None).unwrap(),
            ChatQuestion::None
        ));
    }
}
