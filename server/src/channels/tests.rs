use super::*;
use axum::{
    body::Bytes,
    extract::ws::{CloseFrame, Message as Frame, WebSocketUpgrade},
    http::Uri,
};

type Calls = Arc<Mutex<Vec<String>>>;

fn fixture(project: &str, kind: &str, chat: Option<&str>, seen: Option<&str>) -> App {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex',?1)",
        [project],
    )
    .unwrap();
    c.execute(
        "INSERT INTO channel_links(bot_id,kind,id,account,name,code,chat,seen) VALUES('b',?1,'l','T/U','me','c0de1234',?2,?3)",
        params![kind, chat, seen],
    )
    .unwrap();
    app(c)
}
fn messages(a: &App) -> Vec<String> {
    let c = a.db.lock().unwrap();
    let mut q = c
        .prepare("SELECT request_id FROM bot_messages ORDER BY rowid")
        .unwrap();
    let rows = q.query_map([], |r| r.get(0)).unwrap();
    rows.flatten().collect()
}
/// Serves what `app` builds for its own address.
async fn serve(app: impl FnOnce(&str) -> Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = app(&base);
    tokio::spawn(async move { axum::serve(listener, app).await });
    base
}
/// Answers each call with `answer(method, path)` and keeps "path?query body".
fn recorded(
    calls: &Calls,
    answer: impl Fn(&str, &str) -> Value + Clone + Send + Sync + 'static,
) -> Router {
    let calls = calls.clone();
    Router::new().fallback(move |method: Method, uri: Uri, body: Bytes| {
        let (calls, answer) = (calls.clone(), answer.clone());
        async move {
            let body = String::from_utf8_lossy(&body);
            calls.lock().unwrap().push(format!("{uri} {body}"));
            Json(answer(method.as_str(), uri.path()))
        }
    })
}
async fn until(done: impl Fn() -> bool) {
    for _ in 0..250 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("Timed out");
}
fn said(chat: &str, id: &str, text: &str) -> Heard {
    Heard {
        chat: chat.into(),
        id: id.into(),
        text: text.into(),
        files: Vec::new(),
        sent_at: None,
    }
}
fn said_at(chat: &str, id: &str, text: &str, sent_at: i64) -> Heard {
    Heard {
        chat: chat.into(),
        id: id.into(),
        text: text.into(),
        files: Vec::new(),
        sent_at: Some(sent_at),
    }
}

#[tokio::test]
async fn only_the_chat_that_sends_the_code_is_heard_and_each_message_once() {
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap(), "slack", None, None);
    let calls = Calls::default();
    let base = serve(|_| recorded(&calls, |_, _| json!({"ok":true}))).await;
    let client: Client = Arc::new(Slack {
        base: base.clone(),
        bot: "xoxb-1".into(),
        app: "xapp-1".into(),
    });
    hear(&a, "b", "l", &client, said("D1", "1.1", "你好")).await;
    assert!(calls.lock().unwrap().is_empty());
    hear(&a, "b", "l", &client, said("D1", "1.2", " C0DE1234 ")).await;
    assert_eq!(calls.lock().unwrap().len(), 1);
    hear(&a, "b", "l", &client, said("D2", "1.3", "我不是主人")).await;
    hear(&a, "b", "l", &client, said("D1", "1.2", "又送来一次")).await;
    assert!(messages(&a).is_empty());
    hear(&a, "b", "l", &client, said("D1", "1.4", "你好")).await;
    hear(&a, "b", "l", &client, said("D1", "1.4", "你好")).await;
    // The file that came before the refused one is not left behind.
    let mut big = said("D1", "1.5", "看看");
    big.files.push(Incoming {
        name: "ok.txt".into(),
        size: 3,
        url: format!("{base}/ok"),
    });
    big.files.push(Incoming {
        name: "big.zip".into(),
        size: 26 << 20,
        url: format!("{base}/big"),
    });
    hear(&a, "b", "l", &client, big).await;
    let mut photo = said("D1", "1.6", "");
    photo.files.push(Incoming {
        name: "a/b.png".into(),
        size: 3,
        url: format!("{base}/photo"),
    });
    hear(&a, "b", "l", &client, photo).await;
    // Nor is the file of a message the app won't take.
    let mut long = said("D1", "1.7", &"长".repeat(11_000));
    long.files.push(Incoming {
        name: "with.txt".into(),
        size: 3,
        url: format!("{base}/with"),
    });
    hear(&a, "b", "l", &client, long).await;
    assert_eq!(messages(&a), ["slack:1.4", "slack:1.6"]);
    let warned = calls
        .lock()
        .unwrap()
        .iter()
        .any(|call| call.starts_with("/chat.postMessage") && call.contains("25+MiB"));
    assert!(warned);
    wait_workers(&a).await;
    let name: String =
        a.db.lock()
            .unwrap()
            .query_row("SELECT group_concat(filename) FROM attachments", [], |r| {
                r.get(0)
            })
            .unwrap();
    assert_eq!(name, "a_b.png");
    assert!(newer("100", Some("99")) && !newer("99", Some("100")));
}

#[tokio::test]
async fn slack_acks_each_event_and_catches_up_on_connecting() {
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap(), "slack", Some("D1"), Some("1.0"));
    let (calls, acks) = (Calls::default(), Calls::default());
    let base = serve(|base| {
        let socket = format!("{}/socket", base.replace("http", "ws"));
        let acks = acks.clone();
        recorded(&calls, move |_, path| match path {
            "/auth.test" => {
                json!({"ok":true,"team_id":"T","user_id":"U","bot_id":"B","user":"helper"})
            }
            "/bots.info" => json!({"ok":true,"bot":{"app_id":"A"}}),
            "/apps.connections.open" => json!({"ok":true,"url":socket}),
            "/conversations.history" => json!({"ok":true,"messages":[
                {"type":"message","subtype":"thread_broadcast","user":"U","text":"也发到聊天",
                    "ts":"1.3","thread_ts":"1.1"},
                {"type":"message","bot_id":"B","text":"它自己的回复","ts":"1.1"},
                {"type":"message","user":"U","text":"错过的","ts":"1.2"},
                {"type":"message","subtype":"message_changed","ts":"1.1"},
            ]}),
            _ => json!({"ok":true}),
        })
        .route(
            "/socket",
            get(move |ws: WebSocketUpgrade| async move {
                ws.on_upgrade(move |mut socket| async move {
                    let event = json!({"envelope_id":"e1","type":"events_api","payload":{"event":{
                        "type":"message","channel":"D1","channel_type":"im","user":"U",
                        "text":"a &lt;b&gt; &amp; c","ts":"1.4",
                    }}});
                    let _ = socket.send(Frame::Text(event.to_string().into())).await;
                    if let Some(Ok(Frame::Text(ack))) = socket.recv().await {
                        acks.lock().unwrap().push(ack.as_str().to_owned());
                    }
                })
            }),
        )
    })
    .await;
    let slack = Slack {
        base,
        bot: "xoxb-1".into(),
        app: "xapp-1".into(),
    };
    let me = slack.me().await.ok().unwrap();
    assert_eq!(me.account, "T/U");
    assert_eq!(
        me.open.as_deref(),
        Some("https://slack.com/app_redirect?app=A&team=T")
    );
    let listening = tokio::spawn(slack::listen(a.clone(), "b".into(), "l".into(), slack));
    until(|| messages(&a).len() == 3 && !acks.lock().unwrap().is_empty()).await;
    listening.abort();
    assert_eq!(messages(&a), ["slack:1.2", "slack:1.3", "slack:1.4"]);
    assert_eq!(acks.lock().unwrap()[0], r#"{"envelope_id":"e1"}"#);
    let payload: String =
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT payload FROM bot_messages WHERE request_id='slack:1.4'",
                [],
                |r| r.get(0),
            )
            .unwrap();
    assert!(payload.contains("a <b> & c"));
    wait_workers(&a).await;
}

#[tokio::test]
async fn a_long_or_failed_catch_up_loses_nothing() {
    use std::sync::atomic::AtomicUsize;
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap(), "slack", Some("D1"), Some("1.0"));
    let (calls, asked) = (Calls::default(), Arc::new(AtomicUsize::new(0)));
    let base = serve(|_| {
        let (asked, calls) = (asked.clone(), calls.clone());
        let missed = |ts: &str| json!({"type":"message","user":"U","text":"错过的","ts":ts});
        let history = post(move |body: String| async move {
            calls.lock().unwrap().push(body.clone());
            // The page before `seen` holds a reply of the bot's that the owner answered in a
            // thread.
            if body.contains("latest=") {
                return Json(json!({"ok":true,"messages":[{"type":"message","bot_id":"B",
                    "text":"它的回复","ts":"0.9","thread_ts":"0.9","latest_reply":"1.2"}]}));
            }
            // Slack is busy once, then hands the newest page and a cursor to the older one.
            Json(match asked.fetch_add(1, Ordering::SeqCst) {
                0 => json!({"ok":false,"error":"ratelimited"}),
                page if page % 2 == 1 => json!({"ok":true,
                    "messages":[missed("1.5"),missed("1.4")],
                    "response_metadata":{"next_cursor":"older"}}),
                _ => json!({"ok":true,"messages":[missed("1.3")],
                    "response_metadata":{"next_cursor":""}}),
            })
        });
        let replies = post(move || async move {
            Json(json!({"ok":true,"messages":[
                {"type":"message","bot_id":"B","text":"它的回复","ts":"0.9","thread_ts":"0.9"},
                {"type":"message","user":"U","text":"跟帖","ts":"1.2","thread_ts":"0.9"},
            ]}))
        });
        Router::new()
            .route("/conversations.history", history)
            .route("/conversations.replies", replies)
    })
    .await;
    let slack: Client = Arc::new(Slack {
        base,
        bot: "xoxb-1".into(),
        app: "xapp-1".into(),
    });
    // History that couldn't be read is no reason to listen: a live message would hide it.
    assert!(!catch_up(&a, "b", "l", &slack).await);
    assert!(messages(&a).is_empty());
    // Nor is a message the backend can't take just now: it stays unread for the next connection.
    a.shutting_down.store(true, Ordering::SeqCst);
    assert!(!catch_up(&a, "b", "l", &slack).await);
    assert!(messages(&a).is_empty());
    a.shutting_down.store(false, Ordering::SeqCst);
    assert!(catch_up(&a, "b", "l", &slack).await);
    assert_eq!(
        messages(&a),
        ["slack:1.2", "slack:1.3", "slack:1.4", "slack:1.5"]
    );
    let older = |call: &String| call.contains("cursor=older");
    assert!(calls.lock().unwrap().iter().any(older));
    wait_workers(&a).await;

    // Discord hands a hundred at a time, the next ones after the newest of them.
    let (calls, asked) = (Calls::default(), Arc::new(AtomicUsize::new(0)));
    let base = serve(|_| {
        let asked = asked.clone();
        let missed = |id: u32| json!({"id":id.to_string(),"channel_id":"C1","author":{"id":"U"}});
        recorded(&calls, move |_, _| {
            match asked.fetch_add(1, Ordering::SeqCst) {
                0 => (101..=200).rev().map(missed).collect(),
                _ => json!([missed(201)]),
            }
        })
    })
    .await;
    let discord = Discord {
        base,
        token: "t".into(),
    };
    assert_eq!(discord.missed("C1", "100").await.unwrap().len(), 101);
    assert!(calls.lock().unwrap()[1].starts_with("/channels/C1/messages?after=200&limit=100"));
}

#[tokio::test]
async fn discord_identifies_hears_private_messages_and_stops_on_a_refused_token() {
    let d = tempfile::tempdir().unwrap();
    let a = fixture(
        d.path().to_str().unwrap(),
        "discord",
        Some("C1"),
        Some("100"),
    );
    let (calls, identified) = (Calls::default(), Calls::default());
    let base = serve(|base| {
        let gateway = format!("{}/gateway", base.replace("http", "ws"));
        let identified = identified.clone();
        recorded(&calls, move |method, path| match (method, path) {
            ("GET", "/users/@me") => json!({"id":"9","username":"helper"}),
            ("GET", "/oauth2/applications/@me") => json!({"id":"8"}),
            ("GET", "/gateway/bot") => json!({"url":gateway,"session_start_limit":{"remaining":9}}),
            ("GET", "/channels/C1/messages") => json!([
                {"id":"101","channel_id":"C1","author":{"id":"U"},"content":"错过的"},
            ]),
            _ => json!({}),
        })
        .route(
            "/gateway/",
            get(move |ws: WebSocketUpgrade| async move {
                ws.on_upgrade(move |mut socket| async move {
                    let hello = json!({"op":10,"d":{"heartbeat_interval":45000}});
                    let _ = socket.send(Frame::Text(hello.to_string().into())).await;
                    if let Some(Ok(Frame::Text(identify))) = socket.recv().await {
                        identified.lock().unwrap().push(identify.as_str().to_owned());
                    }
                    let author = json!({"id":"U"});
                    for (s, message) in [
                        json!({"id":"102","channel_id":"C1","author":author,"content":"新的"}),
                        json!({"id":"103","channel_id":"C1","guild_id":"G","author":author,"content":"服务器里的"}),
                        json!({"id":"104","channel_id":"C1","author":{"id":"9","bot":true},"content":"它自己的"}),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let event = json!({"op":0,"s":s,"t":"MESSAGE_CREATE","d":message});
                        let _ = socket.send(Frame::Text(event.to_string().into())).await;
                    }
                    let refused = CloseFrame {
                        code: 4004,
                        reason: "".into(),
                    };
                    let _ = socket.send(Frame::Close(Some(refused))).await;
                })
            }),
        )
    })
    .await;
    let token = "a".repeat(70);
    let discord = Discord {
        base,
        token: token.clone(),
    };
    let me = discord.me().await.ok().unwrap();
    assert_eq!(me.account, "9");
    assert_eq!(
        me.open.as_deref(),
        Some("https://discord.com/oauth2/authorize?client_id=8&scope=bot&permissions=0")
    );
    let listening = discord::listen(a.clone(), "b".into(), "l".into(), discord);
    tokio::time::timeout(Duration::from_secs(5), listening)
        .await
        .unwrap();
    assert_eq!(messages(&a), ["discord:101", "discord:102"]);
    let identify: Value = serde_json::from_str(&identified.lock().unwrap()[0]).unwrap();
    assert_eq!(identify["d"]["token"], token);
    assert_eq!(identify["d"]["intents"], 1 << 12);
    let caught_up = calls
        .lock()
        .unwrap()
        .iter()
        .any(|call| call.starts_with("/channels/C1/messages?after=100&limit=100 "));
    assert!(caught_up);
    let error: Option<String> =
        a.db.lock()
            .unwrap()
            .query_row("SELECT error FROM channel_links", [], |r| r.get(0))
            .unwrap();
    assert_eq!(error.as_deref(), Some("token"));
    wait_workers(&a).await;
}

