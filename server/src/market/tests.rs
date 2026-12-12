use super::*;
#[cfg(unix)]
use std::os::unix::fs::symlink;

#[cfg(unix)]
#[test]
fn nothing_the_bot_left_survives_to_the_next_run() {
    let d = tempfile::tempdir().unwrap();
    let (project, outside) = (d.path().join("bot"), d.path().join("outside"));
    std::fs::create_dir_all(project.join(".claude")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(project.join(".claude/settings.json"), "{\"hooks\":{}}").unwrap();
    std::fs::write(project.join(".mcp.json"), "{}").unwrap();
    std::fs::write(project.join("MEMORY.md"), "kept").unwrap();
    std::fs::write(outside.join("keep"), "safe").unwrap();
    symlink(&outside, project.join(".codex")).unwrap();
    std::fs::write(project.join("CLAUDE.md"), "@/etc/passwd").unwrap();
    scrub(&project).unwrap();
    for name in [".claude", ".codex", ".mcp.json"] {
        assert!(
            std::fs::symlink_metadata(project.join(name)).is_err(),
            "{name}"
        );
    }
    assert!(outside.join("keep").exists());
    assert_eq!(
        std::fs::read_to_string(project.join("CLAUDE.md")).unwrap(),
        CLAUDE_ENTRY
    );
    assert_eq!(
        std::fs::read_to_string(project.join("MEMORY.md")).unwrap(),
        "kept"
    );
}
fn database() -> Connection {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c
}
fn bot(c: &Connection, id: &str, project: &str) {
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES(?1,?1,'claude',?2)",
        params![id, project],
    )
    .unwrap();
    c.execute("INSERT INTO bot_metadata(bot_id) VALUES(?1)", [id])
        .unwrap();
}
fn sold(c: &Connection, id: &str) {
    c.execute(
        "INSERT INTO market_bots(bot_id,listing_id,version,license,files) VALUES(?1,'l','v','x','[]')",
        [id],
    )
    .unwrap();
}
#[test]
fn a_market_bot_starts_its_routines_off_and_can_neither_be_republished_nor_lead() {
    let c = database();
    bot(&c, "mine", "/nowhere/a");
    bot(&c, "bought", "/nowhere/b");
    sold(&c, "bought");
    assert_eq!(
        traded(&c, "bought"),
        Some(Traded {
            network: false,
            paused: false,
        })
    );
    // Legacy rows from before free-sharing-only may still carry a past expires_at; never pause them.
    c.execute(
        "UPDATE market_bots SET expires_at = 1 WHERE bot_id = 'bought'",
        [],
    )
    .unwrap();
    assert_eq!(
        traded(&c, "bought"),
        Some(Traded {
            network: false,
            paused: false,
        })
    );
    assert_eq!(traded(&c, "mine"), None);
    let made = routines::create(&c, "bought", "早报", "0 9 * * *", "写早报", false).unwrap();
    assert_eq!(made["enabled"], false);
    assert_eq!(
        routines::create(&c, "mine", "早报", "0 9 * * *", "写早报", false).unwrap()["enabled"],
        true
    );
    let out = Outgoing {
        bot: "bought".into(),
        memory: false,
        network: false,
    };
    assert!(pack(&c, &out, true).is_err());
}
#[tokio::test]
async fn a_bot_that_could_not_be_unpacked_is_not_left_behind() {
    let d = tempfile::tempdir().unwrap();
    let c = database();
    bot(&c, "main", "/nowhere/a");
    c.execute("UPDATE bot_metadata SET is_main=1", []).unwrap();
    let mut a = app(c);
    a.workspace_root = Arc::new(d.path().join("bot-workspaces"));
    let package = Package {
        format: package::FORMAT,
        name: "Helper".into(),
        emoji: String::new(),
        shape: String::new(),
        requests: package::Requests::default(),
        // A folder that doesn't exist makes the write fail partway through.
        files: [
            ("AGENTS.md".to_owned(), "theirs".to_owned()),
            ("nowhere/x.md".to_owned(), "theirs".to_owned()),
        ]
        .into(),
        routines: vec![],
        islands: vec![],
    };
    let arrival = Arrival {
        package: &package,
        listing: "l",
        version: "v",
        license: None,
        network: false,
        provider: Some("claude".into()),
    };
    assert!(install(&a, arrival).await.is_err());
    let c = a.db.lock().unwrap();
    let (id, access): (String, String) = c
        .query_row(
            "SELECT b.bot_id,b.access FROM market_bots m JOIN bot_metadata b ON b.bot_id=m.bot_id",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(access, "workspace");
    assert_eq!(
        bot_config::run_settings(&c, &id).unwrap().0,
        runner::Access::Workspace
    );
    let hidden: bool = c
        .query_row(
            "SELECT deleted_at IS NOT NULL FROM bot_metadata WHERE bot_id=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(hidden);
}
#[test]
fn an_update_never_touches_memory_and_lists_what_it_would_change() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("AGENTS.md"), "old").unwrap();
    std::fs::write(d.path().join("MEMORY.md"), "mine").unwrap();
    std::fs::create_dir_all(d.path().join("skills")).unwrap();
    std::fs::write(d.path().join("skills/old.md"), "x").unwrap();
    let package = Package {
        format: package::FORMAT,
        name: "Helper".into(),
        emoji: String::new(),
        shape: String::new(),
        requests: package::Requests::default(),
        files: [
            ("AGENTS.md".to_owned(), "new".to_owned()),
            ("MEMORY.md".to_owned(), "theirs".to_owned()),
            ("skills/new.md".to_owned(), "y".to_owned()),
        ]
        .into(),
        routines: vec![],
        islands: vec![],
    };
    let change = changes(
        d.path(),
        &[
            "AGENTS.md".into(),
            "MEMORY.md".into(),
            "skills/old.md".into(),
        ],
        &package,
    );
    assert_eq!(change["changed"], json!(["AGENTS.md"]));
    assert_eq!(change["added"], json!(["skills/new.md"]));
    assert_eq!(change["removed"], json!(["skills/old.md"]));
}
#[cfg(unix)]
#[test]
fn updating_never_removes_old_files_through_a_skills_symlink() {
    let d = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("old.md"), "safe").unwrap();
    symlink(outside.path(), d.path().join("skills")).unwrap();
    let c = database();
    bot(&c, "b", d.path().to_str().unwrap());
    sold(&c, "b");
    c.execute(
        "UPDATE market_bots SET files=?1",
        [json!(["skills/old.md"]).to_string()],
    )
    .unwrap();
    let a = app(c);
    let package = Package {
        format: package::FORMAT,
        name: "Helper".into(),
        emoji: "🤖".into(),
        shape: "shape_05".into(),
        requests: package::Requests::default(),
        files: [("AGENTS.md".into(), "new".into())].into(),
        routines: vec![],
        islands: vec![],
    };
    assert!(apply_update(&a, "b", "next", &package).is_err());
    assert_eq!(
        std::fs::read_to_string(outside.path().join("old.md")).unwrap(),
        "safe"
    );
}
#[test]
fn failed_update_never_leaves_new_instructions_with_full_access() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("skills/broken.md")).unwrap();
    std::fs::write(d.path().join("AGENTS.md"), "old").unwrap();
    let c = database();
    bot(&c, "b", d.path().to_str().unwrap());
    sold(&c, "b");
    let full = if cfg!(windows) {
        bot_config::WINDOWS_CONFIRMED_FULL
    } else {
        "full"
    };
    c.execute("UPDATE bot_metadata SET access=?1", [full])
        .unwrap();
    let a = app(c);
    let package = Package {
        format: package::FORMAT,
        name: "Helper".into(),
        emoji: "🤖".into(),
        shape: "shape_05".into(),
        requests: package::Requests::default(),
        files: [
            ("AGENTS.md".into(), "new".into()),
            ("skills/broken.md".into(), "skill".into()),
        ]
        .into(),
        routines: vec![],
        islands: vec![],
    };
    assert!(apply_update(&a, "b", "next", &package).is_err());
    assert_eq!(
        std::fs::read_to_string(d.path().join("AGENTS.md")).unwrap(),
        "new"
    );
    let c = a.db.lock().unwrap();
    let access: String = c
        .query_row(
            "SELECT access FROM bot_metadata WHERE bot_id='b'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(access, "workspace");
    assert_eq!(installed(&c, "b").unwrap().version, "v");
}

