use super::*;
use axum::{body::Bytes, http::Uri};

type Calls = Arc<Mutex<Vec<(String, String)>>>;
/// Answers every method and keeps what it was sent.
async fn fake_telegram() -> (Api, Calls) {
    let calls: Calls = Default::default();
    let seen = calls.clone();
    let app = Router::new().fallback(move |uri: Uri, body: Bytes| {
        let seen = seen.clone();
        async move {
            let path = uri.path().to_owned();
            let result = if path.ends_with("/getMe") {
                json!({"ok":true,"result":{"username":"me_bot"}})
            } else if path.ends_with("/getFile") {
                json!({"ok":true,"result":{"file_path":"photos/1.jpg"}})
            } else {
                json!({"ok":true,"result":{}})
            };
            let text = String::from_utf8_lossy(&body).into_owned();
            seen.lock().unwrap().push((path.clone(), text));
            if path.contains("/file/") {
                return b"picture".to_vec();
            }
            result.to_string().into_bytes()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    let api = Api {
        base: format!("http://127.0.0.1:{port}"),
        token: "1:t".into(),
    };
    (api, calls)
}
fn fixture(project: &str) -> App {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex',?1)",
        [project],
    )
    .unwrap();
    c.execute(
        "INSERT INTO channel_links(bot_id,kind,id,account,name,code) VALUES('b','telegram','l','me_bot','me_bot','code')",
        [],
    )
    .unwrap();
    app(c)
}
fn update(id: i64, chat: i64, kind: &str, text: &str) -> Value {
    json!({"update_id":id,"message":{"message_id":id,"chat":{"id":chat,"type":kind},"text":text}})
}
fn messages(a: &App) -> Vec<String> {
    let c = a.db.lock().unwrap();
    let mut q = c
        .prepare("SELECT request_id FROM bot_messages ORDER BY rowid")
        .unwrap();
    let rows = q.query_map([], |r| r.get(0)).unwrap();
    rows.flatten().collect()
}
fn paired(a: &App) -> Option<String> {
    a.db.lock()
        .unwrap()
        .query_row("SELECT chat FROM channel_links", [], |r| r.get(0))
        .unwrap()
}
/// One update, as the poll takes it.
async fn take(a: &App, api: &Api, update: &Value) {
    process_update(a, "b", "l", api, &(Arc::new(api.clone()) as Client), update).await;
}
#[tokio::test]
async fn only_the_chat_with_the_code_is_ever_heard() {
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap());
    let (api, calls) = fake_telegram().await;
    take(&a, &api, &update(1, 7, "private", "你好")).await;
    take(&a, &api, &update(2, 7, "private", "/start wrong")).await;
    take(&a, &api, &update(3, 7, "group", "/start code")).await;
    assert_eq!(paired(&a), None);
    assert!(calls.lock().unwrap().is_empty());
    take(&a, &api, &update(4, 42, "private", "/start code")).await;
    assert_eq!(paired(&a).as_deref(), Some("42"));
    take(&a, &api, &update(5, 7, "private", "/start code")).await;
    take(&a, &api, &update(6, 7, "private", "我不是主人")).await;
    take(&a, &api, &update(7, 42, "group", "群里的话")).await;
    assert_eq!(paired(&a).as_deref(), Some("42"));
    assert!(messages(&a).is_empty());
    take(&a, &api, &update(8, 42, "private", "你好")).await;
    // Telegram starts its numbers over after a quiet week; what it hands over is still new.
    take(&a, &api, &update(3, 42, "private", "还在")).await;
    assert_eq!(messages(&a), ["telegram:8", "telegram:3"]);
    wait_workers(&a).await;
}
#[tokio::test]
async fn the_name_goes_only_when_it_differs_and_the_picture_always() {
    let (api, calls) = fake_telegram().await;
    dress(&api, "新名字", b"\xff\xd8picture".to_vec())
        .await
        .unwrap();
    let sent = calls.lock().unwrap().clone();
    let methods: Vec<&str> = sent
        .iter()
        .map(|(path, _)| path.rsplit('/').next().unwrap())
        .collect();
    assert_eq!(methods, ["getMe", "setMyName", "setMyProfilePhoto"]);
    assert!(sent[1].1.contains("新名字"));
    assert!(sent[2].1.contains("attach://face"));
    assert!(sent[2].1.contains("filename=\"face.jpg\""));
}
#[test]
fn the_suggested_username_is_what_the_relay_expects() {
    // workers/telegram: hash("a".repeat(64)) the same way.
    let name = suggested_username(&"a".repeat(64));
    assert_eq!(name, "genmu_ffe054fe7ae0cb6dc65c_bot");
    assert!(name.len() <= 32);
}
#[tokio::test]
async fn a_created_bot_needs_no_pairing() {
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap());
    a.db.lock()
        .unwrap()
        .execute("UPDATE channel_links SET code=NULL,chat='42'", [])
        .unwrap();
    let (api, calls) = fake_telegram().await;
    take(&a, &api, &update(1, 7, "private", "/start")).await;
    assert!(calls.lock().unwrap().is_empty());
    take(&a, &api, &update(2, 42, "private", "/start")).await;
    assert_eq!(calls.lock().unwrap().len(), 1);
    assert!(messages(&a).is_empty());
}
#[tokio::test]
async fn a_token_of_the_wrong_shape_never_reaches_the_address() {
    let api = |token: &str| Api {
        base: "http://127.0.0.1:1".into(),
        token: token.into(),
    };
    let wrong = api("1:t/../x").me().await.err().map(|error| error.1);
    assert_eq!(wrong.as_deref(), Some("这不是 Telegram 令牌"));
    let shaped = api("1:t").me().await.err().map(|error| error.1);
    assert_eq!(shaped.as_deref(), Some("Telegram 没有接受这个令牌"));
}
#[tokio::test]
async fn a_conflicting_telegram_link_does_not_clear_the_webhook() {
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap());
    a.db.lock()
        .unwrap()
        .execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('other','other','codex',?1)",
            [d.path().to_str().unwrap()],
        )
        .unwrap();
    let (api, calls) = fake_telegram().await;
    let error = connect_client(a, "other".into(), Arc::new(api) as Client, "1:t", "", None)
        .await
        .unwrap_err();
    assert_eq!(error.0, StatusCode::CONFLICT);
    assert_eq!(
        *calls.lock().unwrap(),
        [("/bot1:t/getMe".to_owned(), "{}".to_owned())]
    );
}
#[test]
fn a_made_bot_is_paired_from_the_start_and_a_token_waits_for_its_link() {
    let a = fixture("/tmp");
    let me = || Me {
        account: "new_bot".into(),
        name: "new_bot".into(),
        open: None,
    };
    let owner = Some("42".to_owned());
    let (_, made) = save_link(&a, "b", Kind::Telegram, "1:t", "", me(), owner).unwrap();
    assert_eq!(
        made["telegram"],
        json!({"username":"new_bot","link":null,"paired":true,"error":null,"look":null})
    );
    let (_, typed) = save_link(&a, "b", Kind::Telegram, "1:t", "", me(), None).unwrap();
    let link = typed["telegram"]["link"].as_str().unwrap();
    assert_eq!(link.len(), "https://t.me/new_bot?start=".len() + 32);
    assert_eq!(typed["telegram"]["paired"], false);
}
#[tokio::test]
async fn a_photo_arrives_as_an_attachment() {
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap());
    a.db.lock()
        .unwrap()
        .execute("UPDATE channel_links SET chat='42'", [])
        .unwrap();
    let (api, _) = fake_telegram().await;
    let photo = json!({"update_id":9,"message":{"message_id":3,"chat":{"id":42,"type":"private"},"caption":"看图","photo":[{"file_id":"small"},{"file_id":"big"}]}});
    take(&a, &api, &photo).await;
    wait_workers(&a).await;
    let c = a.db.lock().unwrap();
    let (name, status): (String, String) = c
        .query_row("SELECT filename,status FROM attachments", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(name, "photo-3.jpg");
    assert_eq!(status, "sent");
}
#[tokio::test]
async fn a_replayed_legacy_update_reuses_its_attachment_and_message() {
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap());
    a.db.lock()
        .unwrap()
        .execute("UPDATE channel_links SET chat='42',seen='8'", [])
        .unwrap();
    // The old poll saved the message and a valid name longer than the new sanitizer's limit.
    let filename = format!("{}.pdf", "x".repeat(210));
    let request = "telegram:9";
    let upload = serde_json::from_value(json!({"filename":filename,"request_id":request})).unwrap();
    let Json(saved) = attachments::upload(
        State(a.clone()),
        Path("b".into()),
        Query(upload),
        Bytes::from_static(b"picture"),
    )
    .await
    .unwrap();
    let first = saved["id"].as_str().unwrap();
    let sent = serde_json::from_value(
        json!({"content":"看图","request_id":request,"attachment_ids":[first]}),
    )
    .unwrap();
    let _ = bot_workbench::send(State(a.clone()), Path("b".into()), Json(sent))
        .await
        .unwrap();
    let (api, calls) = fake_telegram().await;
    let document = json!({"update_id":9,"message":{"message_id":3,"chat":{"id":42,"type":"private"},"caption":"看图","document":{"file_id":"report","file_name":filename}}});
    take(&a, &api, &document).await;
    wait_workers(&a).await;
    assert_eq!(messages(&a), [request]);
    assert_eq!(calls.lock().unwrap().len(), 2);
    let c = a.db.lock().unwrap();
    let (count, id, name): (i64, String, String) = c
        .query_row("SELECT count(*),id,filename FROM attachments", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(
        (count, id.as_str(), name.as_str()),
        (1, first, filename.as_str())
    );
}
#[tokio::test]
async fn a_telegram_update_in_flight_keeps_its_offset_on_retirement() {
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap());
    a.db.lock()
        .unwrap()
        .execute("UPDATE channel_links SET chat='42',seen='8'", [])
        .unwrap();
    let download = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let telegram = {
        let download = download.clone();
        let release = release.clone();
        Router::new()
            .route(
                "/bot1:t/getUpdates",
                post(|| async {
                    let mut photo = update(9, 42, "private", "看图");
                    photo["message"]["photo"] = json!([{"file_id":"photo"}]);
                    Json(json!({"ok":true,"result":[photo]}))
                }),
            )
            .route(
                "/bot1:t/getFile",
                post(|| async { Json(json!({"ok":true,"result":{"file_path":"photo.jpg"}})) }),
            )
            .route(
                "/file/bot1:t/photo.jpg",
                axum::routing::get(move || async move {
                    download.notify_one();
                    release.notified().await;
                    "picture"
                }),
            )
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = Api {
        base: format!("http://{}", listener.local_addr().unwrap()),
        token: "1:t".into(),
    };
    let mock = tokio::spawn(async move { axum::serve(listener, telegram).await });
    let poll = tokio::spawn(listen(a.clone(), "b".into(), "l".into(), api));
    tokio::time::timeout(Duration::from_secs(5), download.notified())
        .await
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("host", format!("localhost:{}", port()).parse().unwrap());
    let Json(retired) = retire(
        State(a.clone()),
        headers,
        axum::extract::Query(Default::default()),
    )
    .await
    .unwrap();
    assert_eq!(retired["retired"], true);
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), poll)
        .await
        .unwrap()
        .unwrap();
    mock.abort();
    assert!(messages(&a).is_empty());
    let seen: String =
        a.db.lock()
            .unwrap()
            .query_row("SELECT seen FROM channel_links", [], |r| r.get(0))
            .unwrap();
    assert_eq!(seen, "8");
}

