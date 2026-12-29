use super::*;
use http_body_util::BodyExt;
pub(super) fn fixture() -> (App, tempfile::TempDir) {
    let d = tempfile::tempdir().unwrap();
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex',?1),('other','Other','codex',?1)",
        [d.path().to_str().unwrap()],
    )
    .unwrap();
    (app(c), d)
}
async fn put(a: &App, name: &str, text: &str, key: Option<&str>) -> Result<Value, ApiError> {
    put_in(a, "", name, text, key).await
}
async fn put_in(
    a: &App,
    thread: &str,
    name: &str,
    text: &str,
    key: Option<&str>,
) -> Result<Value, ApiError> {
    upload(
        State(a.clone()),
        Path("b".into()),
        Query(Upload {
            filename: name.into(),
            request_id: key.map(str::to_owned),
            thread: thread.into(),
        }),
        axum::body::Bytes::copy_from_slice(text.as_bytes()),
    )
    .await
    .map(|v| v.0)
}
fn send_all(a: &App, ids: &[String]) {
    let mut c = a.db.lock().unwrap();
    let bot = bot_workbench::bot(a, &c, "b").unwrap();
    let items = prepare(&c, &bot, "", ids).unwrap();
    let tx = c.transaction().unwrap();
    tx.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','question','stopped','k')",[]).unwrap();
    attach(&tx, "t", &items).unwrap();
    tx.commit().unwrap();
}
#[tokio::test]
async fn mail_header_survives_upload_retry_draft_and_sent_history_without_a_mailbox() {
    let (a, _d) = fixture();
    let raw = concat!(
        "X-Genmubot-Mail: 1\r\nSubject: Re: meeting / 週報\r\n",
        "From: Morgan <morgan@example.test>\r\nTo: guest@example.test\r\n",
        "Date: Tue, 15 Dec 2026 10:30:00 +0900\r\n\r\nThe private text."
    );
    let file = put(&a, "meeting.eml", raw, Some("mail-1")).await.unwrap();
    let summary = json!({"subject":"Re: meeting / 週報","from":"Morgan <morgan@example.test>","date":"2026-12-15T01:30:00Z"});
    assert_eq!(file["mail"], summary);
    assert_eq!(
        put(&a, "meeting.eml", raw, Some("mail-1")).await.unwrap(),
        file
    );
    let drafts = list(
        State(a.clone()),
        Path("b".into()),
        Query(ListQuery {
            status: Some("draft".into()),
            ..ListQuery::default()
        }),
    )
    .await
    .unwrap();
    assert_eq!(drafts["attachments"][0]["mail"], summary);
    let note = put(&a, "meeting.md", raw, None).await.unwrap();
    let plain = put(&a, "notes.eml", "Subject: Other\r\n\r\nText", None)
        .await
        .unwrap();
    assert!(note.get("mail").is_none() && plain.get("mail").is_none());
    send_all(
        &a,
        &[
            file["id"].as_str().unwrap().to_owned(),
            note["id"].as_str().unwrap().to_owned(),
        ],
    );
    let c = a.db.lock().unwrap();
    let files = for_task(&c, "t").unwrap();
    assert_eq!(files[0]["mail"], summary);
    assert!(files[1].get("mail").is_none());
    assert_eq!(for_tasks(&c, &["t"]).unwrap()["t"], files);
}

