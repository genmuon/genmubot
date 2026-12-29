use super::*;
use collab::live::Replica;
use tower::ServiceExt;

fn fixture() -> (App, tempfile::TempDir) {
    let c = Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    let mut a = crate::app(c);
    let dir = tempfile::tempdir().unwrap();
    a.space = Arc::new(Hub::kept(
        dir.path().join("Genmubot"),
        dir.path().join("files"),
        dir.path().join("keep"),
    ));
    std::fs::create_dir_all(dir.path().join("Genmubot")).unwrap();
    (a, dir)
}

fn json_body(value: Value) -> Option<(&'static str, Vec<u8>)> {
    Some(("application/json", value.to_string().into_bytes()))
}

/// A query value as a URL carries it.
fn enc(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

async fn call(
    a: &App,
    method: &str,
    uri: &str,
    body: Option<(&str, Vec<u8>)>,
) -> (StatusCode, Value) {
    call_from(a, None, method, uri, body).await
}

async fn call_from(
    a: &App,
    device: Option<&str>,
    method: &str,
    uri: &str,
    body: Option<(&str, Vec<u8>)>,
) -> (StatusCode, Value) {
    let mut request = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("host", format!("localhost:{}", crate::port()))
        .header("x-csrf-token", &a.csrf);
    if let Some(device) = device {
        request = request.extension(crate::hooks::Peer(device.into()));
    }
    let body = match body {
        Some((kind, bytes)) => {
            request = request.header("content-type", kind);
            axum::body::Body::from(bytes)
        }
        None => axum::body::Body::empty(),
    };
    let router = if a.desktop {
        crate::workbench_router(a.clone(), crate::desktop_setup::routes())
    } else {
        crate::router(a.clone())
    };
    let response = router.oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn paths(listing: &Value) -> Vec<String> {
    listing["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["path"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn files_are_made_renamed_and_deleted_in_my_space() {
    let (a, dir) = fixture();
    let (status, root) = call(&a, "GET", "/api/space?path=", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(paths(&root).iter().any(|p| p == "mine") && paths(&root).iter().any(|p| p == "shared"));

    std::fs::remove_dir(dir.path().join("Genmubot")).unwrap();
    let upload = format!("/api/space/upload?folder=mine&name={}", enc("报价.pdf"));
    let (_, pdf) = call(
        &a,
        "POST",
        &upload,
        Some(("application/pdf", b"%PDF-1.4".to_vec())),
    )
    .await;
    assert_eq!(pdf["kind"], "pdf");

    #[cfg(unix)]
    {
        let elsewhere = dir.path().join("外接盘");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::rename(dir.path().join("Genmubot"), elsewhere.join("Genmubot")).unwrap();
        std::os::unix::fs::symlink(elsewhere.join("Genmubot"), dir.path().join("Genmubot"))
            .unwrap();
        let upload = format!("/api/space/upload?folder=mine&name={}", enc("又一份.pdf"));
        let body = Some(("application/pdf", b"%PDF-1.4".to_vec()));
        assert_eq!(call(&a, "POST", &upload, body).await.0, StatusCode::OK);
        let file = format!("/api/space/file?path={}", enc("mine/又一份.pdf"));
        assert_eq!(call(&a, "GET", &file, None).await.0, StatusCode::OK);
        tools::file_checksum(&a, "又一份.pdf").await.unwrap();
        std::fs::remove_file(elsewhere.join("Genmubot/又一份.pdf")).unwrap();
    }

    let new = |name: &str| json_body(json!({"folder": "mine", "kind": "page", "name": name}));
    let (_, page) = call(&a, "POST", "/api/space/new", new("周报")).await;
    assert_eq!(page["path"], "mine/周报.md");
    let (_, again) = call(&a, "POST", "/api/space/new", new("周报")).await;
    assert_eq!(again["path"], "mine/周报 2.md");
    let (status, _) = call(&a, "POST", "/api/space/new", new("../外面")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let rename = json_body(json!({"path": "mine/周报.md", "name": "月报"}));
    let (_, renamed) = call(&a, "POST", "/api/space/rename", rename).await;
    assert_eq!(renamed["path"], "mine/月报.md");
    let (_, gone) = call(
        &a,
        "POST",
        "/api/space/delete",
        json_body(json!({"path": "mine/月报.md"})),
    )
    .await;
    assert_eq!(gone, json!({"ok": true}));
    assert!(!dir.path().join("Genmubot/月报.md").exists());
    // A viewer that comes back to it is told it is gone, instead of trying again and again.
    let join = json_body(json!({"path": "mine/月报.md", "client": "a", "name": "a"}));
    let (status, joined) = call(&a, "POST", "/api/space/live/join", join).await;
    assert_eq!((status, joined), (StatusCode::OK, json!({"gone": true})));

    // Hidden files and links stay out of sight, and a link cannot be opened.
    std::fs::write(dir.path().join("Genmubot/.secret"), "x").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc", dir.path().join("Genmubot/etc")).unwrap();
    let (_, mine) = call(&a, "GET", "/api/space?path=mine", None).await;
    let mut names = paths(&mine);
    names.sort();
    assert_eq!(names, ["mine/周报 2.md", "mine/报价.pdf"]);
    #[cfg(unix)]
    {
        let (status, _) = call(&a, "GET", "/api/space/file?path=mine/etc/hosts", None).await;
        assert_ne!(status, StatusCode::OK);
    }
}

#[tokio::test]
async fn renaming_to_another_case_never_replaces_a_different_file() {
    let (a, dir) = fixture();
    let root = dir.path().join("Genmubot");
    std::fs::write(root.join("Report.md"), "大写").unwrap();
    // A disk that tells cases apart can hold both.
    let both = !root.join("report.md").exists();
    if both {
        std::fs::write(root.join("report.md"), "小写").unwrap();
    }
    let rename = json_body(json!({"path": "mine/Report.md", "name": "report"}));
    let (status, renamed) = call(&a, "POST", "/api/space/rename", rename).await;
    if both {
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            std::fs::read_to_string(root.join("report.md")).unwrap(),
            "小写"
        );
    } else {
        assert_eq!(renamed["path"], "mine/report.md");
        let names: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["report.md"]);
    }
}

#[tokio::test]
async fn a_viewer_that_missed_a_rename_is_told_where_the_page_went() {
    let (a, dir) = fixture();
    std::fs::write(dir.path().join("Genmubot/草稿.md"), "一\n").unwrap();
    let join = json_body(json!({"path": "mine/草稿.md", "client": "a", "name": "a"}));
    let (_, joined) = call(&a, "POST", "/api/space/live/join", join).await;
    let mut ra = Replica::join(&joined).unwrap();
    let rename = json_body(json!({"path": "mine/草稿.md", "name": "定稿"}));
    call(&a, "POST", "/api/space/rename", rename).await;

    // Asking at the old path says where it went; typing sent there still lands.
    let (_, news) = call(&a, "GET", &poll_uri("mine/草稿.md", "a", &ra), None).await;
    assert_eq!(ra.polled(&news).moved.as_deref(), Some("mine/定稿.md"));
    ra.set("一\n二\n").unwrap();
    let post = format!("/api/space/live?path={}&client=a", enc("mine/草稿.md"));
    let (_, reply) = call(&a, "POST", &post, json_body(ra.outgoing(None).unwrap())).await;
    assert_eq!(reply, json!({"ok": true}));
    a.space.live.flush();
    let saved = std::fs::read_to_string(dir.path().join("Genmubot/定稿.md")).unwrap();
    assert_eq!(saved, "一\n二\n");
}

#[tokio::test]
async fn a_viewer_that_was_away_longer_than_its_session_joins_where_the_page_went() {
    let (mut a, dir) = fixture();
    let mine = dir.path().join("Genmubot");
    std::fs::create_dir_all(mine.join("周报")).unwrap();
    std::fs::write(mine.join("周报/草稿.md"), "一\n").unwrap();
    let join = |path: &str, last: &Value| {
        json_body(json!({"path": path, "client": "a", "name": "a", "at": last["at"]}))
    };
    let rename = |path: &str, name: &str| json_body(json!({"path": path, "name": name}));
    let ok = |answer: (StatusCode, Value)| assert_eq!(answer.0, StatusCode::OK, "{}", answer.1);
    let old = "mine/周报/草稿.md";
    let (_, first) = call(&a, "POST", "/api/space/live/join", join(old, &Value::Null)).await;
    let mut ra = Replica::join(&first).unwrap();
    ra.set("一\n二\n").unwrap();
    live::end_now(&a.space.live.get(old).unwrap());

    // Renamed, then its folder, by when nobody has it open; another page takes its old place, and
    // the server starts again.
    ok(call(&a, "POST", "/api/space/rename", rename(old, "定稿")).await);
    ok(call(&a, "POST", "/api/space/rename", rename("mine/周报", "归档")).await);
    std::fs::create_dir_all(mine.join("周报")).unwrap();
    std::fs::write(mine.join("周报/草稿.md"), "别的\n").unwrap();
    a.space = Arc::new(Hub::kept(
        mine.clone(),
        dir.path().join("files"),
        dir.path().join("keep"),
    ));

    let (_, again) = call(&a, "POST", "/api/space/live/join", join(old, &first)).await;
    assert_eq!(again["at"]["path"], "mine/归档/定稿.md");
    ra.rejoin(&again).unwrap();
    let post = format!("/api/space/live?path={}&client=a", enc("mine/归档/定稿.md"));
    let (_, reply) = call(&a, "POST", &post, json_body(ra.outgoing(None).unwrap())).await;
    assert_eq!(reply, json!({"ok": true}));
    a.space.live.flush();
    let said = |path: &str| std::fs::read_to_string(mine.join(path)).unwrap();
    assert_eq!(said("归档/定稿.md"), "一\n二\n");
    assert_eq!(said("周报/草稿.md"), "别的\n");

    // Someone opening the old path means what is there now.
    let (_, other) = call(&a, "POST", "/api/space/live/join", join(old, &Value::Null)).await;
    assert_eq!(Replica::join(&other).unwrap().text(), "别的\n");
    // Another page gave its place up before this one came to it: the last join counts.
    ok(call(&a, "POST", "/api/space/rename", rename(old, "旧稿")).await);
    ok(call(
        &a,
        "POST",
        "/api/space/move",
        json_body(json!({"path": "mine/归档/定稿.md", "to": "mine/周报"})),
    )
    .await);
    ok(call(
        &a,
        "POST",
        "/api/space/rename",
        rename("mine/周报/定稿.md", "草稿"),
    )
    .await);
    live::end_now(&a.space.live.get(old).unwrap());
    let (_, back) = call(&a, "POST", "/api/space/live/join", join(old, &again)).await;
    assert_eq!(back["at"]["path"], old);
    assert_eq!(Replica::join(&back).unwrap().text(), "一\n二\n");
    // After a reset of the move history the name alone cannot identify this page.
    let far = json!({"at": {"path": old, "moves": 99}});
    let (_, back) = call(&a, "POST", "/api/space/live/join", join(old, &far)).await;
    assert_eq!(back, json!({"gone": true}));
}

#[tokio::test]
async fn a_draft_after_restart_never_joins_a_replacement_page() {
    for deleted in ["mine/work/p.md", "mine/work"] {
        let (mut a, dir) = fixture();
        let mine = dir.path().join("Genmubot");
        let create = || {
            std::fs::create_dir_all(mine.join("work")).unwrap();
            std::fs::write(mine.join("work/p.md"), "").unwrap();
        };
        create();
        let join =
            |at: &Value| json_body(json!({"path": "mine/work/p.md", "client": "a", "at": at}));
        let uri = "/api/space/live/join";
        let (_, first) = call(&a, "POST", uri, join(&Value::Null)).await;
        let mut replica = Replica::join(&first).unwrap();
        replica.set("offline").unwrap();
        let kept = replica.keep(None).unwrap();
        let request: live::Join = serde_json::from_value(json!({
            "path": "mine/work/p.md", "client": "a", "at": first["at"]
        }))
        .unwrap();
        let path = a.space.live.path_for(&request).unwrap();
        live::end_now(&a.space.live.get(&path).unwrap());

        let body = json_body(json!({"path": deleted}));
        let (status, answer) = call(&a, "POST", "/api/space/delete", body).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        create();
        a.space = Arc::new(Hub::kept(
            mine.clone(),
            dir.path().join("files"),
            dir.path().join("keep"),
        ));

        let draft = Replica::restore(&kept).unwrap();
        let (_, fresh) = call(&a, "POST", uri, join(&Value::Null)).await;
        assert_eq!(Replica::join(&fresh).unwrap().text(), "");
        // The lookup may have completed before deletion, but opened the replacement afterwards.
        let replacement = a.space.live.get(&path).unwrap();
        let viewer = live::Viewer::new(None, "a", "").unwrap();
        assert_eq!(
            joined(Ok(replacement), &viewer, &request).unwrap().0,
            json!({"gone": true})
        );
        let answer = call(&a, "POST", uri, join(&draft.at)).await;
        assert_eq!(answer, (StatusCode::OK, json!({"gone": true})));
        assert_eq!(draft.text(), "offline");
    }
}

#[tokio::test]
async fn a_delete_that_cannot_record_the_lost_path_keeps_the_page_and_its_session() {
    let (a, dir) = fixture();
    let file = dir.path().join("Genmubot/p.md");
    std::fs::write(&file, "draft").unwrap();
    let join = |at: &Value| json_body(json!({"path": "mine/p.md", "client": "a", "at": at}));
    let uri = "/api/space/live/join";
    let (_, first) = call(&a, "POST", uri, join(&Value::Null)).await;
    assert!(first["generation"].is_string());

    std::fs::create_dir_all(dir.path().join("keep/moves.json")).unwrap();
    let body = json_body(json!({"path": "mine/p.md"}));
    let (status, _) = call(&a, "POST", "/api/space/delete", body).await;
    assert!(!status.is_success());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "draft");
    let (_, again) = call(&a, "POST", uri, join(&first["at"])).await;
    assert_eq!(again["generation"], first["generation"]);
    assert_eq!(again["at"], first["at"]);
}

#[tokio::test]
async fn what_was_typed_just_before_a_delete_comes_back_with_it() {
    let (a, dir) = fixture();
    std::fs::write(dir.path().join("Genmubot/草稿.md"), "一\n").unwrap();
    let join = json_body(json!({"path": "mine/草稿.md", "client": "a", "name": "a"}));
    let (_, joined) = call(&a, "POST", "/api/space/live/join", join).await;
    let mut ra = Replica::join(&joined).unwrap();
    ra.set("一\n二\n").unwrap();
    let post = format!("/api/space/live?path={}&client=a", enc("mine/草稿.md"));
    call(&a, "POST", &post, json_body(ra.outgoing(None).unwrap())).await;
    let gone = json_body(json!({"path": "mine/草稿.md"}));
    call(&a, "POST", "/api/space/delete", gone).await;
    let (_, trash) = call(&a, "GET", "/api/space/trash", None).await;
    let back = json_body(json!({"id": trash["items"][0]["id"]}));
    call(&a, "POST", "/api/space/trash/restore", back).await;
    let saved = std::fs::read_to_string(dir.path().join("Genmubot/草稿.md")).unwrap();
    assert_eq!(saved, "一\n二\n");
}

#[tokio::test]
async fn a_skill_moved_into_mine_while_open_takes_the_larger_limit() {
    let (a, dir) = fixture();
    let project = dir.path().join("bot");
    std::fs::create_dir_all(project.join("skills")).unwrap();
    std::fs::write(project.join("skills/长.md"), "一\n").unwrap();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex',?1)",
            [project.to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b',?1)",
            [project.to_str().unwrap()],
        )
        .unwrap();
    }
    let join = json_body(json!({"path": "bots/b/skills/长.md", "client": "a", "name": "a"}));
    let (_, joined) = call(&a, "POST", "/api/space/live/join", join).await;
    let mut ra = Replica::join(&joined).unwrap();
    let moved = json_body(json!({"path": "bots/b/skills/长.md", "to": "mine"}));
    assert_eq!(
        call(&a, "POST", "/api/space/move", moved).await.0,
        StatusCode::OK
    );
    let long = "长".repeat(30_000);
    ra.set(&long).unwrap();
    let post = format!("/api/space/live?path={}&client=a", enc("mine/长.md"));
    call(&a, "POST", &post, json_body(ra.outgoing(None).unwrap())).await;
    a.space.live.flush();
    let saved = std::fs::read_to_string(dir.path().join("Genmubot/长.md")).unwrap();
    assert_eq!(saved, long);
}

#[tokio::test]
async fn opening_a_company_file_never_writes_it_back() {
    let (a, dir) = fixture();
    let file = dir.path().join("files/销售/客户.table");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let empty = collab::text(&collab::doc(), Kind::Table);
    std::fs::write(&file, &empty).unwrap();
    let join = json_body(json!({"path": "files/销售/客户.table", "client": "a", "name": "a"}));
    let (_, joined) = call(&a, "POST", "/api/space/live/join", join).await;
    assert_eq!(joined["writable"], false);

    // Someone breaks the file halfway through changing it: the open copy doesn't put it back.
    std::fs::write(&file, "{ 写到一半").unwrap();
    let session = a.space.live.get("files/销售/客户.table").unwrap();
    live::tick_now(&session);
    a.space.live.flush();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ 写到一半");
}

fn poll_uri(path: &str, client: &str, replica: &Replica) -> String {
    let [generation, after] = replica.poll_query();
    format!(
        "/api/space/live/poll?path={}&client={client}&name={client}&generation={}&after={}",
        enc(path),
        generation.1,
        after.1
    )
}

#[tokio::test]
async fn two_people_typing_at_once_see_each_other_and_the_file_is_saved() {
    let (a, dir) = fixture();
    let file = dir.path().join("Genmubot/笔记.md");
    std::fs::write(&file, "你好\n").unwrap();
    let join =
        |client: &str| json_body(json!({"path": "mine/笔记.md", "client": client, "name": client}));
    let (_, first) = call(&a, "POST", "/api/space/live/join", join("a")).await;
    let (_, second) = call(&a, "POST", "/api/space/live/join", join("b")).await;
    assert_eq!(second["peers"][0]["client"], "a");
    let (mut ra, mut rb) = (
        Replica::join(&first).unwrap(),
        Replica::join(&second).unwrap(),
    );

    ra.set("你好，世界\n").unwrap();
    let caret = ra.caret("你好".len(), "你好".len());
    let body = ra.outgoing(Some(caret)).unwrap();
    let post = format!("/api/space/live?path={}&client=a", enc("mine/笔记.md"));
    let (_, reply) = call(&a, "POST", &post, json_body(body)).await;
    assert_eq!(reply, json!({"ok": true}));
    ra.posted();

    // A paste just under the page limit goes through in one change.
    ra.set(&("你好，世界\n".to_owned() + &"字".repeat(600_000)))
        .unwrap();
    let (_, reply) = call(&a, "POST", &post, json_body(ra.outgoing(None).unwrap())).await;
    assert_eq!(reply, json!({"ok": true}));
    ra.posted();
    ra.set("你好，世界\n").unwrap();
    let (_, reply) = call(&a, "POST", &post, json_body(ra.outgoing(None).unwrap())).await;
    assert_eq!(reply, json!({"ok": true}));
    ra.posted();

    let (_, news) = call(&a, "GET", &poll_uri("mine/笔记.md", "b", &rb), None).await;
    let news = rb.polled(&news);
    assert!(news.changed && news.peers);
    assert_eq!(rb.text(), "你好，世界\n");
    assert_eq!(
        rb.place(&rb.peers["a"].cursor),
        Some(("你好".len(), "你好".len()))
    );

    a.space.live.flush();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "你好，世界\n");

    // Someone who joined another time of the server starts again.
    let stale = format!(
        "/api/space/live/poll?path={}&client=b&generation=old&after=0",
        enc("mine/笔记.md")
    );
    assert_eq!(
        call(&a, "GET", &stale, None).await.1,
        json!({"reset": true})
    );
    // Leaving while its own poll still waits: that poll must not bring it back.
    let waiting = {
        let (a, uri) = (a.clone(), poll_uri("mine/笔记.md", "b", &rb));
        tokio::spawn(async move { call(&a, "GET", &uri, None).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let (_, left) = call(
        &a,
        "POST",
        "/api/space/live/leave",
        json_body(json!({"path": "mine/笔记.md", "client": "b"})),
    )
    .await;
    assert_eq!(left, json!({"ok": true}));
    waiting.await.unwrap();
    let (_, news) = call(&a, "GET", &poll_uri("mine/笔记.md", "a", &ra), None).await;
    assert_eq!(
        news["lines"].as_array().unwrap().last().unwrap(),
        &json!({"left": "b"})
    );
}

#[tokio::test]
async fn a_file_changed_underneath_merges_with_typing_not_yet_saved() {
    let (a, dir) = fixture();
    let file = dir.path().join("Genmubot/清单.md");
    std::fs::write(&file, "一\n二\n三\n").unwrap();
    let join = json_body(json!({"path": "mine/清单.md", "client": "a", "name": "a"}));
    let (_, joined) = call(&a, "POST", "/api/space/live/join", join).await;
    let mut ra = Replica::join(&joined).unwrap();
    ra.set("一\n二\n三\n四\n").unwrap();
    let post = format!("/api/space/live?path={}&client=a", enc("mine/清单.md"));
    call(&a, "POST", &post, json_body(ra.outgoing(None).unwrap())).await;
    ra.posted();

    // Another program puts a line on top before the typing is saved.
    std::fs::write(&file, "零\n一\n二\n三\n").unwrap();
    let session = a.space.live.get("mine/清单.md").unwrap();
    live::tick_now(&session);
    let (_, news) = call(&a, "GET", &poll_uri("mine/清单.md", "a", &ra), None).await;
    assert!(ra.polled(&news).changed);
    assert_eq!(ra.text(), "零\n一\n二\n三\n四\n");
    a.space.live.flush();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "零\n一\n二\n三\n四\n"
    );

    // Changed here and in the file again between two looks, just as the server stops.
    ra.set("零\n一\n二\n三\n四！\n").unwrap();
    call(&a, "POST", &post, json_body(ra.outgoing(None).unwrap())).await;
    std::fs::write(&file, "零！\n一\n二\n三\n四\n").unwrap();
    a.space.live.flush();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "零！\n一\n二\n三\n四！\n"
    );
}

#[tokio::test]
async fn bots_write_pages_and_tables_by_name() {
    let (a, dir) = fixture();
    tools::write(&a, "周报/第47周.md", "# 第 47 周\n", None, "Bot").unwrap();
    let file = dir.path().join("Genmubot/周报/第47周.md");
    assert_eq!(std::fs::read_to_string(file).unwrap(), "# 第 47 周\n");
    assert_eq!(
        tools::read(&a, "周报/第47周.md").unwrap()["text"],
        "# 第 47 周\n"
    );
    assert_eq!(tools::list(&a, "").unwrap()["items"][0]["path"], "周报");

    let made = tools::table_edit(
        &a,
        json!({"path": "客户.table",
               "fields": [{"name": "名称"}, {"name": "状态", "type": "select", "options": ["待办", "完成"]}, {"name": "id"}],
               "add": [{"名称": "甲", "状态": "待办", "id": "编号 1"}]}),
        "Bot",
    )
    .unwrap();
    let id = made["added"][0].as_str().unwrap();
    tools::table_edit(
        &a,
        json!({"path": "客户.table", "update": [{"id": id, "values": {"状态": "完成"}}]}),
        "Bot",
    )
    .unwrap();
    let table = tools::read(&a, "客户.table").unwrap();
    assert_eq!(table["rows"][0]["cells"]["名称"], "甲");
    assert_eq!(table["rows"][0]["cells"]["状态"], "完成");
    // A field named id stays a cell; the row keeps its own id.
    assert_eq!(table["rows"][0]["id"], id);
    assert_eq!(table["rows"][0]["cells"]["id"], "编号 1");

    assert!(tools::table_edit(
        &a,
        json!({"path": "客户.table", "add": [{"没有": "x"}]}),
        "Bot"
    )
    .is_err());
    // What can't go in is refused, not dropped while the save is reported.
    let wide: Vec<Value> = (0..100)
        .map(|i| json!({"name": format!("列{i}")}))
        .collect();
    assert!(tools::table_edit(&a, json!({"path": "客户.table", "fields": wide}), "Bot").is_err());
    tools::table_edit(
        &a,
        json!({"path": "客户.table", "fields": [{"name": "金额", "type": "number"}]}),
        "Bot",
    )
    .unwrap();
    let wrong =
        json!({"path": "客户.table", "update": [{"id": id, "values": {"金额": "大概三百"}}]});
    assert!(tools::table_edit(&a, wrong, "Bot").is_err());
    // People, files and links to another table's rows.
    tools::table_edit(
        &a,
        json!({"path": "客户.table",
               "fields": [{"name": "负责人", "type": "person"}, {"name": "合同", "type": "file"},
                          {"name": "订单", "type": "link", "options": ["订单.table"]}],
               "update": [{"id": id, "values": {"负责人": ["小林"], "合同": ["合同.pdf"], "订单": ["r1"]}}]}),
        "Bot",
    )
    .unwrap();
    let table = tools::read(&a, "客户.table").unwrap();
    assert_eq!(table["rows"][0]["cells"]["负责人"], json!(["小林"]));
    assert_eq!(table["rows"][0]["cells"]["订单"], json!(["r1"]));
    assert_eq!(table["fields"][6]["options"], json!(["订单.table"]));
    // A refused change leaves no blank table behind.
    let wrong = json!({"path": "新表.table", "add": [{"没有": "x"}]});
    assert!(tools::table_edit(&a, wrong, "Bot").is_err());
    assert!(!dir.path().join("Genmubot/新表.table").exists());
    assert!(tools::write(&a, "../外面.md", "x", None, "Bot").is_err());
    assert!(tools::write(&a, "清单.table", "x", None, "Bot").is_err());
}

#[tokio::test]
async fn a_bot_writing_back_keeps_what_was_typed_after_it_read() {
    let (a, dir) = fixture();
    let file = dir.path().join("Genmubot/周报.md");
    std::fs::write(&file, "一\n二\n").unwrap();
    let join = json_body(json!({"path": "mine/周报.md", "client": "a", "name": "a"}));
    let (_, joined) = call(&a, "POST", "/api/space/live/join", join).await;
    let mut ra = Replica::join(&joined).unwrap();
    let read = tools::read(&a, "周报.md").unwrap()["text"].clone();
    // Someone adds a line while the Bot thinks.
    ra.set("一\n二\n三\n").unwrap();
    let post = format!("/api/space/live?path={}&client=a", enc("mine/周报.md"));
    call(&a, "POST", &post, json_body(ra.outgoing(None).unwrap())).await;
    ra.posted();
    tools::write(&a, "周报.md", "一\n二！\n", read.as_str(), "Bot").unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "一\n二！\n三\n");
    // Whoever has it open sees the Bot where it wrote.
    let (_, news) = call(&a, "GET", &poll_uri("mine/周报.md", "a", &ra), None).await;
    assert!(ra.polled(&news).peers);
    let bot = &ra.peers["bot:Bot"];
    assert_eq!(bot.name, "Bot");
    let (from, to) = ra.place(&bot.cursor).unwrap();
    assert_eq!(&ra.text()[from..to], "！");
}

