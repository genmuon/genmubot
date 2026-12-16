#[cfg(target_os = "linux")]
#[test]
fn shared_backup_never_copies_from_below_a_linked_ancestor() {
    let disk = tempfile::tempdir().unwrap();
    let source = disk.path().join("source");
    let outside = disk.path().join("unrelated");
    let target = disk.path().join("copy");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("file"), "unrelated").unwrap();
    std::os::unix::fs::symlink(&outside, &source).unwrap();
    workspace_fs::with_shared_fs(|| copy_tree(&source.join("file"), &target)).unwrap();
    assert!(!target.exists());
}

use super::*;

fn data() -> tempfile::TempDir {
    let data = tempfile::tempdir().unwrap();
    fs::create_dir(data.path().join("market")).unwrap();
    for (file, value) in [
        ("genmubot.sqlite3", "chat"),
        ("market/market.sqlite3", "order"),
    ] {
        write_value(data.path().join(file), value);
    }
    data
}

fn write_value(file: PathBuf, value: &str) {
    let c = Connection::open(file).unwrap();
    c.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE t(v TEXT);")
        .unwrap();
    c.execute("INSERT INTO t VALUES(?1)", [value]).unwrap();
}

fn read_value(file: PathBuf) -> String {
    Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap()
        .query_row("SELECT v FROM t", [], |row| row.get(0))
        .unwrap()
}

fn names(into: &Path) -> Vec<String> {
    let mut all: Vec<String> = fs::read_dir(into)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    all.sort();
    all
}