/// A history that answers slower than the heartbeat: the beats go on while it's read.
#[tokio::test]
async fn discord_keeps_its_heartbeat_while_messages_are_taken() {
    use std::sync::atomic::AtomicUsize;
    let d = tempfile::tempdir().unwrap();
    let a = fixture(
        d.path().to_str().unwrap(),
        "discord",
        Some("C1"),
        Some("100"),
    );
    let (beats, during) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let read = Arc::new(AtomicBool::new(false));
    let base = serve(|base| {
        let gateway = format!("{}/gateway", base.replace("http", "ws"));
        let (beats, counted, during, read) =
            (beats.clone(), beats.clone(), during.clone(), read.clone());
        let answered = read.clone();
        recorded(&Calls::default(), move |_, path| match path {
            "/gateway/bot" => json!({"url":gateway,"session_start_limit":{"remaining":9}}),
            _ => json!({}),
        })
        .route(
            "/channels/C1/messages",
            get(move || async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                during.store(counted.load(Ordering::SeqCst), Ordering::SeqCst);
                answered.store(true, Ordering::SeqCst);
                Json(json!([
                    {"id":"101","channel_id":"C1","author":{"id":"U"},"content":"错过的"},
                ]))
            }),
        )
        .route(
            "/gateway/",
            get(move |ws: WebSocketUpgrade| async move {
                ws.on_upgrade(move |mut socket| async move {
                    let hello = json!({"op":10,"d":{"heartbeat_interval":60}});
                    let _ = socket.send(Frame::Text(hello.to_string().into())).await;
                    while !read.load(Ordering::SeqCst) {
                        let Some(Ok(Frame::Text(frame))) = socket.recv().await else {
                            return;
                        };
                        let frame: Value = serde_json::from_str(frame.as_str()).unwrap();
                        if frame["op"] == 1 {
                            beats.fetch_add(1, Ordering::SeqCst);
                            let _ = socket.send(Frame::Text(r#"{"op":11}"#.into())).await;
                        }
                    }
                    let refused = CloseFrame {
                        code: 4004,
                        reason: "".into(),
                    };
                    let _ = socket.send(Frame::Close(Some(refused))).await;
                })
            }),
        )
    })
    .await;
    let discord = Discord {
        base,
        token: "a".repeat(70),
    };
    let listening = discord::listen(a.clone(), "b".into(), "l".into(), discord);
    tokio::time::timeout(Duration::from_secs(5), listening)
        .await
        .unwrap();
    assert!(during.load(Ordering::SeqCst) >= 2);
    assert_eq!(messages(&a), ["discord:101"]);
    wait_workers(&a).await;
}

#[tokio::test]
async fn a_busy_chat_gets_the_part_it_refused_not_the_reply_from_its_top() {
    use std::sync::atomic::AtomicUsize;
    let (calls, asked) = (Calls::default(), Arc::new(AtomicUsize::new(0)));
    let base = serve(|_| {
        let asked = asked.clone();
        recorded(&calls, move |_, _| {
            match asked.fetch_add(1, Ordering::SeqCst) {
                1 => json!({"ok":false,"error":"ratelimited"}),
                _ => json!({"ok":true}),
            }
        })
    })
    .await;
    let slack = Slack {
        base,
        bot: "xoxb-1".into(),
        app: "xapp-1".into(),
    };
    assert_eq!(
        slack.text("D1", &format!("{}b", "a".repeat(8000))).await,
        Ok(())
    );
    let calls = calls.lock().unwrap();
    let texts: Vec<_> = calls
        .iter()
        .map(|call| call.rsplit("text=").next().unwrap().len())
        .collect();
    assert_eq!(texts, [8000, 1, 1]);
}

#[test]
fn each_chat_hears_its_own_runs_the_routines_and_that_a_card_waits_in_the_app() {
    let a = fixture("/tmp", "slack", Some("D1"), None);
    let mut c = a.db.lock().unwrap();
    for (request, origin) in [
        ("web", "user"),
        ("slack:1", "user"),
        ("discord:1", "user"),
        ("telegram:1", "user"),
        ("routine:r:1", "routine"),
    ] {
        bot_workbench::enqueue(&a, &mut c, "b", request, "问", "问", origin).unwrap();
        let task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id=?1",
                [request],
                |r| r.get(0),
            )
            .unwrap();
        let reply = json!({"type":"item.completed","item":{"type":"agent_message","text":request}});
        event(&c, &task, "output", reply).unwrap();
        event(&c, &task, "completed", json!({})).unwrap();
    }
    // A card waiting in the app's own conversation is announced, without what it says;
    // resolved/expired cards and cards started in another external chat are not.
    let task_of = |request: &str| -> String {
        c.query_row(
            "SELECT task_id FROM bot_messages WHERE request_id=?1",
            [request],
            |r| r.get(0),
        )
        .unwrap()
    };
    let web = task_of("web");
    let slack_task = task_of("slack:1");
    let future = crate::time_util::now() + 3600;
    let insert_card = |id: &str, task: &str, connector: &str, status: &str, expires_at: i64| {
        c.execute(
            "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
             VALUES(?1,'b',?2,?3,'{}','h',?4,?5)",
            params![id, task, connector, status, expires_at],
        )
        .unwrap();
        event(
            &c,
            task,
            "connector_action",
            json!({"action_id":id,"connector":connector}),
        )
        .unwrap();
    };
    insert_card("a-live", &web, "permission", "pending", future);
    insert_card("q-live", &web, approvals::QUESTION, "pending", future);
    insert_card("a-done", &web, "permission", "approved", future);
    insert_card("a-old", &web, "permission", "pending", 0);
    insert_card("a-slack", &slack_task, "permission", "pending", future);
    let top = latest_event(&c).unwrap();
    let sent = |from: &str, cards: bool| -> Vec<String> {
        let found = pending(&a, &c, "b", from, 0, top, cards)
            .unwrap()
            .into_iter();
        found
            .map(|(_, out)| match out {
                Out::Text(text) | Out::Approval { text, .. } => text,
                Out::File { name, .. } => name,
            })
            .collect()
    };
    assert_eq!(sent("slack", false), ["slack:1", "routine:r:1", WAITING]);
    assert_eq!(
        sent("discord", true),
        ["discord:1", "routine:r:1", WAITING, ASKED]
    );
}

#[tokio::test]
async fn a_token_of_the_wrong_shape_is_refused_before_it_is_sent() {
    let down = "http://127.0.0.1:1".to_owned();
    let slack = |bot: &str, app: &str| Slack {
        base: down.clone(),
        bot: bot.into(),
        app: app.into(),
    };
    let discord = |token: &str| Discord {
        base: down.clone(),
        token: token.into(),
    };
    let refused = |error: ApiError| error.1;
    let wrong = slack("xoxb-1", "xoxb-1").me().await.err().map(refused);
    assert_eq!(wrong.as_deref(), Some("这不是 Slack 令牌"));
    let header = slack("xoxb-1\r\nX: y", "xapp-1")
        .me()
        .await
        .err()
        .map(refused);
    assert_eq!(header.as_deref(), Some("这不是 Slack 令牌"));
    let shaped = slack("xoxb-1", "xapp-1").me().await.err().map(refused);
    assert_eq!(shaped.as_deref(), Some("连不上 Slack，检查网络后再试。"));
    let short = discord("abc").me().await.err().map(refused);
    assert_eq!(short.as_deref(), Some("这不是 Discord 令牌"));
    let shaped = discord(&"a".repeat(70)).me().await.err().map(refused);
    assert_eq!(shaped.as_deref(), Some("连不上 Discord，检查网络后再试。"));
}

#[test]
fn only_a_channels_own_answer_refuses_a_token() {
    let told = |status| token_error("Slack", RetryErr::status(status)).1;
    assert_eq!(told(401), "Slack 没有接受这个令牌");
    assert_eq!(told(400), told(401));
    assert_eq!(told(429), told(503));
    assert_ne!(told(429), told(401));
}

#[test]
fn a_failed_run_is_told_without_the_engines_own_text() {
    let failed = channel_text("en", ChannelPhrase::Failed);
    let limited = channel_text("en", ChannelPhrase::Limited);
    let internal = "CLI exited unsuccessfully (exit status: 1); inspect persisted events";
    let spent = crate::runner::LIMITED;
    let signed_out = crate::turn_failure::NOT_SIGNED_IN;
    let signed_out_en = "This model isn't signed in, or its sign-in has expired";
    let routine = "定时任务「早报」执行失败。";
    let paused = "定时任务「早报」已连续失败 3 次，已自动暂停。请在 Bot 设置的定时任务中手动恢复。";
    for (said, told) in [
        (internal.to_owned(), failed.to_owned()),
        (spent.to_owned(), limited.to_owned()),
        (signed_out.to_owned(), signed_out_en.to_owned()),
        (
            "还没给 Acme 填 API Key，到设置的模型供应商页填上再发消息".into(),
            "Acme has no API key yet. Add one on the Model providers page in Settings, then send the message again".into(),
        ),
        ("词典里没有的一句".into(), "词典里没有的一句".into()),
        (
            format!("{routine}原因：{internal}"),
            "Routine “早报” failed.".into(),
        ),
        (
            format!("{routine}原因：{spent}"),
            format!("Routine “早报” failed. Reason: {limited}"),
        ),
        (
            format!("{paused}原因：{signed_out}"),
            format!("Routine “早报” failed 3 times in a row and was paused. Resume it manually under Routines in Bot settings. Reason: {signed_out_en}"),
        ),
    ] {
        assert_eq!(failed_text("en", &said), told);
    }
    let said = format!("{routine}原因：{signed_out}");
    assert_eq!(failed_text("zh", &said), said);
}

#[tokio::test]
async fn a_refused_message_is_told_in_the_apps_language() {
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap(), "discord", Some("D1"), None);
    crate::settings::set(&a.db(), "language", "en").unwrap();
    let calls = Calls::default();
    let base = serve(|_| recorded(&calls, |_, _| json!({}))).await;
    let client: Client = Arc::new(Discord {
        base,
        token: "t".into(),
    });
    for (id, size, told) in [
        ("101", 26 << 20, "Files over 25 MiB can't go in the chat"),
        ("102", 3, "The file couldn't be downloaded. Send it again"),
    ] {
        let mut message = said("D1", id, "Look");
        // Only Discord's own hosts are asked for a file.
        message.files.push(Incoming {
            name: "plan.txt".into(),
            size,
            url: "https://example.test/plan.txt".into(),
        });
        assert!(hear(&a, "b", "l", &client, message).await);
        let last = calls.lock().unwrap().pop().unwrap();
        assert!(last.contains(told), "{last}");
    }
    assert!(messages(&a).is_empty());
}

#[test]
fn the_slack_app_asks_for_its_private_chat_over_a_socket() {
    let manifest = |name: &str| -> Value {
        let link = reqwest::Url::parse(&slack::create_link(name)).unwrap();
        assert_eq!(link.host_str(), Some("api.slack.com"));
        let (_, manifest) = link
            .query_pairs()
            .find(|(key, _)| key == "manifest_json")
            .unwrap();
        serde_json::from_str(&manifest).unwrap()
    };
    let named = manifest("小助手 Helper");
    assert_eq!(named["display_information"]["name"], "小助手 Helper");
    assert_eq!(named["features"]["bot_user"]["display_name"], "helper");
    assert_eq!(named["settings"]["socket_mode_enabled"], true);
    assert_eq!(
        named["settings"]["event_subscriptions"]["bot_events"],
        json!(["message.im"])
    );
    let unnamed = manifest("小助手");
    assert_eq!(unnamed["features"]["bot_user"]["display_name"], "genmubot");
}

#[test]
fn a_deleted_bot_lets_go_of_its_app_and_file_names_stay_bare() {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('old','old','codex','/'),('new','new','codex','/');
         INSERT INTO channel_links(bot_id,kind,id,account,name,code) VALUES('old','slack','l','T/U','me','c0de1234');",
    )
    .unwrap();
    assert!(taken(&c, Kind::Slack, "T/U", "new").unwrap());
    assert!(!taken(&c, Kind::Discord, "T/U", "new").unwrap());
    let shown = view(&ChannelRegistry::new(), &c, "old", Kind::Slack).unwrap();
    assert_eq!(shown["slack"]["code"], "c0de1234");
    assert_eq!(shown["slack"]["paired"], false);
    assert_eq!(shown["steps"].as_array().unwrap().len(), slack::STEPS.len());
    c.execute(
        "INSERT INTO bot_metadata(bot_id,deleted_at) VALUES('old','now')",
        [],
    )
    .unwrap();
    assert!(!taken(&c, Kind::Slack, "T/U", "new").unwrap());
    assert_eq!(file_name("../a\\b\n.txt"), ".._a_b_.txt");
    assert_eq!(file_name(".."), "file");
    assert_eq!(file_name(&"字".repeat(100)).len(), 198);
}

#[test]
fn orphaned_vault_tokens_are_removed_on_replace_and_forget_all() {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('old','old','codex','/'),('new','new','codex','/');
         INSERT INTO bot_metadata(bot_id,deleted_at) VALUES('old','now');
         INSERT INTO channel_links(bot_id,kind,id,account,name,code) VALUES('old','slack','l1','T/U','me','c0de1234');",
    )
    .unwrap();
    let a = app(c);
    for (key, token) in [
        ("slack:old", "xoxb-old"),
        ("discord:ghost", "discord-orphan"),
        ("github", "keep-me"),
    ] {
        a.connectors
            .store
            .update(key, |entry| {
                entry.fields.insert("token".into(), token.into());
            })
            .unwrap();
    }
    save_link(
        &a,
        "new",
        Kind::Slack,
        "xoxb-new",
        "xapp-new",
        Me {
            account: "T/U".into(),
            name: "me".into(),
            open: None,
        },
        None,
    )
    .unwrap();
    assert!(a.connectors.store.get("slack:old").is_none());
    assert!(a.connectors.store.get("slack:new").is_some());
    assert!(a.connectors.store.get("discord:ghost").is_some());

    // Even if another orphaned entry exists without a channel_links row, forget_all sweeps it.
    a.connectors
        .store
        .update("slack:orphan", |entry| {
            entry.fields.insert("token".into(), "xoxb-orphan".into());
        })
        .unwrap();
    forget_all(&a).unwrap();
    assert!(a.connectors.store.ids("slack:").is_empty());
    assert!(a.connectors.store.ids("discord:").is_empty());
    assert!(a.connectors.store.get("github").is_some());
    let remaining: i64 =
        a.db.lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM channel_links", [], |r| r.get(0))
            .unwrap();
    assert_eq!(remaining, 0);
}

#[tokio::test]
async fn revoked_slack_bot_token_marks_link_broken_during_catch_up_and_delivery() {
    // 1. xapp- opens Socket Mode, while revoked xoxb- fails conversations.history with 401.
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap(), "slack", Some("D1"), Some("1.0"));
    let calls = Calls::default();
    let base = serve(|base| {
        let socket = format!("{}/socket", base.replace("http", "ws"));
        recorded(&calls, move |_, path| match path {
            "/apps.connections.open" => json!({"ok":true,"url":socket}),
            "/conversations.history" => json!({"ok":false,"error":"token_revoked"}),
            _ => json!({"ok":true}),
        })
        .route(
            "/socket",
            get(move |ws: WebSocketUpgrade| async move {
                ws.on_upgrade(|mut socket| async move {
                    let _ = socket.recv().await;
                })
            }),
        )
    })
    .await;
    let slack = Slack {
        base,
        bot: "xoxb-revoked".into(),
        app: "xapp-valid".into(),
    };
    tokio::time::timeout(
        Duration::from_secs(2),
        slack::listen(a.clone(), "b".into(), "l".into(), slack),
    )
    .await
    .expect("slack::listen should stop promptly after xoxb- 401 in catch_up");
    let opens = calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| call.starts_with("/apps.connections.open"))
        .count();
    assert_eq!(opens, 1);
    let error: Option<String> =
        a.db.lock()
            .unwrap()
            .query_row("SELECT error FROM channel_links WHERE id='l'", [], |r| {
                r.get(0)
            })
            .unwrap();
    assert_eq!(error.as_deref(), Some("token"));

    // 2. Revoked xoxb- during outgoing delivery marks the link broken without advancing event_cursor.
    let d2 = tempfile::tempdir().unwrap();
    let a2 = fixture(
        d2.path().to_str().unwrap(),
        "slack",
        Some("D1"),
        Some("1.0"),
    );
    {
        let mut c = a2.db.lock().unwrap();
        bot_workbench::enqueue(&a, &mut c, "b", "slack:2.0", "问", "问", "user").unwrap();
        let task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id='slack:2.0'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let reply = json!({"type":"item.completed","item":{"type":"agent_message","text":"答"}});
        event(&c, &task, "output", reply).unwrap();
        event(&c, &task, "completed", json!({})).unwrap();
    }
    let delivery_calls = Calls::default();
    let delivery_base = serve(|_| {
        recorded(&delivery_calls, |_, path| match path {
            "/chat.postMessage" => json!({"ok":false,"error":"token_revoked"}),
            _ => json!({"ok":true}),
        })
    })
    .await;
    let client: Client = Arc::new(Slack {
        base: delivery_base,
        bot: "xoxb-revoked".into(),
        app: "xapp-valid".into(),
    });
    assert!(!speak_once(&a2, "b", "l", &client, &mut Speaker::default()).await);
    let (error, cursor): (Option<String>, i64) = a2
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT error,event_cursor FROM channel_links WHERE id='l'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(error.as_deref(), Some("token"));
    assert_eq!(cursor, 0);
}

