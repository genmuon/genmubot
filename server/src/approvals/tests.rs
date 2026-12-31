use super::*;
use axum::http::header;

fn fixture() -> App {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp')",
        [],
    )
    .unwrap();
    c.execute_batch(
        "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','send mail','completed','k');
         INSERT INTO task_access(task_id,access,connectors,computer_use) VALUES('t','workspace',NULL,0);",
    )
    .unwrap();
    app(c)
}

fn sign_in_for_vault(a: &mut App, data: &std::path::Path) {
    std::fs::create_dir(data).unwrap();
    a.data = std::sync::Arc::new(data.to_path_buf());
    a.connectors
        .store
        .update("genmu", |entry| {
            entry.fields.insert("genmu_id".into(), "gen12345678".into());
            entry
                .fields
                .insert("refresh_token".into(), "fixture-token".into());
        })
        .unwrap();
}

async fn vault_items(a: &App) -> Value {
    use tower::ServiceExt;
    let response = crate::vault::routes()
        .with_state(a.clone())
        .oneshot(
            Request::builder()
                .uri("/api/vault")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .unwrap();
    let reply: Value = serde_json::from_slice(&bytes).unwrap();
    reply["items"].clone()
}

fn request() -> ConnectorRequest {
    serde_json::from_value(json!({"connector":"gmail","method":"POST","path":"/users/me/messages/send","body":{"raw":"x"}})).unwrap()
}
fn make(a: &App) -> Value {
    create(a, &a.db.lock().unwrap(), "b", "t", &request()).unwrap()
}

#[test]
fn a_first_report_limit_retires_existing_app_writes_and_keeps_unrelated_approvals() {
    let a = fixture();
    let mail = make(&a);
    let request: ConnectorRequest = serde_json::from_value(json!({
        "connector":"google_ads","method":"POST","path":"/customers/1000000001/campaigns:mutate","body":{"operations":[]}
    })).unwrap();
    let c = a.db();
    let old = create(&a, &c, "b", "t", &request).unwrap();
    c.execute(
        "INSERT INTO bot_resource_limits VALUES('b','google_ads','[]',1)",
        [],
    )
    .unwrap();
    revoke_connector_writes(&a, &c).unwrap();
    let status = |action: &Value| {
        c.query_row(
            "SELECT status FROM connector_actions WHERE id=?1",
            [action["id"].as_str().unwrap()],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    assert_ne!(status(&old), "pending");
    assert_eq!(status(&mail), "pending");
    assert!(create(&a, &c, "b", "t", &request).is_err());
}

#[test]
fn company_space_approval_shows_destination_and_outcome_without_private_content() {
    let connector = bot_tools::COMPANY_SPACE;
    let raw = json!({
        "connector": connector,
        "request": {"path":"/space/table","body":{
            "edit":{"path":"Sales/notes.table","add":[{"Name":"fixture private value"}]}
        }},
        "result":{"error":"Invalid row value: fixture private value"}
    });
    let card = present(raw);
    assert_eq!(card["request"]["body"], json!({"path":"Sales/notes.table"}));
    assert_eq!(card["result"], json!({"error":"执行失败"}));
    assert!(!card.to_string().contains("fixture private value"));

    let malformed = present(json!({
        "connector": connector,
        "request":{"path":"/space/move","body":{
            "path":"Sales/source.md","to":{"secret":"fixture private value"},"name":"draft"
        }},
        "result":{"status":200,"body":{"contents":"fixture private value"}}
    }));
    assert_eq!(
        malformed["request"]["body"],
        json!({
            "path":"Sales/source.md","to":null,"name":"draft"
        })
    );
    assert_eq!(malformed["result"], json!({"status":200}));
    assert!(!malformed.to_string().contains("fixture private value"));
}

#[tokio::test]
async fn an_approval_cannot_restore_a_connector_revoked_after_it_was_requested() {
    let a = fixture();
    a.shutting_down.store(true, Ordering::SeqCst);
    let action = make(&a);
    let Json(updated) = bot_config::patch(
        State(a.clone()),
        Path("b".into()),
        Json(json!({"connectors":[]})),
    )
    .await
    .unwrap();
    assert_eq!(updated["connectors"], json!([]));

    let Json(done) = approve(
        State(a),
        Path(action["id"].as_str().unwrap().into()),
        Json(Decision {
            payload_hash: action["payload_hash"].as_str().unwrap().into(),
            always: false,
            thread: false,
            allow_ssh_command: false,
        }),
    )
    .await
    .unwrap();
    assert_eq!(done["status"], "failed");
    assert_eq!(
        done["result"]["error"],
        "This bot has not been given that connector"
    );
}

#[test]
fn restart_marks_inflight_approval_unknown_with_the_same_audit_outcome() {
    let a = fixture();
    let action = make(&a);
    let c = a.db.lock().unwrap();
    c.execute(
        "UPDATE connector_actions SET status='approved' WHERE id=?1",
        [action["id"].as_str().unwrap()],
    )
    .unwrap();
    init(&c).unwrap();
    init(&c).unwrap();
    assert_eq!(
        get(&a, &c, action["id"].as_str().unwrap()).unwrap()["status"],
        "unknown"
    );
    let mut q = c
        .prepare("SELECT data FROM events WHERE task_id='t' AND kind='connector_action_finished'")
        .unwrap();
    let events = q
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(events.len(), 1);
    let event: Value = serde_json::from_str(&events[0]).unwrap();
    assert_eq!(event["action_id"], action["id"]);
    assert_eq!(event["status"], "unknown");
}
fn group_action(a: &App) -> Value {
    a.db.lock().unwrap().execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('room','Group','room',''); INSERT INTO room_members(room_id,bot_id,position) VALUES('room','b',0); INSERT INTO room_runs(task_id,room_id,hops) VALUES('t','room',2);").unwrap();
    make(a)
}
#[test]
fn a_group_shows_its_members_action_cards() {
    let a = fixture();
    let action = group_action(&a);
    let c = a.db.lock().unwrap();
    assert_eq!(in_thread(&a, &c, "room", "").unwrap(), vec![action]);
    assert_eq!(pending_count(&c, "room").unwrap(), 1);
}
#[tokio::test]
async fn an_action_result_continues_in_its_original_group() {
    let a = fixture();
    a.shutting_down.store(true, Ordering::SeqCst);
    let action = group_action(&a);
    let id = action["id"].as_str().unwrap().to_owned();
    let _ = approve(
        State(a.clone()),
        Path(id),
        Json(Decision {
            payload_hash: action["payload_hash"].as_str().unwrap().into(),
            always: false,
            thread: false,
            allow_ssh_command: false,
        }),
    )
    .await
    .unwrap();
    let c = a.db.lock().unwrap();
    let task: String = c
        .query_row("SELECT task_id FROM bot_messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rooms::room_of(&c, &task).as_deref(), Some("room"));
    let private: i64 = c
        .query_row(
            "SELECT count(*) FROM bot_chat_entries WHERE task_id=?1 AND bot_id='b'",
            [&task],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(private, 0);
}
fn asked(a: &App) -> Value {
    ask(
        a,
        &a.db.lock().unwrap(),
        "b",
        "t",
        json!([{"question":"看什么比赛","options":["NBA"],"multiple":false}]),
    )
    .unwrap()
}
fn reply(action: &Value, text: &str) -> Json<Answer> {
    Json(Answer {
        payload_hash: action["payload_hash"].as_str().unwrap().into(),
        text: text.into(),
        secret: None,
        secrets: None,
        skip: false,
    })
}
fn messages(a: &App) -> Vec<(String, Option<String>)> {
    a.db.lock()
        .unwrap()
        .prepare("SELECT t.prompt,m.origin FROM bot_messages m JOIN tasks t ON t.id=m.task_id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}
#[tokio::test]
async fn an_answer_becomes_the_owners_message_once() {
    let a = fixture();
    let action = asked(&a);
    let id = action["id"].as_str().unwrap().to_string();
    assert_eq!(pending_count(&a.db.lock().unwrap(), "b").unwrap(), 1);
    for _ in 0..2 {
        let done = answer(State(a.clone()), Path(id.clone()), reply(&action, "NBA"))
            .await
            .unwrap();
        assert_eq!(done.0["status"], "answered");
    }
    assert_eq!(messages(&a), [("NBA".into(), Some("user".into()))]);
}
#[cfg(unix)]
#[tokio::test]
async fn an_answer_stays_pending_when_its_message_cannot_be_saved() {
    use std::os::unix::fs::PermissionsExt;
    for (secret, original) in [
        (false, None),
        (true, None),
        (true, Some("export KEY='old'\nexport OTHER='keep'\n")),
    ] {
        for at_commit in [false, true] {
            let mut a = fixture();
            let d = tempfile::tempdir().unwrap();
            if secret {
                sign_in_for_vault(&mut a, &d.path().join("private"));
            }
            let file = d.path().join(upgrade::SECRETS);
            if let Some(original) = original {
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(&file, original).unwrap();
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
            }
            a.db.lock()
                .unwrap()
                .execute(
                    "INSERT OR REPLACE INTO task_context VALUES('t','codex',?1,0)",
                    [d.path().to_str().unwrap()],
                )
                .unwrap();
            let action = if secret {
                ask(
                    &a,
                    &a.db.lock().unwrap(),
                    "b",
                    "t",
                    json!([{"question":"key", "secret":"KEY"}]),
                )
                .unwrap()
            } else {
                asked(&a)
            };
            let id = action["id"].as_str().unwrap().to_owned();
            a.db.lock().unwrap().execute_batch(if at_commit {
        "CREATE TABLE refuse_commit (bot TEXT REFERENCES bots(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER refuse_answer AFTER INSERT ON tasks BEGIN INSERT INTO refuse_commit VALUES('absent'); END;"
    } else {
        "CREATE TRIGGER refuse_answer BEFORE INSERT ON tasks BEGIN SELECT RAISE(ABORT,'message write failed'); END;"
    }).unwrap();
            let mut answer_body = reply(&action, "NBA");
            if secret {
                answer_body.0.secret = Some("replacement-dummy".into());
            }
            assert!(answer(State(a.clone()), Path(id.clone()), answer_body)
                .await
                .is_err());
            {
                let c = a.db.lock().unwrap();
                assert_eq!(get(&a, &c, &id).unwrap()["status"], "pending");
                let finished: i64 = c
                    .query_row(
                        "SELECT count(*) FROM events WHERE kind='connector_action_finished'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(finished, 0);
            }
            assert!(messages(&a).is_empty());
            if secret {
                assert_eq!(vault_items(&a).await, json!([]));
                assert!(crate::vault::bot_keys(&a, "b", "t").unwrap().is_empty());
            }
            match original {
                Some(original) => {
                    assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
                    assert_eq!(
                        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                        0o640
                    );
                }
                None => assert!(!file.exists()),
            }
        }
    }
}
#[tokio::test]
async fn only_a_question_takes_an_answer() {
    let a = fixture();
    let action = make(&a);
    let id = action["id"].as_str().unwrap().to_string();
    let refused = answer(State(a.clone()), Path(id), reply(&action, "x")).await;
    assert_eq!(refused.unwrap_err().0, StatusCode::BAD_REQUEST);
    assert!(messages(&a).is_empty());
}
#[test]
fn asking_again_replaces_the_card_and_a_reply_closes_it() {
    let a = fixture();
    let first = asked(&a);
    let c = a.db.lock().unwrap();
    let mut questions = first["request"]["body"]["questions"].clone();
    questions[0]["options"] = json!(["NBA", "英超"]);
    let second = ask(&a, &c, "b", "t", questions).unwrap();
    assert_eq!(
        get(&a, &c, first["id"].as_str().unwrap()).unwrap()["status"],
        "expired"
    );
    assert_eq!(pending_count(&c, "b").unwrap(), 1);
    answer_in_chat(&c, "b", "", None).unwrap();
    assert_eq!(
        get(&a, &c, second["id"].as_str().unwrap()).unwrap()["status"],
        "answered"
    );
    assert_eq!(pending_count(&c, "b").unwrap(), 0);
}
#[test]
fn retrying_a_pending_question_keeps_its_card_and_deadline() {
    let a = fixture();
    let first = asked(&a);
    let c = a.db.lock().unwrap();
    let id = first["id"].as_str().unwrap();
    // Make a renewed deadline detectable even when both calls run in the same second.
    let until = crate::time_util::now() + 3600;
    c.execute(
        "UPDATE connector_actions SET expires_at=?1 WHERE id=?2",
        params![until, id],
    )
    .unwrap();
    let retry = ask(
        &a,
        &c,
        "b",
        "t",
        first["request"]["body"]["questions"].clone(),
    )
    .unwrap();
    assert_eq!(retry["id"], id);
    assert_eq!(retry["expires_at"], until);
    assert_eq!(get(&a, &c, id).unwrap()["expires_at"], until);
    assert_eq!(pending_count(&c, "b").unwrap(), 1);
    let events: (i64, i64) = c
        .query_row(
            "SELECT count(*) FILTER (WHERE kind='connector_action'),
                count(*) FILTER (WHERE kind='connector_action_finished')
         FROM events WHERE task_id='t'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(events, (1, 0));
}
#[test]
fn identical_questions_do_not_reuse_timed_out_answered_or_other_tasks_cards() {
    let a = fixture();
    let first = asked(&a);
    let c = a.db.lock().unwrap();
    let repeat = |task: &str| {
        ask(
            &a,
            &c,
            "b",
            task,
            first["request"]["body"]["questions"].clone(),
        )
        .unwrap()
    };
    c.execute(
        "UPDATE connector_actions SET expires_at=0 WHERE id=?1",
        [first["id"].as_str().unwrap()],
    )
    .unwrap();
    let fresh = repeat("t");
    assert_ne!(fresh["id"], first["id"]);
    answer_in_chat(&c, "b", "", None).unwrap();
    assert_eq!(
        get(&a, &c, fresh["id"].as_str().unwrap()).unwrap()["status"],
        "answered"
    );
    let again = repeat("t");
    assert_ne!(again["id"], fresh["id"]);
    assert_eq!(again["status"], "pending");
    c.execute(
        "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('next','b','p','running','n')",
        [],
    ).unwrap();
    let next = repeat("next");
    assert_ne!(next["id"], again["id"]);
    assert_eq!(next["task_id"], "next");
    assert_eq!(pending_count(&c, "b").unwrap(), 1);
}
#[tokio::test]
async fn rejection_is_final_noted_in_chat_and_starts_nothing() {
    let a = fixture();
    let action = make(&a);
    let id = action["id"].as_str().unwrap().to_string();
    let hash = action["payload_hash"].as_str().unwrap().to_string();
    assert_eq!(
        reject(
            State(a.clone()),
            Path(id.clone()),
            Json(Decision {
                payload_hash: "wrong".into(),
                always: false,
                thread: false,
                allow_ssh_command: false,
            })
        )
        .await
        .unwrap_err()
        .0,
        StatusCode::CONFLICT
    );
    let done = reject(
        State(a.clone()),
        Path(id.clone()),
        Json(Decision {
            payload_hash: hash.clone(),
            always: false,
            thread: false,
            allow_ssh_command: false,
        }),
    )
    .await
    .unwrap();
    assert_eq!(done["status"], "rejected");
    let again = approve(
        State(a.clone()),
        Path(id),
        Json(Decision {
            payload_hash: hash,
            always: false,
            thread: false,
            allow_ssh_command: false,
        }),
    )
    .await
    .unwrap();
    assert_eq!(again["status"], "rejected");
    let c = a.db.lock().unwrap();
    assert_eq!(
        c.query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(pending_count(&c, "b").unwrap(), 0);
}
#[tokio::test]
async fn a_card_pins_the_verified_account_and_replacing_a_login_retires_only_its_cards() {
    let a = fixture();
    let signed_in = |owner: &str| {
        a.connectors
            .store
            .update("gmail", |entry| {
                entry.verified_at = Some("2026-01-01T00:00:00Z".into());
                entry.account = Some(owner.to_owned());
            })
            .unwrap()
    };
    signed_in("first@example.invalid");
    let first = make(&a);
    assert_eq!(first[ACCOUNT], "first@example.invalid");
    assert_eq!(first["request"], serde_json::to_value(request()).unwrap());
    signed_in("next@example.invalid");
    let next = make(&a);
    assert_ne!(first["payload_hash"], next["payload_hash"]);
    let id = first["id"].as_str().unwrap();
    let decision = |card: &Value| {
        Json(Decision {
            payload_hash: card["payload_hash"].as_str().unwrap().to_owned(),
            always: false,
            thread: false,
            allow_ssh_command: false,
        })
    };
    let old = get(&a, &a.db(), id).unwrap();
    assert_eq!(old[ACCOUNT], first[ACCOUNT]);
    assert!(matches!(
        approve(State(a.clone()), Path(id.to_owned()), decision(&next)).await,
        Err(ApiError(StatusCode::CONFLICT, _))
    ));
    let refused = approve(State(a.clone()), Path(id.to_owned()), decision(&first))
        .await
        .unwrap();
    assert_eq!(refused["status"], "failed");
    assert!(refused["result"].to_string().contains("account changed"));
    let card = |service: &str| {
        create(
            &a,
            &a.db(),
            "b",
            "t",
            &ConnectorRequest {
                connector: service.into(),
                ..request()
            },
        )
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let calendar = card("calendar");
    let unrelated = card("github");
    crate::forget_grants(&a, "gmail").unwrap();
    let c = a.db();
    for (id, status) in [
        (id, "failed"),
        (next["id"].as_str().unwrap(), "cancelled"),
        (calendar.as_str(), "cancelled"),
        (unrelated.as_str(), "pending"),
    ] {
        assert_eq!(get(&a, &c, id).unwrap()["status"], status);
    }
}
#[test]
fn only_a_real_retry_inherits_an_identical_connector_receipt() {
    for status in [
        "executed",
        "approved",
        "unknown",
        "pending",
        "failed",
        "cancelled",
    ] {
        let a = fixture();
        let action = make(&a);
        {
            let c = a.db();
            c.execute_batch(r#"
                UPDATE tasks SET status='interrupted' WHERE id='t';
                INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES
                 ('again','b','send mail','failed','k2'),('last','b','send mail','running','k3');
                INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason) VALUES
                 ('m1','b','one','t','{"retried":true}','fresh',''),
                 ('m2','b','two','again','{"retried":true,"retry_of":"t"}','fresh',''),
                 ('m3','b','three','last','{"retry_of":"again"}','fresh','');
                INSERT INTO task_access(task_id,access,connectors,computer_use) VALUES('last','workspace',NULL,0);
            "#).unwrap();
            c.execute(
                "UPDATE connector_actions SET status=?1,result='private-result'",
                [status],
            )
            .unwrap();
        }
        let submit = || submit_prepared(&a, "b", "last", &request(), || Ok(())).unwrap();
        let reply = submit();
        let protected = !matches!(status, "failed" | "cancelled");
        assert_eq!(
            reply["action_id"] == action["id"],
            protected,
            "{status}: {reply}"
        );
        assert!(!reply.to_string().contains("private-result"));
        if protected {
            assert_eq!(
                reply["status"],
                if status == "pending" {
                    "pending_approval"
                } else {
                    status
                }
            );
            a.db()
                .execute(
                    "UPDATE bot_messages SET payload='{}' WHERE task_id='last'",
                    [],
                )
                .unwrap();
            assert_ne!(
                submit()["action_id"],
                action["id"],
                "a fresh request is independent"
            );
        }
    }
}

#[tokio::test]
async fn approval_runs_the_stored_request_once_and_reports_back() {
    let a = fixture();
    let action = make(&a);
    let id = action["id"].as_str().unwrap().to_string();
    let hash = action["payload_hash"].as_str().unwrap().to_string();
    // Nothing is connected, so execution fails honestly; the owner still gets the outcome.
    let done = approve(
        State(a.clone()),
        Path(id.clone()),
        Json(Decision {
            payload_hash: hash.clone(),
            always: false,
            thread: false,
            allow_ssh_command: false,
        }),
    )
    .await
    .unwrap();
    assert_eq!(done["status"], "failed");
    let retry = approve(
        State(a.clone()),
        Path(id.clone()),
        Json(Decision {
            payload_hash: hash,
            always: false,
            thread: false,
            allow_ssh_command: false,
        }),
    )
    .await
    .unwrap();
    assert_eq!(retry["status"], "failed");
    wait_workers(&a).await;
    let c = a.db.lock().unwrap();
    let follow_ups: i64 = c
        .query_row(
            "SELECT count(*) FROM bot_messages WHERE origin='system' AND request_id=?1",
            [format!("action:{id}")],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(follow_ups, 1);
}

#[tokio::test]
async fn a_write_refused_inside_a_200_is_failed_and_can_be_retried() {
    let a = fixture();
    a.shutting_down.store(true, Ordering::SeqCst);
    let upstream = axum::Router::new()
        .fallback(|| async { Json(json!({"ok":false,"error":"channel_not_found"})) });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    a.connectors
        .oauth_test_base(format!("http://{}", listener.local_addr().unwrap()));
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    a.connectors
        .save("slack", json!({"api_token":"fixture"}).as_object().unwrap())
        .unwrap();
    let request: ConnectorRequest = serde_json::from_value(json!({
        "connector":"slack","method":"POST","path":"/chat.postMessage","body":{"channel":"C0","text":"hi"}
    }))
    .unwrap();
    let action = create(&a, &a.db(), "b", "t", &request).unwrap();
    let done = approve(
        State(a.clone()),
        Path(action["id"].as_str().unwrap().into()),
        Json(Decision {
            payload_hash: action["payload_hash"].as_str().unwrap().into(),
            always: false,
            thread: false,
            allow_ssh_command: false,
        }),
    )
    .await
    .unwrap();
    server.abort();
    assert_eq!(done["result"]["data"]["error"], "channel_not_found");
    assert_eq!(done["status"], "failed");
    a.db()
        .execute_batch(
            r#"INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('last','b','send mail','running','k2');
               INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason) VALUES
                ('m1','b','one','t','{"retried":true}','fresh',''),('m2','b','two','last','{"retry_of":"t"}','fresh','');
               INSERT INTO task_access(task_id,access,connectors,computer_use) VALUES('last','workspace',NULL,0);"#,
        )
        .unwrap();
    let again = submit_prepared(&a, "b", "last", &request, || Ok(())).unwrap();
    assert_eq!(again["status"], "pending_approval");
    assert_ne!(again["action_id"], action["id"]);
}

#[test]
fn a_write_whose_answer_was_lost_is_unknown() {
    let status = |status: u64| Ok(json!({"status":status,"data":{"message":"Server Error"}}));
    let error = |text: &str| Err(text.to_owned());
    let request = serde_json::from_value(
        json!({"connector":"github","method":"POST","path":"/repos/o/r/issues"}),
    )
    .unwrap();
    for (outcome, expected) in [
        (status(201), "executed"),
        (status(502), "unknown"),
        (status(504), "unknown"),
        (status(503), "failed"),
        (status(422), "failed"),
        (
            error("Connector request failed (network, TLS or timeout)"),
            "unknown",
        ),
        (error("Notion did not finish its answer"), "unknown"),
        (error(mail::MAYBE_SENT), "unknown"),
        (error("Could not reach GitHub"), "failed"),
        (error("the token endpoint answered HTTP 502"), "failed"),
        (error("GitHub is not connected"), "failed"),
    ] {
        assert_eq!(
            decisions::became(&request, &outcome),
            expected,
            "{outcome:?}"
        );
    }
}

#[test]
fn only_a_proven_refusal_inside_a_200_counts_as_failed() {
    let settled = |connector: &str, path: &str, data: Value| {
        let request = serde_json::from_value(
            json!({"connector":connector,"method":"POST","path":path,"body":{}}),
        )
        .unwrap();
        decisions::settled(&request, &json!({"status":200,"data":data}))
    };
    for (data, expected) in [
        (json!({"ok":true}), "executed"),
        (json!({"ok":false,"error":"not_in_channel"}), "failed"),
        (json!({"ok":false,"error":"internal_error"}), "unknown"),
        (json!({"ok":false}), "unknown"),
        (json!("cut short"), "executed"),
    ] {
        assert_eq!(settled("slack", "/chat.postMessage", data), expected);
    }
    let refused = |path: Value| json!([{"type":"NOT_FOUND","path":path}]);
    for (data, expected) in [
        (json!({"data":{"add":{"id":1}}}), "executed"),
        (
            json!({"data":{"add":null},"errors":refused(json!(["add"]))}),
            "failed",
        ),
        // The first mutation took effect.
        (
            json!({"data":{"add":{"id":1},"close":null},"errors":refused(json!(["close"]))}),
            "executed",
        ),
        // The write ran and reading its answer back failed.
        (
            json!({"data":{"add":null},"errors":refused(json!(["add","node","id"]))}),
            "unknown",
        ),
        (
            json!({"data":{"add":null,"close":null},"errors":refused(json!(["close"]))}),
            "unknown",
        ),
        (
            json!({"errors":[{"message":"Field 'x' doesn't exist","locations":[{"line":1}]}]}),
            "failed",
        ),
        (
            json!({"errors":[{"message":"Something went wrong while executing your query."}]}),
            "unknown",
        ),
        (
            json!({"data":null,"errors":[{"message":"Something went wrong","locations":[]}]}),
            "unknown",
        ),
    ] {
        assert_eq!(
            settled("github", "/graphql", data.clone()),
            expected,
            "{data}"
        );
    }
    // Other apps answer in their own words.
    assert_eq!(
        settled("github", "/repos/o/r/issues", json!({"errors":["x"]})),
        "executed"
    );
}

#[tokio::test]
async fn chained_approval_results_keep_only_the_original_model() {
    let a = fixture();
    a.shutting_down.store(true, Ordering::SeqCst);
    let model = json!({"provider":"codex","vendor":"fixture-vendor","model":"selected-model"});
    let payload = json!({"mentions":{"model":model,"plugins":["gmail"]}});
    {
        let c = a.db.lock().unwrap();
        c.execute("INSERT INTO bot_metadata(bot_id,model,vendor) VALUES('b','default-model','fixture-vendor')", []).unwrap();
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason) VALUES('m','b','original','t',?1,'fresh','')",
            [payload.to_string()],
        ).unwrap();
    }
    let computer: ConnectorRequest = serde_json::from_value(json!({
        "connector":computer::CONNECTOR,"method":"POST","path":"/Fixture",
        "body":{"computer":"fixture","app":"fixture","name":"Fixture"}
    }))
    .unwrap();
    let mut previous = "t".to_owned();
    for (request, status) in [(request(), "failed"), (computer, "executed")] {
        // No connector is connected and the computer grant only writes to this in-memory DB.
        let action = create(&a, &a.db.lock().unwrap(), "b", &previous, &request).unwrap();
        let id = action["id"].as_str().unwrap();
        let done = approve(
            State(a.clone()),
            Path(id.to_owned()),
            Json(Decision {
                payload_hash: action["payload_hash"].as_str().unwrap().into(),
                always: false,
                thread: false,
                allow_ssh_command: false,
            }),
        )
        .await
        .unwrap();
        assert_eq!(done["status"], status);
        let c = a.db.lock().unwrap();
        previous = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE origin='system' AND request_id=?1",
                [format!("action:{id}")],
                |r| r.get(0),
            )
            .unwrap();
        let mentions = bot_workbench::mentions::for_task(&c, &previous)
            .unwrap()
            .unwrap();
        assert_eq!(json!(mentions), json!({"model":model}));
        let mut choice = bot_config::model_choice(&c, "b");
        assert_eq!(choice.model.as_deref(), Some("default-model"));
        assert!(mentions.apply_model("claude", &mut choice).is_err());
        let mut changed_vendor = bot_config::ModelChoice {
            vendor: None,
            ..choice.clone()
        };
        assert!(mentions.apply_model("codex", &mut changed_vendor).is_err());
        assert!(mentions.apply_model("codex", &mut choice).unwrap());
        assert_eq!(choice.model.as_deref(), Some("selected-model"));
    }
    // Hold the bot with a task outside chat so a regular send queues without launching a CLI.
    a.db.lock().unwrap().execute(
        "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('busy','b','fixture','running','busy')",
        [],
    ).unwrap();
    a.shutting_down.store(false, Ordering::SeqCst);
    let sent = bot_workbench::send(
        State(a.clone()),
        Path("b".into()),
        Json(
            serde_json::from_value(json!({"content":"next message","request_id":"next"})).unwrap(),
        ),
    )
    .await
    .unwrap();
    let c = a.db.lock().unwrap();
    assert!(
        bot_workbench::mentions::for_task(&c, sent["task"]["id"].as_str().unwrap())
            .unwrap()
            .is_none()
    );
    assert_eq!(
        bot_config::model_choice(&c, "b").model.as_deref(),
        Some("default-model")
    );
}

#[test]
fn expired_and_interrupted_actions_never_run_later() {
    let a = fixture();
    let action = make(&a);
    let c = a.db.lock().unwrap();
    c.execute("UPDATE connector_actions SET expires_at=0", [])
        .unwrap();
    sweep(&c).unwrap();
    sweep(&c).unwrap();
    assert_eq!(
        get(&a, &c, action["id"].as_str().unwrap()).unwrap()["status"],
        "expired"
    );
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM events WHERE kind='connector_action_finished'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    c.execute("UPDATE connector_actions SET status='approved'", [])
        .unwrap();
    init(&c).unwrap();
    assert_eq!(
        get(&a, &c, action["id"].as_str().unwrap()).unwrap()["status"],
        "unknown"
    );
}
#[tokio::test]
async fn an_approval_nobody_answered_in_a_day_is_told_to_the_bot_but_a_question_is_not() {
    let a = fixture();
    let action = make(&a);
    let question = ask(
        &a,
        &a.db.lock().unwrap(),
        "b",
        "t",
        json!([{"question":"Which one?"}]),
    )
    .unwrap();
    a.db.lock()
        .unwrap()
        .execute("UPDATE connector_actions SET expires_at=0", [])
        .unwrap();
    sweep_app(&a).unwrap();
    crate::wait_workers(&a).await;
    {
        let c = a.db.lock().unwrap();
        let told = |card: &Value| {
            c.query_row(
                "SELECT t.prompt FROM bot_messages m JOIN tasks t ON t.id=m.task_id
                 WHERE m.origin='system' AND m.request_id=?1",
                [format!("{REQUEST_PREFIX}{}", card["id"].as_str().unwrap())],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .unwrap()
        };
        assert!(told(&action)
            .unwrap()
            .contains("24 小时没人批准，已经过期，没有执行"));
        assert_eq!(told(&question), None);
        assert_eq!(
            get(&a, &c, action["id"].as_str().unwrap()).unwrap()["status"],
            "expired"
        );
    }

    // A soft-deleted Bot is not woken when an old approval expires.
    let dead = fixture();
    let dead_action = make(&dead);
    {
        let c = dead.db.lock().unwrap();
        c.execute(
            "INSERT INTO bot_metadata(bot_id,deleted_at) VALUES('b','2026-12-06T00:00:00Z')
             ON CONFLICT(bot_id) DO UPDATE SET deleted_at=excluded.deleted_at",
            [],
        )
        .unwrap();
        c.execute("UPDATE connector_actions SET expires_at=0", [])
            .unwrap();
    }
    sweep_app(&dead).unwrap();
    crate::wait_workers(&dead).await;
    let c = dead.db.lock().unwrap();
    let woken: i64 = c
        .query_row(
            "SELECT count(*) FROM bot_messages WHERE origin='system' AND request_id=?1",
            [format!(
                "{REQUEST_PREFIX}{}",
                dead_action["id"].as_str().unwrap()
            )],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(woken, 0);
}
#[tokio::test]
async fn a_failed_file_sweep_still_wakes_the_bot_of_an_expired_approval() {
    let mut a = fixture();
    let data = tempfile::tempdir().unwrap();
    a.data = std::sync::Arc::new(data.path().to_path_buf());
    // Not a folder, so listing it fails.
    std::fs::write(data.path().join("github-push-bundles"), "").unwrap();
    make(&a);
    a.db()
        .execute("UPDATE connector_actions SET expires_at=0", [])
        .unwrap();
    assert!(sweep_app(&a).is_err());
    crate::wait_workers(&a).await;
    let status: String = a
        .db()
        .query_row(
            "SELECT t.status FROM tasks t JOIN bot_messages m ON m.task_id=t.id
             WHERE m.origin='system'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_ne!(status, "queued");
}
#[test]
fn a_pending_key_card_waits_for_its_answer() {
    let a = fixture();
    let key = ask(
        &a,
        &a.db.lock().unwrap(),
        "b",
        "t",
        json!([{"question":"key","secret":"KEY"}]),
    )
    .unwrap();
    let unrelated = make(&a);
    let c = a.db.lock().unwrap();
    sweep(&c).unwrap();
    assert_eq!(
        get(&a, &c, key["id"].as_str().unwrap()).unwrap()["status"],
        "pending"
    );
    assert_eq!(
        get(&a, &c, unrelated["id"].as_str().unwrap()).unwrap()["status"],
        "pending"
    );
}
#[test]
fn the_waiting_list_holds_what_can_still_be_decided_and_the_row_that_leads_to_it() {
    let a = fixture();
    let own = make(&a);
    asked(&a);
    let c = a.db.lock().unwrap();
    // b hands a job to w; w also speaks in a group; a deleted Bot left a card behind.
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('w','worker','codex','/tmp'),('room','Group','room',''),('gone','gone','codex','/tmp');
         INSERT INTO bot_metadata(bot_id,deleted_at) VALUES('gone','2026-01-01T00:00:00Z');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('d','w','handed','completed','k2'),('g','w','in group','completed','k3'),('x','gone','left','completed','k4');
         INSERT INTO delegations(task_id,parent_task,from_bot,hops) VALUES('d','t','b',1);
         INSERT INTO room_runs(task_id,room_id,hops) VALUES('g','room',0);",
    )
    .unwrap();
    let handed = create(&a, &c, "w", "d", &request()).unwrap();
    let grouped = create(&a, &c, "w", "g", &request()).unwrap();
    create(&a, &c, "gone", "x", &request()).unwrap();
    let decided = create(&a, &c, "b", "t", &request()).unwrap();
    let late = create(&a, &c, "b", "t", &request()).unwrap();
    c.execute(
        "UPDATE connector_actions SET status='rejected' WHERE id=?1",
        [decided["id"].as_str().unwrap()],
    )
    .unwrap();
    c.execute(
        "UPDATE connector_actions SET expires_at=0 WHERE id=?1",
        [late["id"].as_str().unwrap()],
    )
    .unwrap();
    let mut listed = waiting_actions(&a, &c)
        .unwrap()
        .into_iter()
        .map(|action| {
            // The card carries what a decision needs, as the chat's does.
            assert_eq!(action["status"], "pending");
            assert!(action["payload_hash"]
                .as_str()
                .is_some_and(|h| !h.is_empty()));
            assert!(action["request"].is_object());
            (action["id"].clone(), action["home"].clone())
        })
        .collect::<Vec<_>>();
    let mut expected = vec![
        (own["id"].clone(), json!("b")),
        (handed["id"].clone(), json!("b")),
        (grouped["id"].clone(), json!("room")),
    ];
    let order = |row: &(Value, Value)| row.0.as_str().unwrap().to_owned();
    listed.sort_by_key(order);
    expected.sort_by_key(order);
    assert_eq!(listed, expected);
}
#[tokio::test]
async fn a_secure_card_keeps_all_named_fields_in_one_item_and_out_of_the_chat() {
    let mut a = fixture();
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    sign_in_for_vault(&mut a, &root.join("private"));
    // New cards must remain readable even when the old workspace is unavailable.
    a.shutting_down.store(true, Ordering::SeqCst);
    let action = ask(
        &a,
        &a.db(),
        "b",
        "t",
        json!([{
            "question":"API", "options":[], "secret":"SERVICE_ACCOUNT",
            "secret_fields":["OpenID","AppKey","base_url","productCode"]
        }]),
    )
    .unwrap();
    let id = action["id"].as_str().unwrap().to_owned();
    let values = json!({"OpenID":"fixture-id","AppKey":"fixture-private",
        "base_url":"https://service.example.invalid","productCode":"fixture-product"});
    let submit = |value: Value| {
        let mut typed = reply(&action, "secret");
        typed.0.secret = Some(value.to_string());
        answer(State(a.clone()), Path(id.clone()), typed)
    };
    for malformed in [
        json!("opaque"),
        json!({"AppKey":"fixture-private"}),
        {
            let mut v = values.clone();
            v["OpenID"] = json!("   ");
            v
        },
        {
            let mut v = values.clone();
            v["extra"] = json!("fixture-extra");
            v
        },
    ] {
        assert!(submit(malformed).await.is_err());
        assert!(messages(&a).is_empty());
        assert!(crate::vault::bot_keys(&a, "b", "t").unwrap().is_empty());
    }
    let _ = submit(values.clone()).await.unwrap();
    let _ = submit(values.clone()).await.unwrap();
    let staged = crate::vault::bot_keys(&a, "b", "t").unwrap();
    assert_eq!(staged.len(), 1);
    assert_eq!(
        serde_json::from_str::<Value>(&staged["SERVICE_ACCOUNT"]).unwrap(),
        values
    );
    let Json(listing) = crate::vault::list(State(a.clone()), HeaderMap::new())
        .await
        .unwrap();
    assert_eq!(listing["items"], json!([]));
    let items = listing["bots"][0]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["template"], "custom");
    let chat = messages(&a);
    assert_eq!(chat.len(), 1);
    let mask = crate::vault::vault_tokens(staged.values().map(String::as_str));
    for field in values
        .as_object()
        .unwrap()
        .values()
        .map(|v| v.as_str().unwrap())
    {
        assert!(!listing.to_string().contains(field));
        assert!(!chat[0].0.contains(field));
        assert!(mask.iter().any(|v| v == field));
    }
}

#[tokio::test]
async fn a_key_the_owner_types_goes_only_to_the_current_bot_vault() {
    use tower::ServiceExt;
    let mut a = fixture();
    let d = tempfile::tempdir().unwrap();
    // The workspace guard refuses a project path through a symlink (macOS's /var is one).
    let root = d.path().canonicalize().unwrap();
    let private = root.join("private");
    sign_in_for_vault(&mut a, &private);
    let project = root.to_str().unwrap();
    a.db.lock()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO task_context VALUES('t','codex',?1,0)",
            [project],
        )
        .unwrap();
    let file = root.join(upgrade::SECRETS);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        "export OLD='keep export X'\nexport WEATHER_KEY='stale'\n",
    )
    .unwrap();
    let action = ask(
        &a,
        &a.db.lock().unwrap(),
        "b",
        "t",
        json!([{"question":"天气服务的密钥","options":[],"multiple":false,"secret":"WEATHER_KEY"}]),
    )
    .unwrap();
    let id = action["id"].as_str().unwrap().to_owned();
    let fixture_value = 123_456_789_012_345_u64;
    let malformed =
        json!({"payload_hash":action["payload_hash"], "secret":fixture_value, "text":"（已填写）"});
    let response = router(a.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/actions/{id}/answer"))
                .header(header::HOST, format!("localhost:{}", crate::port()))
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-csrf-token", &a.csrf)
                .body(axum::body::Body::from(malformed.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let bytes = axum::body::to_bytes(response.into_body(), 16 * 1024)
        .await
        .unwrap();
    assert!(!std::str::from_utf8(&bytes)
        .unwrap()
        .contains(&fixture_value.to_string()));
    a.shutting_down.store(true, Ordering::SeqCst);
    let mut typed = reply(&action, "（已填写）");
    typed.0.secret = Some("invalid\0key".into());
    assert!(answer(State(a.clone()), Path(id.clone()), typed)
        .await
        .is_err());
    // A card that no longer matches what was shown writes nothing.
    let mut typed = reply(&action, "（已填写）");
    typed.0.secret = Some("from-a-stale-tab".into());
    typed.0.payload_hash = "other".into();
    assert!(answer(State(a.clone()), Path(id.clone()), typed)
        .await
        .is_err());
    assert_eq!(vault_items(&a).await, json!([]));

    // The key must not change in the project or finish the approval if the vault cannot save it.
    std::fs::remove_dir(&private).unwrap();
    std::fs::write(&private, "blocked directory").unwrap();
    let mut typed = reply(&action, "（已填写）");
    typed.0.secret = Some("cannot-save".into());
    assert!(answer(State(a.clone()), Path(id.clone()), typed)
        .await
        .is_err());
    assert_eq!(upgrade::kept_values(project), ["keep export X", "stale"]);
    assert_eq!(
        get(&a, &a.db.lock().unwrap(), &id).unwrap()["status"],
        "pending"
    );
    std::fs::remove_file(&private).unwrap();
    std::fs::create_dir(&private).unwrap();

    let key = "sk-it's-secret\nfixture-second-line\n";
    let mut typed = reply(&action, "（已填写）");
    typed.0.secret = Some(key.into());
    let _ = answer(State(a.clone()), Path(id.clone()), typed)
        .await
        .unwrap();
    // Answering it again leaves the key it took.
    let mut typed = reply(&action, "（已填写）");
    typed.0.secret = Some("again".into());
    let _ = answer(State(a.clone()), Path(id.clone()), typed)
        .await
        .unwrap();
    assert_eq!(upgrade::kept_values(project), ["keep export X", "stale"]);
    assert_eq!(vault_items(&a).await, json!([]));
    let Json(vault) = crate::vault::list(State(a.clone()), HeaderMap::new())
        .await
        .unwrap();
    let items = vault["bots"][0]["items"].clone();
    assert_eq!(
        crate::vault::bot_keys(&a, "b", "t").unwrap()["WEATHER_KEY"].as_bytes(),
        key.as_bytes()
    );
    assert_eq!(items.as_array().unwrap().len(), 1);
    assert_eq!(
        items[0]["id"],
        Uuid::parse_str(&id).unwrap().simple().to_string()
    );
    assert_eq!(items[0]["title"], "WEATHER_KEY");
    assert_eq!(items[0]["kind"], "key");
    assert!(!items.to_string().contains("sk-it's-secret"));
    assert!(!items.to_string().contains("fixture-second-line"));
    let said = messages(&a);
    assert_eq!(said.len(), 1);
    assert!(said[0].0.contains("WEATHER_KEY") && !said[0].0.contains("sk-it"));
    let prompt: String = a
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT p.prompt FROM task_execution_prompts p JOIN bot_messages m ON m.task_id=p.task_id",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(prompt.contains("GENMUBOT_VAULT_DIR"));
    assert!(!prompt.contains("sk-it"));
    assert!(!prompt.contains("fixture-second-line"));
    // Where it went is for the bot: the chat shows only the answered card.
    let everything = serde_json::from_value(json!({})).unwrap();
    let Json(chat) = bot_workbench::chat(State(a.clone()), Path("b".into()), Query(everything))
        .await
        .unwrap();
    assert!(chat["entries"]
        .as_array()
        .unwrap()
        .iter()
        .all(|entry| entry["kind"] != "user_message"));
    // A card that asked for no key takes none.
    let plain = asked(&a);
    let mut typed = reply(&plain, "NBA");
    typed.0.secret = Some("v".into());
    let id = plain["id"].as_str().unwrap().to_owned();
    assert!(answer(State(a.clone()), Path(id), typed).await.is_err());
}
#[test]
fn a_long_result_says_how_much_of_it_was_cut() {
    assert_eq!(decisions::clipped("短".into()), "短");
    // Cut inside a character: the cut moves back to its start.
    let long = "字".repeat(RESULT_LIMIT);
    let cut = decisions::clipped(long.clone());
    let (kept, note) = cut.split_once('\n').unwrap();
    assert!(kept.len() <= RESULT_LIMIT && long.starts_with(kept));
    assert_eq!(
        note,
        "（结果共 192 KB，这里只有前 64 KB，后面的没有给你。需要的话缩小范围再查。）"
    );
}

#[test]
fn the_approval_mode_decides_which_writes_wait() {
    let a = fixture();
    let c = a.db.lock().unwrap();
    let ask = |method: &str, path: &str| -> ConnectorRequest {
        serde_json::from_value(json!({"connector":"github","method":method,"path":path})).unwrap()
    };
    let merge = ask("PUT", "/repos/o/r/pulls/7/merge");
    let delete = ask("DELETE", "/repos/o/r/git/refs/heads/x");
    let tool = ask("TOOL", "slack_send_message");
    let flag = |method: &str, path: &str, body: Value| -> ConnectorRequest {
        serde_json::from_value(
            json!({"connector":"github","method":method,"path":path,"body":body}),
        )
        .unwrap()
    };
    let trashed = [
        flag("PATCH", "/v1/pages/p", json!({"archived": true})),
        flag("PATCH", "/v1/pages/p", json!({"in_trash": true})),
        flag("PATCH", "/drive/v3/files/f", json!({"trashed": true})),
        flag(
            "PATCH",
            "/repos/o/r/git/refs/heads/main",
            json!({"force": true}),
        ),
        ask("TOOL", "notion_archive_page"),
    ];
    assert_eq!(mode(&c, "b"), "ask");
    assert!(!waived(&a, &c, "t", &merge).unwrap());
    set_mode(&c, "b", "auto").unwrap();
    assert!(waived(&a, &c, "t", &merge).unwrap());
    assert!(waived(
        &a,
        &c,
        "t",
        &flag("PATCH", "/v1/pages/p", json!({"archived": false}))
    )
    .unwrap());
    for asked in [&delete, &tool, &request()].into_iter().chain(&trashed) {
        assert!(!waived(&a, &c, "t", asked).unwrap(), "{}", asked.path);
    }
    set_mode(&c, "b", "never").unwrap();
    assert_eq!(mode(&c, "b"), "never");
    assert!(waived(&a, &c, "t", &delete).unwrap() && waived(&a, &c, "t", &request()).unwrap());
    // A team Bot follows the mode its admin set, like any Bot.
    seed_pull_follow_up(&c, "b", "t", json!({}));
    assert!(!waived(&a, &c, "t", &merge).unwrap());
    assert!(!waived(&a, &c, "t", &delete).unwrap());
    assert_eq!(
        why_asked(&a, &c, "t", &delete).unwrap(),
        Some(json!({"reason": "pulls"}))
    );
    c.execute("DELETE FROM bot_messages WHERE id='m'", [])
        .unwrap();
    set_mode(&c, "b", "ask").unwrap();
    assert_eq!(mode(&c, "b"), "ask");
    assert!(!waived(&a, &c, "t", &merge).unwrap());
}

#[test]
fn ssh_and_company_rules_ask_in_every_approval_mode() {
    struct Team;
    impl hooks::PolicyHooks for Team {
        fn caps(&self, _: &App) -> Option<Arc<hooks::Caps>> {
            Some(Arc::new(hooks::Caps {
                connectors: [("github".into(), hooks::Gate::Ask)].into(),
                ..Default::default()
            }))
        }
    }
    impl hooks::ServerHooks for Team {
        fn policy(&self) -> &dyn hooks::PolicyHooks {
            self
        }
    }

    let own = fixture();
    let mut team = fixture();
    team.hooks = Arc::new(Team);
    team.team_user = Some(crate::hooks::CENTRAL_WORKBENCH.into());
    let ask = |connector: &str, path: &str, body: Value| -> ConnectorRequest {
        serde_json::from_value(
            json!({"connector":connector,"method":"POST","path":path,"body":body}),
        )
        .unwrap()
    };
    let ssh = bot_tools::deployment::CONNECTOR;
    let import = bot_tools::deployment::IMPORT_ROUTE;
    let custom = "custom-0123456789ab";
    assert!(crate::connectors::added(custom));
    for mode in ["ask", "auto", "never"] {
        for (a, request, reason) in [
            (&own, ask(ssh, import, json!({})), "ssh_import"),
            (
                &own,
                ask(ssh, "/ssh", json!({"production": true})),
                "production_ssh",
            ),
            (&team, ask(custom, "/", json!({})), "team_custom"),
            (&team, ask("github", "/", json!({})), "company"),
        ] {
            let c = a.db.lock().unwrap();
            set_mode(&c, "b", mode).unwrap();
            let why = why_asked(a, &c, "t", &request).unwrap();
            assert_eq!(why, Some(json!({"reason": reason})), "{mode}");
        }
    }
    // The same command to a server that isn't production follows the mode, Never ask by now.
    let c = own.db.lock().unwrap();
    let plain = ask(ssh, "/ssh", json!({"production": false}));
    assert!(waived(&own, &c, "t", &plain).unwrap());
}

fn seed_pull_follow_up(c: &Connection, bot: &str, task: &str, payload: Value) {
    c.execute(
        "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin)
         VALUES('m',?1,'r',?2,?3,'','',?4)",
        params![bot, task, payload.to_string(), crate::bot_pulls::follow::ORIGIN],
    )
    .unwrap();
}

fn pull_targets() -> Value {
    json!({"pull_targets": [
        {"repo":"o/r", "number":7, "head_repo":"o/r", "head_branch":"feature/topic"},
        {"repo":"o/r", "number":9, "head_repo":"fork/r", "head_branch":"fork/topic"}
    ]})
}

fn github_write(method: &str, path: &str, body: Value) -> ConnectorRequest {
    ConnectorRequest {
        connector: "github".into(),
        method: method.into(),
        path: path.into(),
        query: Default::default(),
        body: Some(body),
    }
}

#[tokio::test]
async fn approval_results_keep_the_pull_follow_up_limit() {
    let a = fixture();
    a.shutting_down.store(true, Ordering::SeqCst);
    {
        let c = a.db.lock().unwrap();
        seed_pull_follow_up(&c, "b", "t", pull_targets());
        set_mode(&c, "b", "never").unwrap();
    }
    let in_scope = github_write(
        "POST",
        "/repos/o/r/issues/7/comments",
        json!({"body": "Thanks"}),
    );
    let outside = github_write(
        "POST",
        "/repos/o/r/issues/8/comments",
        json!({"body": "Thanks"}),
    );
    let computer = ConnectorRequest {
        connector: computer::CONNECTOR.into(),
        method: "POST".into(),
        path: "/Fixture".into(),
        query: Default::default(),
        body: Some(json!({"task_only": true})),
    };
    let mut previous = "t".to_owned();
    for _ in 0..2 {
        let action = create(&a, &a.db.lock().unwrap(), "b", &previous, &computer).unwrap();
        let Json(done) = approve(
            State(a.clone()),
            Path(action["id"].as_str().unwrap().into()),
            Json(Decision {
                payload_hash: action["payload_hash"].as_str().unwrap().into(),
                always: false,
                thread: false,
                allow_ssh_command: false,
            }),
        )
        .await
        .unwrap();
        assert_eq!(done["status"], "executed");
        let c = a.db.lock().unwrap();
        previous = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE origin='system' AND request_id=?1",
                [format!("action:{}", action["id"].as_str().unwrap())],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!fleet::delegated(&c, &previous));
        assert_eq!(
            fleet::source(&c, &previous).unwrap().unwrap(),
            json!({"task_id": "t", "bot_id": "b", "name": "bot"})
        );
        assert!(waived(&a, &c, &previous, &in_scope).unwrap());
        assert_eq!(
            why_asked(&a, &c, &previous, &outside).unwrap(),
            Some(json!({"reason": "pulls"}))
        );
    }

    let question = {
        let c = a.db.lock().unwrap();
        c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&previous])
            .unwrap();
        ask(
            &a,
            &c,
            "b",
            &previous,
            json!([{"question": "What should I say in the PR?", "options": []}]),
        )
        .unwrap()
    };
    let question_id = question["id"].as_str().unwrap();
    let Json(answered) = answer(
        State(a.clone()),
        Path(question_id.into()),
        reply(&question, "Thank them for the review."),
    )
    .await
    .unwrap();
    assert_eq!(answered["status"], "answered");

    let answered_task = {
        let c = a.db.lock().unwrap();
        assert_eq!(task(&c, &previous).unwrap()["status"], "running");
        let next: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE origin='user' AND request_id=?1",
                [format!("{REQUEST_PREFIX}{question_id}")],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!fleet::stopped(&c, &next).unwrap());
        assert!(waived(&a, &c, &next, &in_scope).unwrap());
        assert_eq!(
            why_asked(&a, &c, &next, &outside).unwrap(),
            Some(json!({"reason": "pulls"}))
        );
        c.execute(
            "UPDATE tasks SET status='completed' WHERE id=?1",
            [&previous],
        )
        .unwrap();
        c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&next])
            .unwrap();
        next
    };

    let typed_question = {
        let c = a.db.lock().unwrap();
        // Keep the CLI idle even if a regression interrupts the Chat turn.
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
             VALUES('busy','b','fixture','running','busy')",
            [],
        )
        .unwrap();
        ask(
            &a,
            &c,
            "b",
            &answered_task,
            json!([{"question": "Should I mention the tests?", "options": []}]),
        )
        .unwrap()
    };
    a.shutting_down.store(false, Ordering::SeqCst);
    let Json(typed) = bot_workbench::send(
        State(a.clone()),
        Path("b".into()),
        Json(
            serde_json::from_value(json!({"content":"Mention the tests.","request_id":"typed"}))
                .unwrap(),
        ),
    )
    .await
    .unwrap();
    let next = typed["task"]["id"].as_str().unwrap();
    let c = a.db.lock().unwrap();
    assert_eq!(task(&c, &answered_task).unwrap()["status"], "running");
    assert_eq!(
        get(&a, &c, typed_question["id"].as_str().unwrap()).unwrap()["status"],
        "answered"
    );
    assert!(!fleet::stopped(&c, next).unwrap());
    assert!(waived(&a, &c, next, &in_scope).unwrap());
    assert_eq!(
        why_asked(&a, &c, next, &outside).unwrap(),
        Some(json!({"reason": "pulls"}))
    );
}

#[test]
fn a_handed_on_job_runs_under_the_mode_of_the_bot_it_started_from() {
    let a = fixture();
    let c = a.db.lock().unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('root','审阅','codex','/tmp');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
             VALUES('source','root','delegate','completed','source');
         INSERT INTO delegations(task_id,parent_task,from_bot,hops) VALUES('t','source','root',1);",
    )
    .unwrap();
    let push: ConnectorRequest = serde_json::from_value(
        json!({"connector":"github","method":"POST","path":"/repos/o/r/git/trees"}),
    )
    .unwrap();
    // The Bot it was handed to saying Never ask does not let it through ...
    set_mode(&c, "b", "never").unwrap();
    assert!(!waived(&a, &c, "t", &push).unwrap());
    assert_eq!(
        why_asked(&a, &c, "t", &push).unwrap(),
        Some(json!({"reason": "ask", "bot": "审阅"}))
    );
    // ... and the caller saying Never ask can never downgrade the specialist Bot's Ask every time.
    set_mode(&c, "b", "ask").unwrap();
    set_mode(&c, "root", "never").unwrap();
    assert!(!waived(&a, &c, "t", &push).unwrap());
    assert_eq!(
        why_asked(&a, &c, "t", &push).unwrap(),
        Some(json!({"reason": "ask", "bot": "bot"}))
    );
    // When both Bots agree on Never ask, writes go ahead.
    set_mode(&c, "b", "never").unwrap();
    assert!(waived(&a, &c, "t", &push).unwrap() && waived(&a, &c, "t", &request()).unwrap());
    set_mode(&c, "root", "auto").unwrap();
    assert!(waived(&a, &c, "t", &push).unwrap());
    assert_eq!(
        why_asked(&a, &c, "t", &request()).unwrap(),
        Some(json!({"reason": "auto", "bot": "审阅"}))
    );
    // A delegated follow-up inherits the PR scope of the original task.
    set_mode(&c, "root", "never").unwrap();
    set_mode(&c, "b", "never").unwrap();
    seed_pull_follow_up(&c, "root", "source", pull_targets());
    let comment = github_write(
        "POST",
        "/repos/o/r/issues/7/comments",
        json!({"body": "Thanks"}),
    );
    assert!(waived(&a, &c, "t", &comment).unwrap());
    assert!(!waived(&a, &c, "t", &push).unwrap());
    assert!(!waived(&a, &c, "t", &request()).unwrap());
    // The card says why while it waits; one a Bot raises itself says nothing of the mode.
    let card = create(&a, &c, "b", "t", &request()).unwrap();
    assert_eq!(card["why"], json!({"reason": "pulls"}));
    let computer: ConnectorRequest = serde_json::from_value(
        json!({"connector":"computer","method":"USE","path":"/Safari","body":{}}),
    )
    .unwrap();
    assert!(create(&a, &c, "b", "t", &computer)
        .unwrap()
        .get("why")
        .is_none());
}

#[tokio::test]
async fn answering_a_running_delegation_report_keeps_its_continuation_live() {
    let a = fixture();
    a.shutting_down.store(true, Ordering::SeqCst);
    let (report, question) = {
        let c = a.db.lock().unwrap();
        c.execute_batch(
            "INSERT OR IGNORE INTO bot_metadata(bot_id) VALUES('b');
             INSERT INTO bots(id,name,provider,project) VALUES('worker','Worker','claude','/tmp');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                 VALUES('job','worker','Summarize the notes','completed','job');
             INSERT INTO delegations(task_id,parent_task,from_bot,hops) VALUES('job','t','b',1);",
        )
        .unwrap();
        event(
            &c,
            "job",
            "output",
            json!({"type":"result","subtype":"success","result":"The summary is ready."}),
        )
        .unwrap();
        assert_eq!(
            fleet::back(&a, &c, "job", "completed", "claude")
                .unwrap()
                .as_deref(),
            Some("b")
        );
        let report: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id='report:job'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&report])
            .unwrap();
        assert!(crate::bot_pulls::follow::scope(&c, &report)
            .unwrap()
            .is_none());
        let question = ask(
            &a,
            &c,
            "b",
            &report,
            json!([{"question":"Should I include the summary?","options":[]}]),
        )
        .unwrap();
        (report, question)
    };
    let id = question["id"].as_str().unwrap();
    let Json(done) = answer(State(a.clone()), Path(id.into()), reply(&question, "Yes."))
        .await
        .unwrap();
    assert_eq!(done["status"], "answered");
    let c = a.db.lock().unwrap();
    let next: String = c
        .query_row(
            "SELECT task_id FROM bot_messages WHERE request_id=?1",
            [format!("{REQUEST_PREFIX}{id}")],
            |r| r.get(0),
        )
        .unwrap();
    let report_status = task(&c, &report).unwrap();
    assert_eq!(
        (
            report_status["status"].as_str(),
            fleet::stopped(&c, &next).unwrap()
        ),
        (Some("running"), false)
    );
}