#[test]
fn copies_both_databases_and_keeps_seven_of_each_kind() {
    let data = data();
    let into = tempfile::tempdir().unwrap();
    assert!(due(into.path()));
    let daily = take(
        data.path(),
        &data.path().join("bot-workspaces"),
        into.path(),
        "",
        Scope::Databases,
    )
    .unwrap();
    assert!(!due(into.path()));
    let before = take(
        data.path(),
        &data.path().join("bot-workspaces"),
        into.path(),
        "before-v2-from-v1",
        Scope::Databases,
    )
    .unwrap();
    for (file, value) in [("genmubot.sqlite3", "chat"), ("market.sqlite3", "order")] {
        let copy = Connection::open(before.join(file)).unwrap();
        let got: String = copy.query_row("SELECT v FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(got, value);
    }
    // A restart loop on the same failing upgrade does not copy again.
    assert_eq!(
        take(
            data.path(),
            &data.path().join("bot-workspaces"),
            into.path(),
            "before-v2-from-v1",
            Scope::Databases
        )
        .unwrap(),
        before
    );
    for n in 0..8 {
        let old = into.path().join(format!("2000010{n}-000000"));
        fs::create_dir(&old).unwrap();
        dated(&old, SystemTime::now() - DAY * (10 - n));
    }
    // Folders someone else put here are not backups.
    let others = ["notes", "20261104-archive", "20261104-120000-manual"];
    for other in others {
        fs::create_dir(into.path().join(other)).unwrap();
    }
    prune(into.path()).unwrap();
    let left = backups(into.path(), false);
    assert_eq!(left.len(), KEEP_DAILY);
    assert_eq!(left.last(), Some(&daily));
    // Daily copies never push out the one an older release would be restored from.
    assert_eq!(backups(into.path(), true), vec![before]);
    for other in others {
        assert!(into.path().join(other).exists(), "{other}");
    }
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn save_vault_item(data: &Path, title: &str) {
    let item = crate::vault::Item::parse(
        &serde_json::to_vec(&serde_json::json!({
            "kind": "key", "title": title, "value": "synthetic-fixture"
        }))
        .unwrap(),
    )
    .unwrap();
    crate::vault::Vault::open_personal(data)
        .unwrap()
        .put("owner", "item", item, |_, _| Ok(()))
        .unwrap();
}

fn vault_title(data: &Path) -> serde_json::Value {
    crate::vault::Vault::open_personal(data)
        .unwrap()
        .list("owner")[0]["title"]
        .clone()
}

#[test]
fn a_personal_vault_survives_backup_handover_and_rollback() {
    let source = tempfile::tempdir().unwrap();
    let destination = tempfile::tempdir().unwrap();
    let backups = tempfile::tempdir().unwrap();
    let space = tempfile::tempdir().unwrap();
    let target = destination.path();
    let source = source.path();
    let workspaces = target.join("bot-workspaces");
    let key = crate::vault::personal_path(target).with_extension("key");
    save_vault_item(source, "Incoming");
    save_vault_item(target, "Local");
    let kept_key = fs::read(&key).unwrap();

    let daily = take(
        source,
        &source.join("bot-workspaces"),
        backups.path(),
        "",
        Scope::Daily,
    )
    .unwrap();
    assert_eq!(vault_title(&daily), "Incoming");
    #[cfg(unix)]
    for extension in ["bin", "key"] {
        assert_eq!(
            mode(&crate::vault::personal_path(&daily).with_extension(extension)),
            0o600
        );
    }
    let handover = take(
        source,
        &source.join("bot-workspaces"),
        backups.path(),
        "move",
        Scope::Move(space.path()),
    )
    .unwrap();
    let kept = restore(&handover, target, space.path(), &workspaces, backups.path()).unwrap();
    assert_eq!(vault_title(target), "Incoming");
    assert!(fs::read(&key).unwrap() == kept_key);
    put_back(&kept, target, space.path(), &workspaces).unwrap();
    assert_eq!(vault_title(target), "Local");
    assert!(fs::read(&key).unwrap() == kept_key);
}

#[test]
fn personal_vault_restore_validates_the_pair_and_undoes_a_first_install() {
    let source = tempfile::tempdir().unwrap();
    let destination = tempfile::tempdir().unwrap();
    let backups = tempfile::tempdir().unwrap();
    let source = source.path();
    let target = destination.path();
    let space = target.join("space");
    let workspaces = target.join("bot-workspaces");
    let local_vault = crate::vault::personal_path(target);
    let db = target.join(FILES[0]);

    save_vault_item(source, "Incoming");
    let source_key = crate::vault::personal_path(source).with_extension("key");
    let key = fs::read(&source_key).unwrap();
    fs::remove_file(&source_key).unwrap();
    write_value(db.clone(), "Original");
    assert!(restore(source, target, &space, &workspaces, backups.path()).is_err());
    assert_eq!(read_value(db), "Original");
    fs::write(source_key, key).unwrap();

    let kept = restore(source, target, &space, &workspaces, backups.path()).unwrap();
    assert_eq!(vault_title(target), "Incoming");
    put_back(&kept, target, &space, &workspaces).unwrap();
    for extension in ["key", "bin"] {
        assert!(!local_vault.with_extension(extension).exists());
    }
    assert_eq!(read_value(target.join(FILES[0])), "Original");
}

#[test]
fn a_handed_over_copy_takes_the_old_computers_place() {
    let old = tempfile::tempdir().unwrap();
    let data = data();
    write_value(data.path().join(USAGE), "incoming usage");
    let workspace = data.path().join("bot-workspaces/main");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("MEMORY.md"), "remember").unwrap();
    #[cfg(unix)]
    fs::set_permissions(
        &workspace,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    fs::write(data.path().join("market/market.key"), "key").unwrap();
    fs::write(
        data.path().join(CREDENTIALS),
        r#"{"genmu":{"fields":{"token":"this-computer"}},"github":{"fields":{"token":"moves"}}}"#,
    )
    .unwrap();
    let c = Connection::open(data.path().join("genmubot.sqlite3")).unwrap();
    c.execute_batch(
        "CREATE TABLE bots(id TEXT PRIMARY KEY, project TEXT);
         CREATE TABLE tasks(id TEXT PRIMARY KEY, bot_id TEXT);
         INSERT INTO tasks VALUES('t', NULL);",
    )
    .unwrap();
    crate::task_context::init(&c).unwrap();
    let away = old.path().join(".genmubot/data/bot-workspaces/main");
    c.execute(
        "INSERT INTO bots VALUES('main',?1),('own','/Users/me/code')",
        [away.to_string_lossy()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO task_context VALUES('t','codex','C:\\Users\\me\\.genmubot\\data\\bot-workspaces\\main',0)",
        [],
    )
    .unwrap();
    drop(c);
    let space = tempfile::tempdir().unwrap();
    fs::write(space.path().join("plan.md"), "plan").unwrap();
    fs::create_dir_all(data.path().join("space-keep/history")).unwrap();
    fs::write(data.path().join("space-keep/history/v"), "old plan").unwrap();
    let folders = data.path().join(crate::hooks::WORK_ELSEWHERE).join("mac-1");
    fs::create_dir_all(&folders).unwrap();
    fs::write(folders.join("Helper.gz"), "fetched").unwrap();
    let into = tempfile::tempdir().unwrap();
    let copy = take(
        data.path(),
        &data.path().join("bot-workspaces"),
        into.path(),
        "move",
        Scope::Move(space.path()),
    )
    .unwrap();
    assert!(copy.join("space/plan.md").exists());
    assert_eq!(
        credentials(&copy).unwrap(),
        vec![(
            "github".to_owned(),
            serde_json::json!({"fields":{"token":"moves"}})
        )]
    );
    // A daily copy leaves out the space and the usage records.
    let daily = take(
        data.path(),
        &data.path().join("bot-workspaces"),
        into.path(),
        "",
        Scope::Daily,
    )
    .unwrap();
    assert!(daily.join("bot-workspaces/main/MEMORY.md").exists());
    #[cfg(unix)]
    assert_eq!(mode(&daily.join("bot-workspaces/main")), 0o700);
    assert!(daily.join("market.key").exists());
    assert!(!daily.join(SPACE).exists());
    assert!(!daily.join(USAGE).exists());

    let home = tempfile::tempdir().unwrap();
    let here = home.path().join(".genmubot/data");
    fs::create_dir_all(here.join("bot-workspaces/stale")).unwrap();
    let mine = home.path().join("Genmubot");
    fs::create_dir_all(&mine).unwrap();
    fs::write(mine.join("mine.md"), "mine").unwrap();
    write_value(here.join(FILES[0]), "here");
    write_value(here.join(USAGE), "local usage");
    fs::create_dir_all(here.join("space-keep/history")).unwrap();
    fs::write(here.join("space-keep/history/local"), "local").unwrap();
    let own = here.join(crate::hooks::WORK_ELSEWHERE).join("mac-2");
    fs::create_dir_all(&own).unwrap();
    fs::write(own.join("Own.gz"), "mine there").unwrap();
    let kept = tempfile::tempdir().unwrap();
    // Simulate a copy fetched over the tunnel, whose directories and key were made with default modes.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            copy.join("bot-workspaces/main"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        fs::set_permissions(copy.join("market.key"), fs::Permissions::from_mode(0o644)).unwrap();
    }
    let returned = restore_into(
        &copy,
        &here,
        &mine,
        &here.join("bot-workspaces"),
        Some(kept.path()),
    )
    .unwrap();
    // The Bots' folders last fetched from the other desktops come along.
    assert_eq!(
        fs::read_to_string(
            here.join(crate::hooks::WORK_ELSEWHERE)
                .join("mac-1/Helper.gz")
        )
        .unwrap(),
        "fetched"
    );
    // What this computer had is kept before anything is replaced.
    let before = names(kept.path());
    assert!(
        before.len() == 1 && before[0].ends_with("-before-move"),
        "{before:?}"
    );
    let before = kept.path().join(&before[0]);
    assert_eq!(returned.copy.as_deref(), Some(before.as_path()));
    assert_eq!(read_value(before.join(USAGE)), "local usage");
    assert_eq!(read_value(before.join(FILES[0])), "here");
    assert!(before.join("bot-workspaces/stale").is_dir());
    assert!(!before.join(SPACE).exists());
    assert!(before
        .join(crate::hooks::WORK_ELSEWHERE)
        .join("mac-2/Own.gz")
        .exists());
    assert!(!own.exists());
    assert_eq!(read_value(here.join(USAGE)), "incoming usage");
    assert!(!here.join("bot-workspaces/stale").exists());
    // The copy's folders and market key are made private on restore.
    #[cfg(unix)]
    {
        assert_eq!(mode(&here.join("bot-workspaces")), 0o700);
        assert_eq!(mode(&here.join("bot-workspaces/main")), 0o700);
        assert_eq!(mode(&here.join(MARKET_KEY)), 0o600);
    }
    assert_eq!(
        fs::read_to_string(here.join("bot-workspaces/main/MEMORY.md")).unwrap(),
        "remember"
    );
    assert_eq!(fs::read_to_string(here.join(MARKET_KEY)).unwrap(), "key");
    assert_eq!(fs::read_to_string(mine.join("plan.md")).unwrap(), "plan");
    assert_eq!(
        fs::read_to_string(here.join("space-keep/history/v")).unwrap(),
        "old plan"
    );
    // This computer's history is set aside, not deleted.
    let history: Vec<_> = names(&here)
        .into_iter()
        .filter(|name| name.starts_with("space-keep-"))
        .collect();
    assert_eq!(
        fs::read_to_string(here.join(&history[0]).join("history/local")).unwrap(),
        "local"
    );
    let aside: Vec<_> = fs::read_dir(home.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("Genmubot-"))
        .collect();
    assert_eq!(aside.len(), 1);
    assert_eq!(
        fs::read_to_string(home.path().join(&aside[0]).join("mine.md")).unwrap(),
        "mine"
    );
    let c = Connection::open(here.join("genmubot.sqlite3")).unwrap();
    let projects: Vec<String> = c
        .prepare("SELECT project FROM bots UNION ALL SELECT project FROM task_context")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let main = here
        .join("bot-workspaces/main")
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(projects, [main.clone(), "/Users/me/code".into(), main]);
    // Every Bot is a generation on from its earlier runs, so none of their sessions resumes.
    let generations: Vec<i64> = c
        .prepare("SELECT generation FROM bot_execution_versions ORDER BY bot_id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(generations, [1, 1]);
    drop(c);

    // A switch that the relay then refuses puts back what this computer had.
    put_back(&returned, &here, &mine, &here.join("bot-workspaces")).unwrap();
    assert_eq!(read_value(here.join(FILES[0])), "here");
    assert_eq!(read_value(here.join(USAGE)), "local usage");
    assert!(here.join("bot-workspaces/stale").is_dir());
    assert!(!here.join("bot-workspaces/main").exists());
    assert_eq!(fs::read_to_string(mine.join("mine.md")).unwrap(), "mine");
    assert!(!mine.join("plan.md").exists());
    assert_eq!(
        fs::read_to_string(here.join("space-keep/history/local")).unwrap(),
        "local"
    );
    assert!(!here.join("space-keep/history/v").exists());
    assert_eq!(names(kept.path()).len(), 1);
    assert_eq!(
        fs::read_to_string(own.join("Own.gz")).unwrap(),
        "mine there"
    );
    assert!(!here
        .join(crate::hooks::WORK_ELSEWHERE)
        .join("mac-1")
        .exists());
}

#[test]
fn move_backup_skips_an_unused_space_but_rejects_a_file_at_its_root() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let into = tempfile::tempdir().unwrap();
    let root = home.path().join("Genmubot");
    let copy = take(
        data.path(),
        &data.path().join("bot-workspaces"),
        into.path(),
        "move",
        Scope::Move(&root),
    )
    .unwrap();
    assert!(!copy.join(SPACE).exists());

    fs::write(&root, "keep").unwrap();
    let next = tempfile::tempdir().unwrap();
    assert!(take(
        data.path(),
        &data.path().join("bot-workspaces"),
        next.path(),
        "move",
        Scope::Move(&root)
    )
    .is_err());
    assert!(names(next.path()).is_empty());
    assert_eq!(fs::read_to_string(&root).unwrap(), "keep");
}

#[cfg(unix)]
#[test]
fn move_backup_keeps_existing_storage_links_online_and_offline() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let into = tempfile::tempdir().unwrap();
    let root = home.path().join("Genmubot");
    let disk = home.path().join("disk");
    fs::create_dir(&disk).unwrap();
    fs::write(disk.join("plan.md"), "plan").unwrap();
    std::os::unix::fs::symlink(&disk, &root).unwrap();
    let rejected = || {
        assert!(take(
            data.path(),
            &data.path().join("bot-workspaces"),
            into.path(),
            "move",
            Scope::Move(&root)
        )
        .is_err());
        assert!(names(into.path()).is_empty());
        assert_eq!(fs::read_link(&root).unwrap(), disk);
    };
    rejected();
    let offline = home.path().join("offline");
    fs::rename(&disk, &offline).unwrap();
    rejected();
    assert_eq!(fs::read_to_string(offline.join("plan.md")).unwrap(), "plan");
}

#[cfg(unix)]
#[test]
fn restore_rejects_linked_space_roots_before_replacing_local_data() {
    let data = data();
    let incoming = tempfile::tempdir().unwrap();
    let local = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    let root = local.path().join("Genmubot");
    let old = incoming.path().join(SPACE);
    std::os::unix::fs::symlink(external.path(), &old).unwrap();
    assert!(restore_into(
        incoming.path(),
        data.path(),
        &root,
        &data.path().join("bot-workspaces"),
        None
    )
    .is_err());
    assert_eq!(read_value(data.path().join(FILES[0])), "chat");
    assert_eq!(fs::read_link(&old).unwrap(), external.path());
    assert!(names(local.path()).is_empty());

    fs::remove_file(&old).unwrap();
    fs::create_dir(&old).unwrap();
    fs::write(old.join("incoming.md"), "from the old primary").unwrap();
    std::os::unix::fs::symlink(external.path(), &root).unwrap();
    assert!(restore_into(
        incoming.path(),
        data.path(),
        &root,
        &data.path().join("bot-workspaces"),
        None
    )
    .is_err());
    assert_eq!(read_value(data.path().join(FILES[0])), "chat");
    assert_eq!(fs::read_link(&root).unwrap(), external.path());
    assert!(names(external.path()).is_empty());
}

#[test]
fn empty_move_saves_usage_only_with_uncheckpointed_writes() {
    let local = tempfile::tempdir().unwrap();
    let incoming = tempfile::tempdir().unwrap();
    let kept = tempfile::tempdir().unwrap();
    let db = Connection::open(local.path().join(USAGE)).unwrap();
    db.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        true,
    )
    .unwrap();
    db.execute_batch(
        "CREATE TABLE t(v TEXT);
         PRAGMA journal_mode=WAL;
         PRAGMA wal_autocheckpoint=0;
         INSERT INTO t VALUES('only in WAL');",
    )
    .unwrap();
    drop(db);
    let wal = local.path().join("usage.sqlite3-wal");
    assert!(fs::metadata(&wal).unwrap().len() > 0);

    restore_into(
        incoming.path(),
        local.path(),
        &local.path().join(SPACE),
        &local.path().join("bot-workspaces"),
        Some(kept.path()),
    )
    .unwrap();

    let snapshots = names(kept.path());
    assert!(
        snapshots.len() == 1 && snapshots[0].ends_with("-before-move"),
        "{snapshots:?}"
    );
    let snapshot = kept.path().join(&snapshots[0]);
    assert_eq!(names(&snapshot), [USAGE]);
    assert_eq!(read_value(snapshot.join(USAGE)), "only in WAL");
    assert!(!local.path().join(USAGE).exists());
    assert!(!wal.exists());
}