#[test]
fn pending_uses_configured_app_language_and_covers_all_supported_languages() {
    for (code, _) in crate::settings::LANGUAGES {
        for phrase in [
            ChannelPhrase::Waiting,
            ChannelPhrase::Asked,
            ChannelPhrase::Failed,
            ChannelPhrase::FileUnavailable,
            ChannelPhrase::Limited,
        ] {
            assert_eq!(
                channel_text(code, phrase) == channel_text("zh", phrase),
                code == "zh",
                "missing channel_text for {code}/{phrase:?}"
            );
        }
    }

    let a = fixture("/tmp", "slack", Some("D1"), None);
    let mut c = a.db.lock().unwrap();
    bot_workbench::enqueue(&a, &mut c, "b", "web", "问", "问", "user").unwrap();
    bot_workbench::enqueue(&a, &mut c, "b", "slack:1", "问", "问", "user").unwrap();
    let task_of = |request: &str| -> String {
        c.query_row(
            "SELECT task_id FROM bot_messages WHERE request_id=?1",
            [request],
            |r| r.get(0),
        )
        .unwrap()
    };
    let web = task_of("web");
    let slack_task = task_of("slack:1");
    let future = crate::time_util::now() + 3600;
    for (id, connector) in [("a-live", "permission"), ("q-live", approvals::QUESTION)] {
        c.execute(
            "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
             VALUES(?1,'b',?2,?3,'{}','h','pending',?4)",
            params![id, web, connector, future],
        )
        .unwrap();
        event(
            &c,
            &web,
            "connector_action",
            json!({"action_id":id,"connector":connector}),
        )
        .unwrap();
    }
    event(&c, &slack_task, "failed", json!({})).unwrap();
    let top = latest_event(&c).unwrap();
    let texts = |c: &Connection| -> Vec<String> {
        pending(&a, c, "b", "slack", 0, top, true)
            .unwrap()
            .into_iter()
            .filter_map(|(_, out)| match out {
                Out::Text(text) | Out::Approval { text, .. } => Some(text),
                Out::File { .. } => None,
            })
            .collect()
    };

    // Default (unset) falls back to zh.
    assert_eq!(
        texts(&c),
        [
            channel_text("zh", ChannelPhrase::Waiting).to_owned(),
            channel_text("zh", ChannelPhrase::Asked).to_owned(),
            format!("⚠️ {}", channel_text("zh", ChannelPhrase::Failed)),
        ]
    );

    // Configured language switches channel status strings.
    for lang in ["en", "ja", "zh-Hant", "fr"] {
        crate::settings::set(&c, "language", lang).unwrap();
        assert_eq!(
            texts(&c),
            [
                channel_text(lang, ChannelPhrase::Waiting).to_owned(),
                channel_text(lang, ChannelPhrase::Asked).to_owned(),
                format!("⚠️ {}", channel_text(lang, ChannelPhrase::Failed)),
            ],
            "language={lang}"
        );
    }
}

#[tokio::test]
async fn approvals_are_asked_and_answered_in_the_apps_language() {
    let calls = Calls::default();
    let base = serve(|_| recorded(&calls, |_, _| json!({"ok":true,"result":{}}))).await;
    let client: Client = Arc::new(Api {
        base,
        token: "1:t".into(),
    });
    let mut told = std::collections::HashMap::new();
    for (lang, _) in crate::settings::LANGUAGES {
        let a = fixture("/tmp", "telegram", Some("42"), None);
        {
            let mut c = a.db.lock().unwrap();
            crate::settings::set(&c, "language", lang).unwrap();
            bot_workbench::enqueue(&a, &mut c, "b", "telegram:1", "跑", "跑", "user").unwrap();
            let task: String = c
                .query_row("SELECT task_id FROM bot_messages", [], |r| r.get(0))
                .unwrap();
            // The chat may decide a command. A mail is only approved in the app.
            for (id, connector) in [
                ("a1b2c3d4", "permission"),
                ("a1b2e5f6", "permission"),
                ("c0de0123", "mail"),
            ] {
                let request = json!({
                    "connector":connector,"method":"TOOL","path":"/Bash",
                    "body":{"input":{"command":"cargo test"}},
                });
                c.execute(
                    "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
                     VALUES(?1,'b',?2,?3,?4,'h','pending',?5)",
                    params![id, task, connector, request.to_string(), crate::time_util::now() + 3600],
                )
                .unwrap();
                event(
                    &c,
                    &task,
                    "connector_action",
                    json!({"action_id":id,"connector":connector}),
                )
                .unwrap();
            }
        }
        assert!(speak_once(&a, "b", "l", &client, &mut Speaker::default()).await);
        // A reply only counts with one of these words, so the texts name them in every language.
        let (yes, no) = match lang {
            "zh" => ("允许", "拒绝"),
            "zh-Hant" => ("允許", "拒絕"),
            _ => ("approve", "reject"),
        };
        for (number, reply) in [
            yes.to_owned(),
            format!("{yes} a1b2"),
            format!("{yes} ffff"),
            format!("{yes} c0de"),
            format!("{yes} a1b2c3d4"),
            format!("{yes} a1b2c3d4"),
            format!("{no} a1b2e5f6"),
        ]
        .iter()
        .enumerate()
        {
            let id = (number + 2).to_string();
            assert!(hear(&a, "b", "l", &client, said("42", &id, reply)).await);
        }
        wait_workers(&a).await;
        let mut lines = Vec::new();
        for call in std::mem::take(&mut *calls.lock().unwrap()) {
            let (path, body) = call.split_once(' ').unwrap();
            if !path.ends_with("/sendMessage") {
                continue;
            }
            let body: Value = serde_json::from_str(body).unwrap();
            let keys = body["reply_markup"]["inline_keyboard"][0].as_array();
            for line in std::iter::once(&body).chain(keys.into_iter().flatten()) {
                lines.push(line["text"].as_str().unwrap().to_owned());
            }
        }
        // Two cards with two keys each, the mail's line, and an answer to each reply.
        assert_eq!(lines.len(), 14, "{lang}: {lines:#?}");
        assert!(
            lines[0].contains("Bash: cargo test"),
            "{lang}: {}",
            lines[0]
        );
        for (line, code) in [(0, "a1b2c3"), (7, "a1b2e5"), (8, "a1b2e5")] {
            for word in [yes, no] {
                let answer = format!("{word} {code}");
                assert!(lines[line].contains(&answer), "{lang}: {}", lines[line]);
            }
        }
        let many: Vec<_> = (0..7)
            .map(|at| PendingActionItem {
                id: format!("{at}{at}{at}{at}{at}{at}"),
                summary: "github".into(),
                created_at: 0,
                inline_refused: false,
            })
            .collect();
        lines.push(format_disambiguation_list(lang, &many, None));
        told.insert(lang, lines);
    }
    for (lang, lines) in &told {
        for (at, line) in lines.iter().enumerate() {
            for other in ["zh", "en"] {
                assert_eq!(line == &told[other][at], *lang == other, "{lang}: {line}");
            }
        }
    }
    let more = told["ja"].last().unwrap();
    assert!(!more.contains("more") && more.contains('2'), "{more}");
}

#[test]
fn reconnect_backoff_bounds_extreme_inputs_before_doubling() {
    for wait in [
        Duration::ZERO,
        Duration::from_nanos(1),
        FIRST_WAIT,
        LONGEST_WAIT / 2,
        LONGEST_WAIT,
        Duration::MAX,
    ] {
        let next = backoff(wait, Instant::now());
        assert_eq!(next, wait.saturating_mul(2).clamp(FIRST_WAIT, LONGEST_WAIT));
    }
    assert_eq!(backoff(Duration::MAX, Instant::now() - HELD), FIRST_WAIT);
    assert_eq!(retry_delay(BUSY, Some(Duration::MAX)), RETRY_MAX);
}

#[test]
fn parse_retry_after_reads_headers_telegram_and_discord_json_and_clamps() {
    let mut headers = HeaderMap::new();
    assert_eq!(parse_retry_after(&headers, None), None);

    // HTTP Retry-After integer & float seconds + clamping.
    headers.insert(reqwest::header::RETRY_AFTER, "5".parse().unwrap());
    assert_eq!(
        parse_retry_after(&headers, None),
        Some(Duration::from_secs(5))
    );

    headers.insert(reqwest::header::RETRY_AFTER, "2.5".parse().unwrap());
    assert_eq!(
        parse_retry_after(&headers, None),
        Some(Duration::from_millis(2500))
    );

    headers.insert(reqwest::header::RETRY_AFTER, "0.2".parse().unwrap());
    assert_eq!(
        parse_retry_after(&headers, None),
        Some(Duration::from_secs(1))
    );

    headers.insert(reqwest::header::RETRY_AFTER, "120".parse().unwrap());
    assert_eq!(
        parse_retry_after(&headers, None),
        Some(Duration::from_secs(60))
    );

    // Invalid header falls back to body JSON.
    headers.insert(
        reqwest::header::RETRY_AFTER,
        "not-a-number".parse().unwrap(),
    );
    let telegram_body = json!({"ok": false, "parameters": {"retry_after": 12}});
    assert_eq!(
        parse_retry_after(&headers, Some(&telegram_body)),
        Some(Duration::from_secs(12))
    );

    let discord_body = json!({"message": "rate limited", "retry_after": 3.25});
    assert_eq!(
        parse_retry_after(&headers, Some(&discord_body)),
        Some(Duration::from_millis(3250))
    );

    // Negative / invalid values return None.
    headers.insert(reqwest::header::RETRY_AFTER, "-5".parse().unwrap());
    let negative_body = json!({"retry_after": -1.0});
    assert_eq!(parse_retry_after(&headers, Some(&negative_body)), None);

    // retry_delay chooses max(wait, retry_after).
    assert_eq!(
        retry_delay(Duration::from_secs(1), Some(Duration::from_secs(15))),
        Duration::from_secs(15)
    );
    assert_eq!(
        retry_delay(Duration::from_secs(8), Some(Duration::from_secs(2))),
        Duration::from_secs(8)
    );
    assert_eq!(
        retry_delay(Duration::from_secs(4), None),
        Duration::from_secs(4)
    );
}

#[tokio::test]
async fn insist_honors_retry_after_on_429_and_stops_after_four_retries() {
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = attempts.clone();
    let result = insist(|| {
        let seen = seen.clone();
        async move {
            let n = seen.fetch_add(1, AtomicOrdering::SeqCst);
            if n < 2 {
                Err(RetryErr::with_retry_after(
                    429,
                    Some(Duration::from_secs(30)),
                ))
            } else {
                Ok("sent")
            }
        }
    })
    .await;
    assert_eq!(result, Ok("sent"));
    assert_eq!(attempts.load(AtomicOrdering::SeqCst), 3);

    // 5 consecutive 429s -> 1 initial + 4 retries, then returns Err(429).
    let exhausted = Arc::new(AtomicUsize::new(0));
    let seen = exhausted.clone();
    let failed: Result<(), u16> = insist(|| {
        let seen = seen.clone();
        async move {
            seen.fetch_add(1, AtomicOrdering::SeqCst);
            Err(RetryErr::with_retry_after(
                429,
                Some(Duration::from_secs(10)),
            ))
        }
    })
    .await;
    assert_eq!(failed, Err(429));
    assert_eq!(exhausted.load(AtomicOrdering::SeqCst), 5);

    // End-to-end Discord 429 with JSON retry_after retries and succeeds.
    let discord_attempts = Arc::new(AtomicUsize::new(0));
    let hits = discord_attempts.clone();
    let base = serve(move |_| {
        let hits = hits.clone();
        Router::new().fallback(move || {
            let hits = hits.clone();
            async move {
                let n = hits.fetch_add(1, AtomicOrdering::SeqCst);
                if n == 0 {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({"message":"rate limited","retry_after":1.5})),
                    )
                } else {
                    (StatusCode::OK, Json(json!({"id":"m1"})))
                }
            }
        })
    })
    .await;
    let discord = Discord {
        base,
        token: "t".into(),
    };
    discord.text("123", "hello").await.unwrap();
    assert_eq!(discord_attempts.load(AtomicOrdering::SeqCst), 2);

    // End-to-end Telegram 429 with parameters.retry_after retries and succeeds.
    let tg_attempts = Arc::new(AtomicUsize::new(0));
    let tg_hits = tg_attempts.clone();
    let tg_base = serve(move |_| {
        let tg_hits = tg_hits.clone();
        Router::new().fallback(move || {
            let tg_hits = tg_hits.clone();
            async move {
                let n = tg_hits.fetch_add(1, AtomicOrdering::SeqCst);
                if n == 0 {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({"ok": false, "parameters": {"retry_after": 4}})),
                    )
                } else {
                    (StatusCode::OK, Json(json!({"ok": true, "result": {}})))
                }
            }
        })
    })
    .await;
    let tg = Api {
        base: tg_base,
        token: "1:t".into(),
    };
    tg.text("42", "hello").await.unwrap();
    assert_eq!(tg_attempts.load(AtomicOrdering::SeqCst), 2);
}

