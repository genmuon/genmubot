use super::*;

#[test]
fn windows_workspace_layout_is_a_valid_empty_main_worktree() {
    let project = tempfile::tempdir().unwrap();
    init_plain_repository(project.path()).unwrap();
    assert!(init_plain_repository(project.path()).is_err());
    assert_eq!(
        std::fs::read_to_string(project.path().join(".git/HEAD")).unwrap(),
        "ref: refs/heads/main\n",
    );
    assert!(project.path().join(".git/objects").is_dir());
    assert!(project.path().join(".git/refs").is_dir());
    #[cfg(unix)]
    for (args, expected) in [
        (&["rev-parse", "--is-inside-work-tree"][..], "true"),
        (&["symbolic-ref", "HEAD"][..], "refs/heads/main"),
    ] {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(project.path())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
    }
}
/// A Mac without the developer tools, or a Linux box without Git: the main Bot is still
/// created, in a folder real Git reads as an empty `main` worktree.
#[cfg(unix)]
#[tokio::test]
async fn a_bot_folder_becomes_a_repository_on_a_computer_without_git() {
    let (a, _d) = fixture();
    let project = tempfile::tempdir().unwrap();
    let missing = "/nonexistent/genmubot-no-git";
    assert!(init_own_repository(&a, project.path(), missing).await);
    for (args, expected) in [
        (&["rev-parse", "--is-inside-work-tree"][..], "true"),
        (&["symbolic-ref", "HEAD"][..], "refs/heads/main"),
        (&["config", "core.filemode"][..], "true"),
        (&["status", "--porcelain"][..], ""),
    ] {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(project.path())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
    }
    // A repository that is already there is never written over.
    assert!(!init_own_repository(&a, project.path(), missing).await);
    // With Git on the PATH the result reads the same.
    let with_git = tempfile::tempdir().unwrap();
    assert!(init_own_repository(&a, with_git.path(), "git").await);
    assert_eq!(
        std::fs::read_to_string(with_git.path().join(".git/HEAD")).unwrap(),
        "ref: refs/heads/main\n",
    );
}
fn fixture() -> (App, tempfile::TempDir) {
    let c = Connection::open_in_memory().unwrap();
    super::super::init_db(&c).unwrap();
    c.execute_batch(r#"INSERT INTO provider_choices(id,added) VALUES('claude','["opus[1m]","opus"]'),('cursor','["auto"]');"#).unwrap();
    let d = tempfile::tempdir().unwrap();
    let mut a = app(c);
    a.workspace_root = Arc::new(d.path().join("bot-workspaces"));
    (a, d)
}
#[test]
fn exact_emoji_allowlist_accepts_sequences_not_arbitrary_text() {
    let all: Vec<String> = crate::packed!("emoji-allowed.txt")
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(all.len(), 3944);
    assert!(all.iter().all(|value| valid_emoji(value)));
    for value in ["🤖", "👍🏽", "👩🏿‍💻", "🇨🇳", "👨‍👩‍👧‍👦", "1️⃣"]
    {
        assert!(valid_emoji(value), "{value}");
    }
    for value in [
        "",
        "hello",
        "<img src=x>",
        "🤖🤖",
        " 🤖",
        "👍🏽text",
        "🏽",
        "\u{200d}",
    ] {
        assert!(!valid_emoji(value), "{value}");
    }
    assert!(!valid_emoji(&"🤖".repeat(100)));
}
#[tokio::test]
async fn a_new_bot_asks_once_what_it_is_for() {
    let (a, d) = fixture();
    let new = serde_json::from_value::<NewBot>(json!({"name":"记账","project":d.path()})).unwrap();
    let Json(bot) = create(a.clone(), new).await.unwrap();
    a.shutting_down.store(true, Ordering::SeqCst);
    let admin = ("u1".to_owned(), "张三".to_owned());
    greet(&a, &bot, Some(&admin), "").unwrap();
    greet(&a, &bot, None, "").unwrap();
    let c = a.db.lock().unwrap();
    let (count, origin, prompt, author): (i64, String, String, String) = c
        .query_row(
            "SELECT COUNT(*),MAX(m.origin),MAX(t.prompt),MAX(m.author) FROM bot_messages m JOIN tasks t ON t.id=m.task_id WHERE m.bot_id=?1 AND m.request_id='greet'",
            [bot["id"].as_str().unwrap()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        (count, origin.as_str(), author.as_str()),
        (1, "quiet", "u1")
    );
    assert!(
        prompt.contains("「记账」")
            && prompt.contains("ask_user")
            && prompt.contains(CONNECT_FIRST),
        "{prompt}"
    );
}
#[tokio::test]
async fn a_bot_told_what_it_is_for_writes_that_down_instead_of_asking() {
    let (a, d) = fixture();
    let new = serde_json::from_value::<NewBot>(
        json!({"name":"记账","project":d.path(),"purpose":"每月对账"}),
    )
    .unwrap();
    let purpose = new.purpose.clone();
    let Json(bot) = create(a.clone(), new).await.unwrap();
    a.shutting_down.store(true, Ordering::SeqCst);
    greet_from(&a, &bot, None, Some(false), &purpose).unwrap();
    let (prompt, payload): (String, String) = a.db.lock().unwrap()
        .query_row(
            "SELECT t.prompt,m.payload FROM bot_messages m JOIN tasks t ON t.id=m.task_id WHERE m.bot_id=?1 AND m.request_id='greet'",
            [bot["id"].as_str().unwrap()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(
        prompt.contains("每月对账")
            && prompt.contains("不要问主人还想让你做什么")
            && prompt.contains(CONNECT_FIRST),
        "{prompt}"
    );
    // The first turn may ask for a key only when it is known whose request made the Bot.
    assert_eq!(payload, r#"{"workbench_guest":false}"#);
}
#[tokio::test]
async fn backup_engines_keep_their_order_and_clear() {
    let (a, d) = fixture();
    let new = serde_json::from_value::<NewBot>(json!({"name":"B","project":d.path()})).unwrap();
    let id = create(a.clone(), new).await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let set = |value: Value| {
        patch(
            State(a.clone()),
            Path(id.clone()),
            Json(json!({ "backups": value })),
        )
    };
    assert_eq!(
        set(json!(["opencode", "codex"])).await.unwrap()["backups"],
        json!(["opencode", "codex"])
    );
    assert!(set(json!(["nope"])).await.is_err());
    assert!(set(json!(["codex", "codex"])).await.is_err());
    assert!(set(json!("codex")).await.is_err());
    assert_eq!(backups(&a.db.lock().unwrap(), &id), ["opencode", "codex"]);
    assert_eq!(set(json!([])).await.unwrap()["backups"], json!([]));
    assert!(backups(&a.db.lock().unwrap(), &id).is_empty());
}
#[tokio::test]
async fn emoji_create_patch_persist_and_bind_retry_key() {
    let (a, d) = fixture();
    let make = |emoji: &str| {
        serde_json::from_value::<NewBot>(json!({"name":"Emoji bot","project":d.path(),"avatar_emoji":emoji,"idempotency_key":"emoji-request"})).unwrap()
    };
    let created = create(a.clone(), make("👩🏿‍💻")).await.unwrap();
    assert_eq!(created["avatar_emoji"], "👩🏿‍💻");
    assert_eq!(created["avatar_angle"], ANGLE);
    let id = created["id"].as_str().unwrap().to_string();
    for (angle, ok) in [(30, true), (46, false)] {
        let turned = patch(
            State(a.clone()),
            Path(id.clone()),
            Json(json!({ "avatar_angle": angle })),
        )
        .await;
        assert_eq!(turned.is_ok(), ok);
    }
    assert_eq!(
        bot_workbench::bot(&a, &a.db.lock().unwrap(), &id).unwrap()["avatar_angle"],
        30
    );
    for (color, ok) in [
        ("#12ab9F", true),
        ("", true),
        ("#123", false),
        ("red", false),
    ] {
        let tinted = patch(
            State(a.clone()),
            Path(id.clone()),
            Json(json!({ "avatar_body": color })),
        )
        .await;
        assert_eq!(tinted.is_ok(), ok, "{color}");
    }
    let _ = patch(
        State(a.clone()),
        Path(id.clone()),
        Json(json!({ "avatar_face": "#ffee00" })),
    )
    .await
    .unwrap();
    let tinted = bot_workbench::bot(&a, &a.db.lock().unwrap(), &id).unwrap();
    assert_eq!(tinted["avatar_body"], "");
    assert_eq!(tinted["avatar_face"], "#ffee00");
    assert_eq!(tinted["avatar_material"], "");
    for (material, ok) in [
        ("glass", true),
        ("wood", false),
        ("portrait-claude", true),
        ("portrait-auto-claude", true),
        ("portrait-auto-unknown", false),
        ("felt", true),
    ] {
        let made = patch(
            State(a.clone()),
            Path(id.clone()),
            Json(json!({ "avatar_material": material })),
        )
        .await;
        assert_eq!(made.is_ok(), ok, "{material}");
        if let Ok(saved) = made {
            assert_eq!(saved["avatar_material"], material);
            assert_eq!(
                bot_workbench::bot(&a, &a.db.lock().unwrap(), &id).unwrap()["avatar_material"],
                material
            );
        }
    }
    assert_eq!(
        bot_workbench::bot(&a, &a.db.lock().unwrap(), &id).unwrap()["avatar_material"],
        "felt"
    );
    assert_eq!(create(a.clone(), make("👩🏿‍💻")).await.unwrap()["id"], id);
    assert_eq!(
        create(a.clone(), make("🤖")).await.unwrap_err().0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        create(a.clone(), make("🤖🤖")).await.unwrap_err().0,
        StatusCode::BAD_REQUEST
    );
    for value in ["👍🏽", "🇨🇳", "👨‍👩‍👧‍👦"] {
        let changed = patch(
            State(a.clone()),
            Path(id.clone()),
            Json(json!({"avatar_emoji":value})),
        )
        .await
        .unwrap();
        assert_eq!(changed["avatar_emoji"], value);
        let c = a.db.lock().unwrap();
        init(&c).unwrap();
        assert_eq!(
            bot_workbench::bot(&a, &c, &id).unwrap()["avatar_emoji"],
            value
        );
    }
    for invalid in [
        json!(null),
        json!(1),
        json!("text"),
        json!("🤖🤖"),
        json!("<b>🤖</b>"),
    ] {
        assert_eq!(
            patch(
                State(a.clone()),
                Path(id.clone()),
                Json(json!({"avatar_emoji":invalid}))
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        a.db.lock()
            .unwrap()
            .query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}
#[tokio::test]
async fn a_failed_workspace_import_leaves_no_bot_or_project() {
    let (a, _d) = fixture();
    let new = serde_json::from_value::<NewBot>(json!({"name":"Incomplete import"})).unwrap();
    let result = create_with_workspace(a.clone(), new, |project| {
        std::fs::write(project.join("partial-import"), "synthetic").unwrap();
        Err(bad("Cannot keep the imported key private"))
    })
    .await;
    assert!(result.is_err());
    assert_eq!(std::fs::read_dir(&*a.workspace_root).unwrap().count(), 0);
    assert_eq!(
        a.db.lock()
            .unwrap()
            .query_row("SELECT count(*) FROM bots", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}
#[tokio::test]
async fn name_only_bot_uses_private_owned_main_workspace_and_no_task() {
    let (a, _d) = fixture();
    let make = || {
        serde_json::from_value::<NewBot>(json!({"name":"Observed bot","idempotency_key":"one"}))
            .unwrap()
    };
    let first = create(a.clone(), make()).await.unwrap();
    let second = create(a.clone(), make()).await.unwrap();
    assert_eq!(first["id"], second["id"]);
    assert_eq!(first["provider"], "codex");
    assert_eq!(first["avatar_shape"], "shape_05");
    let path = FsPath::new(first["project"].as_str().unwrap());
    assert_eq!(
        std::fs::read_to_string(path.join(".git/HEAD")).unwrap(),
        "ref: refs/heads/main\n"
    );
    assert_eq!(
        std::fs::read_to_string(path.join("AGENTS.md")).unwrap(),
        seed("zh").0
    );
    assert_eq!(
        std::fs::read_to_string(path.join("CLAUDE.md")).unwrap(),
        "@AGENTS.md\n"
    );
    assert!(path.join("MEMORY.md").is_file() && path.join("skills").is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    }
    let c = a.db.lock().unwrap();
    assert_eq!(
        c.query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(std::fs::read_dir(&*a.workspace_root).unwrap().count(), 1);
    let id = first["id"].as_str().unwrap();
    c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t',?1,'p','completed','k')",[id]).unwrap();
    assert_eq!(
        managed_project(&a, &c, id, path.to_str().unwrap()).as_deref(),
        Some(path)
    );
    assert!(managed_project(&a, &c, id, "/tmp").is_none());
}
#[test]
fn seeding_never_overwrites_what_a_bot_has_written() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("MEMORY.md"), "learned").unwrap();
    seed_workspace(d.path(), "zh").unwrap();
    seed_workspace(d.path(), "zh").unwrap();
    assert_eq!(
        std::fs::read_to_string(d.path().join("MEMORY.md")).unwrap(),
        "learned"
    );
}
#[tokio::test]
async fn access_and_connector_scope_are_per_bot() {
    let (a, d) = fixture();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','Test bot','codex',?1),('other','Other bot','codex',?1)",
            [d.path().to_str().unwrap()],
        )
        .unwrap();
        let default = if cfg!(windows) { "read_only" } else { "full" };
        assert_eq!(bot_workbench::bot(&a, &c, "b").unwrap()["access"], default);
        assert!(widgets_enabled(&c, "other"));
    }
    let b = patch(
        State(a.clone()),
        Path("b".into()),
        Json(json!({"access":"read_only","connectors":["github"],"widgets_enabled":false})),
    )
    .await
    .unwrap();
    assert_eq!(b["access"], "read_only");
    assert_eq!(b["connectors"], json!(["github"]));
    assert_eq!(b["widgets_enabled"], false);
    let b = patch(
        State(a.clone()),
        Path("b".into()),
        Json(json!({"connectors":null})),
    )
    .await
    .unwrap();
    assert!(b["connectors"].is_null());
    assert_eq!(b["widgets_enabled"], false);
    for value in [
        json!({"access":"root"}),
        json!({"connectors":["unknown"]}),
        json!({"connectors":"github"}),
        json!({"widgets_enabled":"false"}),
        json!({"widgets_enabled":null}),
    ] {
        assert!(patch(State(a.clone()), Path("b".into()), Json(value))
            .await
            .is_err());
    }
    let c = a.db.lock().unwrap();
    assert!(widgets_enabled(&c, "other"));
    assert!(!widgets_enabled(&c, "b"));
    for invalid in ["not-json", "null", "{}"] {
        c.execute(
            "UPDATE bot_metadata SET connectors=?1 WHERE bot_id='b'",
            [invalid],
        )
        .unwrap();
        assert_eq!(run_settings(&c, "b").unwrap().1, Some(Vec::new()));
    }
}
#[cfg(windows)]
#[tokio::test]
async fn windows_api_vendors_can_receive_explicit_full_access() {
    for engine in ["codex", "claude"] {
        let (a, d) = fixture();
        a.db.lock().unwrap().execute(
            "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('vendor-test','Vendor',?1,'https://vendor.test/v1','[{\"id\":\"test-model\"}]')", [engine],
        ).unwrap();
        let input = serde_json::from_value::<NewBot>(
            json!({"name":"Windows vendor","provider":engine,"project":d.path()}),
        )
        .unwrap();
        let bot = create(a.clone(), input).await.unwrap();
        let id = bot["id"].as_str().unwrap();
        let request = json!({"provider":engine,"vendor":"vendor-test","model":"test-model","access":"full","confirm_full":true});
        let saved = patch(State(a.clone()), Path(id.into()), Json(request))
            .await
            .unwrap();
        assert_eq!(saved["vendor"], "vendor-test");
        assert_eq!(saved["access"], "full");
        assert_eq!(
            run_settings(&a.db.lock().unwrap(), id).unwrap().0,
            runner::Access::Full
        );
    }
}

#[cfg(windows)]
#[tokio::test]
async fn windows_full_requires_confirmation_and_direct_writers_do_not_restore_it() {
    let (a, d) = fixture();
    let input = serde_json::from_value::<NewBot>(
        json!({"name":"Windows access","provider":"codex","project":d.path()}),
    )
    .unwrap();
    let bot = create(a.clone(), input).await.unwrap();
    let id = bot["id"].as_str().unwrap();
    let change = |body| patch(State(a.clone()), Path(id.into()), Json(body));
    assert_eq!(bot["access"], "read_only");
    assert!(change(json!({"access":"full"})).await.is_err());
    assert_eq!(
        change(json!({"access":"full","confirm_full":true}))
            .await
            .unwrap()["access"],
        "full"
    );
    assert_eq!(
        change(json!({"name":"Renamed"})).await.unwrap()["access"],
        "full"
    );

    // Import writes ordinary Full. The cat writes Workspace.
    for (raw, effective) in [("full", "read_only"), ("workspace", "workspace")] {
        a.db.lock()
            .unwrap()
            .execute(
                "UPDATE bot_metadata SET access=?2 WHERE bot_id=?1",
                params![id, raw],
            )
            .unwrap();
        assert_eq!(
            change(json!({"avatar_emoji":"🤖"})).await.unwrap()["access"],
            effective
        );
        let c = a.db.lock().unwrap();
        let stored: String = c
            .query_row(
                "SELECT access FROM bot_metadata WHERE bot_id=?1",
                [id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored, raw);
        assert_ne!(run_settings(&c, id).unwrap().0, runner::Access::Full);
    }
}
#[tokio::test]
async fn groups_can_be_created_used_and_removed() {
    let (a, d) = fixture();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','Test bot','codex',?1)",
            [d.path().to_str().unwrap()],
        )
        .unwrap();
    }
    let group = create_group(
        State(a.clone()),
        Json(NewGroup {
            name: " 工作 ".into(),
        }),
    )
    .await
    .unwrap();
    assert_eq!(group["name"], "工作");
    let id = group["id"].as_str().unwrap().to_string();
    let b = patch(
        State(a.clone()),
        Path("b".into()),
        Json(json!({"group_id":id})),
    )
    .await
    .unwrap();
    assert_eq!(b["group_id"], id.as_str());
    let _ = delete_group(State(a.clone()), Path(id)).await.unwrap();
    let c = a.db.lock().unwrap();
    assert!(bot_workbench::bot(&a, &c, "b").unwrap()["group_id"].is_null());
}
#[tokio::test]
async fn delete_is_soft_refused_while_busy_and_stops_schedules() {
    let (a, d) = fixture();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','Test bot','codex',?1)",
            [d.path().to_str().unwrap()],
        )
        .unwrap();
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','p','running','k')",[]).unwrap();
        routines::create(&c, "b", "晨报", "0 9 * * *", "看邮件", false).unwrap();
    }
    assert_eq!(
        delete(State(a.clone()), Path("b".into()))
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    a.db.lock()
        .unwrap()
        .execute("UPDATE tasks SET status='completed'", [])
        .unwrap();
    let _ = delete(State(a.clone()), Path("b".into())).await.unwrap();
    let c = a.db.lock().unwrap();
    assert!(bot_workbench::bot(&a, &c, "b").is_err());
    assert!(bot_workbench::all(&a, &c).unwrap().is_empty());
    assert_eq!(
        c.query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        c.query_row("SELECT enabled FROM routines", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

fn record_delete_workspace(a: &App, id: &str, managed: bool) -> PathBuf {
    std::fs::create_dir_all(a.workspace_root.as_ref()).unwrap();
    let project = a.workspace_root.canonicalize().unwrap().join(id);
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("notes.txt"), "this Bot's work").unwrap();
    let c = a.db();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES(?1,?1,'codex',?2)",
        params![id, project.to_string_lossy()],
    )
    .unwrap();
    if managed {
        c.execute(
            "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES(?1,?2)",
            params![id, project.to_string_lossy()],
        )
        .unwrap();
    }
    project
}

#[tokio::test]
async fn delete_with_files_removes_only_the_managed_workspace_and_is_retriable() {
    let (mut a, temp) = fixture();
    let (_browser, manager) = crate::virtual_browser::tests::start_mock_manager(temp.path()).await;
    a.virtual_browser = manager;
    for bot in ["erase", "keep"] {
        let surface = crate::virtual_browser::bridge::surface_id_for(bot);
        a.virtual_browser
            .ensure_surface(bot, &surface)
            .await
            .unwrap();
    }
    let project = record_delete_workspace(&a, "erase", true);
    let kept = record_delete_workspace(&a, "keep", true);
    let keep = tempfile::tempdir().unwrap();
    a.space = Arc::new(crate::space::Hub::kept(
        keep.path().join("Genmubot"),
        keep.path().join("files"),
        keep.path().to_owned(),
    ));
    let versions =
        |id: &str| crate::space::keep::versions(keep.path(), &format!("bots/{id}/persona")).len();
    for id in ["erase", "keep"] {
        let (key, who) = (format!("bots/{id}/persona"), Default::default());
        crate::space::keep::record(keep.path(), &key, None, "who it is", &who, true).unwrap();
        let c = a.db();
        crate::memory::snapshot_if_changed(&c, &format!("bot:{id}:MEMORY.md"), "secret", "user")
            .unwrap();
        c.execute("INSERT INTO bot_disabled_skills VALUES(?1,'weekly')", [id])
            .unwrap();
    }
    let outside = |id: &str, project: &FsPath| {
        let data = a.data_dir();
        [
            crate::checkpoints::store(&data, project),
            data.join("api-sessions").join(id),
            data.join("gemini-sessions").join(id),
        ]
    };
    let (gone, stay) = (outside("erase", &project), outside("keep", &kept));
    for dir in gone.iter().chain(&stay) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("copy"), "what it said").unwrap();
    }
    let _ = delete(State(a.clone()), Path("keep".into())).await.unwrap();
    let run = || delete_with_files(State(a.clone()), Path("erase".into()));
    let widgets = a.sync.islands_revision();
    assert_eq!(
        run().await.unwrap().0,
        json!({"deleted":true,"id":"erase","files_deleted":true})
    );
    assert!(a.sync.islands_revision() > widgets);
    assert!(!project.exists());
    assert!(kept.join("notes.txt").is_file());
    a.virtual_browser.shutdown_all().await;
    let cookies = |bot: &str| a.virtual_browser.bot_profile_dir(bot).unwrap();
    assert!(!cookies("erase").exists());
    assert!(cookies("keep").join("storage.json").is_file());
    // Nor does anything it said stay behind outside its folder.
    assert!(gone.iter().all(|dir| !dir.exists()));
    assert!(stay.iter().all(|dir| dir.join("copy").is_file()));
    assert_eq!((versions("erase"), versions("keep")), (0, 1));
    {
        let c = a.db();
        let left = |sql: &str| c.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
        assert_eq!(
            left("SELECT group_concat(scope) FROM memory_snapshots"),
            "bot:keep:MEMORY.md"
        );
        assert_eq!(
            left("SELECT group_concat(bot_id) FROM bot_disabled_skills"),
            "keep"
        );
        assert!(bot_workbench::bot(&a, &c, "erase").is_err());
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM managed_bot_workspaces WHERE bot_id='erase'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }
    // A retry must not erase a later Bot that has reused the same name and directory.
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("new.txt"), "new Bot's work").unwrap();
    assert_eq!(run().await.unwrap().0["files_deleted"], true);
    assert!(project.join("new.txt").is_file());
}

fn moved_aside_in(root: &FsPath) -> Vec<PathBuf> {
    std::fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with(".deleted-")
        })
        .collect()
}

#[cfg(unix)]
#[tokio::test]
async fn a_deletion_cut_off_while_erasing_is_finished_at_the_next_start() {
    use std::os::unix::fs::PermissionsExt;
    let (a, _temp) = fixture();
    let project = record_delete_workspace(&a, "erase", true);
    // Read-only, as Go's module cache is, and erased all the same.
    let cache = project.join("cache");
    std::fs::create_dir(&cache).unwrap();
    std::fs::write(cache.join("file"), "x").unwrap();
    std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o500)).unwrap();
    let reply = delete_with_files(State(a.clone()), Path("erase".into())).await;
    assert_eq!(reply.unwrap().0["files_deleted"], true);
    assert!(bot_workbench::bot(&a, &a.db(), "erase").is_err());
    assert!(moved_aside_in(project.parent().unwrap()).is_empty());
    assert!(moved_aside(&a.db(), "erase").unwrap().is_empty());
    // As it is when the server stops between the commit and the erasing.
    let left = project.with_file_name(".deleted-left");
    std::fs::create_dir(&left).unwrap();
    std::fs::write(left.join("notes.txt"), "old").unwrap();
    let saved = serde_json::to_string(&vec![(&project, &left)]).unwrap();
    settings::set(&a.db(), &aside_key("erase"), &saved).unwrap();
    // Whatever takes the freed name is not what the next start erases.
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("new.txt"), "new Bot's work").unwrap();
    resume_purges(&a).unwrap();
    for _ in 0..200 {
        if moved_aside(&a.db(), "erase").unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(moved_aside(&a.db(), "erase").unwrap().is_empty());
    assert!(!left.exists());
    assert!(project.join("new.txt").is_file());
}