#[cfg(unix)]
#[tokio::test]
async fn a_save_that_failed_is_tried_again_before_the_server_stops() {
    use std::os::unix::fs::PermissionsExt;
    let (a, dir) = fixture();
    let folder = dir.path().join("Genmubot/草稿");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("信.md");
    std::fs::write(&file, "一\n").unwrap();
    let join = json_body(json!({"path": "mine/草稿/信.md", "client": "a", "name": "a"}));
    let (_, joined) = call(&a, "POST", "/api/space/live/join", join).await;
    let mut ra = Replica::join(&joined).unwrap();
    ra.set("一\n二\n").unwrap();
    let post = format!("/api/space/live?path={}&client=a", enc("mine/草稿/信.md"));
    call(&a, "POST", &post, json_body(ra.outgoing(None).unwrap())).await;
    // The folder can't be written for a moment.
    let mode = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode));
    mode(0o500).unwrap();
    a.space.live.flush();
    mode(0o700).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "一\n");
    a.space.live.flush();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "一\n二\n");
}

#[tokio::test]
async fn every_poll_says_why_saving_fails_until_a_save_goes_through() {
    async fn told(a: &App, client: &str, replica: &mut Replica) -> Option<String> {
        let (_, news) = call(a, "GET", &poll_uri("shared", client, replica), None).await;
        replica.polled(&news).error
    }
    let (a, _dir) = fixture();
    let join =
        |client: &str| json_body(json!({"path": "shared", "client": client, "name": client}));
    let (_, joined) = call(&a, "POST", "/api/space/live/join", join("a")).await;
    let mut ra = Replica::join(&joined).unwrap();
    let post = "/api/space/live?path=shared&client=a";
    let long = Some("太长了，最多 8 KB".to_owned());
    ra.set(&"长".repeat(3000)).unwrap();
    call(&a, "POST", post, json_body(ra.outgoing(None).unwrap())).await;
    ra.posted();
    a.space.live.flush();
    assert_eq!(told(&a, "a", &mut ra).await, long);
    // A caret says nothing about saving, one's own or another viewer's.
    let caret = ra.caret(0, 0);
    call(
        &a,
        "POST",
        post,
        json_body(ra.outgoing(Some(caret)).unwrap()),
    )
    .await;
    assert_eq!(told(&a, "a", &mut ra).await, long);
    let (_, joined) = call(&a, "POST", "/api/space/live/join", join("b")).await;
    let mut rb = Replica::join(&joined).unwrap();
    assert_eq!(told(&a, "a", &mut ra).await, long);
    // Tried again with nothing changed, which tells who came later too.
    a.space.live.flush();
    assert_eq!(told(&a, "a", &mut ra).await, long);
    assert_eq!(told(&a, "b", &mut rb).await, long);
    // Shorter, but not saved yet.
    ra.set("短").unwrap();
    call(&a, "POST", post, json_body(ra.outgoing(None).unwrap())).await;
    ra.posted();
    assert_eq!(told(&a, "b", &mut rb).await, long);
    a.space.live.flush();
    assert_eq!(told(&a, "a", &mut ra).await, None);
    assert_eq!(told(&a, "b", &mut rb).await, None);
}