#[test]
fn pending_reply_with_a_card_goes_out_as_words() {
    let a = fixture("/tmp", "slack", Some("D1"), None);
    let mut c = a.db.lock().unwrap();
    let card = |json: &str| format!("Here it is.\n```genmubot-card\n{json}\n```");
    for (request, text) in [
        (
            "slack:1",
            card(r#"{"t":"stat","p":{"label":"Rent","value":"900"}}"#),
        ),
        // A card that cannot be read goes out as written, with or without words beside it.
        (
            "slack:2",
            card(r#"{"t":"future","p":{"rows":[["Rent","900"]]}}"#),
        ),
    ] {
        bot_workbench::enqueue(&a, &mut c, "b", request, "q", "q", "user").unwrap();
        let task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id=?1",
                [request],
                |r| r.get(0),
            )
            .unwrap();
        let reply = json!({"type":"item.completed","item":{"type":"agent_message","text":text}});
        event(&c, &task, "output", reply).unwrap();
        event(&c, &task, "completed", json!({})).unwrap();
    }
    let top = latest_event(&c).unwrap();
    let texts: Vec<String> = pending(&a, &c, "b", "slack", 0, top, true)
        .unwrap()
        .into_iter()
        .filter_map(|(_, out)| match out {
            Out::Text(text) => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(texts[0], "Here it is.\nRent: 900");
    assert!(
        texts[1].contains("Here it is.") && texts[1].contains("Rent"),
        "{texts:?}"
    );
}

#[test]
fn pending_empty_failed_message_falls_back_to_localized_phrase() {
    let a = fixture("/tmp", "slack", Some("D1"), None);
    let mut c = a.db.lock().unwrap();
    crate::settings::set(&c, "language", "en").unwrap();
    bot_workbench::enqueue(&a, &mut c, "b", "slack:1", "问", "问", "user").unwrap();
    let task: String = c
        .query_row(
            "SELECT task_id FROM bot_messages WHERE request_id='slack:1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    event(&c, &task, "failed", json!({"message": ""})).unwrap();
    event(&c, &task, "failed", json!({"message": "   "})).unwrap();
    event(&c, &task, "failed", json!({"message": "boom"})).unwrap();
    let top = latest_event(&c).unwrap();
    let texts: Vec<String> = pending(&a, &c, "b", "slack", 0, top, true)
        .unwrap()
        .into_iter()
        .filter_map(|(_, out)| match out {
            Out::Text(text) | Out::Approval { text, .. } => Some(text),
            Out::File { .. } => None,
        })
        .collect();
    let fallback = format!("⚠️ {}", channel_text("en", ChannelPhrase::Failed));
    assert_eq!(texts, [fallback.clone(), fallback.clone(), fallback]);
}

#[tokio::test]
async fn discord_and_slack_listen_honor_429_retry_after() {
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    // Discord /gateway/bot 429 with retry_after sleeps capped retry delay instead of default backoff.
    let d1 = tempfile::tempdir().unwrap();
    let a1 = fixture(
        d1.path().to_str().unwrap(),
        "discord",
        Some("C1"),
        Some("100"),
    );
    let discord_hits = Arc::new(AtomicUsize::new(0));
    let hits = discord_hits.clone();
    let discord_base = serve(move |_| {
        let hits = hits.clone();
        Router::new().fallback(move || {
            let hits = hits.clone();
            async move {
                if hits.fetch_add(1, AtomicOrdering::SeqCst) == 0 {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({"message": "rate limited", "retry_after": 20})),
                    )
                        .into_response()
                } else {
                    (StatusCode::UNAUTHORIZED, Json(json!({"message": "401"}))).into_response()
                }
            }
        })
    })
    .await;
    let discord = Discord {
        base: discord_base,
        token: "t".into(),
    };
    tokio::time::timeout(
        Duration::from_secs(2),
        discord::listen(a1.clone(), "b".into(), "l".into(), discord),
    )
    .await
    .expect("discord::listen should honor 429 retry_after (capped in tests) and retry");
    assert_eq!(discord_hits.load(AtomicOrdering::SeqCst), 2);

    // Slack apps.connections.open 429 with Retry-After sleeps capped retry delay and retries.
    let d2 = tempfile::tempdir().unwrap();
    let a2 = fixture(
        d2.path().to_str().unwrap(),
        "slack",
        Some("D1"),
        Some("1.0"),
    );
    let slack_hits = Arc::new(AtomicUsize::new(0));
    let hits = slack_hits.clone();
    let slack_base = serve(move |_| {
        let hits = hits.clone();
        Router::new().fallback(move || {
            let hits = hits.clone();
            async move {
                if hits.fetch_add(1, AtomicOrdering::SeqCst) == 0 {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [(reqwest::header::RETRY_AFTER, "20")],
                        Json(json!({"ok": false, "error": "ratelimited"})),
                    )
                        .into_response()
                } else {
                    (
                        StatusCode::OK,
                        Json(json!({"ok": false, "error": "invalid_auth"})),
                    )
                        .into_response()
                }
            }
        })
    })
    .await;
    let slack = Slack {
        base: slack_base,
        bot: "xoxb-1".into(),
        app: "xapp-1".into(),
    };
    tokio::time::timeout(
        Duration::from_secs(2),
        slack::listen(a2.clone(), "b".into(), "l".into(), slack),
    )
    .await
    .expect("slack::listen should honor 429 retry_after (capped in tests) and retry");
    assert_eq!(slack_hits.load(AtomicOrdering::SeqCst), 2);
}

mod retry_after_properties {
    use super::*;
    use proptest::prelude::*;

    fn header_from_raw(raw: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Ok(value) = reqwest::header::HeaderValue::from_bytes(raw.as_bytes()) {
            headers.insert(reqwest::header::RETRY_AFTER, value);
        }
        headers
    }

    fn retry_header_strategy() -> impl Strategy<Value = String> {
        prop_oneof![
            (0u64..=1_000_000).prop_map(|n| n.to_string()),
            (-1_000_000i64..=1_000_000).prop_map(|n| format!("  {n}  ")),
            prop::num::f64::ANY.prop_map(|f| f.to_string()),
            Just("Wed, 21 Oct 2015 07:28:00 GMT".to_owned()),
            Just("NaN".to_owned()),
            Just("inf".to_owned()),
            Just("-inf".to_owned()),
            Just("-0.0".to_owned()),
            any::<String>(),
        ]
    }

    proptest! {
        #[test]
        fn retry_after_parsing_never_panics_bounds_delay_and_is_monotonic(
            raw in retry_header_strategy(),
            body_secs in prop::option::of(prop::num::f64::ANY),
            a in 0u64..=1_000_000,
            b in 0u64..=1_000_000,
            wait_ms in 0u64..=120_000,
        ) {
            let headers = header_from_raw(&raw);
            let telegram_body = body_secs.map(|s| json!({"parameters": {"retry_after": s}}));
            let discord_body = body_secs.map(|s| json!({"retry_after": s}));

            for body in [None, telegram_body.as_ref(), discord_body.as_ref()] {
                if let Some(delay) = parse_retry_after(&headers, body) {
                    prop_assert!(delay >= RETRY_MIN, "delay {delay:?} below min for raw={raw:?}");
                    prop_assert!(delay <= RETRY_MAX, "delay {delay:?} above max for raw={raw:?}");
                }
            }

            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            let lo_delay = parse_retry_after(&header_from_raw(&lo.to_string()), None);
            let hi_delay = parse_retry_after(&header_from_raw(&hi.to_string()), None);
            prop_assert_eq!(lo_delay, Some(Duration::from_secs(lo.clamp(1, 60))));
            prop_assert_eq!(hi_delay, Some(Duration::from_secs(hi.clamp(1, 60))));
            prop_assert!(lo_delay <= hi_delay);

            let wait = Duration::from_millis(wait_ms);
            let chosen = retry_delay(wait, lo_delay);
            prop_assert!(chosen >= wait);
            prop_assert!(chosen >= lo_delay.unwrap());
        }
    }
}

mod inline_approval_tests {
    use super::*;
    use crate::connectors::Request as ConnectorRequest;
    use proptest::prelude::*;

    fn approval_action_request(
        connector: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> ConnectorRequest {
        ConnectorRequest {
            connector: connector.into(),
            method: method.into(),
            path: path.into(),
            query: Default::default(),
            body,
        }
    }

    #[test]
    fn parse_channel_approval_matches_short_keywords_and_rejects_normal_sentences() {
        for word in [
            "允许",
            "允許",
            "批准",
            "同意",
            "通过",
            "通過",
            "确认",
            "確認",
            "yes",
            "YES",
            "approve",
            "Approve",
            "allow",
            "  允许  ",
            "\tapprove\n",
        ] {
            assert_eq!(
                parse_channel_approval(word),
                Some(ChannelDecision {
                    kind: ChannelDecisionKind::Approve,
                    code: None,
                }),
                "expected Approve for {word:?}"
            );
        }

        for word in [
            "拒绝",
            "拒絕",
            "不同意",
            "取消",
            "no",
            "NO",
            "reject",
            "Reject",
            "deny",
            "DENY",
            "cancel",
            "  拒绝  ",
        ] {
            assert_eq!(
                parse_channel_approval(word),
                Some(ChannelDecision {
                    kind: ChannelDecisionKind::Reject,
                    code: None,
                }),
                "expected Reject for {word:?}"
            );
        }

        // Optional 4..=36 hex/UUID prefix.
        assert_eq!(
            parse_channel_approval("允许 A1B2C3"),
            Some(ChannelDecision {
                kind: ChannelDecisionKind::Approve,
                code: Some("a1b2c3".into()),
            })
        );
        assert_eq!(
            parse_channel_approval("reject 550e8400-e29b-41d4-a716-446655440000"),
            Some(ChannelDecision {
                kind: ChannelDecisionKind::Reject,
                code: Some("550e8400-e29b-41d4-a716-446655440000".into()),
            })
        );
        assert_eq!(
            parse_channel_approval("approve  deadbeef"),
            Some(ChannelDecision {
                kind: ChannelDecisionKind::Approve,
                code: Some("deadbeef".into()),
            })
        );

        // Casual everyday replies, normal chat sentences & invalid prefixes MUST return None.
        for sentence in [
            "",
            "   ",
            "好",
            "好的",
            "ok",
            "OK",
            "y",
            "Y",
            "n",
            "N",
            "算了",
            "不要",
            "好的，顺便帮我查一下明天天气",
            "好的帮我写个脚本",
            "允许我介绍一下",
            "拒绝这个方案但保留备份",
            "no problem let's continue",
            "no problem",
            "ok let's do it",
            "yes please help me",
            "approve this PR now",
            "允许 abc",          // too short (<4)
            "允许 ----",         // no hex digits
            "允许 -a1b2",        // leading hyphen
            "允许 a1b2-",        // trailing hyphen
            "允许 a1b2c3 extra", // extra trailing token
            "允许 xyz123",       // non-hex letters
            "你好",
            "帮我看看日志",
        ] {
            assert_eq!(
                parse_channel_approval(sentence),
                None,
                "must NOT match sentence {sentence:?}"
            );
        }
    }

    proptest! {
        #[test]
        fn parse_channel_approval_never_matches_three_or_more_words_or_non_hex_suffixes(
            kw in prop_oneof![
                Just("允许"), Just("批准"), Just("同意"), Just("通过"), Just("yes"),
                Just("approve"), Just("allow"), Just("拒绝"), Just("不同意"), Just("取消"),
                Just("no"), Just("reject"), Just("deny"),
            ],
            w2 in "[a-z]{1,12}",
            w3 in "[a-z]{1,12}",
            hex_prefix in "[0-9a-fA-F]{4,12}",
            lead_ws in "[ \t]{0,3}",
            tail_ws in "[ \t]{0,3}",
        ) {
            // Three+ tokens never parse as a decision.
            let three_words = format!("{lead_ws}{kw} {w2} {w3}{tail_ws}");
            prop_assert_eq!(parse_channel_approval(&three_words), None);

            // Non-hex words (containing g-z) never parse as a code suffix.
            if w2.bytes().any(|b| !b.is_ascii_hexdigit()) {
                let two_words = format!("{lead_ws}{kw} {w2}{tail_ws}");
                prop_assert_eq!(parse_channel_approval(&two_words), None);
            }

            // Valid hex prefix always parses cleanly and lowercases the code.
            let with_code = format!("{lead_ws}{kw} {hex_prefix}{tail_ws}");
            let parsed = parse_channel_approval(&with_code).expect("valid keyword + hex code");
            let expected = hex_prefix.to_ascii_lowercase();
            prop_assert_eq!(parsed.code.as_deref(), Some(expected.as_str()));
        }

        #[test]
        fn parse_channel_approval_never_panics_on_arbitrary_utf8(input in any::<String>()) {
            let _ = parse_channel_approval(&input);
        }
    }

    #[test]
    fn redacted_approval_summary_bounds_length_and_never_leaks_secrets() {
        // Long bash command is truncated to <= 240 chars and NOT marked redacted.
        let long_cmd = format!("echo {}", "a".repeat(500));
        let long_req = json!({
            "connector": "permission",
            "method": "TOOL",
            "path": "/Bash",
            "body": {"input": {"command": long_cmd}}
        })
        .to_string();
        let summary = redacted_approval_summary("permission", &long_req, &Value::Null);
        assert!(!summary.was_redacted);
        assert!(summary.text.chars().count() <= APPROVAL_SUMMARY_MAX_CHARS);
        assert!(summary.text.starts_with("Bash: echo "));
        assert!(summary.text.ends_with('…'));

        // Non-secret shell commands with harmless `-u`/`-p`/globs are NOT redacted.
        for safe_cmd in [
            "git push -u origin main",
            "mkdir -p src/components",
            "rm -rf src/**",
            "ssh://git@github.com/org/repo.git",
        ] {
            let req = json!({
                "connector": "permission",
                "method": "TOOL",
                "path": "/Bash",
                "body": {"input": {"command": safe_cmd}}
            })
            .to_string();
            let s = redacted_approval_summary("permission", &req, &Value::Null);
            assert!(
                !s.was_redacted,
                "safe command should not be redacted: {safe_cmd}"
            );
            assert!(s.text.contains(safe_cmd));
        }

        // Secret patterns in Bash commands are redacted to bare "Bash" with was_redacted == true.
        for secret_cmd in [
            concat!(
                "curl -H 'Authorization: Bearer sk-",
                "1234567890abcdef1234567890abcdef' https://api.example.com"
            ),
            "curl https://alice:s3cr3tPass@api.example.com/v1/items",
            "curl -H 'Authorization: Basic dXNlcjpwYXNz' https://api.example.com",
            "curl -H 'Proxy-Auth: Basic Zm9vOmJhcg==' https://api.example.com",
            "curl -H 'X-Api-Key: secret123456' https://api.example.com",
            "curl -H 'Cookie: session=abc123' https://api.example.com",
            "echo 'Set-Cookie: sid=xyz' > out.txt",
            "curl -u admin:hunter2 https://api.example.com",
            "curl -uadmin:hunter2 https://api.example.com",
            "mysql -u root -pMySecret db",
            "sshpass -p hunter2 ssh user@host",
            "psql --password=supersecret -h db",
            "PGPASSWORD=supersecret psql -h db -U postgres",
        ] {
            let req = json!({
                "connector": "permission",
                "method": "TOOL",
                "path": "/Bash",
                "body": {"input": {"command": secret_cmd}}
            })
            .to_string();
            let redacted = redacted_approval_summary("permission", &req, &Value::Null);
            assert!(redacted.text == "Bash", "command was not redacted");
            assert!(redacted.was_redacted);
        }

        // Connector body, `?query`, and `#fragment` are stripped and secrets mark was_redacted.
        let gh_req = json!({
            "connector": "github",
            "method": "POST",
            "path": concat!("/repos/acme/app/issues?access_token=ghp_", "supersecret12345678901234567890"),
            "body": {"title": "secret body", "api_key": "top-secret-value"}
        })
        .to_string();
        let gh_summary = redacted_approval_summary("github", &gh_req, &Value::Null);
        assert_eq!(gh_summary.text, "github POST /repos/acme/app/issues");
        assert!(gh_summary.was_redacted);
        assert!(!gh_summary.text.contains("ghp_"));
        assert!(!gh_summary.text.contains("top-secret-value"));

        let frag_req = json!({
            "connector": "notion",
            "method": "POST",
            "path": "/v1/callback#access_token=secret123",
            "body": {}
        })
        .to_string();
        let frag_summary = redacted_approval_summary("notion", &frag_req, &Value::Null);
        assert_eq!(frag_summary.text, "notion POST /v1/callback");
        assert!(frag_summary.was_redacted);
        assert!(!frag_summary.text.contains("secret123"));

        // WebFetch shows host only (never URL query parameters) and marks secret URLs redacted.
        let fetch_req = json!({
            "connector": "permission",
            "method": "TOOL",
            "path": "/WebFetch",
            "body": {"input": {"url": "https://docs.example.com/private?token=secret123"}}
        })
        .to_string();
        let fetch_summary = redacted_approval_summary("permission", &fetch_req, &Value::Null);
        assert_eq!(fetch_summary.text, "WebFetch: docs.example.com");
        assert!(fetch_summary.was_redacted);
    }

    #[test]
    fn channel_originated_pending_action_emits_localized_out_approval_with_short_code() {
        let a = fixture("/tmp", "feishu", Some("oc_owner"), None);
        let mut c = a.db.lock().unwrap();
        bot_workbench::enqueue(&a, &mut c, "b", "feishu:om_1", "发邮件", "发邮件", "user").unwrap();
        let task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id='feishu:om_1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let req = approval_action_request(
            "github",
            "POST",
            "/repos/acme/demo/issues",
            Some(json!({"title": "bug"})),
        );
        let card = approvals::create(&a, &c, "b", &task, &req).unwrap();
        let action_id = card["id"].as_str().unwrap().to_owned();
        let code = short_action_code(&action_id);
        assert_eq!(code.len(), 6);
        let top = latest_event(&c).unwrap();

        // Default Chinese prompt.
        let items = pending(&a, &c, "b", "feishu", 0, top, true).unwrap();
        assert_eq!(items.len(), 1);
        match &items[0].1 {
            Out::Approval {
                text,
                action_id: id,
            } => {
                assert_eq!(id, &action_id);
                assert!(text.contains("github POST /repos/acme/demo/issues"));
                assert!(text.contains(&code));
                assert!(text.contains("回复「允许」或「拒绝」"));
            }
            other => panic!("expected Out::Approval, got {other:?}"),
        }

        // English prompt when language is configured to en.
        crate::settings::set(&c, "language", "en").unwrap();
        let items_en = pending(&a, &c, "b", "feishu", 0, top, true).unwrap();
        match &items_en[0].1 {
            Out::Approval {
                text,
                action_id: id,
            } => {
                assert_eq!(id, &action_id);
                assert!(text.contains("Approval needed: github POST /repos/acme/demo/issues"));
                assert!(text.contains(&format!("approve {code}")));
                assert!(text.contains(&format!("reject {code}")));
            }
            other => panic!("expected Out::Approval, got {other:?}"),
        }

        // Shared team bot (`cards == false`) falls back to WAITING without offering inline approval.
        crate::settings::set(&c, "language", "zh").unwrap();
        let items_shared = pending(&a, &c, "b", "feishu", 0, top, false).unwrap();
        assert_eq!(items_shared.len(), 1);
        assert_eq!(items_shared[0].1, Out::Text(WAITING.to_owned()));
    }

    #[tokio::test]
    async fn inline_approve_executes_once_loops_continuation_reply_and_files_back_to_channel() {
        let d = tempfile::tempdir().unwrap();
        let a = fixture(d.path().to_str().unwrap(), "slack", Some("D1"), Some("1.0"));
        let calls = Calls::default();
        let base = serve(|_| recorded(&calls, |_, _| json!({"ok":true}))).await;
        let client: Client = Arc::new(Slack {
            base,
            bot: "xoxb-1".into(),
            app: "xapp-1".into(),
        });

        // Create a slack-originated task with a non-high-risk pending connector action and deliver it.
        let action_id = {
            let mut c = a.db.lock().unwrap();
            bot_workbench::enqueue(
                &a,
                &mut c,
                "b",
                "slack:1.1",
                "提个 issue",
                "提个 issue",
                "user",
            )
            .unwrap();
            let task: String = c
                .query_row(
                    "SELECT task_id FROM bot_messages WHERE request_id='slack:1.1'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            c.execute(
                "INSERT OR REPLACE INTO task_access(task_id,access,connectors,computer_use) VALUES(?1,'workspace',NULL,0)",
                [&task],
            )
            .unwrap();
            let req = approval_action_request(
                "github",
                "POST",
                "/repos/acme/demo/issues",
                Some(json!({"title": "bug"})),
            );
            let card = approvals::create(&a, &c, "b", &task, &req).unwrap();
            let top = latest_event(&c).unwrap();
            c.execute(
                "UPDATE channel_links SET event_cursor=?1 WHERE id='l'",
                [top],
            )
            .unwrap();
            card["id"].as_str().unwrap().to_owned()
        };

        // Reserved prefix guard: external clients cannot forge `action:ch:slack:{id}` via send().
        let expected_request_id = approvals::channel_approval_request_id("slack", &action_id);
        assert!(expected_request_id.starts_with(approvals::REQUEST_PREFIX));
        assert!(outside(&a, &expected_request_id));
        let forged = serde_json::from_value(json!({
            "content": "forged",
            "request_id": expected_request_id,
            "thread": "",
        }))
        .unwrap();
        let forged_err = bot_workbench::send(State(a.clone()), Path("b".into()), Json(forged))
            .await
            .unwrap_err();
        assert!(forged_err.1.contains("保留前缀"));

        // Paired private chat replies "allow" -> atomically approves and sends receipt.
        assert!(hear(&a, "b", "l", &client, said("D1", "1.2", "允许")).await);
        assert!(
            calls.lock().unwrap().iter().any(
                |c| c.contains("chat.postMessage") && c.contains("%E5%B7%B2%E6%89%B9%E5%87%86")
            ),
            "expected approval receipt in Slack calls: {:?}",
            calls.lock().unwrap()
        );

        // Wait for the spawned execution to complete and enqueue the continuation task.
        until(|| {
            let c = a.db.lock().unwrap();
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM bot_messages WHERE bot_id='b' AND request_id=?1)",
                [&expected_request_id],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
        })
        .await;

        let (status, cont_task): (String, String) = {
            let c = a.db.lock().unwrap();
            let status: String = c
                .query_row(
                    "SELECT status FROM connector_actions WHERE id=?1",
                    [&action_id],
                    |r| r.get(0),
                )
                .unwrap();
            let cont_task: String = c
                .query_row(
                    "SELECT task_id FROM bot_messages WHERE bot_id='b' AND request_id=?1",
                    [&expected_request_id],
                    |r| r.get(0),
                )
                .unwrap();
            (status, cont_task)
        };
        assert!(matches!(status.as_str(), "executed" | "failed"));

        // Drain the test worker (which emits a synthetic "Engines never start in unit tests" failed event)
        // before verifying duplicate coded approval idempotency and simulating the continuation reply.
        wait_workers(&a).await;

        // Duplicate coded "allow <code>" reply right after approval must be idempotent: no second
        // execution, no stray user message in bot_messages.
        calls.lock().unwrap().clear();
        let code6 = short_action_code(&action_id);
        assert!(
            hear(
                &a,
                "b",
                "l",
                &client,
                said("D1", "1.4", &format!("允许 {code6}"))
            )
            .await
        );
        assert_eq!(messages(&a), ["slack:1.1", &expected_request_id]);

        // Direct duplicate decide_from_channel call is also strictly idempotent.
        let dup_receipt = approvals::decide_from_channel(&a, "b", &action_id, true, "slack", None)
            .await
            .unwrap();
        assert!(dup_receipt.contains("已处理"));

        // When the continuation task produces a reply AND a file, pending(..., "slack", ...) loops
        // both back ONLY to Slack — another paired channel (e.g. Discord) sees NOTHING.
        {
            let c = a.db.lock().unwrap();
            let after_drain = latest_event(&c).unwrap();
            event(
                &c,
                &cont_task,
                "output",
                json!({"type":"item.completed","item":{"type":"agent_message","text":"已经帮你提好 issue 了"}}),
            )
            .unwrap();
            event(
                &c,
                &cont_task,
                "bot_file",
                json!({"file":{"bot_id":"b","id":"f1","filename":"summary.md"}}),
            )
            .unwrap();
            event(&c, &cont_task, "completed", json!({})).unwrap();
            let top = latest_event(&c).unwrap();
            let outgoing = pending(&a, &c, "b", "slack", after_drain, top, true).unwrap();
            assert_eq!(
                outgoing.into_iter().map(|(_, out)| out).collect::<Vec<_>>(),
                vec![
                    Out::File {
                        bot: "b".into(),
                        id: "f1".into(),
                        name: "summary.md".into(),
                    },
                    Out::Text("已经帮你提好 issue 了".into()),
                ]
            );
            let other_channel = pending(&a, &c, "b", "discord", after_drain, top, true).unwrap();
            assert!(
                other_channel.is_empty(),
                "Slack continuation must never leak to Discord: {other_channel:?}"
            );
        }
        wait_workers(&a).await;
    }

    #[tokio::test]
    async fn app_room_other_channel_and_undelivered_actions_are_isolated() {
        let d = tempfile::tempdir().unwrap();
        let a = fixture(d.path().to_str().unwrap(), "slack", Some("D1"), Some("1.0"));
        let calls = Calls::default();
        let base = serve(|_| recorded(&calls, |_, _| json!({"ok":true}))).await;
        let client: Client = Arc::new(Slack {
            base,
            bot: "xoxb-1".into(),
            app: "xapp-1".into(),
        });

        let (app_action, room_action, tg_action, undelivered_action) = {
            let mut c = a.db.lock().unwrap();
            // Pair a second channel (telegram) and create a room bot for room_runs.
            c.execute(
                "INSERT INTO channel_links(bot_id,kind,id,account,name,code,chat,seen) VALUES('b','telegram','lt','tg_bot','tg_bot',NULL,'42','1')",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES('room1','room','room',?1)",
                [d.path().to_str().unwrap()],
            )
            .unwrap();
            let future = crate::time_util::now() + 3600;
            let req = json!({
                "connector": "permission",
                "method": "TOOL",
                "path": "/Bash",
                "body": {"input": {"command": "echo hi"}, "rule": "Bash(echo hi)"}
            })
            .to_string();

            // 1. Desktop/Web App task
            bot_workbench::enqueue(&a, &mut c, "b", "web-1", "app", "app", "user").unwrap();
            let app_task: String = c
                .query_row(
                    "SELECT task_id FROM bot_messages WHERE request_id='web-1'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let app_id = "1111aaaa-1111-4111-8111-111111111111".to_owned();
            c.execute(
                "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
                 VALUES(?1,'b',?2,'permission',?3,'h','pending',?4)",
                params![app_id, app_task, req, future],
            )
            .unwrap();
            event(
                &c,
                &app_task,
                "connector_action",
                json!({"action_id": app_id, "connector": "permission", "method": "TOOL", "path": "/Bash"}),
            )
            .unwrap();

            // 2. Multi-bot room_runs task
            bot_workbench::enqueue(&a, &mut c, "b", "slack:room-1", "room", "room", "user")
                .unwrap();
            let room_task: String = c
                .query_row(
                    "SELECT task_id FROM bot_messages WHERE request_id='slack:room-1'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            c.execute(
                "INSERT INTO room_runs(task_id,room_id,hops) VALUES(?1,'room1',0)",
                [&room_task],
            )
            .unwrap();
            let room_id = "2222bbbb-2222-4222-8222-222222222222".to_owned();
            c.execute(
                "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
                 VALUES(?1,'b',?2,'permission',?3,'h','pending',?4)",
                params![room_id, room_task, req, future],
            )
            .unwrap();
            event(
                &c,
                &room_task,
                "connector_action",
                json!({"action_id": room_id, "connector": "permission", "method": "TOOL", "path": "/Bash"}),
            )
            .unwrap();

            // 3. Other paired channel (telegram) task
            bot_workbench::enqueue(&a, &mut c, "b", "telegram:9", "tg", "tg", "user").unwrap();
            let tg_task: String = c
                .query_row(
                    "SELECT task_id FROM bot_messages WHERE request_id='telegram:9'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let tg_id = "3333cccc-3333-4333-8333-333333333333".to_owned();
            c.execute(
                "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
                 VALUES(?1,'b',?2,'permission',?3,'h','pending',?4)",
                params![tg_id, tg_task, req, future],
            )
            .unwrap();
            event(
                &c,
                &tg_task,
                "connector_action",
                json!({"action_id": tg_id, "connector": "permission", "method": "TOOL", "path": "/Bash"}),
            )
            .unwrap();

            // Advance Slack's event_cursor past the first 3 events.
            let delivered_cursor = latest_event(&c).unwrap();
            c.execute(
                "UPDATE channel_links SET event_cursor=?1 WHERE id='l'",
                [delivered_cursor],
            )
            .unwrap();

            // 4. Slack-originated action whose event has NOT been delivered yet (e.id > event_cursor).
            bot_workbench::enqueue(&a, &mut c, "b", "slack:1.1", "sl", "sl", "user").unwrap();
            let sl_task: String = c
                .query_row(
                    "SELECT task_id FROM bot_messages WHERE request_id='slack:1.1'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let undelivered_id = "4444dddd-4444-4444-8444-444444444444".to_owned();
            c.execute(
                "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
                 VALUES(?1,'b',?2,'permission',?3,'h','pending',?4)",
                params![undelivered_id, sl_task, req, future],
            )
            .unwrap();
            event(
                &c,
                &sl_task,
                "connector_action",
                json!({"action_id": undelivered_id, "connector": "permission", "method": "TOOL", "path": "/Bash"}),
            )
            .unwrap();

            // Slack pending() must NOT emit Out::Approval for app, room, or telegram tasks.
            let slack_items = pending(&a, &c, "b", "slack", 0, delivered_cursor, true).unwrap();
            assert!(
                slack_items
                    .iter()
                    .all(|(_, out)| !matches!(out, Out::Approval { .. })),
                "app/room/telegram tasks must never emit Out::Approval to Slack: {slack_items:?}"
            );
            (app_id, room_id, tg_id, undelivered_id)
        };

        // Direct decide_from_channel from Slack MUST reject all four!
        for id in [&app_action, &room_action, &tg_action, &undelivered_action] {
            let err = approvals::decide_from_channel(&a, "b", id, true, "slack", None)
                .await
                .unwrap_err();
            assert!(
                err.contains("找不到"),
                "expected rejection for {id}, got {err}"
            );
        }

        // Bare "allow" in Slack must NOT approve any of the four; all stay pending.
        assert!(hear(&a, "b", "l", &client, said("D1", "1.2", "允许")).await);
        {
            let c = a.db.lock().unwrap();
            for id in [&app_action, &room_action, &tg_action, &undelivered_action] {
                let st: String = c
                    .query_row(
                        "SELECT status FROM connector_actions WHERE id=?1",
                        [id],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(st, "pending", "isolated action {id} must remain pending");
            }
            // Once event_cursor advances past the Slack action's event, Slack CAN approve it!
            let top = latest_event(&c).unwrap();
            c.execute(
                "UPDATE channel_links SET event_cursor=?1 WHERE id='l'",
                [top],
            )
            .unwrap();
        }
        assert!(hear(&a, "b", "l", &client, said("D1", "1.3", "允许")).await);
        let st: String =
            a.db.lock()
                .unwrap()
                .query_row(
                    "SELECT status FROM connector_actions WHERE id=?1",
                    [&undelivered_action],
                    |r| r.get(0),
                )
                .unwrap();
        assert_eq!(st, "executed");
        wait_workers(&a).await;
    }

    /// The turn that goes on after its owner allowed an action in the app raises a card: the chat
    /// that started the work is offered it, and is the only one that can decide it.
    #[tokio::test]
    async fn a_card_of_a_follow_up_turn_is_decided_in_the_chat_it_was_offered_to() {
        let d = tempfile::tempdir().unwrap();
        let a = fixture(d.path().to_str().unwrap(), "slack", Some("D1"), Some("1.0"));
        let raised = |root: &str, room: bool| -> (String, bool) {
            let mut c = a.db();
            let task = |c: &Connection, request: &str| -> String {
                c.query_row(
                    "SELECT task_id FROM bot_messages WHERE request_id=?1",
                    [request],
                    |r| r.get(0),
                )
                .unwrap()
            };
            bot_workbench::enqueue(&a, &mut c, "b", root, "go", "go", "user").unwrap();
            let first = task(&c, root);
            if room {
                c.execute(
                    "INSERT INTO room_runs(task_id,room_id,hops) VALUES(?1,'b',0)",
                    [&first],
                )
                .unwrap();
            }
            c.execute(
                "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
                 VALUES(?1,'b',?2,'deployment','{}','h','executed',?3)",
                params![format!("done-{root}"), first, crate::time_util::now() + 3600],
            )
            .unwrap();
            let next = format!("action:done-{root}");
            bot_workbench::enqueue(&a, &mut c, "b", &next, "go on", "go on", "system").unwrap();
            let next = task(&c, &next);
            c.execute(
                "INSERT OR REPLACE INTO task_access VALUES(?1,'workspace',NULL,0)",
                [&next],
            )
            .unwrap();
            let before = latest_event(&c).unwrap();
            let request = approval_action_request(
                "github",
                "POST",
                "/repos/acme/demo/issues",
                Some(json!({"title":"bug"})),
            );
            let card = approvals::create(&a, &c, "b", &next, &request).unwrap();
            let top = latest_event(&c).unwrap();
            c.execute("UPDATE channel_links SET event_cursor=?1", [top])
                .unwrap();
            let offered = pending(&a, &c, "b", "slack", before, top, true)
                .unwrap()
                .iter()
                .any(|(_, out)| matches!(out, Out::Approval { .. }));
            (card["id"].as_str().unwrap().to_owned(), offered)
        };
        for (root, room, offered) in [
            ("slack:1.1", false, true),
            ("web-1", false, false),
            ("slack:1.2", true, false),
        ] {
            let (card, shown) = raised(root, room);
            assert_eq!(shown, offered, "{root}");
            let decide = |kind| approvals::decide_from_channel(&a, "b", &card, false, kind, None);
            assert!(decide("discord").await.is_err(), "{root}");
            let decided = decide("slack").await;
            assert_eq!(decided.is_ok(), offered, "{root}: {decided:?}");
        }
        wait_workers(&a).await;
    }

    #[tokio::test]
    async fn open_question_card_prevents_approval_interception() {
        let d = tempfile::tempdir().unwrap();
        let a = fixture(d.path().to_str().unwrap(), "slack", Some("D1"), Some("1.0"));
        let calls = Calls::default();
        let base = serve(|_| recorded(&calls, |_, _| json!({"ok":true}))).await;
        let client: Client = Arc::new(Slack {
            base,
            bot: "xoxb-1".into(),
            app: "xapp-1".into(),
        });

        let (approval_id, question_id) = {
            let mut c = a.db.lock().unwrap();
            bot_workbench::enqueue(&a, &mut c, "b", "slack:1.1", "task", "task", "user").unwrap();
            let task: String = c
                .query_row(
                    "SELECT task_id FROM bot_messages WHERE request_id='slack:1.1'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let req = json!({
                "connector": "permission",
                "method": "TOOL",
                "path": "/Bash",
                "body": {"input": {"command": "echo hi"}, "rule": ""}
            });
            let approval_id = "5555eeee-5555-4555-8555-555555555555".to_owned();
            c.execute(
                "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
                 VALUES(?1,'b',?2,'permission',?3,'h','pending',?4)",
                params![approval_id, task, req.to_string(), crate::time_util::now() + 3600],
            )
            .unwrap();
            event(
                &c,
                &task,
                "connector_action",
                json!({"action_id": approval_id, "connector": "permission", "method": "TOOL", "path": "/Bash"}),
            )
            .unwrap();
            let q = approvals::ask(
                &a,
                &c,
                "b",
                &task,
                json!([{"question":"继续吗？","options":["同意","取消"],"multiple":false}]),
            )
            .unwrap();
            let top = latest_event(&c).unwrap();
            c.execute(
                "UPDATE channel_links SET event_cursor=?1 WHERE id='l'",
                [top],
            )
            .unwrap();
            (approval_id, q["id"].as_str().unwrap().to_owned())
        };

        // Replying "agree" while a QUESTION is open must answer the QUESTION, NOT approve the
        // action!
        assert!(hear(&a, "b", "l", &client, said("D1", "1.2", "同意")).await);
        {
            let c = a.db.lock().unwrap();
            let approval_status: String = c
                .query_row(
                    "SELECT status FROM connector_actions WHERE id=?1",
                    [&approval_id],
                    |r| r.get(0),
                )
                .unwrap();
            let question_status: String = c
                .query_row(
                    "SELECT status FROM connector_actions WHERE id=?1",
                    [&question_id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(approval_status, "pending", "approval must NOT be hijacked");
            assert_eq!(
                question_status, "answered",
                "open QUESTION must be answered"
            );
        }
        assert!(messages(&a).contains(&"slack:1.2".to_owned()));
        wait_workers(&a).await;
    }

    /// A run of `b` with `request` in `tab` ("" for the main conversation).
    fn run_in(a: &App, c: &mut Connection, request: &str, tab: &str) -> String {
        let message = bot_workbench::enqueue(a, c, "b", request, "run", "run", "quiet").unwrap();
        let task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE id=?1",
                [message],
                |r| r.get(0),
            )
            .unwrap();
        bot_workbench::threads::place(c, "b", tab, &task).unwrap();
        task
    }

    /// A run of `b` in `tab` that waits on a question card.
    fn asking(a: &App, c: &mut Connection, request: &str, tab: &str) -> String {
        let task = run_in(a, c, request, tab);
        let q = approvals::ask(
            a,
            c,
            "b",
            &task,
            json!([{"question":"继续吗？","options":["同意","取消"],"multiple":false}]),
        )
        .unwrap();
        q["id"].as_str().unwrap().to_owned()
    }

    /// A check whose own tab is `tab`, with the routine's run in it, and the question waiting
    /// there, asked by the run with `request` or else by the routine's run. Returns the routine
    /// and the question.
    fn check_asks(
        a: &App,
        c: &mut Connection,
        tab: &str,
        request: Option<&str>,
    ) -> (String, String) {
        let made = crate::routines::create(c, "b", "Check", "* * * * *", "look", true).unwrap();
        let routine = made["id"].as_str().unwrap().to_owned();
        let run = format!("routine:{routine}:1");
        let question = match request {
            Some(request) => {
                run_in(a, c, &run, tab);
                asking(a, c, request, tab)
            }
            None => asking(a, c, &run, tab),
        };
        c.execute(
            "INSERT INTO routine_threads(routine_id,thread_id) VALUES(?1,?2)",
            params![routine, tab],
        )
        .unwrap();
        (routine, question)
    }

    #[tokio::test]
    async fn a_channel_reply_answers_the_newest_question_not_an_approval() {
        // A check's question asked alone, after or before one in the main conversation, left
        // open by a routine deleted after it asked, or followed up after the reply by a run in
        // the check's tab whose routine is then deleted.
        for case in [
            "alone",
            "main asked first",
            "main asked last",
            "routine deleted",
            "follow-up, routine deleted",
        ] {
            let d = tempfile::tempdir().unwrap();
            let a = fixture(d.path().to_str().unwrap(), "slack", Some("D1"), Some("1.0"));
            let calls = Calls::default();
            let base = serve(|_| recorded(&calls, |_, _| json!({"ok":true}))).await;
            let client: Client = Arc::new(Slack {
                base,
                bot: "xoxb-1".into(),
                app: "xapp-1".into(),
            });

            let (approval_id, routine, check, main) = {
                let mut c = a.db.lock().unwrap();
                // A run started from Slack waits on a permission card in the main conversation.
                bot_workbench::enqueue(&a, &mut c, "b", "slack:1.1", "task", "task", "user")
                    .unwrap();
                let task: String = c
                    .query_row(
                        "SELECT task_id FROM bot_messages WHERE request_id='slack:1.1'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                let req = json!({
                    "connector": "permission",
                    "method": "TOOL",
                    "path": "/Bash",
                    "body": {"input": {"command": "echo hi"}, "rule": ""}
                });
                let approval_id = "6666ffff-6666-4666-8666-666666666666".to_owned();
                c.execute(
                    "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
                     VALUES(?1,'b',?2,'permission',?3,'h','pending',?4)",
                    params![approval_id, task, req.to_string(), crate::time_util::now() + 3600],
                )
                .unwrap();
                event(
                    &c,
                    &task,
                    "connector_action",
                    json!({"action_id": approval_id, "connector": "permission", "method": "TOOL", "path": "/Bash"}),
                )
                .unwrap();
                let first = (case == "main asked first").then(|| asking(&a, &mut c, "app:1", ""));
                let (routine, check) = check_asks(&a, &mut c, "a-check", None);
                let last = (case == "main asked last").then(|| asking(&a, &mut c, "app:2", ""));
                if case == "routine deleted" {
                    crate::routines::remove(&c, "b", &routine).unwrap();
                }
                let top = latest_event(&c).unwrap();
                c.execute(
                    "UPDATE channel_links SET event_cursor=?1 WHERE id='l'",
                    [top],
                )
                .unwrap();
                (approval_id, routine, check, first.or(last))
            };
            let status = |id: &str| -> String {
                a.db.lock()
                    .unwrap()
                    .query_row(
                        "SELECT status FROM connector_actions WHERE id=?1",
                        [id],
                        |r| r.get(0),
                    )
                    .unwrap()
            };
            let tab_of = |request: &str| -> String {
                let c = a.db.lock().unwrap();
                let task: String = c
                    .query_row(
                        "SELECT task_id FROM bot_messages WHERE request_id=?1",
                        [request],
                        |r| r.get(0),
                    )
                    .unwrap();
                bot_workbench::thread_of(&c, &task).unwrap()
            };
            let main_last = case == "main asked last";

            // The reply answers the newest question, in its tab, and approves nothing.
            assert!(hear(&a, "b", "l", &client, said("D1", "1.2", "同意")).await);
            assert_eq!(status(&approval_id), "pending", "{case}");
            assert_eq!(
                tab_of("slack:1.2"),
                if main_last { "" } else { "a-check" },
                "{case}"
            );
            assert_eq!(
                status(&check),
                if main_last { "pending" } else { "answered" },
                "{case}"
            );
            if let Some(main) = &main {
                let expected = if main_last { "answered" } else { "pending" };
                assert_eq!(status(main), expected, "{case}");
            }

            // The run the reply started asks again in the check's tab, then the routine goes.
            let follow_up = (case == "follow-up, routine deleted").then(|| {
                let c = a.db.lock().unwrap();
                let task: String = c
                    .query_row(
                        "SELECT task_id FROM bot_messages WHERE request_id='slack:1.2'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                let q = approvals::ask(
                    &a,
                    &c,
                    "b",
                    &task,
                    json!([{"question":"要删吗？","options":["同意","取消"],"multiple":false}]),
                )
                .unwrap();
                crate::routines::remove(&c, "b", &routine).unwrap();
                q["id"].as_str().unwrap().to_owned()
            });

            // The next message goes to the question still open, or else to the main conversation.
            // A bare "yes" to the follow-up answers it and approves nothing.
            let next = if follow_up.is_some() {
                "同意"
            } else {
                "谢谢"
            };
            assert!(hear(&a, "b", "l", &client, said("D1", "1.3", next)).await);
            assert_eq!(
                tab_of("slack:1.3"),
                if main_last || follow_up.is_some() {
                    "a-check"
                } else {
                    ""
                },
                "{case}"
            );
            assert_eq!(status(&check), "answered", "{case}");
            if let Some(main) = &main {
                assert_eq!(status(main), "answered", "{case}");
            }
            if let Some(follow_up) = &follow_up {
                assert_eq!(status(follow_up), "answered", "{case}");
            }
            assert_eq!(status(&approval_id), "pending", "{case}");
            wait_workers(&a).await;
        }
    }

    #[test]
    fn a_channel_message_goes_to_the_newest_open_question_in_main_or_a_checks_tab() {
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

        // Every combination of: what else asks (nothing, the main conversation or another check,
        // first or last); what waits in the check's tab (a question, an answered one, one in
        // work for another Bot, or a permission card); who asked it there (the routine's run or
        // a message sent to the tab); and the tab open, closed, or left by its deleted routine.
        // A Team Bot's message goes to the main conversation every time.
        for other in [
            "nothing",
            "main first",
            "main last",
            "check first",
            "check last",
        ] {
            for waiting in ["question", "answered", "delegated", "card"] {
                for asker in ["run", "message"] {
                    for tab in ["open", "closed", "deleted"] {
                        let a = fixture("", "slack", Some("D1"), Some("1.0"));
                        let mut c = a.db.lock().unwrap();
                        let other_asks = |c: &mut Connection| {
                            if other.starts_with("main") {
                                asking(&a, c, "app:1", "");
                            } else if other.starts_with("check") {
                                check_asks(&a, c, "a-other", None);
                            }
                        };
                        if other.ends_with("first") {
                            other_asks(&mut c);
                        }
                        let request = (asker == "message").then_some("slack:1.5");
                        let (routine, question) = check_asks(&a, &mut c, "a-tab", request);
                        if waiting == "answered" {
                            c.execute(
                                "UPDATE connector_actions SET status='answered' WHERE id=?1",
                                [&question],
                            )
                            .unwrap();
                        }
                        if waiting == "card" {
                            c.execute(
                                "UPDATE connector_actions SET connector='permission' WHERE id=?1",
                                [&question],
                            )
                            .unwrap();
                        }
                        if waiting == "delegated" {
                            c.execute_batch(&format!(
                                "INSERT INTO bots(id,name,provider,project) VALUES('b2','Bob','codex','');
                                 INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('job','b2','p','running','job');
                                 INSERT INTO delegations(task_id,parent_task,from_bot,hops)
                                 SELECT task_id,'job','b2',1 FROM connector_actions WHERE id='{question}';"
                            ))
                            .unwrap();
                        }
                        match tab {
                            "closed" => {
                                c.execute(
                                    "INSERT INTO closed_bot_threads(thread_id) VALUES('a-tab')",
                                    [],
                                )
                                .unwrap();
                            }
                            "deleted" => {
                                crate::routines::remove(&c, "b", &routine).unwrap();
                            }
                            _ => {}
                        }
                        if other.ends_with("last") {
                            other_asks(&mut c);
                        }

                        let counts = waiting == "question" && tab != "closed";
                        let expected = if counts && !other.ends_with("last") {
                            "a-tab"
                        } else if other.starts_with("check") {
                            "a-other"
                        } else {
                            ""
                        };
                        let case = format!("{other}, {waiting}, asked by the {asker}, {tab}");
                        assert_eq!(inbound_tab(&a, &c, "b", String::new()), expected, "{case}");
                        let mut team = a.clone();
                        team.hooks = Arc::new(Team);
                        team.team_user = Some(crate::hooks::CENTRAL_WORKBENCH.into());
                        assert_eq!(inbound_tab(&team, &c, "b", String::new()), "", "{case}");
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn replay_after_crash_catch_up_and_timestamp_guards_prevent_approving_future_action() {
        let d = tempfile::tempdir().unwrap();
        let a = fixture(d.path().to_str().unwrap(), "slack", Some("D1"), Some("1.0"));
        let calls = Calls::default();
        let base = serve(|_| recorded(&calls, |_, _| json!({"ok":true}))).await;
        let client: Client = Arc::new(Slack {
            base,
            bot: "xoxb-1".into(),
            app: "xapp-1".into(),
        });

        let (task, id_a, id_b) = {
            let mut c = a.db.lock().unwrap();
            bot_workbench::enqueue(&a, &mut c, "b", "slack:1.1", "task", "task", "user").unwrap();
            let task: String = c
                .query_row(
                    "SELECT task_id FROM bot_messages WHERE request_id='slack:1.1'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let req = json!({
                "connector": "permission",
                "method": "TOOL",
                "path": "/Bash",
                "body": {"input": {"command": "echo a"}, "rule": ""}
            });
            let id_a = "aaaa0001-1111-4111-8111-111111111111".to_owned();
            c.execute(
                "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
                 VALUES(?1,'b',?2,'permission',?3,'h','pending',?4)",
                params![id_a, task, req.to_string(), crate::time_util::now() + 3600],
            )
            .unwrap();
            event(
                &c,
                &task,
                "connector_action",
                json!({"action_id": id_a, "connector": "permission", "method": "TOOL", "path": "/Bash"}),
            )
            .unwrap();
            let top = latest_event(&c).unwrap();
            c.execute(
                "UPDATE channel_links SET event_cursor=?1 WHERE id='l'",
                [top],
            )
            .unwrap();
            (
                task,
                id_a,
                "bbbb0002-2222-4222-8222-222222222222".to_owned(),
            )
        };

        // 1. Approve Action A with msg_id "1.2".
        assert!(hear(&a, "b", "l", &client, said("D1", "1.2", "允许")).await);
        {
            let c = a.db.lock().unwrap();
            let st_a: String = c
                .query_row(
                    "SELECT status FROM connector_actions WHERE id=?1",
                    [&id_a],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(st_a, "executed");

            // Simulate crash/retirement before `channel_links.seen` was persisted, AND a new
            // Action B arriving before the replayed message "1.2" is redelivered.
            c.execute("UPDATE channel_links SET seen='1.0' WHERE id='l'", [])
                .unwrap();
            let req_b = json!({
                "connector": "permission",
                "method": "TOOL",
                "path": "/Write",
                "body": {"input": {"file_path": "/tmp/b.txt"}, "rule": ""}
            });
            c.execute(
                "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
                 VALUES(?1,'b',?2,'permission',?3,'h','pending',?4)",
                params![id_b, task, req_b.to_string(), crate::time_util::now() + 3600],
            )
            .unwrap();
            event(
                &c,
                &task,
                "connector_action",
                json!({"action_id": id_b, "connector": "permission", "method": "TOOL", "path": "/Write"}),
            )
            .unwrap();
            let top = latest_event(&c).unwrap();
            c.execute(
                "UPDATE channel_links SET event_cursor=?1 WHERE id='l'",
                [top],
            )
            .unwrap();
        }

        // 2. Replay exact msg_id "1.2" ("allow"): persisted channel_approval_messages MUST block
        //    it!
        assert!(hear(&a, "b", "l", &client, said("D1", "1.2", "允许")).await);
        {
            let c = a.db.lock().unwrap();
            let st_b: String = c
                .query_row(
                    "SELECT status FROM connector_actions WHERE id=?1",
                    [&id_b],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(st_b, "pending", "replayed msg_id must NOT approve Action B");
        }
        assert_eq!(messages(&a), ["slack:1.1"]);

        // 3. During catch_up() (`allow_bare_approval == false`), bare "allow" MUST NOT approve
        //    Action B.
        assert!(hear_incoming(&a, "b", "l", &client, said("D1", "1.3", "允许"), false).await);
        {
            let c = a.db.lock().unwrap();
            let st_b: String = c
                .query_row(
                    "SELECT status FROM connector_actions WHERE id=?1",
                    [&id_b],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                st_b, "pending",
                "catch_up bare approve must NOT approve Action B"
            );
        }

        // 4. Bare "allow" whose sent_at timestamp is earlier than Action B's created_at MUST NOT
        //    approve it.
        let older_ts = crate::time_util::now() - 120;
        assert!(
            hear(
                &a,
                "b",
                "l",
                &client,
                said_at("D1", "1.4", "允许", older_ts)
            )
            .await
        );
        let st_b: String =
            a.db.lock()
                .unwrap()
                .query_row(
                    "SELECT status FROM connector_actions WHERE id=?1",
                    [&id_b],
                    |r| r.get(0),
                )
                .unwrap();
        assert_eq!(
            st_b, "pending",
            "stale timestamp must NOT approve newer Action B"
        );
        wait_workers(&a).await;
    }

    #[test]
    fn latest_decision_excludes_question_automatic_and_resets_on_failed_or_stopped() {
        let a = fixture("/tmp", "slack", Some("D1"), Some("1.0"));
        let mut c = a.db.lock().unwrap();
        bot_workbench::enqueue(&a, &mut c, "b", "slack:1.1", "q", "q", "user").unwrap();
        let task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id='slack:1.1'",
                [],
                |r| r.get(0),
            )
            .unwrap();

        // 1. Answered QUESTION card must NOT trigger latest_bot_event_was_action_decision.
        let q = approvals::ask(
            &a,
            &c,
            "b",
            &task,
            json!([{"question":"选哪个？","options":["A","B"],"multiple":false}]),
        )
        .unwrap();
        let q_id = q["id"].as_str().unwrap().to_owned();
        event(
            &c,
            &task,
            "connector_action_finished",
            json!({"action_id": q_id, "status": "answered"}),
        )
        .unwrap();
        assert!(!latest_bot_event_was_action_decision(&c, "b", "slack").unwrap());

        // 2. Automatic approval must NOT trigger latest_bot_event_was_action_decision.
        let auto_id = "auto1111-1111-4111-8111-111111111111";
        c.execute(
            "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
             VALUES(?1,'b',?2,'github','{}','h','executed',?3)",
            params![auto_id, task, crate::time_util::now() + 3600],
        )
        .unwrap();
        event(
            &c,
            &task,
            "connector_action_finished",
            json!({"action_id": auto_id, "status": "executed", "automatic": true}),
        )
        .unwrap();
        assert!(!latest_bot_event_was_action_decision(&c, "b", "slack").unwrap());

        // 3. Manual non-question approval triggers true, then `failed` resets it to false.
        let manual_id = "manu2222-2222-4222-8222-222222222222";
        c.execute(
            "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
             VALUES(?1,'b',?2,'github','{}','h','executed',?3)",
            params![manual_id, task, crate::time_util::now() + 3600],
        )
        .unwrap();
        event(
            &c,
            &task,
            "connector_action_finished",
            json!({"action_id": manual_id, "status": "executed"}),
        )
        .unwrap();
        assert!(latest_bot_event_was_action_decision(&c, "b", "slack").unwrap());
        event(&c, &task, "failed", json!({"message": "err"})).unwrap();
        assert!(!latest_bot_event_was_action_decision(&c, "b", "slack").unwrap());

        // 4. Another manual decision, then `stopped` resets it to false.
        event(
            &c,
            &task,
            "connector_action_started",
            json!({"action_id": manual_id, "status": "approved"}),
        )
        .unwrap();
        assert!(latest_bot_event_was_action_decision(&c, "b", "slack").unwrap());
        event(&c, &task, "stopped", json!({"message": "stopped"})).unwrap();
        assert!(!latest_bot_event_was_action_decision(&c, "b", "slack").unwrap());
    }
}

#[tokio::test]
async fn retry_only_the_failed_file_and_report_missing_content() {
    use sha2::{Digest, Sha256};
    let calls = Calls::default();
    let log = calls.clone();
    let base = serve(|_| {
        Router::new().fallback(move |body: Bytes| {
            let mut rows = log.lock().unwrap();
            rows.push(String::from_utf8_lossy(&body).into_owned());
            // The file is refused as often as one look tries it.
            let status = if (3..=7).contains(&rows.len()) {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::OK
            };
            async move { (status, Json(json!({}))) }
        })
    })
    .await;
    let client: Client = Arc::new(Discord {
        base,
        token: "fixture".into(),
    });
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap(), "discord", Some("D1"), None);
    let requests = ["routine:yesterday", "routine:today"];
    for request in requests {
        {
            let mut c = a.db.lock().unwrap();
            bot_workbench::enqueue(&a, &mut c, "b", request, "q", "q", "routine").unwrap();
            let task: String = c
                .query_row(
                    "SELECT task_id FROM bot_messages WHERE request_id=?1",
                    [request],
                    |r| r.get(0),
                )
                .unwrap();
            event(
                &c,
                &task,
                "output",
                json!({"type":"item.completed","item":{"type":"agent_message","text":request}}),
            )
            .unwrap();
            event(&c, &task, "completed", json!({})).unwrap();
            if request == requests[1] {
                let bytes = b"checked body";
                let hash = format!("{:x}", Sha256::digest(bytes));
                c.execute("INSERT INTO attachments(id,bot_id,filename,content,size_bytes,sha256,status) VALUES('f','b','file.txt',?1,?2,?3,'sent')",params![bytes.as_slice(),bytes.len() as i64,hash]).unwrap();
                for id in ["f", "missing"] {
                    event(
                        &c,
                        &task,
                        "bot_file",
                        json!({"file":{"bot_id":"b","id":id,"filename":"file.txt"}}),
                    )
                    .unwrap();
                }
            }
        }
        assert!(speak_once(&a, "b", "l", &client, &mut Speaker::default()).await);
    }
    assert_eq!(calls.lock().unwrap().len(), 7);
    for _ in 0..2 {
        assert!(speak_once(&a, "b", "l", &client, &mut Speaker::default()).await);
    }
    assert_eq!(messages(&a), requests);
    let rows = calls.lock().unwrap();
    assert_eq!(rows.len(), 9);
    for i in 0..2 {
        assert_eq!(
            serde_json::from_str::<Value>(&rows[i]).unwrap()["content"],
            requests[i]
        );
    }
    assert!(rows[2..8].iter().all(|row| row.contains("checked body")));
    assert!(!rows[8].contains("checked body"));
    assert!(serde_json::from_str::<Value>(&rows[8]).unwrap()["content"]
        .as_str()
        .is_some());
}

#[test]
fn external_channels_deliver_continuation_turns_and_files_from_delegations_and_app_approvals() {
    for channel in ["telegram", "slack", "discord"] {
        let a = fixture("/tmp", channel, Some("C1"), Some("1"));
        let mut c = a.db.lock().unwrap();
        c.execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES('helper','Helper','codex','/tmp');
             INSERT INTO bot_metadata(bot_id) VALUES('b'),('helper');",
        )
        .unwrap();

        // 1. User message arrives from external channel -> delegates via bot_ask -> report turn completes with a file.
        let req_1 = format!("{channel}:10");
        bot_workbench::enqueue(&a, &mut c, "b", &req_1, "Ask helper", "Ask helper", "user")
            .unwrap();
        let t0: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id=?1",
                [&req_1],
                |r| r.get(0),
            )
            .unwrap();
        c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&t0])
            .unwrap();
        c.execute(
            "INSERT INTO task_access(task_id,access,computer_use) VALUES(?1,'workspace',0)",
            [&t0],
        )
        .unwrap();
        fleet::ask(&a, &mut c, "b", &t0, "Helper", "Run check").unwrap();
        let helper_task: String = c
            .query_row("SELECT id FROM tasks WHERE bot_id='helper'", [], |r| {
                r.get(0)
            })
            .unwrap();
        c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [&t0])
            .unwrap();
        event(
            &c,
            &helper_task,
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","text":"helper ok"}}),
        )
        .unwrap();
        c.execute(
            "UPDATE tasks SET status='completed' WHERE id=?1",
            [&helper_task],
        )
        .unwrap();
        assert_eq!(
            fleet::back(&a, &c, &helper_task, "completed", "codex")
                .unwrap()
                .as_deref(),
            Some("b")
        );
        let report_task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE bot_id='b' AND origin='report'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        c.execute(
            "UPDATE tasks SET status='running' WHERE id=?1",
            [&report_task],
        )
        .unwrap();
        assert!(
            replying(&c, "b", channel).unwrap(),
            "{channel}: continuation report turn must show typing"
        );
        event(
            &c,
            &report_task,
            "bot_file",
            json!({"file":{"bot_id":"b","id":"f-rep","filename":"report.pdf"}}),
        )
        .unwrap();
        event(
            &c,
            &report_task,
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","text":"Synthesized answer"}}),
        )
        .unwrap();
        c.execute(
            "UPDATE tasks SET status='completed' WHERE id=?1",
            [&report_task],
        )
        .unwrap();
        event(&c, &report_task, "completed", json!({})).unwrap();

        // 2. User message triggers an AppOnly approval -> decided in app (`action:{id}`) -> continuation turn completes.
        let cursor_1 = latest_event(&c).unwrap();
        let req_2 = format!("{channel}:11");
        bot_workbench::enqueue(&a, &mut c, "b", &req_2, "Deploy", "Deploy", "user").unwrap();
        let t_app: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id=?1",
                [&req_2],
                |r| r.get(0),
            )
            .unwrap();
        let act_id = "app00001-1111-4111-8111-111111111111";
        c.execute(
            "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
             VALUES(?1,'b',?2,'deployment','{}','h','executed',?3)",
            params![act_id, t_app, crate::time_util::now() + 3600],
        )
        .unwrap();
        let app_cont_req = format!("action:{act_id}");
        bot_workbench::enqueue(
            &a,
            &mut c,
            "b",
            &app_cont_req,
            "Approved in app",
            "Approved in app",
            "system",
        )
        .unwrap();
        let t_cont: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id=?1",
                [&app_cont_req],
                |r| r.get(0),
            )
            .unwrap();
        event(
            &c,
            &t_cont,
            "bot_file",
            json!({"file":{"bot_id":"b","id":"f-app","filename":"deploy.log"}}),
        )
        .unwrap();
        event(
            &c,
            &t_cont,
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","text":"Deployed cleanly"}}),
        )
        .unwrap();
        event(&c, &t_cont, "completed", json!({})).unwrap();

        let items_1: Vec<Out> = pending(&a, &c, "b", channel, 0, cursor_1, true)
            .unwrap()
            .into_iter()
            .map(|(_, o)| o)
            .collect();
        assert_eq!(
            items_1,
            vec![
                Out::File {
                    bot: "b".into(),
                    id: "f-rep".into(),
                    name: "report.pdf".into(),
                },
                Out::Text("Synthesized answer".into()),
            ],
            "{channel} bot_ask continuation"
        );

        let items_2: Vec<Out> = pending(
            &a,
            &c,
            "b",
            channel,
            cursor_1,
            latest_event(&c).unwrap(),
            true,
        )
        .unwrap()
        .into_iter()
        .map(|(_, o)| o)
        .collect();
        assert_eq!(
            items_2,
            vec![
                Out::File {
                    bot: "b".into(),
                    id: "f-app".into(),
                    name: "deploy.log".into(),
                },
                Out::Text("Deployed cleanly".into()),
            ],
            "{channel} app-approved continuation"
        );
    }
}