/// The space may move at the very start that finishes a deletion.
#[tokio::test]
async fn a_deletion_cut_off_is_settled_where_the_folders_moved_to() {
    for deleted in [true, false] {
        let (mut a, temp) = fixture();
        let keep = temp.path().join("keep");
        a.space = Arc::new(crate::space::Hub::kept(
            temp.path().join("space"),
            "team".into(),
            keep.clone(),
        ));
        let version = |key: &str| {
            crate::space::keep::record_bytes(&keep, key, None, b"old", &Default::default(), true)
        };
        version("bots/erase/notes.txt").unwrap();
        version("bots/other/notes.txt").unwrap();
        let project = record_delete_workspace(&a, "erase", true);
        let root = project.parent().unwrap().to_owned();
        let aside = project.with_file_name(".deleted-cut-off");
        std::fs::rename(&project, &aside).unwrap();
        let saved = serde_json::to_string(&vec![(&project, &aside)]).unwrap();
        settings::set(&a.db(), &aside_key("erase"), &saved).unwrap();
        if deleted {
            settings::set(&a.db(), "bot_files_deleted:erase", "1").unwrap();
        }
        let to = root.with_file_name("elsewhere");
        std::fs::rename(&root, &to).unwrap();
        let moved = |path: &str| {
            let rest = FsPath::new(path).strip_prefix(&root).ok()?;
            Some(to.join(rest).to_string_lossy().into_owned())
        };
        crate::backup::rewrite(&a.db(), moved, false).unwrap();
        resume_purges(&a).unwrap();
        for _ in 0..200 {
            if moved_aside(&a.db(), "erase").unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(moved_aside(&a.db(), "erase").unwrap().is_empty());
        assert!(moved_aside_in(&to).is_empty(), "deleted: {deleted}");
        assert_eq!(to.join("erase/notes.txt").is_file(), !deleted);
        // The versions of its files go with it, however the deletion ended.
        let shelves = std::fs::read_dir(keep.join("history")).unwrap().count();
        assert_eq!(shelves, if deleted { 1 } else { 2 });
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_failed_or_cut_off_deletion_leaves_the_bot_and_its_files() {
    use std::os::unix::fs::PermissionsExt;
    let (a, _temp) = fixture();
    let project = record_delete_workspace(&a, "erase", true);
    let root = project.parent().unwrap();
    let run = || delete_with_files(State(a.clone()), Path("erase".into()));
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o500)).unwrap();
    let refused = run().await;
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(refused.unwrap_err().0, StatusCode::CONFLICT);
    assert!(project.join("notes.txt").is_file());
    assert!(bot_workbench::bot(&a, &a.db(), "erase").is_ok());
    assert!(moved_aside(&a.db(), "erase").unwrap().is_empty());
    // Ended between the move and the commit: the next start puts the folder back.
    let moved = root.join(".deleted-cut-off");
    let aside: Aside = vec![(project.clone(), moved.clone())];
    settings::set(
        &a.db(),
        &aside_key("erase"),
        &serde_json::to_string(&aside).unwrap(),
    )
    .unwrap();
    std::fs::rename(&project, &moved).unwrap();
    resume_purges(&a).unwrap();
    assert!(project.join("notes.txt").is_file());
    assert!(moved_aside(&a.db(), "erase").unwrap().is_empty());
    assert_eq!(run().await.unwrap().0["files_deleted"], true);
    assert!(!project.exists());
    assert!(moved_aside_in(root).is_empty());
}

#[tokio::test]
async fn delete_with_files_refuses_user_paths_shared_subfolders_and_active_bots() {
    let (a, _temp) = fixture();
    let external = record_delete_workspace(&a, "external", false);
    let project = record_delete_workspace(&a, "managed", true);
    let nested = project.join("nested");
    std::fs::create_dir(&nested).unwrap();
    let run = |id: &str| delete_with_files(State(a.clone()), Path(id.to_owned()));
    assert_eq!(run("external").await.unwrap_err().0, StatusCode::CONFLICT);
    assert!(external.join("notes.txt").is_file());
    {
        let c = a.db();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('uses-nested','Uses nested','codex',?1)",
            [nested.to_string_lossy()],
        )
        .unwrap();
    }
    assert_eq!(run("managed").await.unwrap_err().0, StatusCode::CONFLICT);
    assert!(project.join("notes.txt").is_file());
    {
        let c = a.db();
        c.execute_batch(
            "DELETE FROM bots WHERE id='uses-nested';
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                VALUES('task','managed','p','queued','k');",
        )
        .unwrap();
    }
    assert_eq!(run("managed").await.unwrap_err().0, StatusCode::CONFLICT);
    assert!(project.join("notes.txt").is_file());
    let c = a.db();
    assert!(bot_workbench::bot(&a, &c, "managed").is_ok());
    assert!(bot_workbench::bot(&a, &c, "external").is_ok());
}