#[tokio::test]
async fn chat_secrets_are_refused_before_draft_bytes_or_files_are_saved() {
    let (a, d) = fixture();
    for project in [d.path().to_str().unwrap(), ""] {
        a.db()
            .execute("UPDATE bots SET project=?1 WHERE id='b'", [project])
            .unwrap();
        let error = put(
            &a,
            "note.txt",
            "before\n-----BEGIN OPENSSH PRIVATE KEY-----\nfixture",
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(
            (error.0, error.1.as_str()),
            (StatusCode::BAD_REQUEST, crate::chat_secrets::REJECTED)
        );
        let count: i64 = a
            .db()
            .query_row("SELECT COUNT(*) FROM attachments", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
        assert!(!d.path().join(ATTACHMENTS).exists());
    }
    assert!(
        put(&a, "id_ed25519.pub", "ssh-ed25519 Zml4dHVyZQ== test", None)
            .await
            .is_ok()
    );
}

#[test]
fn display_names_cannot_become_paths() {
    for name in ["a.txt", "表格.xlsx", "photo.PNG", ".env"] {
        validate_name(name).unwrap();
    }
    for name in ["", "..", ".", "../a.txt", "C:\\a.txt", "a\n.txt"] {
        assert!(validate_name(name).is_err(), "{name}");
    }
    assert!(
        serde_json::from_value::<Upload>(json!({"filename":"a.txt","path":"/etc/passwd"})).is_err()
    );
}

#[tokio::test]
async fn files_land_in_the_project_and_retries_stay_single() {
    let (a, d) = fixture();
    let first = put(&a, "a.txt", "hello", Some("upload-one")).await.unwrap();
    let retry = put(&a, "a.txt", "hello", Some("upload-one")).await.unwrap();
    assert_eq!(first, retry);
    let path = first["stored_path"].as_str().unwrap();
    assert_eq!(
        std::fs::read_to_string(d.path().join(path)).unwrap(),
        "hello"
    );
    assert_eq!(
        std::fs::read_to_string(d.path().join(".genmubot/.gitignore")).unwrap(),
        "*\n"
    );
    assert_eq!(
        put(&a, "a.txt", "changed", Some("upload-one"))
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    let drafts = list(
        State(a.clone()),
        Path("b".into()),
        Query(ListQuery {
            status: Some("draft".into()),
            ..ListQuery::default()
        }),
    )
    .await
    .unwrap();
    assert_eq!(drafts["attachments"].as_array().unwrap().len(), 1);
    let id = first["id"].as_str().unwrap().to_string();
    // The box shows a picture before it is sent.
    assert!(download(
        State(a.clone()),
        Path(("b".into(), id.clone())),
        Query(DownloadQuery { inline: false }),
        HeaderMap::new()
    )
    .await
    .is_ok());
    let _ = delete(State(a.clone()), Path(("b".into(), id)), HeaderMap::new())
        .await
        .unwrap();
    assert!(!d.path().join(path).exists());
    for i in 0..10 {
        put(&a, &format!("{i}.txt"), "x", None).await.unwrap();
    }
    assert!(put(&a, "eleven.txt", "x", None).await.is_err());
    assert!(put_in(&a, "tab", "one.txt", "x", None).await.is_ok());
    assert_eq!(
        a.db.lock()
            .unwrap()
            .query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}
#[tokio::test]
async fn draft_attachments_follow_their_conversation_until_sent() {
    let (a, _d) = fixture();
    let main = put(&a, "main.txt", "one", None).await.unwrap();
    let file = put_in(&a, "first-tab", "tab.txt", "two", Some("upload-two"))
        .await
        .unwrap();
    let id = file["id"].as_str().unwrap();
    let drafts = |thread: &str| {
        list(
            State(a.clone()),
            Path("b".into()),
            Query(ListQuery {
                status: Some("draft".into()),
                thread: thread.into(),
            }),
        )
    };
    assert_eq!(
        drafts("").await.unwrap()["attachments"][0]["id"],
        main["id"]
    );
    assert_eq!(
        drafts("first-tab").await.unwrap()["attachments"][0]["id"],
        id
    );
    assert_eq!(drafts("other-tab").await.unwrap()["attachments"], json!([]));
    assert_eq!(
        put_in(&a, "other-tab", "tab.txt", "two", Some("upload-two"))
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        put_in(&a, "first-tab", "tab.txt", "two", Some("upload-two"))
            .await
            .unwrap(),
        file
    );
    {
        let c = a.db.lock().unwrap();
        let tabs: i64 = c
            .query_row("SELECT count(*) FROM bot_threads", [], |row| row.get(0))
            .unwrap();
        assert_eq!(tabs, 0);
        // Keep send from launching a real worker in this fixture.
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('busy','b','','running','busy')", []).unwrap();
    }
    let send_file = |thread: &str| {
        let message = serde_json::from_value(
            json!({"content":"read this","request_id":"send-two","thread":thread,"attachment_ids":[id]}),
        )
        .unwrap();
        bot_workbench::send(State(a.clone()), Path("b".into()), Json(message))
    };
    assert_eq!(send_file("").await.unwrap_err().0, StatusCode::NOT_FOUND);
    let sent = send_file("first-tab").await.unwrap();
    assert_eq!(sent["message"]["attachments"][0]["id"], id);
    assert_eq!(drafts("first-tab").await.unwrap()["attachments"], json!([]));
    let c = a.db.lock().unwrap();
    let bot = bot_workbench::bot(&a, &c, "b").unwrap();
    assert!(prepare(&c, &bot, "", &[id.into()]).is_ok());
}
#[cfg(unix)]
#[tokio::test]
async fn a_groups_file_waits_in_the_database_until_a_member_needs_it() {
    let (a, dir) = fixture();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('room','群','room','')",
            [],
        )
        .unwrap();
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','room','p','completed','t')", [])
            .unwrap();
    }
    let file = upload(
        State(a.clone()),
        Path("room".into()),
        Query(Upload {
            filename: "a.txt".into(),
            request_id: None,
            thread: String::new(),
        }),
        "hi".into(),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(
        bytes(&a, "room", file["id"].as_str().unwrap())
            .await
            .unwrap(),
        b"hi"
    );
    let c = a.db.lock().unwrap();
    let room = bot_workbench::bot(&a, &c, "room").unwrap();
    let items = prepare(&c, &room, "", &[file["id"].as_str().unwrap().to_owned()]).unwrap();
    attach(&c, "t", &items).unwrap();
    // An older message could already contain a protected file when this worker starts.
    let old = b"-----BEGIN OPENSSH PRIVATE KEY-----";
    c.execute("INSERT INTO attachments(id,bot_id,filename,content,size_bytes,sha256,status) VALUES('old-file','room','old.txt',?1,?2,'fixture','sent')", params![old.as_slice(), old.len() as i64]).unwrap();
    c.execute("INSERT INTO task_attachments VALUES('t','old-file',1)", [])
        .unwrap();
    let project = dir.path().to_str().unwrap();
    let copied = hand_over(&a, &c, "t", project).unwrap();
    assert_eq!(copied.len(), 1);
    assert!(!dir.path().join(ATTACHMENTS).join("old-file").exists());
    assert_eq!(std::fs::read(dir.path().join(&copied[0])).unwrap(), b"hi");
    assert_eq!(hand_over(&a, &c, "t", project).unwrap(), copied);
    #[cfg(target_os = "linux")]
    {
        // On a server that several people use, a folder swapped for a link holds nothing.
        let folder = dir.path().join(&copied[0]).parent().unwrap().to_owned();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::rename(&folder, &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &folder).unwrap();
        workspace_files::with_shared_fs(|| {
            assert!(hand_over(&a, &c, "t", project).unwrap().is_empty());
        });
    }
}
#[cfg(unix)]
#[tokio::test]
async fn a_planted_symlink_cannot_redirect_uploads() {
    let (a, d) = fixture();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join(".genmubot")).unwrap();
    std::os::unix::fs::symlink(outside.path(), d.path().join(".genmubot/attachments")).unwrap();
    assert!(put(&a, "a.txt", "x", None).await.is_err());
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn a_parent_symlink_cannot_create_an_outside_attachment_directory() {
    let (a, d) = fixture();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), d.path().join(".genmubot")).unwrap();
    assert!(put(&a, "a.txt", "x", None).await.is_err());
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
}
#[cfg(unix)]
#[tokio::test]
async fn a_dangling_ignore_symlink_cannot_write_outside_the_project() {
    let (a, d) = fixture();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join(".genmubot")).unwrap();
    let target = outside.path().join("new-file");
    std::os::unix::fs::symlink(&target, d.path().join(".genmubot/.gitignore")).unwrap();
    assert!(put(&a, "a.txt", "x", None).await.is_err());
    assert!(!target.exists());
}
#[cfg(unix)]
#[tokio::test]
async fn deleting_a_draft_never_follows_a_replaced_attachment_parent() {
    let (a, d) = fixture();
    let file = put(&a, "a.txt", "x", None).await.unwrap();
    let id = file["id"].as_str().unwrap().to_owned();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(outside.path().join("attachments").join(&id)).unwrap();
    let target = outside.path().join("attachments").join(&id).join("keep");
    std::fs::write(&target, "safe").unwrap();
    std::fs::rename(d.path().join(".genmubot"), d.path().join("original")).unwrap();
    std::os::unix::fs::symlink(outside.path(), d.path().join(".genmubot")).unwrap();
    assert!(delete(
        State(a.clone()),
        Path(("b".into(), id.clone())),
        HeaderMap::new()
    )
    .await
    .is_err());
    assert_eq!(std::fs::read_to_string(target).unwrap(), "safe");
    assert!(get(&a.db.lock().unwrap(), "b", &id).is_ok());
}
#[tokio::test]
async fn sent_files_are_scoped_retained_and_served_safely() {
    let (a, _d) = fixture();
    let text = "<script>not executed</script>\n你好";
    let uploaded = put(&a, "page.html", text, Some("safe-retry"))
        .await
        .unwrap();
    let id = uploaded["id"].as_str().unwrap().to_string();
    let image = put(&a, "photo.png", "png bytes", None).await.unwrap();
    let picture = image["id"].as_str().unwrap().to_string();
    let vector = put(&a, "logo.svg", "<svg onload=x>", None).await.unwrap();
    let drawing = vector["id"].as_str().unwrap().to_string();
    {
        let c = a.db.lock().unwrap();
        let other = bot_workbench::bot(&a, &c, "other").unwrap();
        assert_eq!(
            prepare(&c, &other, "", std::slice::from_ref(&id))
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND
        );
        let bot = bot_workbench::bot(&a, &c, "b").unwrap();
        assert!(prepare(&c, &bot, "", &[id.clone(), id.clone()]).is_err());
    }
    send_all(&a, &[id.clone(), picture.clone(), drawing.clone()]);
    {
        let c = a.db.lock().unwrap();
        assert_eq!(for_task(&c, "t").unwrap()[0]["status"], "sent");
        assert!(c
            .execute("UPDATE attachments SET status='draft' WHERE id=?1", [&id])
            .is_err());
        assert!(c
            .execute("DELETE FROM attachments WHERE id=?1", [&id])
            .is_err());
    }
    assert_eq!(
        delete(
            State(a.clone()),
            Path(("b".into(), id.clone())),
            HeaderMap::new()
        )
        .await
        .unwrap_err()
        .0,
        StatusCode::CONFLICT
    );
    let fetch = |bot: &str, id: &str, inline| {
        download(
            State(a.clone()),
            Path((bot.to_string(), id.to_string())),
            Query(DownloadQuery { inline }),
            HeaderMap::new(),
        )
    };
    assert_eq!(
        fetch("other", &id, false).await.unwrap_err().0,
        StatusCode::NOT_FOUND
    );
    let response = fetch("b", &id, true).await.unwrap();
    assert_eq!(
        response.headers()["content-type"],
        "application/octet-stream"
    );
    assert!(response.headers()["content-disposition"]
        .to_str()
        .unwrap()
        .starts_with("attachment"));
    assert_eq!(response.headers()["x-content-type-options"], "nosniff");
    assert_eq!(
        response.into_body().collect().await.unwrap().to_bytes(),
        text.as_bytes()
    );
    let response = fetch("b", &picture, true).await.unwrap();
    assert_eq!(response.headers()["content-type"], "image/png");
    assert_eq!(response.headers()["content-disposition"], "inline");
    let response = fetch("b", &drawing, true).await.unwrap();
    assert_eq!(
        response.headers()["content-type"],
        "application/octet-stream"
    );
}
#[tokio::test]
async fn workspace_browsing_stays_inside_the_project() {
    let (a, d) = fixture();
    let native_folder = FsPath::new("reports").join("drafts");
    std::fs::create_dir_all(d.path().join(&native_folder)).unwrap();
    std::fs::write(d.path().join(&native_folder).join("week.md"), "周报").unwrap();
    std::fs::write(d.path().join(".env"), "SECRET=1").unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("private"), "x").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), d.path().join("escape")).unwrap();
    let listing = |path: &str| {
        files(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Query(FileQuery {
                path: path.into(),
                inline: false,
            }),
        )
    };
    let top = listing("").await.unwrap();
    assert_eq!(top["entries"].as_array().unwrap().len(), 1);
    assert_eq!(top["entries"][0]["path"], "reports");
    let reports = listing("reports").await.unwrap();
    let drafts_path = reports["entries"][0]["path"].as_str().unwrap();
    assert_eq!(drafts_path, "reports/drafts");
    let drafts = listing(drafts_path).await.unwrap();
    assert_eq!(drafts["entries"][0]["path"], "reports/drafts/week.md");
    // Previously returned Windows paths can still be sent to the API.
    assert_eq!(
        listing(&native_folder.to_string_lossy()).await.unwrap().0,
        drafts.0
    );
    let get = |path: &str| {
        file_download(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Query(FileQuery {
                path: path.into(),
                inline: false,
            }),
        )
    };
    assert!(get(drafts["entries"][0]["path"].as_str().unwrap())
        .await
        .is_ok());
    #[cfg(unix)]
    {
        let name = r"notes\2026.md";
        std::fs::write(d.path().join(&native_folder).join(name), "x").unwrap();
        let drafts = listing(drafts_path).await.unwrap();
        let literal = drafts["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == name)
            .unwrap();
        let path = literal["path"].as_str().unwrap();
        assert_eq!(path, r"reports/drafts/notes\2026.md");
        assert!(get(path).await.is_ok());
    }
    for path in ["../x", "/etc/passwd", "reports/../../x", "escape/private"] {
        assert!(get(path).await.is_err(), "{path}");
    }
}