#[test]
fn unreadable_usage_aborts_move_before_replacing_local_data() {
    let local = data();
    let incoming = tempfile::tempdir().unwrap();
    let kept = tempfile::tempdir().unwrap();
    let earlier = kept.path().join("20000101-000000-before-move");
    fs::create_dir(&earlier).unwrap();
    write_value(earlier.join(USAGE), "previous snapshot");
    fs::write(local.path().join(USAGE), b"damaged local usage").unwrap();

    assert!(restore_into(
        incoming.path(),
        local.path(),
        &local.path().join(SPACE),
        &local.path().join("bot-workspaces"),
        Some(kept.path())
    )
    .is_err());

    assert_eq!(
        fs::read(local.path().join(USAGE)).unwrap(),
        b"damaged local usage"
    );
    assert_eq!(read_value(local.path().join(FILES[0])), "chat");
    assert_eq!(names(kept.path()), ["20000101-000000-before-move"]);
    assert_eq!(read_value(earlier.join(USAGE)), "previous snapshot");
}

#[cfg(unix)]
#[test]
fn restore_repoints_bot_workspaces_to_canonical_paths_through_symlinks() {
    let source = tempfile::tempdir().unwrap();
    fs::create_dir_all(source.path().join("bot-workspaces/main")).unwrap();
    let c = Connection::open(source.path().join("genmubot.sqlite3")).unwrap();
    c.execute_batch(
        "CREATE TABLE bots(id TEXT PRIMARY KEY, project TEXT);
         CREATE TABLE tasks(id TEXT PRIMARY KEY, bot_id TEXT);
         CREATE TABLE managed_bot_workspaces(bot_id TEXT, project TEXT);
         INSERT INTO tasks VALUES('t', NULL);",
    )
    .unwrap();
    crate::task_context::init(&c).unwrap();
    let old = "/old/.genmubot/data/bot-workspaces/main";
    c.execute("INSERT INTO bots VALUES('main', ?1)", [old])
        .unwrap();
    c.execute(
        "INSERT INTO managed_bot_workspaces VALUES('main', ?1)",
        [old],
    )
    .unwrap();
    c.execute(
        "INSERT INTO task_context VALUES('t', 'codex', ?1, 0)",
        [old],
    )
    .unwrap();
    drop(c);

    let real_home = tempfile::tempdir().unwrap();
    let link_parent = tempfile::tempdir().unwrap();
    let linked_home = link_parent.path().join("home-link");
    std::os::unix::fs::symlink(real_home.path(), &linked_home).unwrap();
    let data = linked_home.join(".genmubot/data");
    let space = linked_home.join("Genmubot");
    restore_into(
        source.path(),
        &data,
        &space,
        &data.join("bot-workspaces"),
        None,
    )
    .unwrap();

    let expected = data
        .join("bot-workspaces")
        .canonicalize()
        .unwrap()
        .join("main")
        .to_string_lossy()
        .into_owned();
    assert_ne!(expected, data.join("bot-workspaces/main").to_string_lossy());
    let c = Connection::open(data.join("genmubot.sqlite3")).unwrap();
    for table in ["bots", "managed_bot_workspaces", "task_context"] {
        let got: String = c
            .query_row(&format!("SELECT project FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(got, expected, "{table}");
    }
}

fn dated(p: &Path, at: SystemTime) {
    fs::File::open(p).unwrap().set_modified(at).unwrap();
}

#[test]
fn data_written_after_an_upgrade_copy_gets_a_new_one() {
    let data = data();
    let into = tempfile::tempdir().unwrap();
    // Open the way the server keeps it while it upgrades.
    let server = Connection::open(data.path().join("genmubot.sqlite3")).unwrap();
    server
        .query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0))
        .unwrap();
    let first = take(
        data.path(),
        &data.path().join("bot-workspaces"),
        into.path(),
        "before-v2-from-v1",
        Scope::Databases,
    )
    .unwrap();
    assert_eq!(
        take(
            data.path(),
            &data.path().join("bot-workspaces"),
            into.path(),
            "before-v2-from-v1",
            Scope::Databases
        )
        .unwrap(),
        first
    );
    // The upgrade failed, the older release kept running and wrote more.
    std::thread::sleep(Duration::from_millis(20));
    server.execute("INSERT INTO t VALUES('later')", []).unwrap();
    // Folder names go by the second.
    std::thread::sleep(Duration::from_secs(1));
    let second = take(
        data.path(),
        &data.path().join("bot-workspaces"),
        into.path(),
        "before-v2-from-v1",
        Scope::Databases,
    )
    .unwrap();
    assert_ne!(second, first);
    let copy = Connection::open(second.join("genmubot.sqlite3")).unwrap();
    let rows: i64 = copy
        .query_row("SELECT count(*) FROM t", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 2);
}