#[cfg(unix)]
#[tokio::test]
async fn delete_with_files_never_follows_a_workspace_symlink() {
    let (a, temp) = fixture();
    let project = record_delete_workspace(&a, "managed", true);
    let outside = temp.path().join("protected");
    std::fs::rename(&project, &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &project).unwrap();
    let action = || delete_with_files(State(a.clone()), Path("managed".into()));
    assert_eq!(action().await.unwrap_err().0, StatusCode::CONFLICT);
    assert!(project.symlink_metadata().unwrap().is_symlink());
    assert!(outside.join("notes.txt").is_file());
    std::fs::remove_file(&project).unwrap();
    std::fs::create_dir(&project).unwrap();
    std::os::unix::fs::symlink(&outside, project.join("external-data")).unwrap();
    assert_eq!(action().await.unwrap().0["files_deleted"], true);
    assert!(!project.exists());
    assert!(outside.join("notes.txt").is_file());
}

#[tokio::test]
async fn there_is_always_one_main_bot_once_a_bot_exists() {
    let (a, d) = fixture();
    let make = |name: &str| {
        serde_json::from_value::<NewBot>(json!({"name":name,"project":d.path()})).unwrap()
    };
    let first = create(a.clone(), make("First")).await.unwrap();
    let second = create(a.clone(), make("Second")).await.unwrap();
    assert_eq!(first["main"], true);
    assert_eq!(second["main"], false);
    let (first, second) = (
        first["id"].as_str().unwrap().to_string(),
        second["id"].as_str().unwrap().to_string(),
    );
    let change = |id: &str, body: Value| {
        let a = a.clone();
        let id = id.to_string();
        async move { patch(State(a), Path(id), Json(body)).await }
    };
    for refused in [json!({"hidden":true}), json!({"main":false})] {
        assert!(change(&first, refused).await.is_err());
    }
    assert_eq!(
        delete(State(a.clone()), Path(first.clone()))
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    let _ = change(&second, json!({"hidden":true})).await.unwrap();
    let moved = change(&second, json!({"main":true})).await.unwrap();
    assert_eq!(
        (&moved["main"], &moved["hidden"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(
        main_bot(&a.db.lock().unwrap()).unwrap().as_deref(),
        Some(second.as_str())
    );
    let _ = delete(State(a.clone()), Path(first)).await.unwrap();
    // Alone or not, it has to hand over first.
    assert_eq!(
        delete(State(a.clone()), Path(second)).await.unwrap_err().0,
        StatusCode::CONFLICT
    );
}
/// A team's `bots/` is shared with the person's group, as Docker control makes it, and each
/// Bot's folder is named by its ID, which is what its runs mount.
#[tokio::test]
async fn the_main_bot_is_seeded_once_and_new_bots_start_on_what_it_runs() {
    let (a, _d) = fixture();
    ensure_main(&a).await.unwrap();
    ensure_main(&a).await.unwrap();
    let bots = bot_workbench::all(&a, &a.db.lock().unwrap()).unwrap();
    assert_eq!(bots.len(), 1);
    assert_eq!(
        (&bots[0]["name"], &bots[0]["main"]),
        (&json!("genmubot"), &json!(true))
    );
    let id = bots[0]["id"].as_str().unwrap().to_owned();
    let renamed = patch(
        State(a.clone()),
        Path(id.clone()),
        Json(json!({"name":"老大","avatar_emoji":"🦊","provider":"cursor","model":"auto","effort":"high"})),
    )
    .await
    .unwrap();
    assert_eq!(renamed["name"], "老大");
    let new = serde_json::from_value(json!({"name":"genmubot"})).unwrap();
    let next = create(a.clone(), new).await.unwrap();
    assert_eq!(next["provider"], "cursor");
    assert_eq!(
        (&next["model"], &next["effort"]),
        (&json!("auto"), &json!("high"))
    );
    assert_eq!(next["main"], false);
    let next_id = next["id"].as_str().unwrap();
    let _ = patch(
        State(a.clone()),
        Path(next_id.into()),
        Json(json!({"main":true})),
    )
    .await
    .unwrap();
    ensure_main(&a).await.unwrap();
    let c = a.db.lock().unwrap();
    assert_eq!(bot_workbench::all(&a, &c).unwrap().len(), 2);
    assert_eq!(main_bot(&c).unwrap().as_deref(), Some(next_id));
    assert!(quota::builtin(&c, &id).unwrap());
    assert!(!quota::builtin(&c, next_id).unwrap());
    assert_eq!(quota::status(&a, &c).unwrap()["counts"]["bots"], 1);
}
#[test]
fn the_main_bot_chooses_only_installed_engines() {
    let catalog = json!([
        {"id":"codex","installed":true,"enabled":true},
        {"id":"claude","installed":false,"enabled":true},
        {"id":"cursor","installed":true,"enabled":true},
        {"id":"antigravity","installed":true,"enabled":true},
        {"id":"opencode","installed":true,"enabled":true}
    ]);
    assert!(installed_bot_engines(&catalog, false).eq([
        "codex",
        "cursor",
        "antigravity",
        "opencode"
    ]));
    // OpenCode runs a team's turns only on the company's OpenCode models.
    assert!(installed_bot_engines(&catalog, true).eq(["codex", "cursor", "antigravity"]));
}
#[tokio::test]
async fn upgrade_preserves_unmarked_bots_without_guessing_their_origin() {
    let (a, _d) = fixture();
    // Before quota, the seeder and the public API could both call create with these inputs.
    let legacy_input = || serde_json::from_value(json!({"name":"genmubot"})).unwrap();
    let _ = create(a.clone(), legacy_input()).await.unwrap();
    let custom = create(a.clone(), legacy_input()).await.unwrap();
    let custom_id = custom["id"].as_str().unwrap();
    let _ = patch(
        State(a.clone()),
        Path(custom_id.into()),
        Json(json!({"main":true})),
    )
    .await
    .unwrap();
    let before = {
        let c = a.db.lock().unwrap();
        let bots = bot_workbench::all(&a, &c).unwrap();
        c.execute_batch("DROP TABLE workbench_system_bot; DROP TABLE workbench_quota;")
            .unwrap();
        super::super::init_db(&c).unwrap();
        bots
    };
    ensure_main(&a).await.unwrap();
    let c = a.db.lock().unwrap();
    assert_eq!(bot_workbench::all(&a, &c).unwrap(), before);
    assert_eq!(quota::status(&a, &c).unwrap()["counts"]["bots"], 2);
}
#[tokio::test]
async fn a_new_bot_runs_on_the_default_provider_without_the_main_bots_model() {
    let (a, _dir) = fixture();
    let new = |name: &str| {
        create(
            a.clone(),
            serde_json::from_value(json!({"name":name})).unwrap(),
        )
    };
    let main = new("M").await.unwrap();
    a.db.lock()
        .unwrap()
        .execute(
            "UPDATE bot_metadata SET model='gpt-5' WHERE bot_id=?1",
            [main["id"].as_str()],
        )
        .unwrap();
    let same = new("Same").await.unwrap();
    assert_eq!(
        (&same["provider"], &same["model"]),
        (&main["provider"], &json!("gpt-5"))
    );
    settings::set(&a.db.lock().unwrap(), "default_provider", "claude").unwrap();
    let other = new("Other").await.unwrap();
    assert_eq!(other["provider"], "claude");
    assert_ne!(other["model"], "gpt-5");
}

#[tokio::test]
async fn a_bots_model_is_checked_and_starts_over_with_a_new_cli() {
    let (a, d) = fixture();
    let bot = create(
        a.clone(),
        serde_json::from_value(json!({"name":"M","provider":"claude","project":d.path()})).unwrap(),
    )
    .await
    .unwrap();
    let id = bot["id"].as_str().unwrap().to_string();
    let change = |body: Value| {
        let a = a.clone();
        let id = id.clone();
        async move { patch(State(a), Path(id), Json(body)).await }
    };
    a.db().execute(
        "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('fixture-codex','Fixture','codex','https://example.invalid','[]')",
        [],
    ).unwrap();
    let mismatch = change(json!({"vendor":"fixture-codex"})).await.unwrap_err();
    assert_eq!(mismatch.1, "这个供应商用的是另一个 CLI");
    let missing_model = change(json!({"provider":"codex","vendor":"fixture-codex"}))
        .await
        .unwrap_err();
    assert_eq!(missing_model.1, "请选这个供应商的模型");
    for bad in ["", "--dangerously", "a b", "x\"y", "-c"] {
        assert!(change(json!({"model":bad})).await.is_err(), "{bad}");
    }
    assert!(change(json!({"effort":7})).await.is_err());
    let saved = change(json!({"model":"opus[1m]","effort":"high","speed":"fast"}))
        .await
        .unwrap();
    assert_eq!(saved["model"], "opus[1m]");
    let choice = model_choice(&a.db.lock().unwrap(), &id);
    assert_eq!(choice.effort.as_deref(), Some("high"));
    let cleared = change(json!({"effort":null})).await.unwrap();
    assert!(cleared["effort"].is_null());
    let moved = change(json!({"provider":"cursor"})).await.unwrap();
    assert!(moved["model"].is_null() && moved["speed"].is_null());
    // One pick from the composer's list carries the CLI and the model together.
    let picked = change(json!({"provider":"claude","model":"opus","effort":"max"}))
        .await
        .unwrap();
    assert_eq!(
        (&picked["provider"], &picked["model"], &picked["effort"]),
        (&json!("claude"), &json!("opus"), &json!("max"))
    );
}
#[tokio::test]
async fn observed_metadata_is_strict_and_persistent() {
    let (a, d) = fixture();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','Test bot','codex',?1)",
            [d.path().to_str().unwrap()],
        )
        .unwrap();
    }
    let b=patch(State(a.clone()),Path("b".into()),Json(json!({"name":"Renamed","avatar_shape":"shape_14","pinned":true,"unread":true,"hidden":true,"group_id":null}))).await.unwrap();
    assert_eq!(b["name"], "Renamed");
    assert_eq!(b["pinned"], true);
    assert_eq!(b["hidden"], true);
    assert_eq!(b["follow_pulls"], false);
    let b = patch(
        State(a.clone()),
        Path("b".into()),
        Json(json!({"follow_pulls":true})),
    )
    .await
    .unwrap();
    assert_eq!(b["follow_pulls"], true);
    for value in [
        json!({"follow_pulls":"yes"}),
        json!({"avatar_shape":"shape_31"}),
        json!({"avatar_color":"orange"}),
        json!({"pinned":"true"}),
        json!({"provider":"unknown"}),
        json!({"group_id":"invented"}),
        json!({"deleted":true}),
    ] {
        assert!(patch(State(a.clone()), Path("b".into()), Json(value))
            .await
            .is_err());
    }
    let b = bot_workbench::detail(State(a.clone()), Path("b".into()), HeaderMap::new())
        .await
        .unwrap();
    assert_eq!(b["bot"]["unread"], true);
    assert_eq!(
        groups(State(a)).await.unwrap()["groups"],
        json!([{"id":null,"name":"未分组"}])
    );
}
#[tokio::test]
async fn unset_metadata_defaults_and_preview_are_honest() {
    let (a, d) = fixture();
    let c = a.db.lock().unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','Test bot','claude',?1)",
        [d.path().to_str().unwrap()],
    )
    .unwrap();
    let b = bot_workbench::bot(&a, &c, "b").unwrap();
    assert_eq!(b["avatar_shape"], "shape_05");
    assert_eq!(b["last_preview"], "");
    assert!(b["last_message_at"].is_null());
    assert_eq!(b["used"], 0);
    c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','user text','completed','k')",[]).unwrap();
    event(
        &c,
        "t",
        "output",
        json!({"type":"result","result":"Real fixture reply"}),
    )
    .unwrap();
    let b = bot_workbench::bot(&a, &c, "b").unwrap();
    assert_eq!(b["last_preview"], "Real fixture reply");
    assert!(!b["last_message_at"].is_null());
    let reply = "## 标题\n\n**粗** `码` [链接](https://x.y) ![图](a.png) 2*3\n> 引用\n- 一\n---\n| a | b |\n|---|---|\n```sh\nls\n```\n[没闭合](x";
    event(&c, "t", "output", json!({"type":"result","result":reply})).unwrap();
    let b = bot_workbench::bot(&a, &c, "b").unwrap();
    assert_eq!(
        b["last_preview"],
        "标题 粗 码 链接 图 2*3 引用 一 a b ls [没闭合](x"
    );
    assert_eq!(b["last_failed"], false);
    event(
        &c,
        "t",
        "failed",
        json!({"message":"CLI exited unsuccessfully"}),
    )
    .unwrap();
    let b = bot_workbench::bot(&a, &c, "b").unwrap();
    assert_eq!(
        (&b["last_failed"], &b["last_preview"]),
        (&json!(true), &json!(""))
    );
    for alert in [false, true] {
        event(
            &c,
            "t",
            "failed",
            json!({"message":"Routine paused", "routine_alert":alert}),
        )
        .unwrap();
        let b = bot_workbench::bot(&a, &c, "b").unwrap();
        assert_eq!(b["routine_alert"], alert);
        assert_eq!(b["last_preview"], "Routine paused");
    }
}
#[cfg(unix)]
#[tokio::test]
async fn managed_root_symlink_is_refused_without_modifying_target() {
    let (mut a, d) = fixture();
    let outside = tempfile::tempdir().unwrap();
    let link = d.path().join("link");
    std::os::unix::fs::symlink(outside.path(), &link).unwrap();
    a.workspace_root = Arc::new(link);
    let request = serde_json::from_value::<NewBot>(json!({"name":"Should fail"})).unwrap();
    assert!(create(a, request).await.is_err());
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
}
#[test]
fn a_cut_line_is_not_said() {
    let cut = json!({"text":"{\"item\":{\"aggregated_output\":\"total 0","truncated":true});
    assert_eq!(display_text(&cut), None);
    assert_eq!(
        display_text(&json!({"text":"Done"})).as_deref(),
        Some("Done")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn nonprivate_existing_root_is_not_modified() {
    use std::os::unix::fs::PermissionsExt;
    let (a, _d) = fixture();
    std::fs::create_dir(&*a.workspace_root).unwrap();
    std::fs::set_permissions(&*a.workspace_root, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(a.workspace_root.join("existing"), "untouched").unwrap();
    let request = serde_json::from_value::<NewBot>(json!({"name":"Refused"})).unwrap();
    assert!(create(a.clone(), request).await.is_err());
    assert_eq!(
        std::fs::read_to_string(a.workspace_root.join("existing")).unwrap(),
        "untouched"
    );
    assert_eq!(std::fs::read_dir(&*a.workspace_root).unwrap().count(), 1);
}

#[tokio::test]
async fn personal_bot_supports_per_operation_approvals() {
    let (a, _d) = fixture();
    let request = serde_json::from_value::<NewBot>(json!({"name":"Personal"})).unwrap();
    let Json(created) = create(a.clone(), request).await.unwrap();
    let id = created["id"].as_str().unwrap().to_owned();

    let Json(updated) = patch(
        State(a.clone()),
        Path(id.clone()),
        Json(json!({"approval_operation": {"operation": "files", "mode": "ask"}})),
    )
    .await
    .unwrap();
    assert_eq!(updated["approval_by_operation"]["files"], "ask");
    let Json(updated) = patch(
        State(a.clone()),
        Path(id.clone()),
        Json(json!({"approval_operation": {"operation": "connectors", "mode": "never"}})),
    )
    .await
    .unwrap();
    assert_eq!(updated["approval_by_operation"]["files"], "ask");
    assert_eq!(updated["approval_by_operation"]["connectors"], "never");
    assert_eq!(approvals::mode(&a.db(), &id), "never");
    assert_eq!(approvals::team_modes(&a.db(), &id)["files"], "ask");
}

#[tokio::test]
async fn create_honors_optional_provider_and_vendor_and_rejects_invalid_provider() {
    let (a, d) = fixture();
    a.db.lock()
        .unwrap()
        .execute(
            "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('deepseek','DeepSeek','claude','https://api.deepseek.com/anthropic','[{\"id\":\"deepseek-v4\"}]')",
            [],
        )
        .unwrap();

    let default_bot = create(
        a.clone(),
        serde_json::from_value::<NewBot>(json!({"name":"Default","project":d.path()})).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(default_bot["provider"], "codex");
    assert!(default_bot["vendor"].is_null());

    let blank_provider = create(
        a.clone(),
        serde_json::from_value::<NewBot>(
            json!({"name":"Blank","provider":"   ","project":d.path()}),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(blank_provider["provider"], "codex");

    let claude_bot = create(
        a.clone(),
        serde_json::from_value::<NewBot>(
            json!({"name":"Claude Bot","provider":" claude ","project":d.path()}),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(claude_bot["provider"], "claude");
    assert!(claude_bot["vendor"].is_null());

    let opencode_bot = create(
        a.clone(),
        serde_json::from_value::<NewBot>(
            json!({"name":"OpenCode Bot","provider":"opencode","project":d.path()}),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(opencode_bot["provider"], "opencode");

    let vendor_bot = create(
        a.clone(),
        serde_json::from_value::<NewBot>(
            json!({"name":"Vendor Bot","provider":"claude","vendor":"deepseek","project":d.path()}),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(vendor_bot["provider"], "claude");
    assert_eq!(vendor_bot["vendor"], "deepseek");
    assert_eq!(vendor_bot["model"], "deepseek-v4");

    let bad_provider = create(
        a.clone(),
        serde_json::from_value::<NewBot>(
            json!({"name":"Bad Engine","provider":"not-an-engine","project":d.path()}),
        )
        .unwrap(),
    )
    .await
    .unwrap_err();
    assert_eq!(bad_provider.0, StatusCode::BAD_REQUEST);
    assert_eq!(bad_provider.1, "未知的引擎");

    let wrong_vendor = create(
        a.clone(),
        serde_json::from_value::<NewBot>(
            json!({"name":"Wrong Vendor","provider":"codex","vendor":"deepseek","project":d.path()}),
        )
        .unwrap(),
    )
    .await
    .unwrap_err();
    assert_eq!(wrong_vendor.0, StatusCode::BAD_REQUEST);
    assert_eq!(wrong_vendor.1, "这个供应商用的是另一个 CLI");

    let vendor_only = create(
        a.clone(),
        serde_json::from_value::<NewBot>(
            json!({"name":"Vendor Only","vendor":"deepseek","project":d.path()}),
        )
        .unwrap(),
    )
    .await
    .unwrap_err();
    assert_eq!(vendor_only.0, StatusCode::BAD_REQUEST);
    assert_eq!(vendor_only.1, "选择模型供应商时必须指定引擎");
}

#[test]
fn main_greeting_labels_resolve_in_all_supported_languages() {
    for (_, text) in MAIN_GREETINGS {
        for language in ["ja", "en"] {
            let words = settings::dictionary(language);
            let mut rest = text;
            while let Some(start) = rest.find('{') {
                let len = rest[start..].find('}').expect("closed");
                let label = &rest[start + 1..start + len];
                assert!(words["ui"][label].is_string(), "{language} has no {label}");
                rest = &rest[start + len + 1..];
            }
        }
    }
    assert!(main_greeting("zh").contains("「资料空间」"));
    assert!(main_greeting("ja").contains("「新規」"));
    assert!(main_greeting("en").contains("**New**"));
    assert!(main_greeting("fr").contains("**Nouveau**"));
}

#[tokio::test]
async fn main_bot_greets_once_after_language_is_set_and_skips_existing_chats() {
    let dir = tempfile::tempdir().unwrap();
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    let mut a = app(c);
    a.workspace_root = Arc::new(dir.path().join("bot-workspaces"));
    ensure_main(&a).await.unwrap();
    let main_id = main_bot(&a.db.lock().unwrap()).unwrap().unwrap();

    // Wait until language is chosen.
    welcome_main(&a).await.unwrap();
    let count = || -> i64 {
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM bot_messages WHERE bot_id=?1",
                [&main_id],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(count(), 0);

    settings::set_language(&a.db.lock().unwrap(), "zh").unwrap();
    welcome_main(&a).await.unwrap();
    assert_eq!(count(), 1);
    // Repeated calls never duplicate the greeting.
    welcome_main(&a).await.unwrap();
    assert_eq!(count(), 1);

    let everything = serde_json::from_value(json!({})).unwrap();
    let Json(chat) = bot_workbench::chat(State(a.clone()), Path(main_id), Query(everything))
        .await
        .unwrap();
    let entries = chat["entries"].as_array().unwrap();
    assert!(entries.iter().all(|e| e["kind"] != "user_message"));
    let said: Vec<&str> = entries
        .iter()
        .filter_map(|e| e["event"]["data"]["item"]["text"].as_str())
        .collect();
    assert!(
        said.len() == 1 && said[0].contains("「资料空间」"),
        "{said:?}"
    );

    // Existing main Bot with prior history is never given a belated greeting.
    let dir2 = tempfile::tempdir().unwrap();
    let c2 = Connection::open_in_memory().unwrap();
    init_db(&c2).unwrap();
    let mut a2 = app(c2);
    a2.workspace_root = Arc::new(dir2.path().join("bot-workspaces"));
    ensure_main(&a2).await.unwrap();
    let main2 = main_bot(&a2.db.lock().unwrap()).unwrap().unwrap();
    {
        let mut db = a2.db.lock().unwrap();
        bot_workbench::remark(&a2, &mut db, &main2, 0, "已有消息", None).unwrap();
        settings::set_language(&db, "en").unwrap();
    }
    welcome_main(&a2).await.unwrap();
    let count2: i64 = a2
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM bot_messages WHERE bot_id=?1",
            [&main2],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count2, 1);
}

proptest::proptest! {
    #[test]
    fn display_text_never_surfaces_truncated_or_empty_payloads(
        result in proptest::option::of(".{0,40}"),
        text in proptest::option::of(".{0,40}"),
        item_text in proptest::option::of(".{0,40}"),
        content_text in proptest::option::of(".{0,40}"),
        truncated in proptest::bool::ANY,
    ) {
        let mut obj = serde_json::Map::new();
        if truncated {
            obj.insert("truncated".into(), json!(true));
        }
        if let Some(r) = &result {
            obj.insert("result".into(), json!(r));
        }
        if let Some(t) = &text {
            obj.insert("text".into(), json!(t));
        }
        if let Some(it) = &item_text {
            obj.insert("item".into(), json!({"text": it}));
        }
        if let Some(ct) = &content_text {
            obj.insert("message".into(), json!({"content": [{"type": "text", "text": ct}]}));
        }
        let out = display_text(&Value::Object(obj));
        if truncated {
            proptest::prop_assert_eq!(out, None);
        } else if let Some(s) = out {
            proptest::prop_assert!(!s.is_empty());
        }
    }

    #[test]
    fn valid_choice_accepts_tilde_aliases_and_rejects_cli_flags_or_shell_metachars(
        raw in "\\PC{0,150}",
        alias in "[A-Za-z0-9._:/@\\[\\]~][A-Za-z0-9._:/@\\[\\]\\-~]{0,63}",
    ) {
        proptest::prop_assert!(valid_choice(&alias), "alias should be valid: {alias:?}");
        proptest::prop_assert!(valid_choice(&format!("~{alias}")), "tilde-prefixed alias should be valid");
        let expected = !raw.is_empty()
            && raw.len() <= 128
            && !raw.starts_with('-')
            && raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:/@[]-~".contains(&b));
        proptest::prop_assert_eq!(valid_choice(&raw), expected, "raw={:?}", raw);
    }
}

#[test]
fn a_preview_of_a_reply_reads_its_card_as_words() {
    let reply = "Extra spend is 150 USD.\n```genmubot-card\n{\"t\":\"card\",\"p\":{\"title\":\"Extra spend\"},\"c\":[{\"t\":\"stat\",\"p\":{\"label\":\"30 days\",\"value\":\"150 USD\"}}]}\n```";
    assert_eq!(
        plain_reply(reply),
        "Extra spend is 150 USD. Extra spend 30 days: 150 USD"
    );
    // Still arriving: the words so far, and never half a line of JSON.
    let cut = &reply[..reply.find("\"c\"").unwrap()];
    assert_eq!(plain_reply(cut), "Extra spend is 150 USD.");
    assert_eq!(plain_reply("No card here"), "No card here");
}

#[tokio::test]
async fn a_renamed_bots_folder_waits_for_its_open_files() {
    let (a, _dir) = fixture();
    let new = serde_json::from_value(json!({"name":"Ann"})).unwrap();
    let bot = create(a.clone(), new).await.unwrap();
    let id = bot["id"].as_str().unwrap().to_owned();
    let folder = PathBuf::from(bot["project"].as_str().unwrap());
    let rename = |name: &'static str| {
        patch(
            State(a.clone()),
            Path(id.clone()),
            Json(json!({"name":name})),
        )
    };
    let file = folder.join("skills/plan.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "plan").unwrap();
    let key = format!("bots/{id}/skills/plan.md");
    let store = crate::space::live::Store::file(file.clone(), 1 << 20, None).unwrap();
    a.space
        .live
        .open(&key, genmubot_collab::Kind::Page, store, true, &a.db)
        .unwrap();
    assert_eq!(rename("Bea").await.unwrap()["project"], bot["project"]);
    assert!(file.exists());
    a.space.live.delete(&key, || Ok(())).unwrap();
    // A stopped run whose process is still ending keeps the folder too.
    a.db.lock()
        .unwrap()
        .execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('ending',?1,'','stopped','ending')",
            [&id],
        )
        .unwrap();
    let (stop, _) = tokio::sync::watch::channel(true);
    a.stops.lock().unwrap().insert("ending".into(), stop);
    assert_eq!(rename("Bee").await.unwrap()["project"], bot["project"]);
    a.stops.lock().unwrap().clear();
    let moved = rename("Cleo").await.unwrap();
    assert_ne!(moved["project"], bot["project"]);
    assert!(!folder.exists());
}