#[tokio::test]
async fn a_deleted_page_stays_deleted() {
    let (a, dir) = fixture();
    tools::write(&a, "便签.md", "一\n", None, "Bot").unwrap();
    let session = a.space.live.get("mine/便签.md").unwrap();
    let gone = json_body(json!({"path": "mine/便签.md"}));
    call(&a, "POST", "/api/space/delete", gone).await;
    // A Bot still holding the page writes to it as it goes.
    assert!(session
        .local("测试", |doc| collab::set(doc, Kind::Page, "二\n"))
        .is_err());
    assert!(!dir.path().join("Genmubot/便签.md").exists());
}

#[tokio::test]
async fn a_change_arriving_as_a_session_ends_goes_to_the_next_one() {
    let (a, dir) = fixture();
    let file = dir.path().join("Genmubot/日记.md");
    std::fs::write(&file, "一\n").unwrap();
    let join = || json_body(json!({"path": "mine/日记.md", "client": "a", "name": "a"}));
    let (_, joined) = call(&a, "POST", "/api/space/live/join", join()).await;
    let mut ra = Replica::join(&joined).unwrap();
    let ending = a.space.live.get("mine/日记.md").unwrap();
    live::end_now(&ending);
    ra.set("一\n二\n").unwrap();
    let post = format!("/api/space/live?path={}&client=a", enc("mine/日记.md"));
    let (_, reply) = call(&a, "POST", &post, json_body(ra.outgoing(None).unwrap())).await;
    assert_eq!(reply, json!({"reset": true}));
    ra.unposted();
    let (_, joined) = call(&a, "POST", "/api/space/live/join", join()).await;
    ra.rejoin(&joined).unwrap();
    let (_, reply) = call(&a, "POST", &post, json_body(ra.outgoing(None).unwrap())).await;
    assert_eq!(reply, json!({"ok": true}));
    a.space.live.flush();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "一\n二\n");
}

#[cfg(unix)]
#[tokio::test]
async fn a_folder_swapped_for_a_link_after_opening_is_not_written_through() {
    let (a, dir) = fixture();
    let folder = dir.path().join("Genmubot/笔记");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a.md"), "一\n").unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("a.md"), "别人的\n").unwrap();
    let body = json_body(json!({"path": "mine/笔记/a.md", "client": "a", "name": "a"}));
    let (_, joined) = call(&a, "POST", "/api/space/live/join", body).await;
    let mut ra = Replica::join(&joined).unwrap();
    std::fs::rename(&folder, dir.path().join("moved")).unwrap();
    std::os::unix::fs::symlink(&outside, &folder).unwrap();
    ra.set("一\n二\n").unwrap();
    let post = format!("/api/space/live?path={}&client=a", enc("mine/笔记/a.md"));
    call(&a, "POST", &post, json_body(ra.outgoing(None).unwrap())).await;
    a.space.live.flush();
    assert_eq!(
        std::fs::read_to_string(outside.join("a.md")).unwrap(),
        "别人的\n"
    );
}