#[test]
fn copies_dated_ahead_go_first_and_half_copies_are_cleared() {
    let data = data();
    let into = tempfile::tempdir().unwrap();
    for n in 0..KEEP_DAILY {
        let ahead = into.path().join(format!("2099010{n}-000000"));
        fs::create_dir(&ahead).unwrap();
        dated(&ahead, SystemTime::now() + DAY * 30);
    }
    let stale = into.path().join(format!("{PARTIAL}20261101-000000"));
    fs::create_dir(&stale).unwrap();
    let daily = take(
        data.path(),
        &data.path().join("bot-workspaces"),
        into.path(),
        "",
        Scope::Databases,
    )
    .unwrap();
    assert!(daily.exists());
    assert!(!due(into.path()));
    assert!(!stale.exists());
    assert_eq!(backups(into.path(), false).len(), KEEP_DAILY);
}

#[test]
fn a_failed_copy_leaves_nothing_and_is_tried_again() {
    let data = data();
    fs::write(data.path().join("genmubot.sqlite3"), "not a database").unwrap();
    let into = tempfile::tempdir().unwrap();
    assert!(take(
        data.path(),
        &data.path().join("bot-workspaces"),
        into.path(),
        "",
        Scope::Databases
    )
    .is_err());
    assert!(names(into.path()).is_empty(), "{:?}", names(into.path()));
    assert!(due(into.path()));
}