#[test]
fn slack_mrkdwn_converts_links_and_bold_outside_code() {
    let input = "Check **status** at [Dashboard](https://example.com/dash?a=1&b=2) & `<raw>` `**literal** [x](https://y.test)`\n\
```rust\nlet p = a ** b; // [ignore](https://z.test) <T>\n```";
    let formatted = slack::mrkdwn(input);
    assert_eq!(
        formatted,
        "Check *status* at <https://example.com/dash?a=1&amp;b=2|Dashboard> &amp; `&lt;raw&gt;` `**literal** [x](https://y.test)`\n\
```rust\nlet p = a ** b; // [ignore](https://z.test) &lt;T&gt;\n```"
    );
}

#[test]
fn slack_parts_of_a_long_reply_know_whether_they_begin_in_code() {
    let code = "call(**kwargs) # [x](https://y.test)\n";
    let text = format!(
        "**Before**\n```py\n{}```\n{}**After** [z](https://z.test)",
        code.repeat(12),
        "prose\n".repeat(20)
    );
    // Whole or cut anywhere, even inside the fence's own line, the code stays as written.
    for limit in [13, 100, 101, 137, 8000] {
        let sent = slack::mrkdwn_parts(&text, limit).concat();
        assert_eq!(
            sent.matches("(**kwargs) # [x](https://y.test)").count(),
            12,
            "{limit}"
        );
    }
    let parts = slack::mrkdwn_parts(&text, 100);
    assert!(parts.len() > 3);
    assert!(parts[0].starts_with("*Before*\n```py\n"));
    let whole = slack::mrkdwn_parts(&text, 8000).concat();
    assert!(whole.ends_with("*After* <https://z.test|z>"));
}