#[tokio::test]
async fn deleted_things_wait_in_the_trash_and_come_back() {
    let (a, dir) = fixture();
    tools::write(&a, "周报/一.md", "一\n", None, "Bot").unwrap();
    let gone = json_body(json!({"path": "mine/周报"}));
    assert_eq!(
        call(&a, "POST", "/api/space/delete", gone).await.0,
        StatusCode::OK
    );
    assert!(!dir.path().join("Genmubot/周报").exists());
    let (_, trash) = call(&a, "GET", "/api/space/trash", None).await;
    assert_eq!(trash["items"][0]["path"], "mine/周报");
    assert_eq!(trash["items"][0]["kind"], "folder");
    let id = trash["items"][0]["id"].as_str().unwrap().to_owned();
    // Something new took its name meanwhile: it comes back beside it.
    std::fs::create_dir(dir.path().join("Genmubot/周报")).unwrap();
    let (status, back) = call(
        &a,
        "POST",
        "/api/space/trash/restore",
        json_body(json!({"id": id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{back}");
    assert_ne!(back["path"], "mine/周报");
    let back_file = dir
        .path()
        .join("Genmubot")
        .join(back["name"].as_str().unwrap())
        .join("一.md");
    assert_eq!(std::fs::read_to_string(back_file).unwrap(), "一\n");
    let (_, trash) = call(&a, "GET", "/api/space/trash", None).await;
    assert_eq!(trash["items"], json!([]));
    let versions = |path: String| {
        let a = a.clone();
        async move {
            let uri = format!("/api/space/history?path={}", enc(&path));
            call(&a, "GET", &uri, None).await.1["versions"]
                .as_array()
                .map_or(0, Vec::len)
        }
    };
    let back_path = back["path"].as_str().unwrap().to_owned();
    assert_eq!(versions(format!("{back_path}/一.md")).await, 1);
    tools::write(&a, "周报/一.md", "新的\n", None, "Bot").unwrap();
    assert_eq!(
        versions("mine/周报/一.md".into()).await,
        1,
        "a history of its own"
    );

    // Restored into a folder deleted since: refused, so the folder comes back whole.
    tools::write(&a, "草稿/一.md", "一\n", None, "Bot").unwrap();
    // A folder in it that may not be written to goes for good too, below.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let locked = dir.path().join("Genmubot/草稿/锁着");
        std::fs::create_dir(&locked).unwrap();
        std::fs::write(locked.join("二.md"), "二").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    }
    for path in ["mine/草稿/一.md", "mine/草稿"] {
        call(
            &a,
            "POST",
            "/api/space/delete",
            json_body(json!({"path": path})),
        )
        .await;
    }
    let (_, trash) = call(&a, "GET", "/api/space/trash", None).await;
    let child = trash["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["path"] == "mine/草稿/一.md")
        .unwrap()["id"]
        .clone();
    let restored = json_body(json!({"id": child}));
    let (status, said) = call(&a, "POST", "/api/space/trash/restore", restored).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{said}");
    assert!(!dir.path().join("Genmubot/草稿").exists());
    for item in trash["items"].as_array().unwrap() {
        let purged = json_body(json!({"id": item["id"]}));
        let (status, said) = call(&a, "POST", "/api/space/trash/purge", purged).await;
        assert_eq!(status, StatusCode::OK, "{said}");
    }
    let kept = dir.path().join("keep/trash");
    assert!(std::fs::read_dir(&kept).unwrap().next().is_none());

    let gone = json_body(json!({"path": back["path"]}));
    call(&a, "POST", "/api/space/delete", gone).await;
    let (_, trash) = call(&a, "GET", "/api/space/trash", None).await;
    let id = trash["items"][0]["id"].as_str().unwrap().to_owned();
    let purge = || json_body(json!({"id": id}));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let entry = kept.join(&id);
        let mode =
            |mode| std::fs::set_permissions(&entry, std::fs::Permissions::from_mode(mode)).unwrap();
        mode(0o555);
        // Permissions do not stop a privileged process.
        if std::fs::create_dir(entry.join("probe")).is_err() {
            let (status, said) = call(&a, "POST", "/api/space/trash/purge", purge()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{said}");
            assert!(entry.join("meta.json").exists());
        }
        mode(0o755);
        std::fs::create_dir_all(entry.join("item").join(back["name"].as_str().unwrap())).unwrap();
    }
    let (status, said) = call(&a, "POST", "/api/space/trash/purge", purge()).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let (_, trash) = call(&a, "GET", "/api/space/trash", None).await;
    assert_eq!(trash["items"], json!([]));
    assert!(std::fs::read_dir(&kept).unwrap().next().is_none());
}

#[tokio::test]
async fn one_change_is_taken_back_and_later_ones_stay_and_each_line_says_who_wrote_it() {
    let (a, dir) = fixture();
    let file = dir.path().join("Genmubot/计划.md");
    std::fs::write(&file, "一\n二\n").unwrap();
    tools::write(&a, "计划.md", "一\n二\nBot 加的\n", None, "小助手").unwrap();
    tools::write(&a, "计划.md", "零\n一\n二\nBot 加的\n", None, "小李").unwrap();
    let uri = format!("/api/space/history?path={}", enc("mine/计划.md"));
    let (_, history) = call(&a, "GET", &uri, None).await;
    let versions = history["versions"].as_array().unwrap();
    assert_eq!(versions[1]["who"], json!(["小助手"]), "{history}");
    let (bot, first) = (versions[1]["id"].clone(), versions[2]["id"].clone());
    let uri = format!(
        "/api/space/history/version?path={}&id={}",
        enc("mine/计划.md"),
        versions[0]["id"].as_str().unwrap()
    );
    assert_eq!(
        call(&a, "GET", &uri, None).await.1["owners"],
        json!(["小李", "", "", "小助手"])
    );

    let undo = json_body(json!({"path": "mine/计划.md", "id": bot, "name": "阿明", "undo": true}));
    let (status, answer) = call(&a, "POST", "/api/space/history/restore", undo).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    a.space.live.flush();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "零\n一\n二\n");
    // The first version has nothing before it to go back to.
    let undo =
        json_body(json!({"path": "mine/计划.md", "id": first, "name": "阿明", "undo": true}));
    let (status, _) = call(&a, "POST", "/api/space/history/restore", undo).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_bots_change_keeps_what_was_there_and_can_be_undone() {
    let (a, dir) = fixture();
    let file = dir.path().join("Genmubot/计划.md");
    std::fs::write(&file, "人写的\n").unwrap();
    tools::write(&a, "计划.md", "Bot 写的\n", None, "小助手").unwrap();
    let uri = format!("/api/space/history?path={}", enc("mine/计划.md"));
    let (_, history) = call(&a, "GET", &uri, None).await;
    let versions = history["versions"].as_array().unwrap();
    assert_eq!(versions.len(), 2, "{history}");
    assert_eq!(versions[0]["who"], json!(["小助手"]));
    let old = versions[1]["id"].as_str().unwrap().to_owned();
    let uri = format!(
        "/api/space/history/version?path={}&id={old}",
        enc("mine/计划.md")
    );
    assert_eq!(call(&a, "GET", &uri, None).await.1["text"], "人写的\n");

    let back = json_body(json!({"path": "mine/计划.md", "id": old, "name": "阿明"}));
    let (status, answer) = call(&a, "POST", "/api/space/history/restore", back).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    a.space.live.flush();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "人写的\n");
    let uri = format!("/api/space/history?path={}", enc("mine/计划.md"));
    let (_, history) = call(&a, "GET", &uri, None).await;
    assert_eq!(history["versions"][0]["who"], json!(["阿明"]));

    // Its versions go where it goes.
    let moved = json_body(json!({"path": "mine/计划.md", "to": "mine/归档"}));
    let (status, item) = call(&a, "POST", "/api/space/move", moved).await;
    assert_eq!(
        (status, item["path"].clone()),
        (StatusCode::OK, json!("mine/归档/计划.md"))
    );
    assert!(dir.path().join("Genmubot/归档/计划.md").exists());
    let uri = format!("/api/space/history?path={}", enc("mine/归档/计划.md"));
    assert_eq!(
        call(&a, "GET", &uri, None).await.1["versions"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let inside = json_body(json!({"path": "mine/归档", "to": "mine"}));
    assert_eq!(
        call(&a, "POST", "/api/space/move", inside).await.0,
        StatusCode::OK
    );
    // Nothing moves where what is inside would be deeper than a path may go.
    let deep: Vec<String> = (0..29).map(|i| i.to_string()).collect();
    let bottom = dir.path().join("Genmubot/深").join(deep.join("/"));
    std::fs::create_dir_all(&bottom).unwrap();
    std::fs::write(bottom.join("底.md"), "底\n").unwrap();
    let deeper = json_body(json!({"path": "mine/深", "to": "mine/外"}));
    assert_eq!(
        call(&a, "POST", "/api/space/move", deeper).await.0,
        StatusCode::BAD_REQUEST
    );
    assert!(bottom.join("底.md").exists());
    let into_itself = json_body(json!({"path": "mine/归档", "to": "mine/归档/里面"}));
    assert_eq!(
        call(&a, "POST", "/api/space/move", into_itself).await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn a_lost_poll_or_unconfirmed_leave_does_not_mark_unread_edits_seen() {
    let (mut a, _dir) = fixture();
    a.desktop_primary = Some(crate::desktop_setup::LocalPrimary {
        owner: "fixture".into(),
        id: Uuid::new_v4(),
    });
    let path = "mine/计划.md";
    let join = || json_body(json!({"path": path, "client": "gone", "name": "电脑"}));
    tools::write(&a, "计划.md", "已收到", None, "小助手").unwrap();
    let (_, opened) = call(&a, "POST", "/api/space/live/join", join()).await;
    let replica = Replica::join(&opened).unwrap();
    tools::write(&a, "计划.md", "断线期间的改动", None, "另一个人").unwrap();
    // The poll confirms only the join cursor. Its response never reaches this replica.
    let (_, lost) = call(&a, "GET", &poll_uri(path, "gone", &replica), None).await;
    assert!(lost["seq"].as_u64() > opened["seq"].as_u64());
    let session = a.space.live.get(path).unwrap();
    live::expire_now(&session);

    let (_, reopened) = call(&a, "POST", "/api/space/live/join", join()).await;
    assert_eq!(
        reopened["changed"]["who"],
        json!(["另一个人"]),
        "{reopened}"
    );
    let then = reopened["changed"]["then"].as_str().unwrap();
    let uri = format!("/api/space/history/version?path={}&id={then}", enc(path));
    assert_eq!(call(&a, "GET", &uri, None).await.1["text"], "已收到");
    // Legacy leave, before any poll confirms the rejoin. Even an old-generation
    // cursor with the current sequence from a previous session cannot clear it.
    call(&a, "POST", "/api/space/live/leave", join()).await;
    let (_, reopened) = call(&a, "POST", "/api/space/live/join", join()).await;
    assert_eq!(reopened["changed"]["then"], then);
    let leave = json_body(json!({"path": path, "client": "gone",
        "generation": "old-generation", "after": reopened["seq"]}));
    call(&a, "POST", "/api/space/live/leave", leave).await;
    let (_, reopened) = call(&a, "POST", "/api/space/live/join", join()).await;
    assert_eq!(reopened["changed"]["then"], then);
}

#[cfg(unix)]
#[tokio::test]
async fn rewrite_runs_only_for_an_isolated_claude_bot() {
    let (a, _dir) = fixture();
    {
        let c = a.db.lock().unwrap();
        c.execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES
             ('own','Own','claude',''),('other','Other','opencode','');
             INSERT INTO provider_choices(id,added) VALUES('claude','[\"haiku\"]');",
        )
        .unwrap();
    }
    for (id, expected) in [
        ("other", "请使用自己的 Claude Code Bot 改写"),
        // Engines never start in unit tests, and why stays in the log.
        ("own", "Bot 没有改出来，再试一次"),
    ] {
        let (status, reply) = call(
            &a,
            "POST",
            "/api/space/rewrite",
            json_body(
                json!({"request_id":"card-1","bot": id, "text": "some words", "ask": "shorten"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
        assert_eq!(reply["error"], expected, "{id}");
    }
}

#[tokio::test]
async fn a_rewrite_needs_words_and_an_ask() {
    let (a, _dir) = fixture();
    let legacy = json_body(json!({"bot": "fixture", "text": "old words", "ask": "shorten"}));
    let (status, _) = call(&a, "POST", "/api/space/rewrite", legacy).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    for (text, ask) in [
        ("", "短一点"),
        ("一段话", " "),
        (&*"字".repeat(8001), "短一点"),
    ] {
        let body =
            json_body(json!({"request_id":"card-1","bot": "nobody", "text": text, "ask": ask}));
        let (status, _) = call(&a, "POST", "/api/space/rewrite", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(unfenced("```markdown\n# 标题\n正文\n```"), "# 标题\n正文");
    assert_eq!(unfenced("  就这样  "), "就这样");
    assert_eq!(unfenced("```a```b```"), "```a```b```");
    assert_eq!(bounded("First.\n", "第一。"), "第一。\n");
    assert_eq!(
        bounded("    let a = 1;\n\n", "  let b = 2;  "),
        "    let b = 2;\n\n"
    );
}

#[tokio::test]
async fn search_finds_names_and_what_pages_and_tables_say() {
    let (a, dir) = fixture();
    tools::write(
        &a,
        "周报/第47周.md",
        "# 第 47 周\n本周签了合同。\n",
        None,
        "Bot",
    )
    .unwrap();
    tools::table_edit(
        &a,
        json!({"path": "客户.table", "fields": [{"name": "名称"}], "add": [{"名称": "合同客户甲"}]}),
        "Bot",
    )
    .unwrap();
    let (_, found) = call(
        &a,
        "GET",
        &format!("/api/space/search?q={}", enc("合同")),
        None,
    )
    .await;
    let paths: Vec<&str> = found["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["path"].as_str())
        .collect();
    assert_eq!(paths, ["mine/周报/第47周.md", "mine/客户.table"], "{found}");
    assert_eq!(found["items"][0]["snippet"], "本周签了合同。");
    assert_eq!(found["items"][1]["snippet"], "名称: 合同客户甲");
    let uri = format!("/api/space/history?path={}", enc("mine/周报/第47周.md"));
    let (_, history) = call(&a, "GET", &uri, None).await;
    assert_eq!(
        history["versions"][0]["who"],
        json!(["Bot"]),
        "a new page names who made it"
    );
    let (_, found) = call(
        &a,
        "GET",
        &format!("/api/space/search?q={}", enc("周报")),
        None,
    )
    .await;
    assert_eq!(found["items"][0]["path"], "mine/周报");
    // A company folder is found by its own name too.
    std::fs::create_dir_all(dir.path().join("files/Contracts")).unwrap();
    let (_, found) = call(&a, "GET", "/api/space/search?q=Contracts", None).await;
    assert_eq!(found["items"][0]["path"], "files/Contracts", "{found}");
    assert_eq!(
        call(&a, "GET", "/api/space/search?q=", None).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        tools::find(&a, "合同").unwrap()["items"][0]["path"],
        "周报/第47周.md"
    );
}

#[test]
fn a_page_emptied_by_its_first_edit_keeps_what_it_said() {
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path();
    assert_eq!(
        keep::record(keep, "mine/新.md", Some(""), "", &Default::default(), true),
        Some(String::new())
    );
    assert!(keep::versions(keep, "mine/新.md").is_empty());
    assert!(keep::record(
        keep,
        "mine/旧.md",
        Some("原文\n"),
        "",
        &Default::default(),
        true
    )
    .is_some());
    let versions = keep::versions(keep, "mine/旧.md");
    assert_eq!(versions.len(), 2);
    let first = versions[1]["id"].as_str().unwrap();
    assert_eq!(
        keep::version(keep, "mine/旧.md", first).as_deref(),
        Some("原文\n")
    );
}

#[tokio::test]
async fn personal_virtual_page_returns_the_saved_comment_text_and_quote() {
    let (a, _dir) = fixture();
    let quote = "字".repeat(2000);
    let said = json!({"path": "shared", "text": "  注意  ", "quote": format!(" {quote}末 "), "name": "电脑"});
    let (status, made) = call(&a, "POST", "/api/space/comments", json_body(said)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(made["text"], "注意");
    assert_eq!(made["quote"], quote);
    let (status, list) = call(&a, "GET", "/api/space/comments?path=shared", None).await;
    assert_eq!(status, StatusCode::OK);
    let saved = &list["comments"][0];
    for key in ["id", "text", "quote"] {
        assert_eq!(saved[key], made[key]);
    }
}

#[tokio::test]
async fn personal_comments_require_existing_disk_targets_and_keep_virtual_pages() {
    let (a, dir) = fixture();
    let project = dir.path().join("bot");
    let mine = dir.path().join("Genmubot/Notes");
    let mounted = dir.path().join("files/Team");
    let skills = project.join("skills");
    for folder in [&mine, &mounted, &skills] {
        std::fs::create_dir_all(folder).unwrap();
    }
    {
        let db = a.db.lock().unwrap();
        db.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','fixture','codex',?1)",
            [&project.to_str().unwrap()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b',?1)",
            [&project.to_str().unwrap()],
        )
        .unwrap();
    }
    let post = |path: &str| {
        call(
            &a,
            "POST",
            "/api/space/comments",
            json_body(json!({"path":path,"text":"note","name":"desk"})),
        )
    };
    for (path, folder) in [
        ("mine/Notes/Plan.md", &mine),
        ("files/Team/Plan.md", &mounted),
        ("bots/b/skills/Plan.md", &skills),
    ] {
        let list = format!("/api/space/comments?path={}", enc(path));
        assert_eq!(post(path).await.0, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(
            call(&a, "GET", &list, None).await.0,
            StatusCode::NOT_FOUND,
            "{path}"
        );
        let missing = json_body(json!({"path":path,"id":"absent","done":true}));
        assert_eq!(
            call(&a, "POST", "/api/space/comments/settle", missing)
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        std::fs::write(folder.join("Plan.md"), "page").unwrap();
        assert_eq!(
            post(&path.replace("Plan.md", "plan.md")).await.0,
            StatusCode::NOT_FOUND
        );
        let (status, result) = call(&a, "GET", &list, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(result["comments"], json!([]), "{path}");
        assert_eq!(post(path).await.0, StatusCode::OK);
    }
    assert_eq!(post("mine/notes/Plan.md").await.0, StatusCode::NOT_FOUND);
    for virtual_page in ["shared", "bots/b/persona", "bots/b/memory"] {
        assert_eq!(post(virtual_page).await.0, StatusCode::OK, "{virtual_page}");
    }
}

#[tokio::test]
async fn comments_stay_beside_a_page_wherever_it_goes() {
    let (a, dir) = fixture();
    std::fs::write(dir.path().join("Genmubot/计划.md"), "第一段\n").unwrap();
    let list = |path: &str| format!("/api/space/comments?path={}", enc(path));
    let said =
        json!({"path": "mine/计划.md", "text": "这里再想想", "quote": "第一段", "name": "电脑"});
    let (status, made) = call(&a, "POST", "/api/space/comments", json_body(said)).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let blank = json!({"path": "mine/计划.md", "text": "  ", "name": "电脑"});
    assert_eq!(
        call(&a, "POST", "/api/space/comments", json_body(blank))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let moved = json_body(json!({"path": "mine/计划.md", "to": "mine/归档"}));
    assert_eq!(
        call(&a, "POST", "/api/space/move", moved).await.0,
        StatusCode::OK
    );
    let (_, all) = call(&a, "GET", &list("mine/归档/计划.md"), None).await;
    assert_eq!(all["comments"][0]["who"], "电脑", "{all}");
    assert_eq!(all["comments"][0]["quote"], "第一段");
    assert_eq!(all["comments"][0]["mine"], true);
    let old_path = list("mine/计划.md");
    assert_eq!(
        call(&a, "GET", &old_path, None).await.0,
        StatusCode::NOT_FOUND
    );
    std::fs::write(dir.path().join("Genmubot/计划.md"), "新页面").unwrap();
    let (_, old) = call(&a, "GET", &old_path, None).await;
    assert_eq!(old["comments"], json!([]), "none left behind: {old}");

    let settle = |body: Value| call(&a, "POST", "/api/space/comments/settle", json_body(body));
    let id = made["id"].clone();
    let done = json!({"path": "mine/归档/计划.md", "id": id, "done": true});
    assert_eq!(settle(done).await.0, StatusCode::OK);
    let (_, all) = call(&a, "GET", &list("mine/归档/计划.md"), None).await;
    assert_eq!(all["comments"][0]["done"], true);
    assert_eq!(
        settle(json!({"path": "mine/归档/计划.md", "id": id}))
            .await
            .0,
        StatusCode::OK
    );
    let (_, all) = call(&a, "GET", &list("mine/归档/计划.md"), None).await;
    assert_eq!(all["comments"], json!([]));
}

fn personal_primary() -> (App, tempfile::TempDir) {
    let (mut a, dir) = fixture();
    std::fs::create_dir(dir.path().join("data")).unwrap();
    a.data = Arc::new(dir.path().join("data"));
    a.desktop = true;
    a.desktop_primary = Some(crate::desktop_setup::LocalPrimary {
        owner: "fixture".into(),
        id: Uuid::new_v4(),
    });
    (a, dir)
}

#[tokio::test]
async fn choosing_a_folder_moves_nothing_until_the_next_start() {
    let (a, dir) = personal_primary();
    let page = a.space.root.join("计划.md");
    std::fs::write(&page, "一\n").unwrap();
    let join = json_body(json!({"path": "mine/计划.md", "client": "a", "name": "a"}));
    let (_, joined) = call(&a, "POST", "/api/space/live/join", join).await;
    let mut editor = Replica::join(&joined).unwrap();

    let disk = dir.path().join("external");
    std::fs::create_dir(&disk).unwrap();
    let (status, asked) = call(
        &a,
        "POST",
        "/api/space/folder",
        json_body(json!({"path": disk})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{asked}");
    assert_eq!(asked["restart_required"], true);
    assert_eq!(
        asked["path"],
        disk.canonicalize().unwrap().to_str().unwrap()
    );
    assert!(a.data_dir().join("space-move").is_file());

    // A folder with things in it gets a new Genmubot inside; one already there is refused.
    std::fs::write(disk.join("x"), "").unwrap();
    std::fs::create_dir(disk.join("Genmubot")).unwrap();
    let (status, _) = call(
        &a,
        "POST",
        "/api/space/folder",
        json_body(json!({"path": disk})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let inside = a.space.root.join("in");
    std::fs::create_dir(&inside).unwrap();
    let (status, _) = call(
        &a,
        "POST",
        "/api/space/folder",
        json_body(json!({"path": inside})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    editor.set("一\n二\n").unwrap();
    let post = format!("/api/space/live?path={}&client=a", enc("mine/计划.md"));
    let (status, _) = call(&a, "POST", &post, json_body(editor.outgoing(None).unwrap())).await;
    assert_eq!(status, StatusCode::OK);
    a.space.live.flush();
    assert_eq!(std::fs::read_to_string(page).unwrap(), "一\n二\n");
}

#[cfg(unix)]
#[tokio::test]
async fn folder_settings_leave_a_linked_space_where_it_is_even_when_its_disk_is_offline() {
    let (a, dir) = personal_primary();
    let uri = "/api/space/folder";
    let root = &a.space.root;
    std::fs::remove_dir(root).unwrap();
    let (status, empty) = call(&a, "GET", uri, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty["path"], root.to_str().unwrap());
    assert!(!root.exists());

    let external = dir.path().join("external");
    std::fs::create_dir(&external).unwrap();
    std::fs::write(external.join("notes"), "original").unwrap();
    std::os::unix::fs::symlink(&external, root).unwrap();
    let (_, online) = call(&a, "GET", uri, None).await;
    assert_eq!(
        online["path"],
        external.canonicalize().unwrap().to_str().unwrap()
    );
    let dest = dir.path().join("other");
    std::fs::create_dir_all(&dest).unwrap();
    let to = json_body(json!({"path": dest}));
    assert_eq!(call(&a, "POST", uri, to).await.0, StatusCode::BAD_REQUEST);
    assert!(!a.data_dir().join("space-move").exists());

    let offline = dir.path().join("offline");
    std::fs::rename(&external, &offline).unwrap();
    let (status, unavailable) = call(&a, "GET", uri, None).await;
    assert_eq!(
        (status, unavailable),
        (StatusCode::OK, json!({"path": null, "failed": null}))
    );
    let to = json_body(json!({"path": dest}));
    assert_eq!(call(&a, "POST", uri, to).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(std::fs::read_link(root).unwrap(), external);
}

#[test]
fn an_unreadable_history_store_keeps_the_move_from_starting() {
    let (a, dir) = fixture();
    let file = dir.path().join("Genmubot/first.md");
    std::fs::write(&file, "first").unwrap();
    let keep = a.space.live.keep.as_deref().unwrap();
    assert!(keep::record(
        keep,
        "mine/first.md",
        None,
        "first",
        &Default::default(),
        true
    )
    .is_some());
    let history = keep.join("history");
    let saved = keep.join("saved-history");
    std::fs::rename(&history, &saved).unwrap();
    std::fs::write(&history, "temporarily unavailable").unwrap();

    let moved = rename_file(&a.space.live, &file, "mine/first.md", "second.md", |_| {
        Ok(())
    });
    std::fs::remove_file(&history).unwrap();
    std::fs::rename(saved, history).unwrap();
    assert!(moved.is_err());
    assert!(file.exists());
    assert!(!file.with_file_name("second.md").exists());
    assert_eq!(keep::versions(keep, "mine/first.md").len(), 1);
}

#[test]
fn an_unregistered_history_stays_detached_after_the_payload_moves() {
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path();
    let from = "first.md";
    let to = "second.md";
    assert!(keep::record(keep, from, None, "first", &Default::default(), true).is_some());
    let comment = keep::comment(keep, from, ("Sam", "member"), "original", "").unwrap();
    let comment_id = comment["id"].as_str().unwrap();
    let id = keep::versions(keep, from)[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // The store goes offline while the payload commits, then returns with the old manifest.
    let history = keep.join("history");
    let offline = keep.join("offline");
    let (_, registered) =
        keep::with_moved_history(keep, from, to, || std::fs::rename(&history, &offline)).unwrap();
    assert!(registered.is_err());
    std::fs::rename(offline, &history).unwrap();

    let detached = std::fs::read_dir(&history)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let file = detached.join("comments.json");
    let original = std::fs::read(&file).unwrap();
    let assert_hidden = || {
        assert!(keep::comments(keep, to, "member").is_empty());
        assert!(keep::comment(keep, to, ("Sam", "member"), "another", "").is_err());
        assert!(keep::settle(keep, to, comment_id, "member", None).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), original);
    };
    assert_hidden();
    assert!(keep::versions(keep, from).is_empty());
    assert!(keep::versions(keep, to).is_empty());
    assert!(keep::version(keep, to, &id).is_none());
    assert!(keep::record(keep, to, None, "second", &Default::default(), true).is_none());
    assert!(keep::record(keep, from, None, "new first", &Default::default(), true).is_some());
    assert_eq!(keep::versions(keep, from).len(), 1);
    assert!(keep::comments(keep, from, "member").is_empty());

    let manifest = detached.join("shelf.json");
    std::fs::write(&manifest, "{").unwrap();
    assert_hidden();
    std::fs::remove_file(&manifest).unwrap();
    assert_hidden();
    assert!(keep::record(keep, to, None, "new version", &Default::default(), true).is_none());
    keep::saw(keep, to, "member", String::new());
    assert_hidden();
    assert!(!manifest.exists());
}

#[test]
fn a_failed_payload_move_reattaches_the_original_history() {
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path();
    assert!(keep::record(
        keep,
        "folder/page.md",
        None,
        "page",
        &Default::default(),
        true
    )
    .is_some());
    let result = keep::with_moved_history(keep, "folder", "other", || {
        Err::<(), _>(std::io::ErrorKind::PermissionDenied.into())
    });
    assert!(result.is_err());
    assert_eq!(keep::versions(keep, "folder/page.md").len(), 1);
    assert!(keep::versions(keep, "other/page.md").is_empty());
}

#[test]
fn the_history_of_a_file_deleted_elsewhere_does_not_hold_its_name() {
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path();
    let record = |key: &str| keep::record(keep, key, None, key, &Default::default(), true);
    let saved = |key: &str| {
        let versions = keep::versions(keep, key);
        versions
            .iter()
            .filter_map(|v| keep::version(keep, key, v["id"].as_str().unwrap()))
            .collect::<Vec<_>>()
    };
    for key in ["a.md", "b.md", "b.md/under", "c.md"] {
        record(key).unwrap();
    }
    let refused = keep::with_moved_history(keep, "a.md", "b.md", || {
        Err::<(), _>(std::io::ErrorKind::PermissionDenied.into())
    });
    assert!(refused.is_err());
    assert_eq!(
        (saved("a.md"), saved("b.md")),
        (vec!["a.md".into()], vec!["b.md".into()])
    );

    let (_, registered) = keep::with_moved_history(keep, "a.md", "b.md", || Ok(())).unwrap();
    registered.unwrap();
    assert_eq!(saved("b.md"), ["a.md"]);
    assert!(saved("a.md").is_empty() && saved("b.md/under").is_empty());
    assert_eq!(saved("c.md"), ["c.md"]);
    assert_eq!(std::fs::read_dir(keep.join("history")).unwrap().count(), 2);
}

#[tokio::test]
async fn a_settings_file_is_typed_into_and_other_files_are_not() {
    let (a, dir) = fixture();
    let root = dir.path().join("Genmubot");
    let file = root.join("run.sh");
    std::fs::write(&file, "echo 1\r\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(root.join("gbk.json"), [0xb0, 0xa1, b'"']).unwrap();
    std::fs::write(root.join("big.log"), vec![b'a'; collab::PLAIN_LIMIT + 1]).unwrap();
    std::fs::write(root.join("a.pdf"), "x").unwrap();
    for name in ["gbk.json", "big.log", "a.pdf"] {
        let path = format!("mine/{name}");
        let (status, said) = call(
            &a,
            "POST",
            "/api/space/live/join",
            json_body(json!({"path": path, "client": "a", "name": "a"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {said}");
    }
    let open = || document(&a, &a.db.lock().unwrap(), "mine/run.sh").unwrap();
    let (key, kind, store, writable) = open();
    assert!(writable && kind == Kind::Page);
    let session = a
        .space
        .live
        .open(&key, kind, store, writable, &a.db)
        .unwrap();
    session
        .local(
            keep::Author {
                name: "a".into(),
                reader: None,
            },
            |doc| collab::set(doc, kind, "echo 2\r\n"),
        )
        .unwrap();
    a.space.live.flush();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "echo 2\r\n");
    // A script still runs.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }
}

#[tokio::test]
async fn a_csv_is_edited_in_place_and_its_earlier_version_comes_back() {
    let (a, dir) = fixture();
    let file = dir.path().join("Genmubot/报价.csv");
    std::fs::write(&file, "名称,数量\r\n苹果,3\r\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    let save =
        |edits: Value| json_body(json!({"path": "mine/报价.csv", "edits": edits, "name": "电脑"}));
    let (status, saved) = call(
        &a,
        "POST",
        "/api/space/sheet",
        save(json!([
            {"sheet": "", "row": 1, "col": 1, "value": "5"},
            {"sheet": "", "row": 2, "col": 0, "value": "香蕉"}
        ])),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["path"], "mine/报价.csv");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "名称,数量\r\n苹果,5\r\n香蕉\r\n"
    );
    // Who could read the file still can.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644);
    }
    // What it said before anyone changed it here is on its history.
    let (_, history) = call(&a, "GET", "/api/space/history?path=mine/报价.csv", None).await;
    let versions = history["versions"].as_array().unwrap();
    assert_eq!(versions.len(), 2, "{history}");
    let first = versions.last().unwrap()["id"].as_str().unwrap().to_owned();
    let back = json_body(json!({"path": "mine/报价.csv", "id": first, "name": "电脑"}));
    let (status, _) = call(&a, "POST", "/api/space/history/restore", back).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "名称,数量\r\n苹果,3\r\n"
    );

    // Putting a version back first keeps what a Bot or another app wrote since.
    let shown = ["名称,数量\r\n苹果,9\r\n", "名称,数量\r\n苹果,3\r\n"];
    std::fs::write(&file, shown[0]).unwrap();
    let back = json_body(json!({"path": "mine/报价.csv", "id": first, "name": "电脑"}));
    let (status, _) = call(&a, "POST", "/api/space/history/restore", back).await;
    assert_eq!(status, StatusCode::OK);
    let (_, history) = call(&a, "GET", "/api/space/history?path=mine/报价.csv", None).await;
    let keep = dir.path().join("keep");
    let kept = |at: usize| {
        let id = history["versions"][at]["id"].as_str().unwrap();
        String::from_utf8(keep::version_bytes(&keep, "mine/报价.csv", id).unwrap()).unwrap()
    };
    assert_eq!([kept(1), kept(0)], shown);

    // A row taken out is put back whole, unless the file changed since.
    let row = json!([{"do": "remove", "sheet": "", "rows": true, "at": 1, "count": 1}]);
    let (status, saved) = call(&a, "POST", &sheet_on(&sha(&file)), save(row)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "名称,数量\r\n");
    let back = || save(json!([{"do": "back", "version": saved["before"]}]));
    let left = sheet_on(saved["version"].as_str().unwrap());
    let (status, _) = call(&a, "POST", &left, back()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "名称,数量\r\n苹果,3\r\n"
    );
    std::fs::write(&file, "名称\r\n").unwrap();
    let (status, _) = call(&a, "POST", &left, back()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "名称\r\n");

    // The company's NAS folder is only read; other files are not edited this way.
    let nas = dir.path().join("files/销售");
    std::fs::create_dir_all(&nas).unwrap();
    std::fs::write(nas.join("名单.csv"), "a,b\n").unwrap();
    let (status, _) = call(
        &a,
        "POST",
        "/api/space/sheet",
        json_body(json!({"path": "files/销售/名单.csv", "edits": [{"sheet": "", "row": 0, "col": 0, "value": "x"}]})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        std::fs::read_to_string(nas.join("名单.csv")).unwrap(),
        "a,b\n"
    );
    std::fs::write(dir.path().join("Genmubot/说明.md"), "# 说明").unwrap();
    let (status, _) = call(
        &a,
        "POST",
        "/api/space/sheet",
        json_body(json!({"path": "mine/说明.md", "edits": [{"sheet": "", "row": 0, "col": 0, "value": "x"}]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// A file's state as a client that read it names it.
fn sha(file: &FsPath) -> String {
    use sha2::Digest;
    crate::checkpoints::hex(&sha2::Sha256::digest(std::fs::read(file).unwrap()))
}

fn sheet_on(base: &str) -> String {
    format!("/api/space/sheet?base={base}")
}

/// One save of `edits` to `path` by `who`.
async fn edit(a: &App, path: &str, who: &str, uri: &str, edits: Value) -> (StatusCode, Value) {
    let body = json_body(json!({"path": path, "edits": edits, "name": who}));
    call(a, "POST", uri, body).await
}

fn cell(row: u32, col: u32, value: &str) -> Value {
    json!({"sheet": "", "row": row, "col": col, "value": value})
}

fn rows(what: &str, at: u32) -> Value {
    json!([{"do": what, "sheet": "", "rows": true, "at": at, "count": 1}])
}

#[tokio::test]
async fn undoing_a_deletion_never_takes_back_what_someone_else_did_since() {
    let (a, dir) = fixture();
    let file = dir.path().join("Genmubot/a.csv");
    std::fs::write(&file, "h\nr1\nr2\nr3\n").unwrap();
    let path = "mine/a.csv";
    let (status, gone) = edit(&a, path, "A", &sheet_on(&sha(&file)), rows("remove", 1)).await;
    assert_eq!(status, StatusCode::OK, "{gone}");
    let (status, _) = edit(
        &a,
        path,
        "B",
        &sheet_on(&sha(&file)),
        json!([cell(1, 0, "B's work")]),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // A deletion keeps a version of what it leaves, so the newest version is the file again.
    let (status, _) = edit(&a, path, "B", &sheet_on(&sha(&file)), rows("remove", 2)).await;
    assert_eq!(status, StatusCode::OK);
    let back = json!([{"do": "back", "version": gone["before"]}]);
    let left = sheet_on(gone["version"].as_str().unwrap());
    // Nor without saying what it was left as.
    for uri in [left.as_str(), "/api/space/sheet"] {
        let (status, said) = edit(&a, path, "A", uri, back.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{said}");
        assert_eq!(said["error"], "文件后来又改过，不能撤销");
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "h\nB's work\n");
}

#[tokio::test]
async fn a_save_made_before_rows_moved_is_refused_and_two_people_typing_are_not() {
    let (a, dir) = fixture();
    let file = dir.path().join("Genmubot/a.csv");
    std::fs::write(&file, "h,\nr1,\nr2,\n").unwrap();
    let path = "mine/a.csv";
    let read = || std::fs::read_to_string(&file).unwrap();
    let first = sheet_on(&sha(&file));
    // Both have the file as it was: neither loses what they typed, and the second learns that
    // there is more to read.
    let (status, one) = edit(&a, path, "A", &first, json!([cell(1, 1, "A")])).await;
    assert_eq!((status, &one["behind"]), (StatusCode::OK, &Value::Null));
    assert_eq!(one["version"], sha(&file));
    let (status, two) = edit(&a, path, "B", &first, json!([cell(2, 1, "B")])).await;
    assert_eq!((status, &two["behind"]), (StatusCode::OK, &json!(true)));
    // Someone from before versions types too.
    let (status, _) = edit(
        &a,
        path,
        "old",
        "/api/space/sheet",
        json!([cell(0, 1, "o")]),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = edit(&a, path, "A", &first, json!([cell(1, 1, "A2")])).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(read(), "h,o\nr1,A2\nr2,B\n");
    // Rows move only on the file as it is.
    for (uri, op) in [
        (first.as_str(), rows("insert", 0)),
        (first.as_str(), rows("remove", 1)),
        ("/api/space/sheet", rows("remove", 1)),
    ] {
        let (status, said) = edit(&a, path, "A", uri, op).await;
        assert_eq!(status, StatusCode::CONFLICT, "{said}");
    }
    let before_move = sheet_on(&sha(&file));
    let (status, moved) = edit(&a, path, "B", &before_move, rows("insert", 0)).await;
    assert_eq!(status, StatusCode::OK);
    // Meant for r2, which is a row further down now.
    for uri in [&first, &before_move] {
        let (status, _) = edit(&a, path, "A", uri, json!([cell(2, 0, "x")])).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    assert_eq!(read(), ",\nh,o\nr1,A2\nr2,B\n");
    let on = sheet_on(moved["version"].as_str().unwrap());
    let (status, _) = edit(&a, path, "A", &on, json!([cell(3, 0, "x")])).await;
    assert_eq!(status, StatusCode::OK);
    // Written by another program, where the cells went is not known.
    std::fs::write(&file, "new\n,\nh,o\n").unwrap();
    let (status, _) = edit(&a, path, "A", &on, json!([cell(3, 0, "x")])).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(read(), "new\n,\nh,o\n");
}

#[tokio::test]
async fn undoing_an_edit_gives_back_the_cell_and_leaves_other_peoples_cells() {
    let (a, dir) = fixture();
    let file = dir.path().join("Genmubot/a.xlsx");
    let ns = "xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"";
    let sheet = [
        "<c r=\"A1\" s=\"1\"><v>45000.123456789</v></c>",
        "<c r=\"B1\" t=\"s\"><v>0</v></c>",
        "<c r=\"C1\" t=\"e\"><v>#N/A</v></c>",
        "<c r=\"D1\" s=\"1\"><v>45000.75</v></c>",
    ];
    let parts = [
        (
            "xl/workbook.xml",
            format!("<workbook {ns}><sheets><sheet name=\"S\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>"),
        ),
        (
            "xl/_rels/workbook.xml.rels",
            "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"x\" Target=\"worksheets/sheet1.xml\"/></Relationships>".into(),
        ),
        (
            "xl/styles.xml",
            format!("<styleSheet {ns}><fonts><font/></fonts><fills><fill/></fills><cellXfs><xf numFmtId=\"0\"/><xf numFmtId=\"14\"/></cellXfs></styleSheet>"),
        ),
        (
            "xl/sharedStrings.xml",
            format!("<sst {ns}><si><r><t>a</t></r><r><rPr><b/></rPr><t>b</t></r></si></sst>"),
        ),
        (
            "xl/worksheets/sheet1.xml",
            format!("<worksheet {ns}><sheetData><row r=\"1\">{}</row></sheetData></worksheet>", sheet.concat()),
        ),
    ];
    // Stored as they are, so the test reads the cells in the file's bytes.
    let parts: Vec<(&str, &[u8], bool)> = parts
        .iter()
        .map(|(name, text)| (*name, text.as_bytes(), false))
        .collect();
    std::fs::write(&file, crate::bridge_extras::build_test_zip(&parts)).unwrap();
    let path = "mine/a.xlsx";
    let cell = |row: u32, col: u32, value: &str| json!({"sheet": "S", "row": row, "col": col, "value": value});
    let shown = || {
        let book = collab::sheet::read("a.xlsx", &std::fs::read(&file).unwrap()).unwrap();
        book.sheets[0].cells.clone()
    };
    let was = shown();
    let over = json!([
        cell(0, 0, "x"),
        cell(0, 1, "x"),
        cell(0, 2, "x"),
        cell(0, 3, "x")
    ]);
    let (status, typed) = edit(&a, path, "A", &sheet_on(&sha(&file)), over).await;
    assert_eq!((status, &typed["kept"]), (StatusCode::OK, &json!(true)));
    let version = typed["version"].as_str().unwrap();
    let (status, _) = edit(&a, path, "B", &sheet_on(version), json!([cell(4, 0, "B")])).await;
    assert_eq!(status, StatusCode::OK);
    let say = |col: u32| cell(0, col, &was[&(0, col)].input);
    let undo = json!([say(0), say(1), say(2), say(3)]);
    let uri = format!("{}&undo={version}", sheet_on(version));
    let (status, said) = edit(&a, path, "A", &uri, undo.clone()).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let mut now = shown();
    assert_eq!(now.remove(&(4, 0)).unwrap().text, "B");
    assert_eq!(now, was);
    assert_eq!(now[&(0, 0)].raw, Some(45000.123456789));
    assert_eq!(now[&(0, 3)].raw, Some(45000.75));
    // An edit taken back before it was sent leaves them whole as well, and what each holds past
    // its words is there again to be kept.
    let on = sheet_on(&sha(&file));
    let (status, same) = edit(&a, path, "A", &on, undo.clone()).await;
    assert_eq!((status, &same["kept"]), (StatusCode::OK, &Value::Null));
    for col in 0..3 {
        let on = sheet_on(&sha(&file));
        let (_, typed) = edit(&a, path, "A", &on, json!([cell(0, col, "y")])).await;
        assert_eq!(typed["kept"], true, "{col}");
    }
    // Nothing kept for it: refused, not written back as less than it was.
    let uri = format!("{}&undo=gone", sheet_on(&sha(&file)));
    let (status, said) = edit(&a, path, "A", &uri, undo).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(said["error"], "文件后来又改过，不能撤销");
}

#[tokio::test]
async fn a_bots_outputs_are_its_first_folder_and_work_like_mine() {
    let (a, dir) = fixture();
    let project = dir.path().join("bot");
    std::fs::create_dir_all(&project).unwrap();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex',?1)",
            [project.to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b',?1)",
            [project.to_str().unwrap()],
        )
        .unwrap();
    }
    let (_, bot) = call(&a, "GET", "/api/space?path=bots/b", None).await;
    assert_eq!(bot["items"][0]["path"], "bots/b/outputs");
    assert_eq!(bot["items"][0]["fixed"], true);
    let (status, empty) = call(&a, "GET", "/api/space?path=bots/b/outputs", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty["writable"], true);
    // What the Bot saves in its own folder shows up, folders and all.
    std::fs::create_dir_all(project.join("outputs/周报")).unwrap();
    std::fs::write(project.join("outputs/周报/第一周.md"), "一\n").unwrap();
    let (_, week) = call(&a, "GET", "/api/space?path=bots/b/outputs/周报", None).await;
    assert_eq!(week["items"][0]["path"], "bots/b/outputs/周报/第一周.md");
    let up = format!(
        "/api/space/upload?folder={}&name=a.txt",
        enc("bots/b/outputs")
    );
    let (status, _) = call(&a, "POST", &up, Some(("text/plain", b"hi".to_vec()))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(std::fs::read(project.join("outputs/a.txt")).unwrap(), b"hi");
    let moved = json_body(json!({"path": "bots/b/outputs/a.txt", "to": "mine"}));
    assert_eq!(
        call(&a, "POST", "/api/space/move", moved).await.0,
        StatusCode::OK
    );
    assert!(dir.path().join("Genmubot/a.txt").is_file());
    // A row handed over from a table here names this path to the Bot's space tools.
    let table = "bots/b/outputs/任务.table";
    let made = tools::table_edit(
        &a,
        json!({"path": table, "fields": [{"name": "名称"}], "add": [{"名称": "甲"}]}),
        "Bot",
    )
    .unwrap();
    assert_eq!(made["saved"], table);
    assert!(project.join("outputs/任务.table").is_file());
    assert_eq!(
        tools::read(&a, table).unwrap()["rows"][0]["cells"]["名称"],
        "甲"
    );
    assert!(!dir.path().join("Genmubot/bots").exists());
    #[cfg(unix)]
    {
        // A link the Bot put in place of the folder leads nowhere.
        std::fs::remove_dir_all(project.join("outputs")).unwrap();
        std::os::unix::fs::symlink(dir.path(), project.join("outputs")).unwrap();
        let (status, _) = call(&a, "GET", "/api/space?path=bots/b/outputs", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn bot_folder_at_top_of_mine_is_reserved_case_insensitively() {
    let (a, dir) = fixture();
    std::fs::create_dir_all(dir.path().join("Genmubot/Bot/Ann")).unwrap();
    std::fs::write(dir.path().join("Genmubot/Bot/Ann/MEMORY.md"), "secret").unwrap();
    for path in ["mine/Bot", "mine/bot", "mine/BOT/Ann/MEMORY.md"] {
        let (status, _) = call(&a, "GET", &format!("/api/space?path={path}"), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        let (status, _) = call(&a, "GET", &format!("/api/space/file?path={path}"), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "file {path}");
    }
    let (_, made) = call(
        &a,
        "POST",
        "/api/space/new",
        json_body(json!({"folder": "mine", "kind": "folder", "name": "bot"})),
    )
    .await;
    assert_eq!(made["name"], "bot 2");
    let (_, doc) = call(
        &a,
        "POST",
        "/api/space/new",
        json_body(json!({"folder": "mine", "kind": "folder", "name": "Notes"})),
    )
    .await;
    let (status, _) = call(
        &a,
        "POST",
        "/api/space/rename",
        json_body(json!({"path": doc["path"], "name": "bot"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[test]
fn the_bots_folder_is_closed_however_it_is_spelled() {
    let (a, _dir) = personal_primary();
    std::fs::create_dir_all(a.space.root.join("Bot/Other")).unwrap();
    std::fs::write(a.space.root.join("Bot/Other/MEMORY.md"), "private").unwrap();
    let c = a.db.lock().unwrap();
    for path in [
        "mine/Bot/Other/MEMORY.md",
        "mine/bot/Other/MEMORY.md",
        "mine/BOT/Other",
    ] {
        assert!(place(&a, &c, path).is_err(), "{path}");
    }
    assert!(place(&a, &c, "mine/Bots").is_ok());
}

#[cfg(target_os = "linux")]
#[test]
fn shared_space_refuses_a_directory_swapped_after_lookup() {
    let disk = tempfile::tempdir().unwrap();
    let mine = disk.path().join("mine");
    let dir = mine.join("output");
    let outside = disk.path().join("unrelated");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir(&outside).unwrap();
    crate::attachments::workspace_files::with_shared_fs(|| {
        let file = super::under(&mine, &["output", "a.md"]).unwrap();
        std::fs::rename(&dir, mine.join("moved")).unwrap();
        std::os::unix::fs::symlink(&outside, &dir).unwrap();
        assert!(super::write_new(&file, b"draft").is_err());
        assert!(!outside.join("a.md").exists());
    });
}

/// Each answer about a name that is there is the one about a name that is not.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_swapped_after_lookup_tells_nothing_of_where_it_leads() {
    let disk = tempfile::tempdir().unwrap();
    let (mine, outside) = (disk.path().join("mine"), disk.path().join("unrelated"));
    std::fs::create_dir(&mine).unwrap();
    std::fs::create_dir_all(outside.join("folder.txt")).unwrap();
    std::fs::write(outside.join("file.txt"), "theirs").unwrap();
    let dir = mine.join("output");
    std::os::unix::fs::symlink(&outside, &dir).unwrap();
    let live = live::Sessions::default();
    let answers = |name: &str| {
        let (file, path) = (dir.join(name), format!("mine/output/{name}"));
        let rename = |to: &str| rename_file(&live, &file, &path, to, |_| Ok(()));
        let mut search = search::Search::new("txt").unwrap();
        search.file(&file, &path, name);
        [
            Ok(search.found().into()),
            finish_listing(ListingPlan::Mine {
                dir: file.clone(),
                path: path.clone(),
                top: false,
            }),
            rename(name),
            rename("new.txt"),
            move_file(&live, &file, &path, &dir, "mine/output"),
            move_file(&live, &file, &path, &mine, "mine"),
            delete_file(&live, &file, &path, Value::Null).map(|Json(done)| done),
            put(&file, &path, "new.txt", b"mine"),
            require_existing_dir(&file).map(|()| Value::Null),
            file_store(&file).map(|_| Value::Null),
        ]
        .map(|answer| answer.map_err(|ApiError(status, said)| (status, said)))
    };
    crate::attachments::workspace_files::with_shared_fs(|| {
        for name in ["file.txt", "folder.txt"] {
            assert_eq!(answers(name), answers("missing.txt"), "{name}");
        }
    });
}

#[cfg(target_os = "linux")]
#[test]
fn shared_sheets_are_never_read_or_written_through_a_link() {
    let disk = tempfile::tempdir().unwrap();
    let (mine, keep) = (disk.path().join("mine"), disk.path().join("keep"));
    let (dir, outside) = (mine.join("output"), disk.path().join("unrelated"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(dir.join("a.csv"), "h\n").unwrap();
    std::fs::write(outside.join("a.csv"), "theirs\n").unwrap();
    let key = "mine/output/a.csv";
    crate::attachments::workspace_files::with_shared_fs(|| {
        let file = super::under(&mine, &["output", "a.csv"]).unwrap();
        let save = |value: &str| {
            let edits: Vec<_> = serde_json::from_value(json!([cell(0, 0, value)])).unwrap();
            sheet::save_at(&keep, key, &file, &edits, &Default::default(), "A".into())
        };
        save("x").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"x\n");
        let shelf = keep::versions(&keep, key);
        let earlier = shelf.last().unwrap()["id"].as_str().unwrap();

        // Swapped after `under` looked.
        std::fs::rename(&dir, mine.join("moved")).unwrap();
        std::os::unix::fs::symlink(&outside, &dir).unwrap();
        assert!(sheet::restore_at(&keep, key, &file, earlier, "A".into()).is_err());
        assert!(save("y").is_err());
        assert_eq!(keep::versions(&keep, key), shelf);
        // Or after the sheet was read.
        assert!(keep::save_bytes(&file, b"y\n").is_err());
        assert_eq!(std::fs::read(outside.join("a.csv")).unwrap(), b"theirs\n");
    });
}

fn write_at_mtime(path: &FsPath, contents: &[u8], secs: u64) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, contents).unwrap();
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

#[tokio::test]
async fn recent_aggregates_mine_outputs_and_company_sorted_newest_first() {
    let (a, dir) = fixture();
    let mine_root = dir.path().join("Genmubot");
    let bot_project = dir.path().join("bot-alpha");
    let company_root = dir.path().join("files");

    // Register an active managed bot "b1" ("Alpha").
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b1','Alpha','codex',?1)",
            [bot_project.to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b1',?1)",
            [bot_project.to_str().unwrap()],
        )
        .unwrap();
    }

    // Create files across mine/, bots/b1/outputs/, and files/Contracts/ with distinct mtimes & kinds.
    write_at_mtime(&mine_root.join("notes.md"), b"# Notes\n", 1_700_000_100);
    write_at_mtime(&mine_root.join("data.table"), b"{}", 1_700_000_200);
    write_at_mtime(&mine_root.join("sub/photo.png"), b"png", 1_700_000_300);
    write_at_mtime(
        &bot_project.join("outputs/report.md"),
        b"# Report\n",
        1_700_000_500,
    );
    write_at_mtime(
        &bot_project.join("outputs/nested/metrics.csv"),
        b"a,b\n1,2\n",
        1_700_000_400,
    );
    write_at_mtime(
        &company_root.join("Contracts/master.pdf"),
        b"%PDF-1.4",
        1_700_000_450,
    );

    // Hidden files/dirs, internal .trash/.history, reserved mine/Bot, and too-deep files must be skipped.
    write_at_mtime(&mine_root.join(".hidden.md"), b"x", 1_700_009_000);
    write_at_mtime(&mine_root.join(".trash/old.md"), b"x", 1_700_009_001);
    write_at_mtime(&mine_root.join(".history/v1.md"), b"x", 1_700_009_002);
    write_at_mtime(&mine_root.join("Bot/Alpha/MEMORY.md"), b"x", 1_700_009_003);
    write_at_mtime(
        &mine_root.join("d1/d2/d3/d4/d5/d6/too-deep.md"),
        b"deep",
        1_700_009_004,
    );
    write_at_mtime(
        &mine_root.join("d1/d2/d3/d4/d5/at-limit.md"),
        b"ok",
        1_700_000_050,
    );

    // Symlinked files and symlinked directories must be skipped.
    #[cfg(unix)]
    {
        let external = dir.path().join("outside");
        write_at_mtime(&external.join("secret.md"), b"secret", 1_700_009_999);
        std::os::unix::fs::symlink(external.join("secret.md"), mine_root.join("link.md")).unwrap();
        std::os::unix::fs::symlink(&external, mine_root.join("link-dir")).unwrap();
        std::os::unix::fs::symlink(&external, bot_project.join("outputs/link-out")).unwrap();
    }

    let (status, body) = call(&a, "GET", "/api/space/recent", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = body["items"].as_array().unwrap();
    let got_paths: Vec<&str> = items.iter().filter_map(|i| i["path"].as_str()).collect();
    assert_eq!(
        got_paths,
        [
            "bots/b1/outputs/report.md",
            "files/Contracts/master.pdf",
            "bots/b1/outputs/nested/metrics.csv",
            "mine/sub/photo.png",
            "mine/data.table",
            "mine/notes.md",
            "mine/d1/d2/d3/d4/d5/at-limit.md",
        ],
        "{body}"
    );

    // Check exact fields, kind classification, source, and bot metadata.
    assert_eq!(items[0]["name"], "report.md");
    assert_eq!(items[0]["kind"], "page");
    assert_eq!(items[0]["modified"], 1_700_000_500);
    assert_eq!(items[0]["size"], 9);
    assert_eq!(items[0]["source"], "outputs");
    assert_eq!(items[0]["bot"], "b1");
    assert_eq!(items[0]["bot_name"], "Alpha");

    assert_eq!(items[1]["kind"], "pdf");
    assert_eq!(items[1]["source"], "company");
    assert!(items[1].get("bot").is_none());

    assert_eq!(items[2]["kind"], "file");
    assert_eq!(items[2]["source"], "outputs");
    assert_eq!(items[2]["bot"], "b1");

    assert_eq!(items[3]["kind"], "image");
    assert_eq!(items[3]["source"], "mine");

    assert_eq!(items[4]["kind"], "table");
    assert_eq!(items[4]["source"], "mine");

    // Every returned item opens cleanly via GET /api/space/file?path=...
    for path in got_paths {
        let uri = format!("/api/space/file?path={}", enc(path));
        let (st, _) = call(&a, "GET", &uri, None).await;
        assert_eq!(st, StatusCode::OK, "expected {path} to open cleanly");
    }

    // Verify result count is capped at top 30 newest items.
    for i in 0..35u64 {
        write_at_mtime(
            &mine_root.join(format!("bulk/f{i:02}.md")),
            b"bulk",
            1_700_010_000 + i,
        );
    }
    let (status, body) = call(&a, "GET", "/api/space/recent", None).await;
    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 30);
    assert_eq!(items[0]["path"], "mine/bulk/f34.md");
    assert_eq!(items[29]["path"], "mine/bulk/f05.md");
}

#[tokio::test]
async fn batch_deletes_and_moves_with_validation_partial_failures_and_guards() {
    let (a, dir) = fixture();
    let mine_root = dir.path().join("Genmubot");
    let company_root = dir.path().join("files");

    std::fs::create_dir_all(mine_root.join("dest")).unwrap();
    std::fs::create_dir_all(mine_root.join("folder")).unwrap();
    std::fs::write(mine_root.join("a.md"), "a").unwrap();
    std::fs::write(mine_root.join("b.md"), "b").unwrap();
    std::fs::write(mine_root.join("folder/child.md"), "c").unwrap();
    std::fs::create_dir_all(company_root.join("Contracts")).unwrap();
    std::fs::write(company_root.join("Contracts/ro.md"), "ro").unwrap();

    #[cfg(unix)]
    {
        let external = dir.path().join("external.md");
        std::fs::write(&external, "outside").unwrap();
        std::os::unix::fs::symlink(&external, mine_root.join("sym.md")).unwrap();
    }

    // 1. Validation errors: invalid action, empty paths, >50 paths, missing `to` for move.
    let (st, body) = call(
        &a,
        "POST",
        "/api/space/batch",
        json_body(json!({"action": "copy", "paths": ["mine/a.md"]})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "不支持的批量操作");

    let (st, body) = call(
        &a,
        "POST",
        "/api/space/batch",
        json_body(json!({"action": "delete", "paths": []})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "一次最多批量操作 50 项");

    let too_many: Vec<String> = (0..51).map(|i| format!("mine/f{i}.md")).collect();
    let (st, body) = call(
        &a,
        "POST",
        "/api/space/batch",
        json_body(json!({"action": "delete", "paths": too_many})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "一次最多批量操作 50 项");

    let (st, body) = call(
        &a,
        "POST",
        "/api/space/batch",
        json_body(json!({"action": "move", "paths": ["mine/a.md"]})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "请选择目标文件夹");

    // Moving into read-only company folder is refused upfront.
    let (st, _) = call(
        &a,
        "POST",
        "/api/space/batch",
        json_body(json!({"action": "move", "paths": ["mine/a.md"], "to": "files/Contracts"})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(mine_root.join("a.md").exists());

    // 2. Batch move with deduplication, child+parent ordering, and partial failures.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut move_paths = vec![
        "mine/a.md",
        "mine/a.md",             // duplicate
        "mine/folder/child.md",  // child listed before parent
        "mine/folder",           // parent folder
        "mine",                  // fixed root
        "files/Contracts/ro.md", // read-only company file
        "../outside.md",         // invalid traversal
        "mine/missing.md",       // does not exist
    ];
    #[cfg(unix)]
    move_paths.push("mine/sym.md");

    let (st, res) = call(
        &a,
        "POST",
        "/api/space/batch",
        json_body(json!({"action": "move", "paths": move_paths, "to": "mine/dest"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{res}");
    assert_eq!(res["succeeded"], json!(["mine/a.md", "mine/folder"]));
    let failed_paths: Vec<&str> = res["failed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["path"].as_str())
        .collect();
    assert!(failed_paths.contains(&"mine"), "{res}");
    assert!(failed_paths.contains(&"files/Contracts/ro.md"), "{res}");
    assert!(failed_paths.contains(&"../outside.md"), "{res}");
    assert!(failed_paths.contains(&"mine/missing.md"), "{res}");
    #[cfg(unix)]
    assert!(failed_paths.contains(&"mine/sym.md"), "{res}");
    // Child inside moved parent folder must NOT appear as a failure.
    assert!(!failed_paths.contains(&"mine/folder/child.md"), "{res}");
    // Verify files actually moved cleanly.
    assert!(!mine_root.join("a.md").exists());
    assert!(mine_root.join("dest/a.md").exists());
    assert!(mine_root.join("dest/folder/child.md").exists());
    // Read-only company file and external symlink target remain untouched.
    assert!(company_root.join("Contracts/ro.md").exists());
    #[cfg(unix)]
    assert!(dir.path().join("external.md").exists());
    // It says where each went, also under another name.
    assert_eq!(res["moved"][0]["path"], "mine/dest/a.md", "{res}");
    assert_eq!(res["moved"][1]["path"], "mine/dest/folder", "{res}");
    std::fs::write(mine_root.join("a.md"), "another").unwrap();
    let (_, res) = call(
        &a,
        "POST",
        "/api/space/batch",
        json_body(json!({"action": "move", "paths": ["mine/a.md"], "to": "mine/dest"})),
    )
    .await;
    assert_eq!(res["moved"][0]["path"], "mine/dest/a 2.md", "{res}");

    // 3. Batch delete with parent+child, duplicate, fixed path, and symlink.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut del_paths = vec![
        "mine/b.md",
        "mine/dest",
        "mine/dest/a.md",
        "mine/dest/folder/child.md",
        "mine/b.md",
        "shared",
    ];
    #[cfg(unix)]
    del_paths.push("mine/sym.md");

    let (st, res) = call(
        &a,
        "POST",
        "/api/space/batch",
        json_body(json!({"action": "delete", "paths": del_paths})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{res}");
    assert_eq!(res["succeeded"], json!(["mine/b.md", "mine/dest"]));
    let failed_paths: Vec<&str> = res["failed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["path"].as_str())
        .collect();
    assert!(failed_paths.contains(&"shared"), "{res}");
    #[cfg(unix)]
    assert!(failed_paths.contains(&"mine/sym.md"), "{res}");
    assert!(!failed_paths.contains(&"mine/dest/a.md"), "{res}");
    assert!(
        !failed_paths.contains(&"mine/dest/folder/child.md"),
        "{res}"
    );
    assert!(!mine_root.join("b.md").exists());
    assert!(!mine_root.join("dest").exists());
    #[cfg(unix)]
    assert!(dir.path().join("external.md").exists());
}

#[tokio::test]
async fn recent_excludes_soft_deleted_bots() {
    let (a, dir) = fixture();
    let active_project = dir.path().join("bot-active");
    let deleted_project = dir.path().join("bot-deleted");
    {
        let c = a.db.lock().unwrap();
        for (id, name, project) in [
            ("b-active", "Active", &active_project),
            ("b-deleted", "Deleted", &deleted_project),
        ] {
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES(?1,?2,'codex',?3)",
                [id, name, project.to_str().unwrap()],
            )
            .unwrap();
            c.execute(
                "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES(?1,?2)",
                [id, project.to_str().unwrap()],
            )
            .unwrap();
        }
        c.execute(
            "INSERT INTO bot_metadata(bot_id, deleted_at) VALUES('b-deleted', '2026-12-07T00:00:00Z')",
            [],
        )
        .unwrap();
    }
    write_at_mtime(
        &active_project.join("outputs/live.md"),
        b"live",
        1_700_000_100,
    );
    write_at_mtime(
        &deleted_project.join("outputs/stale.md"),
        b"stale",
        1_700_009_000,
    );

    let (status, body) = call(&a, "GET", "/api/space/recent", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let got_paths: Vec<&str> = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["path"].as_str())
        .collect();
    assert_eq!(got_paths, ["bots/b-active/outputs/live.md"], "{body}");

    let (status, bots_list) = call(&a, "GET", "/api/space?path=bots", None).await;
    assert_eq!(status, StatusCode::OK, "{bots_list}");
    assert_eq!(paths(&bots_list), ["bots/b-active"]);
}

#[tokio::test]
async fn recent_noisy_bot_does_not_starve_other_sources() {
    let (a, dir) = fixture();
    let mine_root = dir.path().join("Genmubot");
    let noisy_project = dir.path().join("bot-noisy");
    let quiet_project = dir.path().join("bot-quiet");
    let company_root = dir.path().join("files");

    {
        let c = a.db.lock().unwrap();
        for (id, name, project) in [
            ("b1-noisy", "Noisy", &noisy_project),
            ("b2-quiet", "Quiet", &quiet_project),
        ] {
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES(?1,?2,'codex',?3)",
                [id, name, project.to_str().unwrap()],
            )
            .unwrap();
            c.execute(
                "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES(?1,?2)",
                [id, project.to_str().unwrap()],
            )
            .unwrap();
        }
    }

    let noisy_out = noisy_project.join("outputs");
    std::fs::create_dir_all(&noisy_out).unwrap();
    for i in 0..(recent::MAX_VISITED + 50) {
        std::fs::File::create(noisy_out.join(format!("item-{i:04}.txt"))).unwrap();
    }

    let future = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    write_at_mtime(
        &quiet_project.join("outputs/fresh.md"),
        b"quiet",
        future + 3,
    );
    write_at_mtime(&mine_root.join("fresh.md"), b"mine", future + 2);
    write_at_mtime(
        &company_root.join("Contracts/fresh.pdf"),
        b"%PDF-1.4",
        future + 1,
    );

    let (status, body) = call(&a, "GET", "/api/space/recent", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let top_three: Vec<&str> = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .take(3)
        .filter_map(|i| i["path"].as_str())
        .collect();
    assert_eq!(
        top_three,
        [
            "bots/b2-quiet/outputs/fresh.md",
            "mine/fresh.md",
            "files/Contracts/fresh.pdf",
        ],
        "{body}"
    );
}

#[tokio::test]
async fn batch_move_requires_existing_directory_destination() {
    let (a, dir) = fixture();
    let mine_root = dir.path().join("Genmubot");
    std::fs::create_dir_all(mine_root.join("sub")).unwrap();
    std::fs::write(mine_root.join("sub/a.md"), "a").unwrap();
    std::fs::write(mine_root.join("file.md"), "not a dir").unwrap();

    // Nonexistent nested destination fails with 404 and is not created.
    let (st, body) = call(
        &a,
        "POST",
        "/api/space/batch",
        json_body(json!({
            "action": "move",
            "paths": ["mine/sub/a.md"],
            "to": "mine/missing-dest"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{body}");
    assert!(!mine_root.join("missing-dest").exists());
    assert!(mine_root.join("sub/a.md").exists());

    // Existing regular file destination fails with 400 rather than 200 with per-item failures.
    let (st, body) = call(
        &a,
        "POST",
        "/api/space/batch",
        json_body(json!({
            "action": "move",
            "paths": ["mine/sub/a.md"],
            "to": "mine/file.md"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "这不是文件夹");
    assert!(mine_root.join("sub/a.md").exists());

    // Symlinked directory destination is rejected with 404.
    #[cfg(unix)]
    {
        let external = dir.path().join("outside-dest");
        std::fs::create_dir_all(&external).unwrap();
        std::os::unix::fs::symlink(&external, mine_root.join("link-dest")).unwrap();
        let (st, body) = call(
            &a,
            "POST",
            "/api/space/batch",
            json_body(json!({
                "action": "move",
                "paths": ["mine/sub/a.md"],
                "to": "mine/link-dest"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{body}");
        assert!(mine_root.join("sub/a.md").exists());
    }

    // Moving to depth-0 root `mine` still succeeds.
    let (st, body) = call(
        &a,
        "POST",
        "/api/space/batch",
        json_body(json!({
            "action": "move",
            "paths": ["mine/sub/a.md"],
            "to": "mine"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["succeeded"], json!(["mine/sub/a.md"]));
    assert!(mine_root.join("a.md").exists());
}

#[tokio::test]
async fn a_watch_follows_a_move_and_hears_of_what_is_put_back() {
    let (a, dir) = fixture();
    a.db.lock()
        .unwrap()
        .execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp')",
        )
        .unwrap();
    let watch = |path: &str| {
        let made =
            crate::routines::create_watch(&a, &a.db(), "b", "watch", path, "look", true).unwrap();
        made["id"].as_str().unwrap().to_owned()
    };
    let post = |uri: &'static str, body: Value| {
        let a = a.clone();
        async move {
            let (status, said) = call(&a, "POST", uri, json_body(body)).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {said}");
            said
        }
    };
    let at = crate::time_util::now();
    // The path watched, and the files its Bot has yet to be told of.
    let state = |id: &str| -> (String, Vec<String>) {
        crate::routines::tick(&a, at).unwrap();
        a.db()
            .query_row(
                "SELECT path,pending FROM routine_watch WHERE routine_id=?1",
                [id],
                |r| {
                    let pending: Option<String> = r.get(1)?;
                    let pending: live::Changes = pending
                        .map(|text| serde_json::from_str(&text).unwrap())
                        .unwrap_or_default();
                    Ok((r.get(0)?, pending.into_keys().collect()))
                },
            )
            .unwrap()
    };
    let told = |id: &str| {
        a.db()
            .execute(
                "UPDATE routine_watch SET pending=NULL WHERE routine_id=?1",
                [id],
            )
            .unwrap();
    };

    let mine = dir.path().join("Genmubot");
    for folder in ["in_100%", "in_100%2", "other"] {
        std::fs::create_dir(mine.join(folder)).unwrap();
    }
    tools::write(&a, "in_100%/a.md", "one", None, "Sam").unwrap();
    tools::write(&a, "in_100%2/a.md", "one", None, "Sam").unwrap();
    crate::routines::tick(&a, at).unwrap();
    let file = watch("mine/in_100%/a.md");
    let neighbour = watch("mine/in_100%2/a.md");

    // One change already collected and one not yet: both go along with a rename.
    tools::write(&a, "in_100%/a.md", "two", None, "Sam").unwrap();
    assert_eq!(state(&file).1, ["mine/in_100%/a.md"]);
    let named = json!({"path": "mine/in_100%/a.md", "name": "b.md"});
    post("/api/space/rename", named).await;
    assert_eq!(
        state(&file),
        ("mine/in_100%/b.md".into(), vec!["mine/in_100%/b.md".into()])
    );
    told(&file);
    tools::write(&a, "in_100%/b.md", "three", None, "Sam").unwrap();
    tools::moved(&a, "in_100%/b.md", None, Some("c.md")).unwrap();
    assert_eq!(
        state(&file),
        ("mine/in_100%/c.md".into(), vec!["mine/in_100%/c.md".into()])
    );
    told(&file);

    // So does a move of the folder it is in, each way there is to move one.
    let into = json!({"path": "mine/in_100%", "to": "mine/other"});
    post("/api/space/move", into).await;
    assert_eq!(state(&file).0, "mine/other/in_100%/c.md");
    let back = json!({"action": "move", "paths": ["mine/other/in_100%"], "to": "mine"});
    post("/api/space/batch", back).await;
    assert_eq!(state(&file).0, "mine/in_100%/c.md");
    tools::moved(&a, "in_100%/c.md", Some("other"), Some("d.md")).unwrap();
    assert_eq!(state(&file).0, "mine/other/d.md");
    told(&file);
    tools::write(&a, "other/d.md", "four", None, "Sam").unwrap();
    assert_eq!(state(&file).1, ["mine/other/d.md"]);
    assert_eq!(
        state(&neighbour),
        ("mine/in_100%2/a.md".into(), Vec::new()),
        "a name that only starts the same"
    );

    // The Bot that moves what its own routine watches does not wake itself; another Bot does.
    told(&file);
    let by = |id: &str| live::ChangeAuthor::Bot {
        id: id.into(),
        name: "bot".into(),
    };
    tools::moved_by(&a, "other/d.md", Some("in_100%"), None, by("b")).unwrap();
    assert_eq!(state(&file), ("mine/in_100%/d.md".into(), Vec::new()));
    tools::moved_by(&a, "in_100%/d.md", Some("other"), None, by("c")).unwrap();
    assert_eq!(state(&file).1, ["mine/other/d.md"]);

    // A file out of the trash and an earlier version of a spreadsheet are changes too.
    let folder = watch("mine/other");
    std::fs::write(mine.join("other/list.csv"), "a,b\n").unwrap();
    let edits = json!([{"sheet": "", "row": 0, "col": 0, "value": "x"}]);
    let edit = json!({"path": "mine/other/list.csv", "edits": edits});
    post("/api/space/sheet", edit).await;
    state(&folder);
    told(&folder);
    let uri = format!("/api/space/history?path={}", enc("mine/other/list.csv"));
    let (_, versions) = call(&a, "GET", &uri, None).await;
    let first = versions["versions"].as_array().unwrap().last().unwrap()["id"].clone();
    let earlier = json!({"path": "mine/other/list.csv", "id": first});
    post("/api/space/history/restore", earlier).await;
    assert_eq!(state(&folder).1, ["mine/other/list.csv"]);
    told(&folder);
    post("/api/space/delete", json!({"path": "mine/other/list.csv"})).await;
    assert!(state(&folder).1.is_empty());
    let (_, trash) = call(&a, "GET", "/api/space/trash", None).await;
    let kept = json!({"id": trash["items"][0]["id"]});
    post("/api/space/trash/restore", kept).await;
    assert_eq!(state(&folder).1, ["mine/other/list.csv"]);
}