#[test]
fn a_copy_dated_ahead_of_the_clock_does_not_stop_the_daily_one() {
    let into = tempfile::tempdir().unwrap();
    let ahead = into.path().join("20991231-000000");
    fs::create_dir(&ahead).unwrap();
    fs::File::open(&ahead)
        .unwrap()
        .set_modified(SystemTime::now() + DAY * 30)
        .unwrap();
    assert!(due(into.path()));
    let data = data();
    take(
        data.path(),
        &data.path().join("bot-workspaces"),
        into.path(),
        "",
        Scope::Databases,
    )
    .unwrap();
    assert!(!due(into.path()));
}

#[test]
fn put_back_keeps_workspaces_nested_inside_space() {
    let local = tempfile::tempdir().unwrap();
    let data = local.path().join("data");
    let space = local.path().join("Genmubot");
    let workspaces = space.join("Bot");
    let backups = local.path().join("backups");
    fs::create_dir_all(workspaces.join("LocalBot")).unwrap();
    fs::write(space.join("mine.md"), "local-mine").unwrap();
    fs::write(workspaces.join("LocalBot/MEMORY.md"), "local-bot").unwrap();
    fs::create_dir_all(&data).unwrap();
    let db = Connection::open(data.join("genmubot.sqlite3")).unwrap();
    db.execute("CREATE TABLE t (v TEXT)", []).unwrap();
    db.execute("INSERT INTO t VALUES('local')", []).unwrap();
    drop(db);

    let remote = tempfile::tempdir().unwrap();
    let r_data = remote.path().join("data");
    let r_space = remote.path().join("Genmubot");
    let r_ws = r_space.join("Bot");
    fs::create_dir_all(r_ws.join("RemoteBot")).unwrap();
    fs::write(r_space.join("mine.md"), "remote-mine").unwrap();
    fs::write(r_ws.join("RemoteBot/MEMORY.md"), "remote-bot").unwrap();
    fs::create_dir_all(&r_data).unwrap();
    let r_db = Connection::open(r_data.join("genmubot.sqlite3")).unwrap();
    r_db.execute("CREATE TABLE t (v TEXT)", []).unwrap();
    r_db.execute("INSERT INTO t VALUES('remote')", []).unwrap();
    drop(r_db);

    let bundle = take(
        &r_data,
        &r_ws,
        &remote.path().join("out"),
        "move",
        Scope::Move(&r_space),
    )
    .unwrap();
    let kept = restore(&bundle, &data, &space, &workspaces, &backups).unwrap();
    assert_eq!(
        fs::read_to_string(space.join("mine.md")).unwrap(),
        "remote-mine"
    );
    assert_eq!(
        fs::read_to_string(workspaces.join("RemoteBot/MEMORY.md")).unwrap(),
        "remote-bot"
    );

    put_back(&kept, &data, &space, &workspaces).unwrap();
    assert_eq!(
        fs::read_to_string(space.join("mine.md")).unwrap(),
        "local-mine"
    );
    assert_eq!(
        fs::read_to_string(workspaces.join("LocalBot/MEMORY.md")).unwrap(),
        "local-bot"
    );
    assert!(!workspaces.join("RemoteBot").exists());
}