/// A Bot can write its folder: a link it puts anywhere on the way, the folder itself included,
/// is never followed to read or write another person's files.
#[cfg(unix)]
#[test]
fn reads_and_writes_in_a_bots_folder_never_follow_a_link() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    let theirs = root.join("theirs");
    std::fs::create_dir(&theirs).unwrap();
    std::fs::write(theirs.join("credentials.json"), "secret").unwrap();
    let bot = root.join("bot");
    std::fs::create_dir(&bot).unwrap();
    symlink(theirs.join("credentials.json"), bot.join("MEMORY.md")).unwrap();
    symlink(&theirs, root.join("swapped")).unwrap();

    assert_eq!(
        workspace_files::read_text_strict(&bot.join("MEMORY.md"), 1 << 20),
        None
    );
    let through = root.join("swapped/credentials.json");
    assert_eq!(workspace_files::read_text_strict(&through, 1 << 20), None);
    assert!(workspace_files::write_strict(&through, b"x").is_err());
    assert_eq!(
        std::fs::read_to_string(theirs.join("credentials.json")).unwrap(),
        "secret"
    );

    // The link itself is replaced, not written through; the folder's group keeps its access.
    std::fs::set_permissions(&bot, std::fs::Permissions::from_mode(0o770)).unwrap();
    workspace_files::write_strict(&bot.join("MEMORY.md"), b"mine").unwrap();
    assert_eq!(
        workspace_files::read_text_strict(&bot.join("MEMORY.md"), 1 << 20).as_deref(),
        Some("mine")
    );
    assert_eq!(
        std::fs::read_to_string(theirs.join("credentials.json")).unwrap(),
        "secret"
    );
    // A name as long as a disk takes leaves no room to build another from it.
    let long = bot.join("n".repeat(255));
    workspace_files::write_strict(&long, b"long").unwrap();
    std::fs::remove_file(long).unwrap();
    let mode = std::fs::metadata(bot.join("MEMORY.md"))
        .unwrap()
        .permissions()
        .mode();
    // Group write too, as far as the umask lets it (the team service's leaves it).
    assert_eq!(mode & 0o040, 0o040);
    assert_eq!(std::fs::read_dir(&bot).unwrap().count(), 1);
}