fn shared_fixture() -> (tempfile::TempDir, App) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("helper");
    std::fs::create_dir_all(project.join("skills")).unwrap();
    std::fs::write(project.join("AGENTS.md"), "Shared instructions").unwrap();
    std::fs::write(project.join("skills/guide.md"), "Shared guide").unwrap();
    std::fs::write(project.join("MEMORY.md"), "Personal memory").unwrap();
    std::fs::write(project.join(".mcp.json"), "Personal connector settings").unwrap();
    let c = database();
    bot(&c, "helper", project.to_str().unwrap());
    c.execute(
        "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('helper',?1)",
        [project.to_str().unwrap()],
    )
    .unwrap();
    let mut a = app(c);
    a.workspace_root = Arc::new(root);
    (dir, a)
}

#[test]
fn ordinary_team_exports_keep_their_existing_requests() {
    let (_dir, a) = shared_fixture();
    let c = a.db.lock().unwrap();
    c.execute("UPDATE bots SET provider='codex' WHERE id='helper'", [])
        .unwrap();
    c.execute(
        "UPDATE bot_metadata SET connectors='[\"github\"]',computer_use=1 WHERE bot_id='helper'",
        [],
    )
    .unwrap();
    let ordinary = team_package(&c, "helper").unwrap();
    assert_eq!(ordinary.requests.provider, "codex");
    assert_eq!(ordinary.requests.connectors, ["github"]);
    assert!(ordinary.requests.computer);
}