#[test]
fn list_all_orders_newest_first_classifies_kinds_and_detects_space() {
    let into = tempfile::tempdir().unwrap();
    let now = SystemTime::now();

    let daily = into.path().join("20261201-080000");
    fs::create_dir(&daily).unwrap();
    fs::write(daily.join("genmubot.sqlite3"), vec![1u8; 100]).unwrap();
    dated(&daily, now - Duration::from_secs(300));

    let upgrade = into.path().join("20261202-080000-before-v12");
    fs::create_dir(&upgrade).unwrap();
    fs::write(upgrade.join("genmubot.sqlite3"), vec![2u8; 250]).unwrap();
    dated(&upgrade, now - Duration::from_secs(200));

    let manual = into.path().join("20261203-080000-manual");
    fs::create_dir(&manual).unwrap();
    fs::write(manual.join("genmubot.sqlite3"), vec![3u8; 50]).unwrap();
    dated(&manual, now - Duration::from_secs(100));

    let manual_full = into.path().join("20261204-080000-manual-full");
    fs::create_dir_all(manual_full.join(SPACE)).unwrap();
    fs::write(manual_full.join(SPACE).join("doc.md"), vec![4u8; 400]).unwrap();
    dated(&manual_full, now - Duration::from_secs(10));

    // Ignored entries: unrelated folders, partial folders, and symlinks.
    fs::create_dir(into.path().join("notes")).unwrap();
    fs::create_dir(into.path().join(format!("{PARTIAL}20261205-000000-manual"))).unwrap();
    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("big.bin"), vec![9u8; 10_000]).unwrap();
        // Symlink inside a backup must not inflate size or loop.
        std::os::unix::fs::symlink(outside.path(), manual.join("escape")).unwrap();
        dated(&manual, now - Duration::from_secs(100));
        // Symlink at backup root with a managed name must be ignored by list_all.
        std::os::unix::fs::symlink(outside.path(), into.path().join("20261206-080000-manual"))
            .unwrap();
    }

    let listed = list_all(into.path());
    let ids: Vec<&str> = listed.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "20261204-080000-manual-full",
            "20261203-080000-manual",
            "20261202-080000-before-v12",
            "20261201-080000",
        ]
    );
    assert_eq!(listed[0].kind, "manual");
    assert!(listed[0].includes_space);
    assert_eq!(listed[0].size, 400);

    assert_eq!(listed[1].kind, "manual");
    assert!(!listed[1].includes_space);
    assert_eq!(listed[1].size, 50);

    assert_eq!(listed[2].kind, "upgrade");
    assert!(!listed[2].includes_space);
    assert_eq!(listed[2].size, 250);

    assert_eq!(listed[3].kind, "daily");
    assert!(!listed[3].includes_space);
    assert_eq!(listed[3].size, 100);
}