#[test]
fn only_telegram_runs_and_routines_go_back_out() {
    let a = fixture("/tmp");
    let mut c = a.db.lock().unwrap();
    let mut run = |request: &str, origin: &str, text: &str, kind: &str| {
        bot_workbench::enqueue(&a, &mut c, "b", request, "问", "问", origin).unwrap();
        let task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id=?1",
                [request],
                |r| r.get(0),
            )
            .unwrap();
        let reply = json!({"type":"item.completed","item":{"type":"agent_message","text":text}});
        event(&c, &task, "output", reply).unwrap();
        event(&c, &task, kind, json!({"message":"断了"})).unwrap();
    };
    run("web", "user", "App 里的回复", "completed");
    run("telegram:1", "user", "**加粗**回复", "completed");
    run("routine:r:1", "routine", "晨报", "completed");
    run("routine:r:2", "quiet", routines::SILENT, "completed");
    run("telegram:2", "user", "", "failed");
    let sent: Vec<String> = pending(&a, &c, "b", "telegram", 0, latest_event(&c).unwrap(), true)
        .unwrap()
        .into_iter()
        .map(|(_, out)| match out {
            Out::Text(text) | Out::Approval { text, .. } => text,
            Out::File { name, .. } => name,
        })
        .collect();
    assert_eq!(sent, ["**加粗**回复", "晨报", "⚠️ 断了"]);
}
#[test]
fn routine_failure_alerts_send_the_first_and_pause_but_not_the_second() {
    let a = fixture("/tmp");
    let mut c = a.db.lock().unwrap();
    for n in 1..=3 {
        let request = format!("routine:r:{n}");
        bot_workbench::enqueue(&a, &mut c, "b", &request, "check", "check", "quiet").unwrap();
        let task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id=?1",
                [&request],
                |r| r.get(0),
            )
            .unwrap();
        event(
            &c,
            &task,
            "failed",
            json!({"message":format!("failure {n}"),"routine_alert":n!=2}),
        )
        .unwrap();
    }
    let sent: Vec<String> = pending(&a, &c, "b", "telegram", 0, latest_event(&c).unwrap(), true)
        .unwrap()
        .into_iter()
        .map(|(_, out)| match out {
            Out::Text(text) => text,
            _ => panic!("Expected an alert"),
        })
        .collect();
    assert_eq!(sent, ["⚠️ failure 1", "⚠️ failure 3"]);
}
#[test]
fn a_question_lists_its_options_and_an_approval_points_to_the_app() {
    let a = fixture("/tmp");
    let mut c = a.db.lock().unwrap();
    bot_workbench::enqueue(&a, &mut c, "b", "telegram:1", "问", "问", "user").unwrap();
    let task: String = c
        .query_row("SELECT id FROM tasks", [], |r| r.get(0))
        .unwrap();
    let questions = json!([{"question":"哪个？","options":["甲","乙"],"multiple":false}]);
    approvals::ask(&a, &c, "b", &task, questions).unwrap();
    let top = latest_event(&c).unwrap();
    let sent = pending(&a, &c, "b", "telegram", 0, top, true).unwrap();
    let [(_, Out::Text(text))] = &sent[..] else {
        panic!("One question expected");
    };
    assert_eq!(text, "❓ 哪个？\n1. 甲\n2. 乙");
    event(&c, &task, "completed", json!({})).unwrap();
    let reply = json!({"type":"item.completed","item":{"type":"agent_message","text":"等你回答"}});
    event(&c, &task, "output", reply).unwrap();
    assert_eq!(
        pending(
            &a,
            &c,
            "b",
            "telegram",
            top,
            latest_event(&c).unwrap(),
            true
        )
        .unwrap()
        .len(),
        0
    );
    event(&c, &task, "connector_action", json!({"action_id":"other"})).unwrap();
    let sent = pending(
        &a,
        &c,
        "b",
        "telegram",
        top,
        latest_event(&c).unwrap(),
        true,
    )
    .unwrap();
    assert!(matches!(&sent[..], [(_, Out::Text(text))] if text == crate::channels::WAITING));
}
#[test]
fn long_replies_split_on_utf16_units() {
    let parts = split(&"😀".repeat(TEXT_LIMIT), TEXT_LIMIT);
    assert_eq!(parts.len(), 2);
    let units = |part: &String| part.chars().map(char::len_utf16).sum::<usize>();
    assert!(parts.iter().all(|part| units(part) <= TEXT_LIMIT));
    assert_eq!(parts.concat().chars().count(), TEXT_LIMIT);
    assert!(split("  \n", TEXT_LIMIT).is_empty());
}
#[test]
fn a_reply_keeps_its_lines_without_its_marks() {
    assert_eq!(readable("# 标题\n\n- **一**\n二"), "标题\n\n一\n二");
    let rich = "详见 [**文档**](https://genmubot.com/docs) 与 [https://example.com](https://example.com)\n\
```diff\n  fn main() {\n-     old_call();\n+     new_call();\n  }\n```\n结束";
    assert_eq!(
        readable(rich),
        "详见 文档 (https://genmubot.com/docs) 与 https://example.com\n  fn main() {\n-     old_call();\n+     new_call();\n  }\n结束"
    );
}
#[test]
fn an_indented_code_block_goes_out_without_its_fence_or_language() {
    for indent in ["", "   ", "    ", "      "] {
        let text = format!("- Run:\n{indent}```sh\n{indent}ls **\n{indent}```\n**done**");
        assert_eq!(readable(&text), format!("Run:\n{indent}ls **\ndone"));
    }
    // A fence further in than a block at the margin is part of its code.
    let nested = "```md\n    ```sh\n    ls\n    ```\n```\n**done**";
    assert_eq!(readable(nested), "    ```sh\n    ls\n    ```\ndone");
}
#[tokio::test]
async fn a_lost_connection_retries_but_a_refusal_moves_on() {
    let a = fixture("/tmp");
    let down = Api {
        base: "http://127.0.0.1:1".into(),
        token: "1:t".into(),
    };
    let down = Arc::new(down) as Client;
    assert_eq!(
        deliver(&a, &down, "1", Out::Text("x".into())).await,
        Delivery::Retry
    );
    let (api, calls) = fake_telegram().await;
    let api = Arc::new(api) as Client;
    assert_eq!(
        deliver(&a, &api, "42", Out::Text("**x**".into())).await,
        Delivery::Done
    );
    let calls = calls.lock().unwrap();
    assert!(calls[0].0.ends_with("/sendMessage"));
    assert_eq!(calls[0].1, r#"{"chat_id":42,"text":"x"}"#);
}

/// Format 10 kept Telegram's links in a table of their own, with a number for the chat and the
/// offset Telegram was last asked for.
#[tokio::test]
async fn a_link_made_before_format_11_keeps_its_chat_and_its_place() {
    let d = tempfile::tempdir().unwrap();
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex',?1),('new','new','codex',?1),('gone','gone','codex',?1)",
        [d.path().to_str().unwrap()],
    )
    .unwrap();
    let a = app(c);
    {
        let mut c = a.db.lock().unwrap();
        let replied = |c: &mut Connection, request: &str, text: &str| {
            bot_workbench::enqueue(&a, c, "b", request, "问", "问", "user").unwrap();
            let task: String = c
                .query_row(
                    "SELECT task_id FROM bot_messages WHERE request_id=?1",
                    [request],
                    |r| r.get(0),
                )
                .unwrap();
            let reply =
                json!({"type":"item.completed","item":{"type":"agent_message","text":text}});
            event(c, &task, "output", reply).unwrap();
            event(c, &task, "completed", json!({})).unwrap();
            c.execute("UPDATE tasks SET status='completed'", [])
                .unwrap();
        };
        // What the owner had already been told in Telegram.
        replied(&mut c, "telegram:8", "旧回复");
        let told = latest_event(&c).unwrap();
        c.execute_batch(
            "DROP TABLE channel_links;
             CREATE TABLE channel_links(bot_id TEXT NOT NULL REFERENCES bots(id),kind TEXT NOT NULL,id TEXT NOT NULL,account TEXT NOT NULL,name TEXT NOT NULL,open TEXT,code TEXT,chat TEXT,seen TEXT,event_cursor INTEGER NOT NULL DEFAULT 0,error TEXT,PRIMARY KEY(bot_id,kind),UNIQUE(kind,account));
             INSERT INTO channel_links(bot_id,kind,id,account,name,code,chat,seen) VALUES('b','slack','s','T/U','me',NULL,'D1','1.5');
             CREATE TABLE telegram_links(bot_id TEXT PRIMARY KEY REFERENCES bots(id),id TEXT NOT NULL,username TEXT NOT NULL UNIQUE,code TEXT,chat_id INTEGER,update_offset INTEGER NOT NULL DEFAULT 0,event_cursor INTEGER NOT NULL DEFAULT 0,error TEXT,look TEXT);
             INSERT INTO telegram_links(bot_id,id,username,code,chat_id,error) VALUES('new','n','new_bot','c0de',NULL,NULL),('gone','g','gone_bot',NULL,-7,'token');",
        )
        .unwrap();
        c.execute(
            "INSERT INTO telegram_links VALUES('b','l','me_bot',NULL,4200000000042,9,?1,NULL,'look-1')",
            [told],
        )
        .unwrap();
        c.pragma_update(None, "user_version", 10).unwrap();
        schema::upgrade(&c, |from| {
            assert_eq!(from, 10);
            Ok(())
        })
        .unwrap();
        init_db(&c).unwrap();
        assert!(c.prepare("SELECT 1 FROM telegram_links").is_err());
        let rows: Vec<String> = c
            .prepare("SELECT concat_ws('|',bot_id,kind,id,account,name,open,code,chat,seen,event_cursor,error,look) FROM channel_links ORDER BY kind,bot_id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            rows,
            [
                "b|slack|s|T/U|me|D1|1.5|0".to_owned(),
                format!("b|telegram|l|me_bot|me_bot|4200000000042|8|{told}|look-1"),
                "gone|telegram|g|gone_bot|gone_bot|-7|0|token".to_owned(),
                "new|telegram|n|new_bot|new_bot|c0de|0".to_owned(),
            ]
        );
        // The app shows each as it did.
        let shown = view(&a.channels, &c, "b", Kind::Telegram).unwrap();
        assert_eq!(
            shown,
            json!({"telegram":{"username":"me_bot","link":null,"paired":true,"error":null,"look":"look-1"}})
        );
        let shown = view(&a.channels, &c, "new", Kind::Telegram).unwrap();
        assert_eq!(shown["telegram"]["link"], "https://t.me/new_bot?start=c0de");
        replied(&mut c, "telegram:8b", "新回复");
    }
    // Only what is new goes out, and Telegram is asked for the same update as before.
    let asked: Calls = Default::default();
    let telegram = {
        let asked = asked.clone();
        Router::new().fallback(move |uri: Uri, body: Bytes| {
            let asked = asked.clone();
            async move {
                let path = uri.path().rsplit('/').next().unwrap().to_owned();
                let body = String::from_utf8_lossy(&body).into_owned();
                let first = !asked.lock().unwrap().iter().any(|(was, _)| *was == path);
                asked.lock().unwrap().push((path.clone(), body));
                let result = if path == "getUpdates" && first {
                    json!([update(9, 4200000000042, "private", "你好")])
                } else {
                    if path == "getUpdates" {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    json!([])
                };
                Json(json!({"ok":true,"result":result}))
            }
        })
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = Api {
        base: format!("http://{}", listener.local_addr().unwrap()),
        token: "1:t".into(),
    };
    let mock = tokio::spawn(async move { axum::serve(listener, telegram).await });
    assert!(speak_once(&a, "b", "l", &(Arc::new(api.clone()) as Client), &mut None).await);
    let said = (
        "sendMessage".to_owned(),
        r#"{"chat_id":4200000000042,"text":"新回复"}"#.to_owned(),
    );
    assert_eq!(*asked.lock().unwrap(), [said]);
    let poll = tokio::spawn(listen(a.clone(), "b".into(), "l".into(), api));
    let seen = || -> String {
        a.db.lock()
            .unwrap()
            .query_row("SELECT seen FROM channel_links WHERE id='l'", [], |r| {
                r.get(0)
            })
            .unwrap()
    };
    for _ in 0..250 {
        if seen() == "9" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(seen(), "9");
    assert_eq!(messages(&a), ["telegram:8", "telegram:8b", "telegram:9"]);
    a.shutting_down.store(true, Ordering::SeqCst);
    poll.await.unwrap();
    mock.abort();
    wait_workers(&a).await;
    assert_eq!(
        asked.lock().unwrap()[1],
        (
            "getUpdates".to_owned(),
            r#"{"allowed_updates":["message","callback_query"],"offset":9,"timeout":30}"#
                .to_owned()
        )
    );
}

#[tokio::test]
async fn telegram_approval_sends_inline_buttons_and_resolves_callback_only_from_paired_chat() {
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap());
    a.db.lock()
        .unwrap()
        .execute("UPDATE channel_links SET code=NULL,chat='42'", [])
        .unwrap();
    let (api, calls) = fake_telegram().await;

    // Enqueue a telegram-originated turn and attach a pending permission action.
    let action_id = "a1b2c3d4-1111-4222-8333-444455556666";
    {
        let mut c = a.db.lock().unwrap();
        bot_workbench::enqueue(
            &a,
            &mut c,
            "b",
            "telegram:10",
            "跑个命令",
            "跑个命令",
            "user",
        )
        .unwrap();
        let task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id='telegram:10'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let req = json!({
            "connector": "permission",
            "method": "TOOL",
            "path": "/Bash",
            "body": {"input": {"command": "cargo test"}, "rule": "Bash(cargo test)"}
        });
        c.execute(
            "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
             VALUES(?1,'b',?2,'permission',?3,'hash-1','pending',?4)",
            params![action_id, task, req.to_string(), crate::time_util::now() + 3600],
        )
        .unwrap();
        event(
            &c,
            &task,
            "connector_action",
            json!({"action_id": action_id, "connector": "permission", "method": "TOOL", "path": "/Bash"}),
        )
        .unwrap();
    }

    // 1. speak_once sends sendMessage with inline_keyboard approve/reject callback_data.
    assert!(speak_once(&a, "b", "l", &(Arc::new(api.clone()) as Client), &mut None).await);
    {
        let sent = calls.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].0.ends_with("/sendMessage"));
        let body: Value = serde_json::from_str(&sent[0].1).unwrap();
        assert_eq!(body["chat_id"], 42);
        let text = body["text"].as_str().unwrap();
        assert!(text.contains("Bash: cargo test"), "unexpected text: {text}");
        assert!(text.contains("a1b2c3"), "missing short code: {text}");
        let kb = &body["reply_markup"]["inline_keyboard"][0];
        assert_eq!(kb[0]["text"], "✅ 允许");
        assert_eq!(kb[0]["callback_data"], format!("approve:{action_id}"));
        assert_eq!(kb[1]["text"], "❌ 拒绝");
        assert_eq!(kb[1]["callback_data"], format!("reject:{action_id}"));
    }
    calls.lock().unwrap().clear();

    // 2. callback_query from an unpaired/stranger chat (chat 999), group chat, missing `from`,
    //    mismatched `from.id != chat.id` (e.g. Telegram Business), or `from.is_bot == true`
    //    are ALL strictly ignored.
    for rejected_cb in [
        json!({
            "update_id": 100,
            "callback_query": {
                "id": "cb-stranger",
                "from": {"id": 999, "is_bot": false},
                "data": format!("approve:{action_id}"),
                "message": {"message_id": 1, "chat": {"id": 999, "type": "private"}}
            }
        }),
        json!({
            "update_id": 101,
            "callback_query": {
                "id": "cb-group",
                "from": {"id": 42, "is_bot": false},
                "data": format!("approve:{action_id}"),
                "message": {"message_id": 2, "chat": {"id": 42, "type": "group"}}
            }
        }),
        json!({
            "update_id": 1011,
            "callback_query": {
                "id": "cb-no-from",
                "data": format!("approve:{action_id}"),
                "message": {"message_id": 2, "chat": {"id": 42, "type": "private"}}
            }
        }),
        json!({
            "update_id": 1012,
            "callback_query": {
                "id": "cb-wrong-from",
                "from": {"id": 777, "is_bot": false},
                "data": format!("approve:{action_id}"),
                "message": {"message_id": 2, "chat": {"id": 42, "type": "private"}}
            }
        }),
        json!({
            "update_id": 1013,
            "callback_query": {
                "id": "cb-from-bot",
                "from": {"id": 42, "is_bot": true},
                "data": format!("approve:{action_id}"),
                "message": {"message_id": 2, "chat": {"id": 42, "type": "private"}}
            }
        }),
    ] {
        take(&a, &api, &rejected_cb).await;
    }
    assert!(calls.lock().unwrap().is_empty());
    let status: String =
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT status FROM connector_actions WHERE id=?1",
                [action_id],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(status, "pending");

    // 3. callback_query from the paired private chat (42) with matching human `from` approves.
    let owner_cb = json!({
        "update_id": 102,
        "callback_query": {
            "id": "cb-owner-1",
            "from": {"id": 42, "is_bot": false},
            "data": format!("approve:{action_id}"),
            "message": {"message_id": 3, "chat": {"id": 42, "type": "private"}}
        }
    });
    take(&a, &api, &owner_cb).await;
    let status: String =
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT status FROM connector_actions WHERE id=?1",
                [action_id],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(status, "executed");
    {
        let sent = calls.lock().unwrap();
        let methods: Vec<&str> = sent
            .iter()
            .map(|(p, _)| p.rsplit('/').next().unwrap())
            .collect();
        assert_eq!(methods, ["answerCallbackQuery", "sendMessage"]);
        let ans: Value = serde_json::from_str(&sent[0].1).unwrap();
        assert_eq!(ans["callback_query_id"], "cb-owner-1");
        assert!(ans["text"].as_str().unwrap().contains("已批准"));
        let msg: Value = serde_json::from_str(&sent[1].1).unwrap();
        assert_eq!(msg["chat_id"], 42);
        assert!(msg["text"].as_str().unwrap().contains("已批准"));
    }
    calls.lock().unwrap().clear();

    // 4. Duplicate callback_query tap is idempotent and does not re-execute.
    let dup_cb = json!({
        "update_id": 103,
        "callback_query": {
            "id": "cb-owner-2",
            "from": {"id": 42, "is_bot": false},
            "data": format!("approve:{action_id}"),
            "message": {"message_id": 3, "chat": {"id": 42, "type": "private"}}
        }
    });
    take(&a, &api, &dup_cb).await;
    {
        let sent = calls.lock().unwrap();
        assert_eq!(sent.len(), 2);
        let ans: Value = serde_json::from_str(&sent[0].1).unwrap();
        assert!(ans["text"].as_str().unwrap().contains("已处理"));
    }
    wait_workers(&a).await;
}