#[tokio::test]
async fn file_uploads_respect_429_retry_after_through_insist() {
    use std::sync::atomic::AtomicUsize;

    // Discord 429 with Retry-After -> retries in-place and succeeds within one file() call.
    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = attempts.clone();
    let base = serve(|_| {
        Router::new().fallback(move || {
            let n = seen.fetch_add(1, Ordering::SeqCst);
            async move {
                if n == 0 {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [(reqwest::header::RETRY_AFTER, "1")],
                        Json(json!({"retry_after": 1.0})),
                    )
                        .into_response()
                } else {
                    (StatusCode::OK, Json(json!({"id": "m1"}))).into_response()
                }
            }
        })
    })
    .await;
    let discord = Discord {
        base,
        token: "fixture".into(),
    };
    assert_eq!(
        discord.file("C1", "report.bin", b"payload".to_vec()).await,
        Ok(())
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 2);

    // Telegram 429 with parameters.retry_after -> retries in-place and succeeds.
    let tg_attempts = Arc::new(AtomicUsize::new(0));
    let tg_seen = tg_attempts.clone();
    let tg_base = serve(|_| {
        Router::new().fallback(move || {
            let n = tg_seen.fetch_add(1, Ordering::SeqCst);
            async move {
                if n == 0 {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({"ok": false, "parameters": {"retry_after": 1}})),
                    )
                        .into_response()
                } else {
                    (StatusCode::OK, Json(json!({"ok": true, "result": {}}))).into_response()
                }
            }
        })
    })
    .await;
    let tg = Api {
        base: tg_base,
        token: "1:t".into(),
    };
    assert_eq!(
        tg.file("42", "report.bin", b"payload".to_vec()).await,
        Ok(())
    );
    assert_eq!(tg_attempts.load(Ordering::SeqCst), 2);

    // Slack 429 on files.completeUploadExternal -> retries only completion without re-uploading bytes!
    let upload_calls = Arc::new(AtomicUsize::new(0));
    let complete_calls = Arc::new(AtomicUsize::new(0));
    let (up_c, comp_c) = (upload_calls.clone(), complete_calls.clone());
    let slack_base = serve(|base| {
        let upload_url = format!("{base}/upload-bin");
        Router::new()
            .route(
                "/files.getUploadURLExternal",
                post(move || {
                    let u = upload_url.clone();
                    async move { Json(json!({"ok": true, "upload_url": u, "file_id": "F1"})) }
                }),
            )
            .route(
                "/upload-bin",
                post(move || {
                    up_c.fetch_add(1, Ordering::SeqCst);
                    async move { "ok" }
                }),
            )
            .route(
                "/files.completeUploadExternal",
                post(move || {
                    let n = comp_c.fetch_add(1, Ordering::SeqCst);
                    async move {
                        if n == 0 {
                            (
                                StatusCode::TOO_MANY_REQUESTS,
                                [(reqwest::header::RETRY_AFTER, "1")],
                                Json(json!({"ok": false, "error": "ratelimited"})),
                            )
                                .into_response()
                        } else {
                            (StatusCode::OK, Json(json!({"ok": true}))).into_response()
                        }
                    }
                }),
            )
    })
    .await;
    let slack_client = Slack {
        base: slack_base,
        bot: "xoxb-1".into(),
        app: "xapp-1".into(),
    };
    assert_eq!(
        slack_client
            .file("D1", "large.bin", b"big-data".to_vec())
            .await,
        Ok(())
    );
    assert_eq!(
        upload_calls.load(Ordering::SeqCst),
        1,
        "must not re-upload file body"
    );
    assert_eq!(complete_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn secret_and_command_questions_prompt_in_app_and_do_not_hijack_inbound_or_approvals() {
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap(), "slack", Some("D1"), Some("1.0"));
    let calls = Calls::default();
    let base = serve(|_| recorded(&calls, |_, _| json!({"ok": true}))).await;
    let client: Client = Arc::new(Slack {
        base,
        bot: "xoxb-1".into(),
        app: "xapp-1".into(),
    });

    let action_id = "abcd1234-1111-4111-8111-111111111111";
    {
        let mut c = a.db.lock().unwrap();
        // Routine tab has a pending secret question -> pending() must emit Asked notice, NOT the secret prompt,
        // and inbound_tab() must ignore it so user messages go to main "".
        c.execute(
            "INSERT INTO bot_threads(id,bot_id) VALUES('routine-tab','b')",
            [],
        )
        .unwrap();
        bot_workbench::enqueue(&a, &mut c, "b", "routine:r:1", "check", "check", "routine")
            .unwrap();
        let r_task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id='routine:r:1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        c.execute(
            "INSERT INTO thread_tasks(task_id,thread_id) VALUES(?1,'routine-tab')",
            [&r_task],
        )
        .unwrap();
        approvals::ask(
            &a,
            &c,
            "b",
            &r_task,
            json!([{"question":"Paste your STRIPE_SECRET_KEY","options":[],"secret":"STRIPE_SECRET_KEY"}]),
        )
        .unwrap();

        // Main thread has a Slack turn with BOTH a command question AND a pending inline approval action.
        bot_workbench::enqueue(&a, &mut c, "b", "slack:1.1", "setup", "setup", "user").unwrap();
        let s_task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id='slack:1.1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        approvals::ask(
            &a,
            &c,
            "b",
            &s_task,
            json!([{"question":"Run sudo installer","options":[],"command":"sudo make install"}]),
        )
        .unwrap();
        for (question, in_app) in [
            (
                json!({"question":"Connect it","options":[],"connector":"notion"}),
                true,
            ),
            (json!({"question":"Which page?","options":[]}), false),
        ] {
            let request = json!({"body": {"questions": [question]}});
            assert_eq!(question_items_app_only(&request), in_app, "{request}");
        }

        let req = json!({
            "connector": "permission",
            "method": "TOOL",
            "path": "/Write",
            "body": {"input": {"file_path": "/tmp/ok.txt"}, "rule": ""}
        });
        c.execute(
            "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
             VALUES(?1,'b',?2,'permission',?3,'h','pending',?4)",
            params![action_id, s_task, req.to_string(), crate::time_util::now() + 3600],
        )
        .unwrap();
        event(
            &c,
            &s_task,
            "connector_action",
            json!({"action_id": action_id, "connector": "permission", "method": "TOOL", "path": "/Write"}),
        )
        .unwrap();

        let top = latest_event(&c).unwrap();
        let out = pending(&a, &c, "b", "slack", 0, top, true).unwrap();
        let texts: Vec<String> = out
            .iter()
            .filter_map(|(_, item)| match item {
                Out::Text(t) => Some(t.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec![ASKED.to_owned(), ASKED.to_owned()]);
        assert!(!texts.iter().any(|t| t.contains("STRIPE_SECRET_KEY")));
        assert!(!texts.iter().any(|t| t.contains("sudo make install")));
        assert_eq!(inbound_tab(&a, &c, "b", String::new()), "");

        c.execute(
            "UPDATE channel_links SET event_cursor=?1 WHERE id='l'",
            [top],
        )
        .unwrap();
    }

    // Because the open question on main is a `command` question (not chat-answerable),
    // a bare "allow" MUST still approve the pending permission action instead of being suppressed!
    assert!(hear(&a, "b", "l", &client, said("D1", "1.2", "允许")).await);
    {
        let c = a.db.lock().unwrap();
        let status: String = c
            .query_row(
                "SELECT status FROM connector_actions WHERE id=?1",
                [action_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(status, "executed");
    }

    // Also verify coded approval ("approve <prefix>") works even when a normal chat-answerable question IS open!
    let coded_id = "ef567890-2222-4222-8222-222222222222";
    {
        let c = a.db.lock().unwrap();
        let s_task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id='slack:1.1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        approvals::ask(
            &a,
            &c,
            "b",
            &s_task,
            json!([{"question":"Pick environment","options":["staging","prod"]}]),
        )
        .unwrap();
        let req = json!({
            "connector": "permission",
            "method": "TOOL",
            "path": "/Write",
            "body": {"input": {"file_path": "/tmp/coded.txt"}, "rule": ""}
        });
        c.execute(
            "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
             VALUES(?1,'b',?2,'permission',?3,'h','pending',?4)",
            params![coded_id, s_task, req.to_string(), crate::time_util::now() + 3600],
        )
        .unwrap();
        event(
            &c,
            &s_task,
            "connector_action",
            json!({"action_id": coded_id, "connector": "permission", "method": "TOOL", "path": "/Write"}),
        )
        .unwrap();
        let top = latest_event(&c).unwrap();
        c.execute(
            "UPDATE channel_links SET event_cursor=?1 WHERE id='l'",
            [top],
        )
        .unwrap();
    }
    assert!(hear(&a, "b", "l", &client, said("D1", "1.3", "approve ef5678")).await);
    let coded_status: String =
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT status FROM connector_actions WHERE id=?1",
                [coded_id],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(coded_status, "executed");
    wait_workers(&a).await;
}

#[test]
fn looking_for_something_to_send_reads_only_the_events_since_the_last_look() {
    let a = fixture("/tmp", "telegram", Some("7"), Some("0"));
    let c = a.db();
    let first: String = c
        .query_row(
            &format!("EXPLAIN QUERY PLAN {PENDING_SQL}"),
            params!["b", 0, 1, "telegram:%", "action:ch:telegram:%", true],
            |r| r.get(3),
        )
        .unwrap();
    assert_eq!(
        first,
        "SEARCH e USING INTEGER PRIMARY KEY (rowid>? AND rowid<?)"
    );
}

#[tokio::test]
async fn a_part_refused_while_the_chat_is_down_goes_again_alone() {
    use std::sync::atomic::AtomicUsize;
    let calls = Calls::default();
    let log = calls.clone();
    let asked = Arc::new(AtomicUsize::new(0));
    let base = serve(|_| {
        Router::new().fallback(move |body: Bytes| {
            log.lock().unwrap().push(body.len().to_string());
            let status = match asked.fetch_add(1, Ordering::SeqCst) {
                1 => StatusCode::BAD_GATEWAY,
                _ => StatusCode::OK,
            };
            async move { (status, Json(json!({}))) }
        })
    })
    .await;
    let discord = Discord {
        base,
        token: "t".into(),
    };
    assert_eq!(
        discord.text("D1", &format!("{}b", "a".repeat(2000))).await,
        Ok(())
    );
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[1], calls[2]);
    assert_ne!(calls[0], calls[1]);
}