#[tokio::test]
async fn delivered_bytes_match_the_record_even_after_same_size_replacement() {
    use sha2::Digest;
    let (a, d) = fixture();
    let file = put(&a, "a.txt", "hello", None).await.unwrap();
    assert_eq!(
        file["sha256"],
        format!("{:x}", sha2::Sha256::digest(b"hello"))
    );
    for size in [0, 55, 56, 63, 64, 65, 1024 * 1024] {
        let bytes = vec![0xa5; size];
        assert_eq!(
            content_sha256(&bytes),
            format!("{:x}", sha2::Sha256::digest(&bytes))
        );
    }
    let id = file["id"].as_str().unwrap();
    let path = d.path().join(file["stored_path"].as_str().unwrap());
    for text in ["hello", "hello!", "HELLO", "", "hello"] {
        std::fs::write(&path, text).unwrap();
        let data = bytes(&a, "b", id).await;
        if text == "hello" {
            assert_eq!(data.unwrap(), b"hello");
        } else {
            assert!(data.is_err(), "unexpected receipt for {text:?}");
        }
    }
    std::fs::remove_file(path).unwrap();
    assert!(bytes(&a, "b", id).await.is_err());
}

struct SharedTeamTestHooks;

impl crate::hooks::PolicyHooks for SharedTeamTestHooks {
    fn caps(&self, _: &App) -> Option<std::sync::Arc<crate::hooks::Caps>> {
        Some(Default::default())
    }