#[tokio::test]
async fn telegram_approval_preserves_globs_truncates_callback_answer_and_rejects() {
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap());
    a.db.lock()
        .unwrap()
        .execute("UPDATE channel_links SET code=NULL,chat='42'", [])
        .unwrap();
    let (api, calls) = fake_telegram().await;

    // 1. answer_callback caps text at <= 200 Unicode chars safely (never panics on multibyte UTF-8).
    let long_cjk = "批".repeat(260);
    api.answer_callback("cb-long", Some(&long_cjk)).await;
    {
        let sent = calls.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].0.ends_with("/answerCallbackQuery"));
        let body: Value = serde_json::from_str(&sent[0].1).unwrap();
        let text = body["text"].as_str().unwrap();
        assert_eq!(text.chars().count(), 200);
        assert!(text.ends_with('…'));
    }
    calls.lock().unwrap().clear();

    // 2. Out::Approval preserves shell globs like `rm -rf src/**` and backticks verbatim
    //    (must NOT be stripped by `telegram::readable`).
    let action_id = "b2c3d4e5-2222-4333-8444-555566667777";
    {
        let mut c = a.db.lock().unwrap();
        bot_workbench::enqueue(
            &a,
            &mut c,
            "b",
            "telegram:20",
            "清理文件",
            "清理文件",
            "user",
        )
        .unwrap();
        let task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id='telegram:20'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let req = json!({
            "connector": "permission",
            "method": "TOOL",
            "path": "/Bash",
            "body": {"input": {"command": "rm -rf src/**"}, "rule": "Bash(rm -rf src/**)"}
        });
        c.execute(
            "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
             VALUES(?1,'b',?2,'permission',?3,'hash-2','pending',?4)",
            params![action_id, task, req.to_string(), crate::time_util::now() + 3600],
        )
        .unwrap();
        event(
            &c,
            &task,
            "connector_action",
            json!({"action_id": action_id, "connector": "permission", "method": "TOOL", "path": "/Bash"}),
        )
        .unwrap();
    }
    assert!(speak_once(&a, "b", "l", &(Arc::new(api.clone()) as Client), &mut None).await);
    {
        let sent = calls.lock().unwrap();
        assert_eq!(sent.len(), 1);
        let body: Value = serde_json::from_str(&sent[0].1).unwrap();
        let text = body["text"].as_str().unwrap();
        assert!(
            text.contains("Bash: rm -rf src/**"),
            "glob `**` must not be stripped in Telegram approval prompt: {text}"
        );
    }
    calls.lock().unwrap().clear();

    // 3. Reject callback from owner rejects the action cleanly.
    let reject_cb = json!({
        "update_id": 200,
        "callback_query": {
            "id": "cb-reject-1",
            "from": {"id": 42, "is_bot": false},
            "data": format!("reject:{action_id}"),
            "message": {"message_id": 10, "chat": {"id": 42, "type": "private"}}
        }
    });
    take(&a, &api, &reject_cb).await;
    let status: String =
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT status FROM connector_actions WHERE id=?1",
                [action_id],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(status, "rejected");
    {
        let sent = calls.lock().unwrap();
        assert_eq!(sent.len(), 2);
        let ans: Value = serde_json::from_str(&sent[0].1).unwrap();
        assert!(ans["text"].as_str().unwrap().contains("已拒绝"));
    }
    wait_workers(&a).await;
}