#[test]
fn manual_backup_supports_with_and_without_space_and_skips_upgrade_dedup() {
    let data = data();
    let workspaces = data.path().join("bot-workspaces");
    fs::create_dir_all(workspaces.join("alpha")).unwrap();
    fs::write(workspaces.join("alpha/MEMORY.md"), "hello").unwrap();
    let space = tempfile::tempdir().unwrap();
    fs::write(space.path().join("note.md"), "space-note").unwrap();
    let into = tempfile::tempdir().unwrap();

    let basic =
        create_manual_backup(data.path(), &workspaces, space.path(), into.path(), false).unwrap();
    assert_eq!(basic.kind, "manual");
    assert!(basic.id.ends_with("-manual"));
    assert!(!basic.includes_space);
    assert!(basic.size > 0);
    assert!(!into.path().join(&basic.id).join(SPACE).exists());

    let full =
        create_manual_backup(data.path(), &workspaces, space.path(), into.path(), true).unwrap();
    assert_eq!(full.kind, "manual");
    assert!(full.id.ends_with("-manual-full"));
    assert!(full.includes_space);
    assert_eq!(
        fs::read_to_string(into.path().join(&full.id).join(SPACE).join("note.md")).unwrap(),
        "space-note"
    );

    // A missing space dir does not fail a full manual backup.
    let missing_space = into.path().join("nonexistent-space");
    let full_empty =
        create_manual_backup(data.path(), &workspaces, &missing_space, into.path(), true).unwrap();
    assert!(full_empty.id.ends_with("-manual-full"));
    assert!(full_empty.includes_space);
    assert_ne!(full_empty.id, full.id);
}

#[test]
fn delete_backup_rejects_traversal_symlinks_invalid_ids_and_deletes_valid_dir() {
    let into = tempfile::tempdir().unwrap();
    let valid = into.path().join("20261205-090000-manual");
    fs::create_dir(&valid).unwrap();
    fs::write(valid.join("genmubot.sqlite3"), b"db").unwrap();

    let arbitrary = into.path().join("notes");
    fs::create_dir(&arbitrary).unwrap();

    let partial = into.path().join(format!("{PARTIAL}20261205-090000-manual"));
    fs::create_dir(&partial).unwrap();

    let regular_file = into.path().join("20261205-090001-manual");
    fs::write(&regular_file, b"not-a-dir").unwrap();

    for bad_id in [
        "",
        "..",
        "../other",
        "20261205-090000-manual/..",
        "20261205-090000-before-v1/../../etc",
        "20261205-090000-before-v1\\..\\etc",
        "20261205-090000-manual\0",
        "notes",
        ".partial-20261205-090000-manual",
        "20261205-090000-other",
    ] {
        let err = delete_backup_in(into.path(), bad_id).unwrap_err();
        assert_eq!(err.0, axum::http::StatusCode::BAD_REQUEST, "{bad_id:?}");
        assert_eq!(err.1, "无效的备份名称");
    }

    // Missing managed backup -> 404.
    let missing = delete_backup_in(into.path(), "20261205-099999-manual").unwrap_err();
    assert_eq!(missing.0, axum::http::StatusCode::NOT_FOUND);
    assert_eq!(missing.1, "找不到该备份");

    // Regular file with managed name -> 400.
    let file_err = delete_backup_in(into.path(), "20261205-090001-manual").unwrap_err();
    assert_eq!(file_err.0, axum::http::StatusCode::BAD_REQUEST);
    assert_eq!(file_err.1, "无效的备份名称");
    assert!(regular_file.exists());

    // Symlink with managed name -> 400 and never deletes target.
    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("keep.txt"), "safe").unwrap();
        let link = into.path().join("20261205-090002-manual");
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        let sym_err = delete_backup_in(into.path(), "20261205-090002-manual").unwrap_err();
        assert_eq!(sym_err.0, axum::http::StatusCode::BAD_REQUEST);
        assert_eq!(sym_err.1, "无效的备份名称");
        assert!(outside.path().join("keep.txt").exists());
    }

    // Valid backup -> deleted cleanly, unrelated dirs untouched.
    delete_backup_in(into.path(), "20261205-090000-manual").unwrap();
    assert!(!valid.exists());
    assert!(arbitrary.exists());
    assert!(partial.exists());
}