#[tokio::test]
async fn answering_a_running_continuation_never_marks_what_follows_as_stopped() {
    let a = fixture();
    a.shutting_down.store(true, Ordering::SeqCst);
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin)
             VALUES('m','b','r','t','{}','','',?1)",
            [crate::bot_pulls::follow::ORIGIN],
        )
        .unwrap();
        set_mode(&c, "b", "never").unwrap();
        // The approval result of the PR follow-up `t`, still running when it asks.
        c.execute_batch(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('next','b','p','running','n');
             INSERT INTO task_access(task_id,access,connectors,computer_use) VALUES('next','workspace',NULL,0);
             INSERT INTO task_execution_prompts(task_id,prompt) VALUES('next','p');
             INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin)
             VALUES('n','b','rn','next','{}','','','system');",
        )
        .unwrap();
        fleet::continue_in(&c, "t", "n").unwrap();
    }
    let action = ask(
        &a,
        &a.db.lock().unwrap(),
        "b",
        "next",
        json!([{"question":"合并吗","options":["合并"],"multiple":false}]),
    )
    .unwrap();
    let id = action["id"].as_str().unwrap().to_string();
    let done = answer(State(a.clone()), Path(id.clone()), reply(&action, "合并"))
        .await
        .unwrap();
    assert_eq!(done.0["status"], "answered");
    let c = a.db.lock().unwrap();
    let (answered, running): (String, String) = c
        .query_row(
            "SELECT m.task_id,(SELECT status FROM tasks WHERE id='next') FROM bot_messages m WHERE m.request_id=?1",
            [format!("action:{id}")],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    // Like a handed-on job, it is not cut short: the answer waits its turn behind it.
    assert_eq!(running, "running");
    assert!(!fleet::stopped(&c, &answered).unwrap());
    assert_eq!(
        why_asked(&a, &c, &answered, &request()).unwrap(),
        Some(json!({"reason": "pulls"}))
    );
}