    fn admin(&self, headers: &HeaderMap) -> bool {
        headers
            .get("x-test-admin")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v == "1")
    }

    fn author(&self, _a: &App, headers: &HeaderMap) -> Option<(String, String)> {
        let user = headers
            .get(crate::hooks::TEAM_USER_HEADER)
            .and_then(|v| v.to_str().ok())?;
        Some((user.to_owned(), user.to_owned()))
    }

    fn central_can_see_thread(&self, _a: &App, headers: &HeaderMap, thread: &str) -> bool {
        if self.admin(headers) {
            return true;
        }
        let Some(user) = headers
            .get(crate::hooks::TEAM_USER_HEADER)
            .and_then(|v| v.to_str().ok())
        else {
            return false;
        };
        // Unnamed, it is the conversation the team shares.
        matches!(thread, "" | "main") || thread == format!("u-{user}")
    }
}

impl crate::hooks::ExecutionHooks for SharedTeamTestHooks {
    fn workload_child(&self, _root: &FsPath, path: &FsPath) -> std::io::Result<PathBuf> {
        path.canonicalize()
    }
}

impl crate::hooks::ServerHooks for SharedTeamTestHooks {
    fn execution(&self) -> &dyn crate::hooks::ExecutionHooks {
        self
    }
    fn policy(&self) -> &dyn crate::hooks::PolicyHooks {
        self
    }
}