#[test]
fn manual_backups_avoid_overwrite_and_try_lock_reports_busy() {
    let data = data();
    let workspaces = data.path().join("bot-workspaces");
    let space = tempfile::tempdir().unwrap();
    let into = tempfile::tempdir().unwrap();

    // Pre-seed two folders with the same stamp to force collision suffix generation.
    let stamp = "20261208-120000";
    let first = into
        .path()
        .join(unique_manual_name(into.path(), stamp, MANUAL_LABEL));
    assert_eq!(
        first.file_name().unwrap().to_string_lossy(),
        "20261208-120000-manual"
    );
    fs::create_dir(&first).unwrap();
    let second = into
        .path()
        .join(unique_manual_name(into.path(), stamp, MANUAL_LABEL));
    assert_eq!(
        second.file_name().unwrap().to_string_lossy(),
        "20261208-120000-2-manual"
    );
    fs::create_dir(&second).unwrap();
    let third = into
        .path()
        .join(unique_manual_name(into.path(), stamp, MANUAL_LABEL));
    assert_eq!(
        third.file_name().unwrap().to_string_lossy(),
        "20261208-120000-3-manual"
    );
    fs::create_dir(&third).unwrap();

    // Both base and suffixed names are recognized, listed, and deletable.
    assert_eq!(backup_kind("20261208-120000-2-manual"), Some("manual"));
    assert_eq!(backup_kind("20261208-120000-2-manual-full"), Some("manual"));
    assert_eq!(backup_kind("20261208-120000-1-manual"), None);
    assert_eq!(backup_kind("20261208-120000-02-manual"), None);
    assert_eq!(list_all(into.path()).len(), 3);
    delete_backup_in(into.path(), "20261208-120000-2-manual").unwrap();
    assert!(first.exists());
    assert!(!second.exists());
    assert!(third.exists());

    // Holding the backup lock causes try_create_manual_backup to fail fast with Busy.
    let _held = lock_backup();
    let busy = try_create_manual_backup(data.path(), &workspaces, space.path(), into.path(), false);
    assert!(matches!(busy, Err(ManualBackupError::Busy)));
}

#[test]
fn prune_caps_manual_backups_and_free_space_guard_rejects_low_disk() {
    let into = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    for n in 0..(MAX_MANUAL_BACKUPS + 3) {
        let dir = into.path().join(format!("20261201-{n:06}-manual"));
        fs::create_dir(&dir).unwrap();
        dated(
            &dir,
            now - Duration::from_secs(((MAX_MANUAL_BACKUPS + 5 - n) * 60) as u64),
        );
    }
    prune(into.path()).unwrap();
    let left = manual_backups(into.path());
    assert_eq!(left.len(), MAX_MANUAL_BACKUPS);
    assert!(!into.path().join("20261201-000000-manual").exists());
    assert!(into
        .path()
        .join(format!("20261201-{:06}-manual", MAX_MANUAL_BACKUPS + 2))
        .exists());

    assert!(has_sufficient_free_space(1024, None));
    assert!(has_sufficient_free_space(
        1024,
        Some(MIN_FREE_HEADROOM + 1024)
    ));
    assert!(!has_sufficient_free_space(1024, Some(MIN_FREE_HEADROOM)));
    assert!(!has_sufficient_free_space(u64::MAX, Some(u64::MAX - 1)));
}

#[test]
fn dir_size_is_iterative_depth_bounded_and_upgrade_suffix_is_strict() {
    let root = tempfile::tempdir().unwrap();
    let mut cursor = root.path().to_path_buf();
    for i in 0..(MAX_DIR_DEPTH + 4) {
        cursor = cursor.join(format!("d{i}"));
        fs::create_dir(&cursor).unwrap();
        fs::write(cursor.join("f"), vec![1u8; 10]).unwrap();
    }
    let sized = dir_size_bounded(root.path(), Instant::now() + DIR_SIZE_TIMEOUT);
    // Depth 0..=MAX_DIR_DEPTH directories are traversed; deeper ones are skipped cleanly.
    assert_eq!(sized, (MAX_DIR_DEPTH as u64) * 10);
    // Expired deadline exits immediately without traversing.
    assert_eq!(dir_size_bounded(root.path(), Instant::now()), 0);

    for good in [
        "20261202-080000-before-v12",
        "20261202-080000-before-v2-from-v1",
        "20261202-080000-before-v0.8.0-from-v0.7.17",
    ] {
        assert_eq!(backup_kind(good), Some("upgrade"), "{good}");
    }
    for bad in [
        "20261202-080000-before-v",
        "20261202-080000-before-v1-evil",
        "20261202-080000-before-v1-from-v",
        "20261202-080000-before-v1..2",
        "20261202-080000-before-v.1",
        "20261202-080000-before-v1.",
        "20261202-080000-before-v1-from-v2-extra",
    ] {
        assert_eq!(backup_kind(bad), None, "{bad}");
    }
}