#[tokio::test]
async fn a_card_answers_before_the_approved_call_finishes() {
    let a = fixture();
    a.shutting_down.store(true, Ordering::SeqCst);
    let action = make(&a);
    let id = action["id"].as_str().unwrap().to_owned();
    let Json(answered) = decisions::approve_route(
        State(a.clone()),
        Path(id.clone()),
        axum::http::HeaderMap::new(),
        Json(Decision {
            payload_hash: action["payload_hash"].as_str().unwrap().into(),
            always: false,
            thread: false,
            allow_ssh_command: false,
        }),
    )
    .await
    .unwrap();
    assert_eq!(answered["status"], "approved");
    for _ in 0..100 {
        if get(&a, &a.db.lock().unwrap(), &id).unwrap()["status"] != "approved" {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the approved call never finished");
}

mod engine_permission {
    use super::*;
    use crate::runner::Access;
    use std::time::Duration;

    fn ask(a: &App, access: Access, wait: u64) -> tokio::task::JoinHandle<Value> {
        let a = a.clone();
        tokio::spawn(async move {
            let asked = json!({"tool_name":"Bash","input":{"command":"cargo build","dangerouslyDisableSandbox":true}});
            permission::ask(&a, "b", "t", access, asked, Duration::from_secs(wait))
                .await
                .unwrap()
        })
    }
    fn waiting(a: &App) -> Vec<Value> {
        let c = a.db.lock().unwrap();
        let rows = c.prepare(&format!(
            "SELECT {COLUMNS} FROM connector_actions WHERE connector='permission' AND status='pending'"
        ))
        .unwrap()
        .query_map([], |r| row(a, r))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
        rows
    }
    async fn shown(a: &App) -> Value {
        for _ in 0..50 {
            if let Some(card) = waiting(a).pop() {
                return card;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no card");
    }
    async fn decide(a: &App, card: &Value, always: bool, thread: bool) {
        let _ = approve(
            State(a.clone()),
            Path(card["id"].as_str().unwrap().into()),
            Json(Decision {
                payload_hash: card["payload_hash"].as_str().unwrap().into(),
                always,
                thread,
                allow_ssh_command: false,
            }),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_refused_step_waits_on_a_card_and_goes_on_after_allow_once() {
        let a = fixture();
        let run = ask(&a, Access::Workspace, 60);
        let card = shown(&a).await;
        assert_eq!(card["request"]["path"], "/Bash");
        assert_eq!(
            card["request"]["body"]["rule"],
            "Bash(unsandboxed:cargo build)"
        );
        assert!(card["expires_at"].as_i64().unwrap() <= crate::time_util::now() + 60);
        let waiting: bool = a
            .db()
            .query_row(
                "SELECT json_extract(data,'$.waits_for_approval') FROM events
             WHERE kind='connector_action' AND json_extract(data,'$.action_id')=?1",
                [card["id"].as_str().unwrap()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(waiting);
        decide(&a, &card, false, false).await;
        let answer = run.await.unwrap();
        assert_eq!(answer["behavior"], "allow");
        assert_eq!(answer["updatedInput"]["command"], "cargo build");
        assert_eq!(
            get(&a, &a.db(), card["id"].as_str().unwrap()).unwrap()["status"],
            "executed"
        );
        // Once is once: the same step asks again.
        let again = ask(&a, Access::Workspace, 60);
        let second = shown(&a).await;
        assert_ne!(second["id"], card["id"]);
        decide(&a, &second, false, false).await;
        assert_eq!(again.await.unwrap()["behavior"], "allow");
    }

    // Card expirations use whole wall-clock seconds. Give the observer a
    // full window even across a second boundary, then advance the task clock.
    #[tokio::test(start_paused = true)]
    async fn always_and_this_conversation_skip_the_card_next_time() {
        for always in [true, false] {
            let a = fixture();
            let run = ask(&a, Access::Workspace, 60);
            decide(&a, &shown(&a).await, always, !always).await;
            assert_eq!(run.await.unwrap()["behavior"], "allow");
            let next = ask(&a, Access::Workspace, 60);
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(2), next)
                    .await
                    .unwrap()
                    .unwrap()["behavior"],
                "allow"
            );
            assert!(waiting(&a).is_empty());
            // Only Always allow shows in the Bot's settings, where it can be taken back.
            let kept = grants(&a.db(), "b").unwrap();
            assert_eq!(kept.len(), usize::from(always));
            // A different command still asks.
            let other = tokio::spawn({
                let a = a.clone();
                async move {
                    permission::ask(
                        &a,
                        "b",
                        "t",
                        Access::Workspace,
                        json!({"tool_name":"Bash","input":{"command":"rm -rf target"}}),
                        Duration::from_secs(60),
                    )
                    .await
                    .unwrap()
                }
            });
            assert_eq!(
                shown(&a).await["request"]["body"]["rule"],
                "Bash(rm -rf target)"
            );
            tokio::time::advance(Duration::from_secs(60)).await;
            assert_eq!(other.await.unwrap()["behavior"], "deny");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn no_and_no_answer_deny_cleanly() {
        let a = fixture();
        let run = ask(&a, Access::Workspace, 60);
        let card = shown(&a).await;
        let _ = reject(
            State(a.clone()),
            Path(card["id"].as_str().unwrap().into()),
            Json(Decision {
                payload_hash: card["payload_hash"].as_str().unwrap().into(),
                always: false,
                thread: false,
                allow_ssh_command: false,
            }),
        )
        .await
        .unwrap();
        let answer = run.await.unwrap();
        assert_eq!(answer["behavior"], "deny");
        assert!(answer["message"].as_str().unwrap().contains("没有允许"));

        let late = ask(&a, Access::Workspace, 60);
        let card = shown(&a).await;
        tokio::time::advance(Duration::from_secs(60)).await;
        let answer = late.await.unwrap();
        assert_eq!(answer["behavior"], "deny");
        assert!(answer["message"].as_str().unwrap().contains("没人回答"));
        assert_eq!(
            get(&a, &a.db(), card["id"].as_str().unwrap()).unwrap()["status"],
            "expired"
        );
    }

    #[tokio::test]
    async fn never_ask_lets_the_step_go_without_a_card_but_read_only_and_walls_still_refuse() {
        let mut a = fixture();
        let data_tmp = tempfile::tempdir().unwrap();
        a.data = std::sync::Arc::new(data_tmp.path().to_path_buf());
        std::sync::Arc::make_mut(&mut a.profile).home = data_tmp.path().to_path_buf();
        set_mode(&a.db(), "b", "never").unwrap();
        // Non-sandbox-exit, non-protected step goes ahead without a card under Never ask.
        let answer = permission::ask(
            &a,
            "b",
            "t",
            Access::Workspace,
            json!({"tool_name":"Write","input":{"file_path":"/tmp/genmubot-never-ask-ok/a.txt"}}),
            Duration::from_secs(60),
        )
        .await
        .unwrap();
        assert_eq!(answer["behavior"], "allow");
        assert!(waiting(&a).is_empty());
        // A protected path (server data dir) is always refused, even under Never ask.
        let secret_path = data_tmp.path().join("credentials.json");
        for path in [secret_path.to_str().unwrap(), "~/credentials.json"] {
            let blocked = permission::ask(
                &a,
                "b",
                "t",
                Access::Workspace,
                json!({"tool_name":"Write","input":{"file_path":path}}),
                Duration::from_secs(60),
            )
            .await
            .unwrap();
            assert_eq!(blocked["behavior"], "deny", "{path}");
        }
        assert!(waiting(&a).is_empty());
        // Leaving the sandbox still asks on a card even under Never ask, so walls cannot be
        // bypassed.
        let unsandboxed = ask(&a, Access::Workspace, 60);
        let card = shown(&a).await;
        decide(&a, &card, false, false).await;
        assert_eq!(unsandboxed.await.unwrap()["behavior"], "allow");
        // Stopping a task cancels its waiting permission card immediately.
        let (tx, _rx) = tokio::sync::watch::channel(false);
        a.stops.lock().unwrap().insert("t".into(), tx.clone());
        let stopped_run = ask(&a, Access::Workspace, 60);
        let pending = shown(&a).await;
        let _ = tx.send(true);
        assert_eq!(stopped_run.await.unwrap()["behavior"], "deny");
        assert_eq!(
            get(&a, &a.db(), pending["id"].as_str().unwrap()).unwrap()["status"],
            "cancelled"
        );
        // Read-only always refuses without a card.
        assert_eq!(
            ask(&a, Access::ReadOnly, 60).await.unwrap()["behavior"],
            "deny"
        );
    }
}

fn edits(action: &Value, changes: Value) -> Edit {
    Edit {
        payload_hash: action["payload_hash"].as_str().unwrap().into(),
        changes: serde_json::from_value(changes).unwrap(),
    }
}
#[tokio::test]
async fn an_edited_write_runs_as_the_owner_changed_it_and_the_bot_is_told() {
    let a = fixture();
    a.shutting_down.store(true, Ordering::SeqCst);
    let asked: ConnectorRequest = serde_json::from_value(json!({
        "connector":"gmail","method":"POST","path":"/users/me/drafts","query":{"fields":"id"},
        "body":{"message":{"subject":"旧","to":["a@example.invalid"]},"count":1,"urgent":false,
            "raw":"x".repeat(2001)}
    }))
    .unwrap();
    let action = create(&a, &a.db.lock().unwrap(), "b", "t", &asked).unwrap();
    let id = action["id"].as_str().unwrap().to_owned();
    // Which service, what it does and where stay; a value of another kind, or too long to show
    // for editing, stays as the Bot wrote it.
    for (at, value) in [
        ("/path", json!("/users/me/messages/send")),
        ("/method", json!("DELETE")),
        ("/connector", json!("slack")),
        ("/body/missing", json!("x")),
        ("/body/count", json!("2")),
        ("/body/message", json!("flat")),
        ("/body/raw", json!("y")),
    ] {
        let refused = edit(
            a.clone(),
            id.clone(),
            edits(&action, json!([{"at": at, "value": value}])),
        )
        .await
        .unwrap_err();
        assert_eq!(refused.0, StatusCode::BAD_REQUEST, "{at}: {}", refused.1);
    }
    assert_eq!(
        get(&a, &a.db.lock().unwrap(), &id).unwrap()["status"],
        "pending"
    );
    let changes = json!([
        {"at":"/body/message/subject","value":"新"},
        {"at":"/body/message/to/0","value":"b@example.invalid"},
        {"at":"/body/count","value":2},
        {"at":"/body/urgent","value":true},
        {"at":"/query/fields","value":"id,threadId"}
    ]);
    let Json(done) = edit(a.clone(), id.clone(), edits(&action, changes))
        .await
        .unwrap();
    // Nothing is connected, so it runs and fails honestly, as changed.
    assert_eq!(done["status"], "failed", "{done}");
    let request = &done["request"];
    assert_eq!(request["path"], "/users/me/drafts");
    assert_eq!(request["body"]["message"]["subject"], "新");
    assert_eq!(
        request["body"]["message"]["to"],
        json!(["b@example.invalid"])
    );
    assert_eq!(request["body"]["count"], 2);
    assert_eq!(request["body"]["urgent"], true);
    assert_eq!(request["query"]["fields"], "id,threadId");
    assert_ne!(done["payload_hash"], action["payload_hash"]);
    // The old card can no longer be decided again.
    let again = edit(
        a.clone(),
        id.clone(),
        edits(&action, json!([{"at":"/body/count","value":3}])),
    )
    .await
    .unwrap_err();
    assert_eq!(again.0, StatusCode::CONFLICT);
    let c = a.db.lock().unwrap();
    let started: Value = c
        .query_row(
            "SELECT data FROM events WHERE kind='connector_action_started'",
            [],
            |r| r.get::<_, String>(0),
        )
        .map(|data| serde_json::from_str(&data).unwrap())
        .unwrap();
    assert_eq!(started["edited"], true);
    assert_eq!(started["asked_hash"], action["payload_hash"]);
    let told: String = c
        .query_row(
            "SELECT t.prompt FROM bot_messages m JOIN tasks t ON t.id=m.task_id WHERE m.request_id=?1",
            [format!("{REQUEST_PREFIX}{id}")],
            |r| r.get(0),
        )
        .unwrap();
    assert!(told.contains("用户改了下面这些值后才批准"), "{told}");
    assert!(
        told.contains(r#""at":"/body/message/subject","value":"新""#),
        "{told}"
    );
}

#[test]
fn only_the_author_allows_a_team_bot_on_their_own_computer() {
    let action = json!({
        "connector": crate::computer::CONNECTOR,
        "author": "suzuki",
        "request": {"path": crate::computer::SHELL_PATH, "body": {"app": "shell:suzuki"}},
    });
    let reader = |user, admin| TeamReader {
        user,
        admin,
        head: admin,
    };
    let own = reader("suzuki", false).card(&action, false).unwrap();
    assert_eq!(own["can_decide"], true);
    assert_eq!(own["can_keep_grant"], true);
    assert!(reader("owner", true).card(&action, false).is_none());
    assert!(reader("sato", false).card(&action, false).is_none());
}

#[tokio::test]
async fn batch_route_validates_skips_questions_and_runs_approve_and_reject() {
    let a = fixture();
    // Validation bounds & decision checks
    let bad_decision = batch_route(
        State(a.clone()),
        HeaderMap::new(),
        Json(
            serde_json::from_value(json!({
                "items": [{"id": "a", "payload_hash": "h"}],
                "decision": "maybe"
            }))
            .unwrap(),
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(bad_decision.0, StatusCode::BAD_REQUEST);
    assert_eq!(bad_decision.1, "不支持的审批操作");

    let empty = batch_route(
        State(a.clone()),
        HeaderMap::new(),
        Json(serde_json::from_value(json!({"items":[],"decision":"approve"})).unwrap()),
    )
    .await
    .unwrap_err();
    assert_eq!(empty.0, StatusCode::BAD_REQUEST);
    assert_eq!(empty.1, "一次最多批量审批 20 项");

    let too_many: Vec<Value> = (0..21)
        .map(|i| json!({"id": format!("id-{i}"), "payload_hash": "h"}))
        .collect();
    let over = batch_route(
        State(a.clone()),
        HeaderMap::new(),
        Json(serde_json::from_value(json!({"items":too_many,"decision":"reject"})).unwrap()),
    )
    .await
    .unwrap_err();
    assert_eq!(over.0, StatusCode::BAD_REQUEST);
    assert_eq!(over.1, "一次最多批量审批 20 项");

    // Batch reject: dedup, payload_hash check, question refusal, expired failure, missing failure, valid actions
    let a1 = make(&a);
    let a2 = make(&a);
    let a3 = make(&a);
    let expired = make(&a);
    let expired_id = expired["id"].as_str().unwrap().to_owned();
    let expired_hash = expired["payload_hash"].as_str().unwrap().to_owned();
    let question = {
        let c = a.db.lock().unwrap();
        c.execute(
            "UPDATE connector_actions SET expires_at=?2 WHERE id=?1",
            params![expired_id, crate::time_util::now() - 10],
        )
        .unwrap();
        ask(&a, &c, "b", "t", json!([{"question":"继续吗？"}])).unwrap()
    };
    let id1 = a1["id"].as_str().unwrap().to_owned();
    let hash1 = a1["payload_hash"].as_str().unwrap().to_owned();
    let id2 = a2["id"].as_str().unwrap().to_owned();
    let hash2 = a2["payload_hash"].as_str().unwrap().to_owned();
    let id3 = a3["id"].as_str().unwrap().to_owned();
    let qid = question["id"].as_str().unwrap().to_owned();
    let qhash = question["payload_hash"].as_str().unwrap().to_owned();

    let Json(rejected) = batch_route(
        State(a.clone()),
        HeaderMap::new(),
        Json(
            serde_json::from_value(json!({
                "items": [
                    {"id": id1, "payload_hash": hash1},
                    {"id": qid, "payload_hash": qhash},
                    {"id": id2, "payload_hash": hash2},
                    {"id": id1, "payload_hash": "stale-dup"},
                    {"id": id3, "payload_hash": "wrong-hash"},
                    {"id": expired_id, "payload_hash": expired_hash},
                    {"id": "missing-id", "payload_hash": "h"},
                ],
                "decision": "reject"
            }))
            .unwrap(),
        ),
    )
    .await
    .unwrap();
    assert_eq!(rejected["succeeded"], json!([id1, id2]));
    assert_eq!(
        rejected["failed"],
        json!([
            {"id": qid, "error": "提问卡片请在对话中直接回复"},
            {"id": id3, "error": "操作和显示的内容不一致"},
            {"id": expired_id, "error": "这个操作已过期，请让 Bot 重新提交"},
            {"id": "missing-id", "error": "找不到这个操作"},
        ])
    );
    {
        let c = a.db.lock().unwrap();
        assert_eq!(get(&a, &c, &id1).unwrap()["status"], "rejected");
        assert_eq!(get(&a, &c, &id2).unwrap()["status"], "rejected");
        assert_eq!(get(&a, &c, &id3).unwrap()["status"], "pending");
        assert_eq!(get(&a, &c, &qid).unwrap()["status"], "pending");
    }

    // Batch approve enforces payload_hash integrity and skips question cards
    let perm_req = ConnectorRequest {
        connector: permission::CONNECTOR.into(),
        method: "TOOL".into(),
        path: "/Bash".into(),
        query: Default::default(),
        body: Some(json!({"input":{"command":"ls"},"rule":"Bash(ls)"})),
    };
    let perm = create(&a, &a.db.lock().unwrap(), "b", "t", &perm_req).unwrap();
    let perm_id = perm["id"].as_str().unwrap().to_owned();
    let perm_hash = perm["payload_hash"].as_str().unwrap().to_owned();

    let Json(wrong_approve) = batch_route(
        State(a.clone()),
        HeaderMap::new(),
        Json(
            serde_json::from_value(json!({
                "items": [{"id": perm_id, "payload_hash": "wrong-hash"}],
                "decision": "approve"
            }))
            .unwrap(),
        ),
    )
    .await
    .unwrap();
    assert_eq!(wrong_approve["succeeded"], json!([]));
    assert_eq!(
        wrong_approve["failed"],
        json!([{"id": perm_id, "error": "操作和显示的内容不一致"}])
    );
    assert_eq!(
        get(&a, &a.db.lock().unwrap(), &perm_id).unwrap()["status"],
        "pending"
    );

    let Json(approved) = batch_route(
        State(a.clone()),
        HeaderMap::new(),
        Json(
            serde_json::from_value(json!({
                "items": [
                    {"id": perm_id, "payload_hash": perm_hash},
                    {"id": qid, "payload_hash": qhash},
                ],
                "decision": "approve"
            }))
            .unwrap(),
        ),
    )
    .await
    .unwrap();
    assert_eq!(approved["succeeded"], json!([perm_id]));
    assert_eq!(
        approved["failed"],
        json!([{"id": qid, "error": "提问卡片请在对话中直接回复"}])
    );
    let c = a.db.lock().unwrap();
    assert_eq!(get(&a, &c, &perm_id).unwrap()["status"], "executed");
    assert_eq!(get(&a, &c, &qid).unwrap()["status"], "pending");
}

#[test]
fn waiting_actions_include_thread_for_tabs_and_empty_for_main_and_rooms() {
    let a = fixture();
    let (main_id, tab_id, room_action_id) = {
        let c = a.db.lock().unwrap();
        c.execute_batch(
            "INSERT INTO bot_threads(id,bot_id) VALUES('tab-work','b');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t-tab','b','tab work','completed','k-tab');
             INSERT INTO thread_tasks(task_id,thread_id) VALUES('t-tab','tab-work');
             INSERT INTO bots(id,name,provider,project) VALUES('room-1','Room','room','');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t-room','b','room work','completed','k-room');
             INSERT INTO room_runs(task_id,room_id,hops) VALUES('t-room','room-1',0);",
        )
        .unwrap();
        let main_card = create(&a, &c, "b", "t", &request()).unwrap();
        let tab_card = create(&a, &c, "b", "t-tab", &request()).unwrap();
        let room_card = create(&a, &c, "b", "t-room", &request()).unwrap();
        (
            main_card["id"].as_str().unwrap().to_owned(),
            tab_card["id"].as_str().unwrap().to_owned(),
            room_card["id"].as_str().unwrap().to_owned(),
        )
    };
    let actions = waiting_actions(&a, &a.db.lock().unwrap()).unwrap();
    let find = |id: &str| actions.iter().find(|row| row["id"] == id).unwrap();
    assert_eq!(find(&main_id)["home"], "b");
    assert_eq!(find(&main_id)["thread"], "");
    assert_eq!(find(&tab_id)["home"], "b");
    assert_eq!(find(&tab_id)["thread"], "tab-work");
    assert_eq!(find(&room_action_id)["home"], "room-1");
    assert_eq!(find(&room_action_id)["thread"], "");
}

#[tokio::test]
async fn thread_grants_lists_open_tabs_excludes_closed_and_revoke_removes_cleanly() {
    let a = fixture();
    {
        let c = a.db.lock().unwrap();
        c.execute_batch(
            "INSERT INTO bot_threads(id,bot_id) VALUES('tab-open','b'),('tab-closed','b');
             INSERT INTO closed_bot_threads(thread_id) VALUES('tab-closed');
             INSERT INTO connector_grants(bot_id,connector,tool,mark) VALUES
               ('b','permission','Bash(ls)',''),
               ('b','permission@','Bash(pwd)',''),
               ('b','permission@tab-open','Write(/tmp)',''),
               ('b','permission@tab-closed','Bash(rm -rf)','');",
        )
        .unwrap();
        assert_eq!(
            grants(&c, "b").unwrap(),
            vec![json!({"connector":"permission","tool":"Bash(ls)"})]
        );
        assert_eq!(
            thread_grants(&c, "b").unwrap(),
            vec![
                json!({"connector":"permission@","thread":"","tool":"Bash(pwd)"}),
                json!({"connector":"permission@tab-open","thread":"tab-open","tool":"Write(/tmp)"}),
            ]
        );
        let bot = bot_workbench::bot(&a, &c, "b").unwrap();
        assert_eq!(
            bot["tool_grants"],
            json!([{"connector":"permission","tool":"Bash(ls)"}])
        );
        assert_eq!(
            bot["thread_grants"],
            json!([
                {"connector":"permission@","thread":"","tool":"Bash(pwd)"},
                {"connector":"permission@tab-open","thread":"tab-open","tool":"Write(/tmp)"},
            ])
        );
    }

    let Json(updated) = revoke(
        State(a.clone()),
        Path("b".into()),
        HeaderMap::new(),
        Json(
            serde_json::from_value(json!({
                "connector": "permission@tab-open",
                "tool": "Write(/tmp)"
            }))
            .unwrap(),
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        updated["tool_grants"],
        json!([{"connector":"permission","tool":"Bash(ls)"}])
    );
    assert_eq!(
        updated["thread_grants"],
        json!([{"connector":"permission@","thread":"","tool":"Bash(pwd)"}])
    );
}

#[test]
fn team_pending_scopes_questions_and_approvals_to_each_bot_and_reader() {
    struct Tabs;
    impl hooks::PolicyHooks for Tabs {
        fn central_private_thread_owner<'a>(&self, bot: &str, tab: &'a str) -> Option<&'a str> {
            tab.strip_prefix(&format!("u-{bot}-"))
        }
        fn central_archived_main(&self, tab: &str, main: &str) -> bool {
            !tab.starts_with("u-") && tab != main
        }
        fn central_approval_thread(
            &self,
            tab: &str,
            main: &str,
            private: bool,
            admin: bool,
        ) -> bool {
            tab == main || (private && admin)
        }
    }
    let a = fixture();
    let c = a.db();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('c','Second','codex','project');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
           VALUES('p','b','','completed','p'),('s','c','','completed','s'),('o','c','','completed','o');
         INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,author)
           SELECT id,bot_id,id,id,'{}','fresh','',CASE WHEN id='s' THEN 'bob' ELSE 'alice' END FROM tasks;
         INSERT INTO thread_tasks VALUES('p','u-b-alice'),('s','new'),('o','old');
         INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
           SELECT t.id||g.kind,bot_id,t.id,g.kind,'{}','hash','pending',4102444800
           FROM tasks t CROSS JOIN (SELECT 'question' AS kind UNION ALL SELECT 'github') g;
         INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
           VALUES('expired','b','t','question','{}','hash','pending',0),
                 ('done','b','t','question','{}','hash','approved',4102444800),
                 ('import','c','s','ssh-deploy','{\"path\":\"/ssh/import\"}','hash','pending',4102444800);"
    ).unwrap();
    let scope = HashMap::from([("b", ""), ("c", "new")]);
    let alice = team_pending_for(&c, &Tabs, "alice", scope).unwrap();
    assert_eq!(
        json!(alice["b"]),
        json!({
            "main":1,"private":1,"all":2,"approvals":1,"other_approvals":0,
            "private_approvals":1,"other_private_approvals":0
        })
    );
    assert_eq!(
        json!(alice["c"]),
        json!({
            "main":0,"private":0,"all":0,"approvals":2,"other_approvals":1,
            "private_approvals":0,"other_private_approvals":0
        })
    );
    let bob = team_pending_for(&c, &Tabs, "bob", HashMap::from([("c", "new")])).unwrap();
    assert_eq!(bob.len(), 1);
    assert_eq!(bob["c"].main, 1);
    assert_eq!(bob["c"].other_approvals, 0);

    // A background run's cards wait in the conversation that started it: 's' in the current
    // one, 'o' in an archived one.
    c.execute_batch(
        "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
           VALUES('bs','c','','completed','bs'),('bo','c','','completed','bo');
         INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,author)
           SELECT id,bot_id,id,id,'{}','fresh','','bob' FROM tasks WHERE id IN ('bs','bo');
         INSERT INTO thread_tasks VALUES('bs','bg:bs'),('bo','bg:bo');
         INSERT INTO background_runs VALUES('bs','s','job'),('bo','o','job');
         INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
           SELECT t.id||g.kind,bot_id,t.id,g.kind,'{}','hash','pending',4102444800
           FROM tasks t CROSS JOIN (SELECT 'question' AS kind UNION ALL SELECT 'github') g
           WHERE t.id IN ('bs','bo');",
    )
    .unwrap();
    let counts = |reader| {
        let mut all = team_pending_for(&c, &Tabs, reader, HashMap::from([("c", "new")])).unwrap();
        let of_c = all.remove("c").unwrap();
        [of_c.main, of_c.all, of_c.approvals, of_c.other_approvals]
    };
    assert_eq!(counts("bob"), [2, 2, 3, 0]);
    assert_eq!(counts("alice"), [0, 0, 3, 2]);
    assert!(team_pending_for(&c, &Tabs, "alice", HashMap::new())
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn multi_secret_answer_saves_all_keys_atomically_and_rolls_back_on_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let project_path = project.path().canonicalize().unwrap();
    let mut a = fixture();
    sign_in_for_vault(&mut a, &dir.path().join("data"));
    a.shutting_down.store(true, Ordering::SeqCst);
    {
        let c = a.db();
        c.execute(
            "UPDATE bots SET project=?1 WHERE id='b'",
            [project_path.to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "INSERT OR REPLACE INTO task_context VALUES('t','codex',?1,0)",
            [project_path.to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,origin,continuation,continuation_reason)
             VALUES('m1','b','r1','t','{\"workbench_guest\":false}','user','fresh','')",
            [],
        )
        .unwrap();
    }
    let card = ask(
        &a,
        &a.db(),
        "b",
        "t",
        json!([
            {"question": "Enter the account ID", "options": [], "secret": "EXAMPLE_OPEN_ID"},
            {"question": "Enter the API key", "options": [], "secret": "EXAMPLE_OPEN_KEY"}
        ]),
    )
    .unwrap();
    let card_id = card["id"].as_str().unwrap().to_owned();
    let hash = card["payload_hash"].as_str().unwrap().to_owned();

    // Plain chat must not accidentally mark a multi-secret card answered.
    assert!(matches!(
        answer_in_chat(&a.db(), "b", "", None).unwrap(),
        ChatQuestion::Ambiguous
    ));

    // Partial secret list is rejected.
    assert_eq!(
        answer(
            State(a.clone()),
            Path(card_id.clone()),
            Json(Answer {
                payload_hash: hash.clone(),
                text: "secret".into(),
                secret: None,
                secrets: Some(vec!["only-one".into()]),
                skip: false,
            }),
        )
        .await
        .unwrap_err()
        .0,
        StatusCode::BAD_REQUEST
    );

    let answered = answer(
        State(a.clone()),
        Path(card_id),
        Json(Answer {
            payload_hash: hash,
            text: "secret".into(),
            secret: None,
            secrets: Some(vec!["oid-123".into(), "okey-456".into()]),
            skip: false,
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(answered["status"], "answered");
    let keys = crate::vault::bot_keys(&a, "b", "t").unwrap();
    assert_eq!(
        keys.get("EXAMPLE_OPEN_ID").map(String::as_str),
        Some("oid-123")
    );
    assert_eq!(
        keys.get("EXAMPLE_OPEN_KEY").map(String::as_str),
        Some("okey-456")
    );
    let (said, hidden): (String, i64) = a
        .db()
        .query_row(
            "SELECT t.prompt, COALESCE(json_extract(m.payload,'$.hidden'),0)
             FROM bot_messages m JOIN tasks t ON t.id=m.task_id
             WHERE m.id<>'m1' ORDER BY m.rowid DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(hidden, 1);
    assert!(said.contains("EXAMPLE_OPEN_ID、EXAMPLE_OPEN_KEY"));

    let initial = ask(
        &a,
        &a.db(),
        "b",
        "t",
        json!([{"question":"API", "options":[], "secret":"SERVICE", "secret_fields":["id", "token"]}]),
    ).unwrap();
    let original = json!({"id":"sample-id", "token":"sample-token"});
    let mut typed = reply(&initial, "secret");
    typed.0.secret = Some(original.to_string());
    let _ = answer(
        State(a.clone()),
        Path(initial["id"].as_str().unwrap().into()),
        typed,
    )
    .await
    .unwrap();

    let conflict_card = ask(
        &a,
        &a.db(),
        "b",
        "t",
        json!([
            {"question": "New key", "options": [], "secret": "NEW_SLOT_KEY"},
            {"question": "New field", "options": [], "secret": "SERVICE", "secret_fields": ["region"]},
            {"question": "Existing key", "options": [], "secret": "EXAMPLE_OPEN_KEY"}
        ]),
    )
    .unwrap();
    let err = answer(
        State(a.clone()),
        Path(conflict_card["id"].as_str().unwrap().into()),
        Json(Answer {
            payload_hash: conflict_card["payload_hash"].as_str().unwrap().into(),
            text: "secret".into(),
            secret: None,
            secrets: Some(vec![
                "new-val".into(),
                json!({"region":"example"}).to_string(),
                "dup-val".into(),
            ]),
            skip: false,
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::CONFLICT);
    let keys_after = crate::vault::bot_keys(&a, "b", "t").unwrap();
    assert!(!keys_after.contains_key("NEW_SLOT_KEY"));
    assert_eq!(
        serde_json::from_str::<Value>(&keys_after["SERVICE"]).unwrap(),
        original
    );
    assert_eq!(
        keys_after.get("EXAMPLE_OPEN_KEY").map(String::as_str),
        Some("okey-456")
    );
}

#[tokio::test]
async fn permission_ask_bumps_sync_on_create_cancel_and_expiry_including_delegated_source() {
    let dir = tempfile::tempdir().unwrap();
    let a = fixture();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "UPDATE bots SET project=?1 WHERE id='b'",
            [dir.path().to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('boss','Boss','codex',?1)",
            [dir.path().to_str().unwrap()],
        )
        .unwrap();
        c.execute_batch(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
               VALUES('parent-task','boss','delegate','running','pk');
             INSERT INTO delegations(task_id,parent_task,from_bot,hops)
               VALUES('t','parent-task','boss',1);",
        )
        .unwrap();
    }

    // 1. Creation and stop-driven cancellation bump waiting, worker chat, and delegated source chat.
    let (stop_tx, _) = tokio::sync::watch::channel(false);
    a.stops.lock().unwrap().insert("t".into(), stop_tx.clone());
    let wait0 = a.sync.waiting_revision();
    let bot_chat0 = a.sync.chat_revision("b");
    let boss_chat0 = a.sync.chat_revision("boss");

    let app_for_ask = a.clone();
    let ask_handle = tokio::spawn(async move {
        permission::ask(
            &app_for_ask,
            "b",
            "t",
            runner::Access::Workspace,
            json!({"tool_name":"Bash","input":{"command":"echo hi"}}),
            std::time::Duration::from_secs(30),
        )
        .await
    });

    let mut created_wait = wait0;
    for _ in 0..50 {
        created_wait = a.sync.waiting_revision();
        if created_wait > wait0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        created_wait > wait0,
        "expected waiting revision bump on create"
    );
    let bot_chat1 = a.sync.chat_revision("b");
    let boss_chat1 = a.sync.chat_revision("boss");
    assert!(bot_chat1 > bot_chat0, "expected bot chat bump on create");
    assert!(
        boss_chat1 > boss_chat0,
        "expected delegated source bot chat bump on create"
    );

    // Trigger cancellation via stop channel.
    let _ = stop_tx.send(true);
    let reply = ask_handle.await.unwrap().unwrap();
    assert_eq!(reply["behavior"], "deny");
    assert!(
        a.sync.waiting_revision() > created_wait,
        "expected waiting revision bump on cancel"
    );
    assert!(
        a.sync.chat_revision("b") > bot_chat1,
        "expected bot chat bump on cancel"
    );
    assert!(
        a.sync.chat_revision("boss") > boss_chat1,
        "expected delegated source bot chat bump on cancel"
    );

    // 2. In-loop expiry bumps waiting and chat revisions too.
    a.stops.lock().unwrap().remove("t");
    let wait_exp0 = a.sync.waiting_revision();
    let bot_exp0 = a.sync.chat_revision("b");
    let expired_reply = permission::ask(
        &a,
        "b",
        "t",
        runner::Access::Workspace,
        json!({"tool_name":"Bash","input":{"command":"echo expire"}}),
        std::time::Duration::from_secs(0),
    )
    .await
    .unwrap();
    assert_eq!(expired_reply["behavior"], "deny");
    // Expect at least two bumps: one on create, one on expiry transition.
    assert!(a.sync.waiting_revision() >= wait_exp0 + 2);
    assert!(a.sync.chat_revision("b") >= bot_exp0 + 2);
}

#[tokio::test]
async fn execute_background_settles_failed_action_room_step_and_bumps_sync() {
    let a = fixture();
    let dir = tempfile::tempdir().unwrap();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('lead','Lead','codex',?1)",
            [dir.path().to_str().unwrap()],
        )
        .unwrap();
    }
    let room = rooms::create(
        State(a.clone()),
        Json(
            serde_json::from_value(json!({
                "name": "ops",
                "members": ["lead", "b"],
                "mode": rooms::MODE_COMMANDER,
            }))
            .unwrap(),
        ),
    )
    .await
    .unwrap()
    .0["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let action_id = "act-bg-err";
    let bogus_action = {
        let c = a.db.lock().unwrap();
        c.execute_batch(&format!(
            "INSERT INTO room_runs(task_id,room_id,hops,seen) VALUES('t','{room}',0,0);
             UPDATE room_coordination SET plan='{{\"commander\":\"lead\",\"phase\":\"running\",\"title\":\"T\",\"plan_id\":\"p1\",\"revision\":\"\",\"report\":\"\",\"tasks\":[{{\"bot_id\":\"b\",\"title\":\"Step\",\"instruction\":\"\",\"depends_on\":[],\"status\":\"running\",\"task_id\":\"t\",\"summary\":\"\"}}]}}' WHERE room_id='{room}';
             INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
               VALUES('{action_id}','b','t','gmail','{{\"not\":\"a valid request\"}}','h','approved',4102444800);"
        ))
        .unwrap();
        json!({
            "id": action_id,
            "bot_id": "b",
            "task_id": "t",
            "connector": "gmail",
            "request": {"not": "a valid request"}
        })
    };

    let wait0 = a.sync.waiting_revision();
    let room_chat0 = a.sync.chat_revision(&room);
    decisions::execute_background(a.clone(), action_id.into(), bogus_action, false, None).await;

    let c = a.db.lock().unwrap();
    let (status, result): (String, String) = c
        .query_row(
            "SELECT status, COALESCE(result,'') FROM connector_actions WHERE id=?1",
            [action_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(status, "failed");
    assert!(result.contains("error"));
    let finished_events: i64 = c
        .query_row(
            "SELECT count(*) FROM events WHERE task_id='t' AND kind='connector_action_finished'
               AND json_extract(data,'$.action_id')=?1 AND json_extract(data,'$.status')='failed'",
            [action_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(finished_events, 1);
    let plan: Value = serde_json::from_str(
        &c.query_row::<String, _, _>(
            "SELECT plan FROM room_coordination WHERE room_id=?1",
            [&room],
            |r| r.get(0),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(plan["phase"], "failed");
    assert_eq!(plan["tasks"][0]["status"], "failed");
    assert!(a.sync.waiting_revision() > wait0);
    assert!(a.sync.chat_revision(&room) > room_chat0);
}

#[tokio::test]
async fn execute_action_commits_final_status_before_tell_bot_failure() {
    let a = fixture();
    let action = make(&a);
    let id = action["id"].as_str().unwrap().to_owned();
    let raw = {
        let c = a.db.lock().unwrap();
        c.execute(
            "UPDATE connector_actions SET status='approved' WHERE id=?1",
            [&id],
        )
        .unwrap();
        // Force tell_bot's enqueue_approval_result to fail inside its savepoint.
        c.execute_batch(
            "CREATE TRIGGER fail_bot_msg_insert BEFORE INSERT ON bot_messages
             BEGIN SELECT RAISE(ABORT, 'simulated notify failure'); END;",
        )
        .unwrap();
        get_raw(&a, &c, &id).unwrap()
    };

    let res = decisions::execute_action(a.clone(), id.clone(), raw, false, true, None).await;
    assert!(res.is_err(), "expected tell_bot failure to surface");

    // The final status must remain persisted (not rolled back to approved with the message).
    let c = a.db.lock().unwrap();
    let status: String = c
        .query_row(
            "SELECT status FROM connector_actions WHERE id=?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(status, "failed");
}

#[tokio::test]
async fn mail_that_went_out_is_unknown_when_its_result_cannot_be_saved() {
    let a = fixture();
    a.shutting_down.store(true, Ordering::SeqCst);
    let smtp_log = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let smtp_port = mail::tests::smtp_server(smtp_log.clone()).await;
    let island = islands::add(&a, &a.db.lock().unwrap(), "b", "Mail", Some("mail")).unwrap();
    a.connectors
        .store
        .update(&mail::key(&island), |entry| {
            entry.fields = mail::tests::fields("pop", 1, smtp_port);
            entry.fields.insert("bot".into(), "b".into());
        })
        .unwrap();
    let request = ConnectorRequest {
        connector: mail::CONNECTOR.into(),
        method: "POST".into(),
        path: format!("/{island}/send"),
        query: Default::default(),
        body: Some(json!({
            "to": "recipient@example.test",
            "subject": "Meeting notes",
            "text": "Notes for the meeting."
        })),
    };
    let action = {
        let c = a.db.lock().unwrap();
        c.execute_batch(
            "CREATE TRIGGER fail_executed BEFORE UPDATE OF status ON connector_actions
             WHEN NEW.status='executed'
             BEGIN SELECT RAISE(ABORT, 'simulated storage failure'); END;",
        )
        .unwrap();
        create(&a, &c, "b", "t", &request).unwrap()
    };
    let id = action["id"].as_str().unwrap().to_owned();
    let answer = approve(
        State(a.clone()),
        Path(id.clone()),
        Json(Decision {
            payload_hash: action["payload_hash"].as_str().unwrap().into(),
            always: false,
            thread: false,
            allow_ssh_command: false,
        }),
    )
    .await;
    assert!(answer.is_err(), "the storage failure must surface");
    assert!(smtp_log.lock().unwrap().contains("Subject: Meeting notes"));

    let c = a.db.lock().unwrap();
    let saved = get(&a, &c, &id).unwrap();
    assert_eq!(saved["status"], "unknown");
    let error = saved["result"]["error"].as_str().unwrap();
    assert!(error.contains("请先到对应服务确认结果"), "{error}");
    let finished: String = c
        .query_row(
            "SELECT json_extract(data,'$.status') FROM events
             WHERE task_id='t' AND kind='connector_action_finished'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(finished, "unknown");
}

#[tokio::test]
async fn permission_standing_grants_commit_atomically_before_waking_waiter() {
    for (thread_only, tid, target_dir) in [
        (false, "t-always", "/tmp/genmubot-perm-always"),
        (true, "t-thread", "/tmp/genmubot-perm-thread"),
    ] {
        let data = tempfile::tempdir().unwrap();
        let mut a = fixture();
        a.workspace_root = std::sync::Arc::new(data.path().join("bot-workspaces"));
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                 VALUES(?1,'b','hi','running',?1)",
                [tid],
            )
            .unwrap();
            if thread_only {
                c.execute(
                    "INSERT INTO bot_threads(id,bot_id) VALUES('tab-perm','b')",
                    [],
                )
                .unwrap();
                c.execute(
                    "INSERT INTO thread_tasks(task_id,thread_id) VALUES(?1,'tab-perm')",
                    [tid],
                )
                .unwrap();
            }
        }
        let file_arg = format!("{target_dir}/notes.txt");
        let waiter = tokio::spawn({
            let a = a.clone();
            let file_arg = file_arg.clone();
            async move {
                permission::ask(
                    &a,
                    "b",
                    tid,
                    runner::Access::Workspace,
                    json!({"tool_name": "Write", "input": {"file_path": file_arg, "content": "1"}}),
                    std::time::Duration::from_secs(10),
                )
                .await
                .unwrap()
            }
        });
        let mut card = None;
        for _ in 0..40 {
            let pending = waiting_actions(&a, &a.db()).unwrap();
            if let Some(found) = pending.into_iter().find(|v| v["task_id"] == tid) {
                card = Some(found);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let card = card.expect("expected pending permission card");
        let started = std::time::Instant::now();
        let _ = approve(
            State(a.clone()),
            Path(card["id"].as_str().unwrap().to_owned()),
            Json(Decision {
                payload_hash: card["payload_hash"].as_str().unwrap().into(),
                always: !thread_only,
                thread: thread_only,
                allow_ssh_command: false,
            }),
        )
        .await
        .unwrap();

        let reply = tokio::time::timeout(std::time::Duration::from_millis(250), waiter)
            .await
            .expect("Notify wakeup should resolve immediately without 500ms polling")
            .unwrap();
        assert_eq!(reply["behavior"], "allow");
        assert!(started.elapsed() < std::time::Duration::from_millis(250));

        // Immediately issue a second tool call in the same folder: the grant MUST already be
        // committed in `connector_grants` so zero race creates a second permission card.
        let next_file = format!("{target_dir}/second.txt");
        let second = permission::ask(
            &a,
            "b",
            tid,
            runner::Access::Workspace,
            json!({"tool_name": "Write", "input": {"file_path": next_file, "content": "2"}}),
            std::time::Duration::from_millis(50),
        )
        .await
        .unwrap();
        assert_eq!(second["behavior"], "allow");
        assert!(waiting_actions(&a, &a.db()).unwrap().is_empty());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn permission_hits_wall_canonicalizes_symlinked_project_and_tool_proxy_parses_json_error() {
    let dir = tempfile::tempdir().unwrap();
    let real_base = dir.path().canonicalize().unwrap();
    let data_dir = real_base.join("data");
    let ws_root = real_base.join("workspaces");
    let bot_ws = ws_root.join("bot-a");
    let sibling_ws = ws_root.join("bot-b");
    for p in [&data_dir, &bot_ws, &sibling_ws] {
        std::fs::create_dir_all(p).unwrap();
    }
    let alias_ws = real_base.join("ws-link");
    std::os::unix::fs::symlink(&ws_root, &alias_ws).unwrap();
    let uncanonical_project = alias_ws.join("bot-a");

    let c = Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','claude',?1)",
        [uncanonical_project.to_str().unwrap()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','hi','running','t')",
        [],
    )
    .unwrap();
    set_mode(&c, "b", "never").unwrap();
    let mut a = crate::app(c);
    a.data = std::sync::Arc::new(data_dir.clone());
    a.workspace_root = std::sync::Arc::new(ws_root);
    std::sync::Arc::make_mut(&mut a.profile).home = real_base;

    // Own workspace accessed through relative path or canonical path must NOT hit the wall.
    let own_ok = permission::ask(
        &a,
        "b",
        "t",
        runner::Access::Workspace,
        json!({"tool_name": "Read", "input": {"file_path": "README.md"}}),
        std::time::Duration::from_millis(50),
    )
    .await
    .unwrap();
    assert_eq!(own_ok["behavior"], "allow");

    // Sibling workspace and server `data/` still hit the wall.
    let sibling_denied = permission::ask(
        &a,
        "b",
        "t",
        runner::Access::Workspace,
        json!({"tool_name": "Read", "input": {"file_path": sibling_ws.join("secret.txt")}}),
        std::time::Duration::from_millis(50),
    )
    .await
    .unwrap();
    assert_eq!(sibling_denied["behavior"], "deny");

    // Verify `ProxyConfig` parses JSON `{"error": ...}` from non-2xx responses (e.g. 403 denied).
    let lease = crate::tool_proxy::fixture_lease(None).await;
    let mut bad_cfg = lease.config().clone();
    bad_cfg.token = "0".repeat(64);
    let err = bad_cfg.call("echo", json!({})).await.unwrap_err();
    assert_eq!(err, "Tool capability denied");
}

#[test]
fn external_changes_need_readback_and_only_verified_drafts_link_to_the_new_document() {
    for (method, path) in [
        (connectors::ads::campaign::METHOD, "/campaign"),
        (bot_resources::CHANGE, "/service/draft"),
        (bot_resources::CHANGE, "/service/publish"),
        (bot_resources::CHANGE, "/files/deliver"),
    ] {
        let r = ConnectorRequest {
            method: method.into(),
            path: path.into(),
            ..request()
        };
        assert_eq!(decisions::settled(&r, &json!({"status":200})), "unknown");
        assert_eq!(
            decisions::settled(&r, &json!({"status":200,"verified":true})),
            "executed"
        );
        assert_eq!(decisions::settled(&r, &json!({"status":409})), "failed");
    }
    let original = "https://docs.example.org/project/entries?locale=ja";
    let link = "https://docs.example.org/project/entries/23?locale=ja";
    for (status, verified, target, expected) in [
        ("executed", true, link, link),
        ("executed", false, link, original),
        ("unknown", true, link, original),
        (
            "executed",
            true,
            "https://other.example.org/entries/23?locale=ja",
            original,
        ),
        (
            "executed",
            true,
            "https://docs.example.org/project/entries/24?locale=ja",
            original,
        ),
    ] {
        let card = present(json!({
            "connector":bot_tools::COMPANY_SPACE,"status":status,
            "request":{"path":"/service/draft","method":bot_resources::CHANGE,
                "body":{"proof":"not shown","preview":{"link":original}}},
            "result":{"status":200,"verified":verified,"data":{"id":23,"revision":1,"link":target}}
        }));
        let p = &card["request"]["body"];
        assert_eq!(p["link"], expected);
        assert_eq!(p["id"].is_number(), expected == link);
        assert!(p.get("proof").is_none());
    }
}

#[test]
fn a_requester_gets_only_their_own_verified_resource_receipt() {
    let member = |user| TeamReader {
        user,
        admin: false,
        head: false,
    };
    let file = "genmubot-space:company/Art/new.png";
    let wiki = "https://docs.example.org/project/entries/7?locale=ja";
    for (path, target, preview, result) in [
        (
            "/files/deliver",
            file,
            json!({"destination":"Art/new.png"}),
            json!({"link":file}),
        ),
        (
            "/service/draft",
            wiki,
            json!({"link":wiki,"id":7}),
            json!({"data":{"link":wiki}}),
        ),
        (
            "/service/publish",
            wiki,
            json!({"link":wiki,"id":7}),
            json!({"data":{"link":wiki}}),
        ),
    ] {
        let mut raw = json!({"id":"op","bot_id":"b","task_id":"t","author":"lee","payload_hash":"bound",
           "connector":bot_tools::COMPANY_SPACE,"request":{"method":bot_resources::CHANGE,"path":path,
           "body":{"proof":"private","preview":preview}},"result":result});
        for (status, verified) in [
            ("pending", false),
            ("failed", false),
            ("unknown", true),
            ("executed", false),
            ("executed", true),
        ] {
            raw["status"] = json!(status);
            raw["result"]["verified"] = json!(verified);
            let shown = present(raw.clone());
            let card = member("lee").card(&shown, true).unwrap();
            assert_eq!(
                card["receipt_link"].as_str(),
                (status == "executed" && verified).then_some(target)
            );
            for key in [
                "payload_hash",
                "request",
                "result",
                "can_decide",
                "can_keep_grant",
            ] {
                assert!(card.get(key).is_none());
            }
            assert!(member("other").card(&shown, true).is_none());
            assert!(member("lee").card(&shown, false).is_none());
        }
    }
}