fn member_headers(user: &str, admin: bool) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(crate::hooks::TEAM_USER_HEADER, user.parse().unwrap());
    if admin {
        h.insert("x-test-admin", "1".parse().unwrap());
    }
    h
}

#[tokio::test]
async fn shared_workbench_isolates_member_attachments_mail_summaries_and_draft_uploads() {
    let (mut a, d) = fixture();
    a.hooks = Arc::new(SharedTeamTestHooks);
    a.team_user = Some(crate::hooks::CENTRAL_WORKBENCH.into());
    let project = d.path().canonicalize().unwrap();
    a.db.lock()
        .unwrap()
        .execute(
            "UPDATE bots SET project=?1 WHERE id='b'",
            [project.to_str().unwrap()],
        )
        .unwrap();
    std::fs::write(project.join("workspace-note.md"), "shared workspace doc").unwrap();

    let alice = member_headers("alice", false);
    let bob = member_headers("bob", false);
    let admin = member_headers("boss", true);

    // 1. Member B cannot upload drafts or attach workspace files into Alice's u-alice thread.
    for forbidden_thread in ["u-alice"] {
        let up = upload_route(
            State(a.clone()),
            Path("b".into()),
            bob.clone(),
            Query(Upload {
                filename: "injected.txt".into(),
                request_id: None,
                thread: forbidden_thread.into(),
            }),
            axum::body::Bytes::from_static(b"nope"),
        )
        .await;
        assert_eq!(
            up.unwrap_err().0,
            StatusCode::NOT_FOUND,
            "thread={forbidden_thread}"
        );

        let ws = draft_from_workspace(
            State(a.clone()),
            Path("b".into()),
            bob.clone(),
            Query(workspace_files::WorkspaceAttachment {
                path: "workspace-note.md".into(),
                thread: forbidden_thread.into(),
            }),
        )
        .await;
        assert_eq!(
            ws.unwrap_err().0,
            StatusCode::NOT_FOUND,
            "ws thread={forbidden_thread}"
        );
    }

    // 2. Alice uploads a private .eml mail attachment in u-alice and a shared doc in main, then sends both.
    let raw_mail = concat!(
        "X-Genmubot-Mail: 1\r\nSubject: Confidential Acquisition\r\n",
        "From: CEO <ceo@example.test>\r\nTo: alice@example.test\r\n",
        "Date: Tue, 15 Dec 2026 10:30:00 +0900\r\n\r\nTop secret body."
    );
    let alice_draft = upload_route(
        State(a.clone()),
        Path("b".into()),
        alice.clone(),
        Query(Upload {
            filename: "deal.eml".into(),
            request_id: None,
            thread: "u-alice".into(),
        }),
        axum::body::Bytes::copy_from_slice(raw_mail.as_bytes()),
    )
    .await
    .unwrap()
    .0;
    let alice_id = alice_draft["id"].as_str().unwrap().to_owned();
    assert_eq!(alice_draft["mail"]["subject"], "Confidential Acquisition");

    // Bob cannot list Alice's drafts in u-alice.
    let bob_drafts = list_route(
        State(a.clone()),
        Path("b".into()),
        bob.clone(),
        Query(ListQuery {
            status: Some("draft".into()),
            thread: "u-alice".into(),
        }),
        None,
    )
    .await;
    assert_eq!(bob_drafts.unwrap_err().0, StatusCode::NOT_FOUND);

    let main_draft = upload_route(
        State(a.clone()),
        Path("b".into()),
        alice.clone(),
        Query(Upload {
            filename: "public.txt".into(),
            request_id: None,
            thread: "main".into(),
        }),
        axum::body::Bytes::from_static(b"team public"),
    )
    .await
    .unwrap()
    .0;
    let main_id = main_draft["id"].as_str().unwrap().to_owned();

    // Mark both attachments sent in their respective threads.
    {
        let mut c = a.db.lock().unwrap();
        let bot = bot_workbench::bot(&a, &c, "b").unwrap();
        let a_items = prepare(&c, &bot, "u-alice", std::slice::from_ref(&alice_id)).unwrap();
        let m_items = prepare(&c, &bot, "main", std::slice::from_ref(&main_id)).unwrap();
        let tx = c.transaction().unwrap();
        tx.execute_batch(
            "INSERT INTO bot_threads(id,bot_id) VALUES('u-alice','b'),('main','b'),('u-bob','b');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES
               ('t-alice','b','p','completed','ka'),
               ('t-main','b','p','completed','km');
             INSERT INTO thread_tasks(task_id,thread_id) VALUES
               ('t-alice','u-alice'),
               ('t-main','main');",
        )
        .unwrap();
        attach(&tx, "t-alice", &a_items).unwrap();
        attach(&tx, "t-main", &m_items).unwrap();
        tx.commit().unwrap();
    }

    // 3. Bob listing sent attachments sees ONLY main, never Alice's u-alice file or .eml summary.
    let bob_sent = list_route(
        State(a.clone()),
        Path("b".into()),
        bob.clone(),
        Query(ListQuery::default()),
        None,
    )
    .await
    .unwrap()
    .0;
    let bob_ids: Vec<&str> = bob_sent["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["id"].as_str())
        .collect();
    assert_eq!(bob_ids, [main_id.as_str()]);
    assert!(!bob_sent.to_string().contains("Confidential Acquisition"));

    // Alice sees both main and her own u-alice sent attachment; Admin sees all too.
    for viewer in [&alice, &admin] {
        let seen = list_route(
            State(a.clone()),
            Path("b".into()),
            viewer.clone(),
            Query(ListQuery::default()),
            None,
        )
        .await
        .unwrap()
        .0;
        assert_eq!(seen["attachments"].as_array().unwrap().len(), 2);
    }

    // Bob CAN attach workspace files into his own u-bob thread.
    let bob_ws = draft_from_workspace(
        State(a.clone()),
        Path("b".into()),
        bob.clone(),
        Query(workspace_files::WorkspaceAttachment {
            path: "workspace-note.md".into(),
            thread: "u-bob".into(),
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(bob_ws["filename"], "workspace-note.md");
}

/// The team's shared conversation and a room's are named by no thread, or by an empty one.
#[tokio::test]
async fn a_member_attaches_files_where_the_thread_is_unnamed() {
    let (mut a, d) = fixture();
    a.hooks = Arc::new(SharedTeamTestHooks);
    a.team_user = Some(crate::hooks::CENTRAL_WORKBENCH.into());
    let project = d.path().canonicalize().unwrap();
    std::fs::write(project.join("note.md"), "shared").unwrap();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "UPDATE bots SET project=?1 WHERE id='b'",
            [project.to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('room','Room',?1,'')",
            [rooms::PROVIDER],
        )
        .unwrap();
    }
    let bob = member_headers("bob", false);
    let upload_to = |bot: &str, thread: &str| {
        upload_route(
            State(a.clone()),
            Path(bot.into()),
            bob.clone(),
            Query(Upload {
                filename: "a.txt".into(),
                request_id: None,
                thread: thread.into(),
            }),
            axum::body::Bytes::from_static(b"text"),
        )
    };
    for bot in ["b", "room"] {
        let saved = upload_to(bot, "").await.unwrap().0;
        let drafts = list_route(
            State(a.clone()),
            Path(bot.into()),
            bob.clone(),
            Query(ListQuery {
                status: Some("draft".into()),
                thread: String::new(),
            }),
            None,
        )
        .await
        .unwrap()
        .0;
        assert_eq!(drafts["attachments"][0]["id"], saved["id"], "{bot}");
    }
    let _ = draft_from_workspace(
        State(a.clone()),
        Path("b".into()),
        bob.clone(),
        Query(workspace_files::WorkspaceAttachment {
            path: "note.md".into(),
            thread: String::new(),
        }),
    )
    .await
    .unwrap();
    // Another member's own conversation stays closed.
    let refused = upload_to("b", "u-alice").await.unwrap_err();
    assert_eq!(refused.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn background_send_file_binds_to_owning_conversation_thread_and_isolates_members() {
    let (mut a, d) = fixture();
    a.hooks = Arc::new(SharedTeamTestHooks);
    a.team_user = Some(crate::hooks::CENTRAL_WORKBENCH.into());
    let project = d.path().canonicalize().unwrap();
    a.db.lock()
        .unwrap()
        .execute(
            "UPDATE bots SET project=?1 WHERE id='b'",
            [project.to_str().unwrap()],
        )
        .unwrap();
    std::fs::write(project.join("summary.txt"), "alice background output").unwrap();

    let bg_task = {
        let mut c = a.db.lock().unwrap();
        c.execute_batch(
            "INSERT INTO bot_metadata(bot_id) VALUES('b');
             INSERT INTO bot_threads(id,bot_id) VALUES('u-alice','b'),('u-bob','b');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('fg-alice','b','go','running','k-fg');
             INSERT INTO task_access(task_id,access,computer_use) VALUES('fg-alice','workspace',0);
             INSERT INTO thread_tasks(task_id,thread_id) VALUES('fg-alice','u-alice');",
        )
        .unwrap();
        crate::fleet::background::start(&a, &mut c, "b", "fg-alice", "Generate summary", "Summary")
            .unwrap()
    };

    let shared = share(&a, "b", &bg_task, "summary.txt").await.unwrap();
    let file_id = shared["id"].as_str().unwrap().to_owned();

    // Stored under u-alice's attachment home and bound to u-alice in attachment_threads (not bg:*).
    {
        let c = a.db.lock().unwrap();
        assert_eq!(attachment_thread(&c, &file_id).unwrap(), "u-alice");
    }
    let alice = member_headers("alice", false);
    let bob = member_headers("bob", false);
    assert!(download(
        State(a.clone()),
        Path(("b".into(), file_id.clone())),
        Query(DownloadQuery { inline: false }),
        alice.clone(),
    )
    .await
    .is_ok());
    assert_eq!(
        download(
            State(a.clone()),
            Path(("b".into(), file_id.clone())),
            Query(DownloadQuery { inline: false }),
            bob.clone(),
        )
        .await
        .unwrap_err()
        .0,
        StatusCode::NOT_FOUND
    );
}