/// Slack tells its own faults inside a 200. They pass, so the message goes again; one that never
/// gets through while others do gives way after a while, and an outage loses nothing.
#[tokio::test]
async fn a_message_the_chat_never_takes_holds_up_the_rest_only_for_a_while() {
    use std::sync::atomic::AtomicUsize;
    // How many more messages the chat is down for.
    let (calls, down) = (Calls::default(), Arc::new(AtomicUsize::new(usize::MAX)));
    let base = serve(|_| {
        let (calls, down) = (calls.clone(), down.clone());
        Router::new().fallback(move |uri: Uri, body: String| async move {
            let mut fault = down.load(Ordering::SeqCst) > 0;
            if uri.path() == "/chat.postMessage" {
                down.store(
                    down.load(Ordering::SeqCst).saturating_sub(1),
                    Ordering::SeqCst,
                );
                fault |= body.contains("unsendable");
                calls.lock().unwrap().push(body);
            }
            Json(json!({"ok": !fault, "error": "internal_error", "team_id": "T", "user_id": "U"}))
        })
    })
    .await;
    let client: Client = Arc::new(Slack {
        base,
        bot: "xoxb-1".into(),
        app: "xapp-1".into(),
    });
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap(), "slack", Some("D1"), None);
    for text in ["unsendable", "later"] {
        let mut c = a.db.lock().unwrap();
        bot_workbench::enqueue(&a, &mut c, "b", text, "q", "q", "routine").unwrap();
        let task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id=?1",
                [text],
                |r| r.get(0),
            )
            .unwrap();
        let reply = json!({"type":"item.completed","item":{"type":"agent_message","text":text}});
        event(&c, &task, "output", reply).unwrap();
        event(&c, &task, "completed", json!({})).unwrap();
    }
    let mut speaker = Speaker::default();
    let reached = |text: &str| calls.lock().unwrap().iter().any(|call| call.contains(text));
    assert!(speak_once(&a, "b", "l", &client, &mut speaker).await);
    let first = speaker.stuck.expect("the first message waits");
    // Too long ago, but the chat takes nothing at all.
    speaker.stuck = Some((first.0, first.1 - GIVE_UP));
    assert!(speak_once(&a, "b", "l", &client, &mut speaker).await);
    assert!(!reached("later"));
    // Back up right after the message was tried, or not yet for long: it is tried again before
    // anything else is said.
    for (faults, since) in [(5, first.1 - GIVE_UP), (0, first.1)] {
        down.store(faults, Ordering::SeqCst);
        calls.lock().unwrap().clear();
        speaker.stuck = Some((first.0, since));
        assert!(speak_once(&a, "b", "l", &client, &mut speaker).await);
        assert_eq!(down.load(Ordering::SeqCst), 0);
        let calls = calls.lock().unwrap();
        assert!(
            calls.iter().all(|call| call.contains("unsendable")),
            "{calls:?}"
        );
    }
    speaker.stuck = Some((first.0, first.1 - GIVE_UP));
    assert!(speak_once(&a, "b", "l", &client, &mut speaker).await);
    let calls = calls.lock().unwrap();
    let [.., notice, later] = calls.as_slice() else {
        panic!("{calls:?}");
    };
    assert!(
        !notice.contains("unsendable") && later.contains("later"),
        "{calls:?}"
    );
}
#[test]
fn a_large_upload_gets_time_for_a_slow_uplink() {
    let limit = |size| {
        let request = upload(HTTP.post("http://127.0.0.1/"), size)
            .build()
            .unwrap();
        *request.timeout().unwrap()
    };
    assert_eq!(limit(0), Duration::from_secs(120));
    assert_eq!(limit(attachments::FILE_LIMIT), Duration::from_secs(920));
}

#[tokio::test]
async fn a_file_the_chat_refuses_is_reported_there() {
    use sha2::{Digest, Sha256};
    let calls = Calls::default();
    let log = calls.clone();
    let base = serve(|_| {
        Router::new().fallback(move |body: Bytes| {
            let body = String::from_utf8_lossy(&body).into_owned();
            let status = if body.contains("too large") {
                StatusCode::PAYLOAD_TOO_LARGE
            } else {
                StatusCode::OK
            };
            log.lock().unwrap().push(body);
            async move { (status, Json(json!({}))) }
        })
    })
    .await;
    let client: Client = Arc::new(Discord {
        base,
        token: "t".into(),
    });
    let d = tempfile::tempdir().unwrap();
    let a = fixture(d.path().to_str().unwrap(), "discord", Some("D1"), None);
    let bytes = b"too large";
    a.db.lock()
        .unwrap()
        .execute(
            "INSERT INTO attachments(id,bot_id,filename,content,size_bytes,sha256,status) VALUES('f','b','file.txt',?1,?2,?3,'sent')",
            params![bytes.as_slice(), bytes.len() as i64, format!("{:x}", Sha256::digest(bytes))],
        )
        .unwrap();
    let file = Out::File {
        bot: "b".into(),
        id: "f".into(),
        name: "file.txt".into(),
    };
    assert_eq!(deliver(&a, &client, "D1", file).await, Delivery::Done);
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(
        serde_json::from_str::<Value>(&calls[1]).unwrap()["content"],
        channel_text("zh", ChannelPhrase::FileUnavailable)
    );
}

#[tokio::test]
async fn idle_speak_once_does_not_bump_db_change_token() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("idle-channel.sqlite3");
    let conn = Connection::open(&db_path).unwrap();
    init_db(&conn).unwrap();
    conn.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex',?1)",
        [dir.path().to_str().unwrap()],
    )
    .unwrap();
    let top = latest_event(&conn).unwrap();
    conn.execute(
        "INSERT INTO channel_links(bot_id,kind,id,account,name,code,chat,event_cursor)
         VALUES('b','discord','l','T/U','me','c0de1234','D1',?1)",
        [top],
    )
    .unwrap();
    let a = app(conn);
    let client: Client = Arc::new(Discord {
        base: "http://127.0.0.1:9".into(),
        token: "t".into(),
    });
    let mut speaker = Speaker::default();

    let token_before = a.read_db.db_change_token(&a.db);
    assert!(speak_once(&a, "b", "l", &client, &mut speaker).await);
    assert_eq!(a.read_db.db_change_token(&a.db), token_before);
}
