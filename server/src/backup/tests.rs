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

/// `cargo build`, `pnpm install` and `git clone` of a folder give a file a second name.
#[cfg(target_os = "linux")]
#[test]
fn a_shared_server_backs_up_files_with_two_names() {
    let data = data();
    let into = tempfile::tempdir().unwrap();
    let workspaces = data.path().join("bot-workspaces");
    let target = workspaces.join("bot/target");
    fs::create_dir_all(target.join("deps")).unwrap();
    fs::write(target.join("deps/app-1f2e"), "built").unwrap();
    fs::hard_link(target.join("deps/app-1f2e"), target.join("app")).unwrap();
    let made = workspace_fs::with_shared_fs(|| {
        take(data.path(), &workspaces, into.path(), "", Scope::Daily)
    })
    .unwrap();
    let copy = made.join(WORKSPACES).join("bot/target");
    for name in ["app", "deps/app-1f2e"] {
        assert_eq!(fs::read_to_string(copy.join(name)).unwrap(), "built");
    }
}

use super::*;

fn restore_into(
    from: &Path,
    data: &Path,
    space: &Path,
    workspaces: &Path,
    backups: Option<&Path>,
) -> Result<Kept, Box<dyn Error>> {
    let guard = backups.map(lock_backup);
    restore(from, data, space, workspaces, guard.as_ref().zip(backups))
}

fn extract_tar_gz(reader: impl io::Read, dest: &Path) -> Result<(), crate::ApiError> {
    extract_limited(reader, dest, transfer::MAX_SIZE)
}

fn data() -> tempfile::TempDir {
    let data = tempfile::tempdir().unwrap();
    write_value(data.path().join("genmubot.sqlite3"), "chat");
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
    let copy = Connection::open(before.join("genmubot.sqlite3")).unwrap();
    let got: String = copy.query_row("SELECT v FROM t", [], |r| r.get(0)).unwrap();
    assert_eq!(got, "chat");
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
    prune(into.path());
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
    let kept = restore_into(
        &handover,
        target,
        space.path(),
        &workspaces,
        Some(backups.path()),
    )
    .unwrap();
    assert_eq!(vault_title(target), "Incoming");
    assert!(fs::read(&key).unwrap() == kept_key);
    put_back(kept, target).unwrap();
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
    assert!(restore_into(source, target, &space, &workspaces, Some(backups.path())).is_err());
    assert_eq!(read_value(db), "Original");
    fs::write(source_key, key).unwrap();

    let kept = restore_into(source, target, &space, &workspaces, Some(backups.path())).unwrap();
    assert_eq!(vault_title(target), "Incoming");
    put_back(kept, target).unwrap();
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
    let folders = data.path().join(WORK_ELSEWHERE).join("mac-1");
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
        serde_json::Value::from(archived_credentials(&copy).unwrap().unwrap()),
        serde_json::json!({"github":{"fields":{"token":"moves"}}})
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
    let own = here.join(WORK_ELSEWHERE).join("mac-2");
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
        fs::read_to_string(here.join(WORK_ELSEWHERE).join("mac-1/Helper.gz")).unwrap(),
        "fetched"
    );
    // What this computer had is kept before anything is replaced.
    let before = names(kept.path());
    assert!(
        before.len() == 1 && before[0].ends_with("-before-move"),
        "{before:?}"
    );
    let before = kept.path().join(&before[0]);
    assert_eq!(read_value(before.join(USAGE)), "local usage");
    assert_eq!(read_value(before.join(FILES[0])), "here");
    assert!(before.join("bot-workspaces/stale").is_dir());
    assert!(!before.join(SPACE).exists());
    assert!(before.join(WORK_ELSEWHERE).join("mac-2/Own.gz").exists());
    assert!(!own.exists());
    assert_eq!(read_value(here.join(USAGE)), "incoming usage");
    assert!(!here.join("bot-workspaces/stale").exists());
    // The copy's folders are made private on restore.
    #[cfg(unix)]
    {
        assert_eq!(mode(&here.join("bot-workspaces")), 0o700);
        assert_eq!(mode(&here.join("bot-workspaces/main")), 0o700);
    }
    assert_eq!(
        fs::read_to_string(here.join("bot-workspaces/main/MEMORY.md")).unwrap(),
        "remember"
    );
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
    put_back(returned, &here).unwrap();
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
    // With all of it back, the copy of it is not needed.
    assert!(names(kept.path()).is_empty());
    assert_eq!(
        fs::read_to_string(own.join("Own.gz")).unwrap(),
        "mine there"
    );
    assert!(!here.join(WORK_ELSEWHERE).join("mac-1").exists());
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
fn a_failed_copy_has_a_plain_reason_that_names_no_folder() {
    let file = |kind| -> Box<dyn Error> { io::Error::new(kind, "/Users/someone/private").into() };
    let database = |code| -> Box<dyn Error> {
        let private = Some("/Users/someone/private".to_owned());
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), private).into()
    };
    let (full, closed, damaged) = (
        "磁盘空间不够，腾出空间后再备份",
        "备份文件夹不能写入，请检查权限",
        "数据库已损坏",
    );
    for (error, expected) in [
        (file(io::ErrorKind::StorageFull), full),
        (file(io::ErrorKind::QuotaExceeded), full),
        (database(rusqlite::ffi::SQLITE_FULL), full),
        (file(io::ErrorKind::PermissionDenied), closed),
        (file(io::ErrorKind::ReadOnlyFilesystem), closed),
        (database(rusqlite::ffi::SQLITE_CORRUPT), damaged),
        (database(rusqlite::ffi::SQLITE_NOTADB), damaged),
        (database(rusqlite::ffi::SQLITE_BUSY), READ_OR_WRITE),
        (file(io::ErrorKind::NotADirectory), READ_OR_WRITE),
        ("/Users/someone/private".into(), READ_OR_WRITE),
    ] {
        assert_eq!(reason(&*error), expected, "{error}");
    }
}

#[tokio::test]
async fn the_backup_page_says_why_the_daily_copy_failed_until_one_works() {
    let home = tempfile::tempdir().unwrap();
    let a = live_test_app(home.path(), None);
    let daily = |data: &Path| {
        let workspaces = (*a.workspace_root).clone();
        spawn_daily(
            data.into(),
            workspaces,
            app_dir(&a),
            a.shutting_down.clone(),
        )
    };
    let failure = || async {
        let listed = list_route(axum::extract::State(a.clone())).await.unwrap();
        listed.0["last_failure"].clone()
    };
    let failed = || async {
        let wait = async {
            loop {
                let failure = failure().await;
                if !failure.is_null() {
                    return failure;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(10), wait).await;
        waited.expect("the failed copy never reached the page")
    };
    let broken = data();
    fs::write(broken.path().join(FILES[0]), "not a database").unwrap();
    let started = entry_created_at(Some(SystemTime::now()));
    assert!(failure().await.is_null());

    let worker = daily(broken.path());
    let shown = failed().await;
    assert!(shown["at"].as_i64().unwrap() >= started, "{shown}");
    // A plain reason and nothing else: no path, no text of the database's own.
    assert_eq!(shown["error"], "数据库已损坏", "{shown}");
    assert_eq!(shown.as_object().unwrap().len(), 2, "{shown}");
    let made = create_route(axum::extract::State(a.clone()), None).await;
    assert!(made.is_ok());
    assert!(failure().await.is_null(), "a copy worked again");
    worker.stop().await;

    // A workbench that is closed or moved away takes its failure with it.
    let worker = daily(broken.path());
    failed().await;
    worker.stop().await;
    assert!(failure().await.is_null());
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
    let kept = restore_into(&bundle, &data, &space, &workspaces, Some(&backups)).unwrap();
    assert_eq!(
        fs::read_to_string(space.join("mine.md")).unwrap(),
        "remote-mine"
    );
    assert_eq!(
        fs::read_to_string(workspaces.join("RemoteBot/MEMORY.md")).unwrap(),
        "remote-bot"
    );

    put_back(kept, &data).unwrap();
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
        try_create_manual_backup(data.path(), &workspaces, space.path(), into.path(), false)
            .unwrap();
    assert_eq!(basic.kind, "manual");
    assert!(basic.id.ends_with("-manual"));
    assert!(!basic.includes_space);
    assert!(basic.size > 0);
    assert!(!into.path().join(&basic.id).join(SPACE).exists());

    let full = try_create_manual_backup(data.path(), &workspaces, space.path(), into.path(), true)
        .unwrap();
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
        try_create_manual_backup(data.path(), &workspaces, &missing_space, into.path(), true)
            .unwrap();
    assert!(full_empty.id.ends_with("-manual-full"));
    assert!(full_empty.includes_space);
    assert_ne!(full_empty.id, full.id);

    // One that fails gives the reason for the owner.
    let file = into.path().join("file");
    fs::write(&file, "").unwrap();
    let failed = try_create_manual_backup(data.path(), &workspaces, space.path(), &file, false);
    let said = matches!(failed, Err(ManualBackupError::Failed(READ_OR_WRITE)));
    assert!(said, "{failed:?}");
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
        .join(unique_backup_name(into.path(), stamp, MANUAL_LABEL));
    assert_eq!(
        first.file_name().unwrap().to_string_lossy(),
        "20261208-120000-manual"
    );
    fs::create_dir(&first).unwrap();
    let second = into
        .path()
        .join(unique_backup_name(into.path(), stamp, MANUAL_LABEL));
    assert_eq!(
        second.file_name().unwrap().to_string_lossy(),
        "20261208-120000-2-manual"
    );
    fs::create_dir(&second).unwrap();
    let third = into
        .path()
        .join(unique_backup_name(into.path(), stamp, MANUAL_LABEL));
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
    let _held = lock_backup(into.path());
    let busy = try_create_manual_backup(data.path(), &workspaces, space.path(), into.path(), false);
    assert!(matches!(busy, Err(ManualBackupError::Busy)));
}

#[test]
fn only_the_newest_copies_of_replaced_data_stay_and_a_failed_import_costs_none() {
    let (local, into) = (data(), tempfile::tempdir().unwrap());
    let old: Vec<_> = (1..=7)
        .map(|n| {
            // Two within one second.
            let name = [
                "20261201-000000-before-move",
                "20261201-000000-2-before-move",
            ]
            .get(n - 1)
            .map_or_else(|| format!("20261201-00000{n}-before-move"), |s| (*s).into());
            let dir = into.path().join(name);
            fs::create_dir(&dir).unwrap();
            dated(&dir, SystemTime::now() - DAY * (10 - n as u32));
            dir
        })
        .collect();
    let not_ours = into.path().join("20261201-000000-x-before-move");
    fs::create_dir(&not_ours).unwrap();
    let import = |from: &Path| {
        restore_into(
            from,
            local.path(),
            &local.path().join(SPACE),
            &local.path().join(WORKSPACES),
            Some(into.path()),
        )
    };

    // Undone, it leaves no copy of its own and takes none of the earlier ones.
    let from = data();
    let kept = import(from.path()).unwrap();
    assert_eq!(copies(into.path(), is_replaced_suffix).len(), 8);
    put_back(kept, local.path()).unwrap();
    assert_eq!(copies(into.path(), is_replaced_suffix), old);

    import(from.path()).unwrap();
    prune(into.path());
    let left = copies(into.path(), is_replaced_suffix);
    assert_eq!(left.len(), KEEP_REPLACED);
    assert_eq!(left[..KEEP_REPLACED - 1], old[3..]);
    assert!(not_ours.exists());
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
    prune(into.path());
    let left = copies(into.path(), is_manual_suffix);
    assert_eq!(left.len(), MAX_MANUAL_BACKUPS);
    assert!(!into.path().join("20261201-000000-manual").exists());
    assert!(into
        .path()
        .join(format!("20261201-{:06}-manual", MAX_MANUAL_BACKUPS + 2))
        .exists());
    let ahead = ["20991201-000000-manual", "20991201-000001-manual"].map(|n| into.path().join(n));
    for dir in ahead.iter().rev() {
        fs::create_dir(dir).unwrap();
        dated(dir, now + DAY);
    }
    assert_eq!(copies(into.path(), is_manual_suffix)[..2], ahead);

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

fn finish_raw_tar_gz(blocks: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    enc.write_all(blocks).unwrap();
    enc.write_all(&[0u8; 1024]).unwrap();
    enc.finish().unwrap()
}

fn raw_tar_header(name: &str, linkname: &str, size: u64, typeflag: u8) -> [u8; 512] {
    let mut header = build_ustar_header("", name, 0o600, size, 0, typeflag).unwrap();
    let link_bytes = linkname.as_bytes();
    header[157..157 + link_bytes.len()].copy_from_slice(link_bytes);
    header[148..156].fill(b' ');
    let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
    let chk = format!("{sum:06o}\0 ");
    header[148..156].copy_from_slice(chk.as_bytes());
    header
}

fn live_test_app(home: &Path, hooks: Option<Arc<dyn crate::hooks::ServerHooks>>) -> crate::App {
    let data = home.join(".genmubot/data");
    let workspaces = data.join("bot-workspaces");
    let space = home.join("Genmubot");
    service::private_dir(fs::DirBuilder::new().recursive(true))
        .create(&workspaces)
        .unwrap();
    fs::create_dir_all(&space).unwrap();
    let db_path = data.join("genmubot.sqlite3");
    let conn = Connection::open(&db_path).unwrap();
    crate::init_db(&conn).unwrap();
    let mut bundle = crate::ServerBundle::oss();
    if let Some(h) = hooks {
        bundle.hooks = h;
    }
    let mut a = crate::app_with_bundle(conn, bundle);
    a.data = Arc::new(data.clone());
    a.workspace_root = Arc::new(workspaces);
    a.space = Arc::new(crate::space::Hub::kept(
        space,
        PathBuf::from(crate::hooks::TEAM_FILES),
        data.join("space-keep"),
    ));
    a.connectors = Arc::new(crate::connectors::Hub::new_for_app(
        crate::credentials::Store::open(data.join(CREDENTIALS)).unwrap(),
        false,
    ));
    a.usage = Arc::new(crate::usage::Usage::new(
        data.join(USAGE),
        Vec::new(),
        a.shutting_down.clone(),
    ));
    a.profile = Arc::new(crate::service::Profile {
        home: home.to_path_buf(),
        codex: home.join(".codex"),
        claude: home.join(".claude"),
        history: None,
    });
    a
}

#[test]
fn tar_gz_round_trips_nested_utf8_long_pax_paths_and_skips_symlinks() {
    let src = tempfile::tempdir().unwrap();
    fs::write(src.path().join("genmubot.sqlite3"), b"sqlite-placeholder").unwrap();
    let mid_dir = src
        .path()
        .join("bot-workspaces")
        .join("写作助手")
        .join("a".repeat(80));
    fs::create_dir_all(&mid_dir).unwrap();
    fs::write(mid_dir.join("notes.md"), "ustar-prefix-content").unwrap();

    let pax_folder = "资料归档".repeat(15);
    let pax_file_name = format!("{}.md", "长文件名测试报告".repeat(8));
    let parts = ["space", &pax_folder, &pax_file_name];
    let relative = parts.join("/");
    assert!(parts.iter().all(|part| part.len() <= 255));
    assert!(pax_file_name.len() > 100);
    assert!(relative.len() > 256);
    assert!(split_ustar_path(&relative).is_none());
    fs::create_dir_all(src.path().join("space").join(&pax_folder)).unwrap();
    fs::write(src.path().join(&relative), "pax-extended-content").unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let tool = src.path().join("tool.sh");
        fs::write(&tool, "#!/bin/sh").unwrap();
        fs::set_permissions(tool, fs::Permissions::from_mode(0o755)).unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), "do-not-pack").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            src.path().join("dangling-or-outside-link"),
        )
        .unwrap();
    }

    let mut archive = Vec::new();
    write_tar_gz(src.path(), &mut archive, true).unwrap();
    assert!(!archive.is_empty());

    let dst = tempfile::tempdir().unwrap();
    extract_tar_gz(archive.as_slice(), dst.path()).unwrap();
    assert_eq!(
        fs::read(dst.path().join("genmubot.sqlite3")).unwrap(),
        b"sqlite-placeholder"
    );
    assert_eq!(
        fs::read_to_string(
            dst.path()
                .join("bot-workspaces")
                .join("写作助手")
                .join("a".repeat(80))
                .join("notes.md")
        )
        .unwrap(),
        "ustar-prefix-content"
    );
    assert_eq!(
        fs::read_to_string(dst.path().join(relative)).unwrap(),
        "pax-extended-content"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mode = |name| fs::metadata(dst.path().join(name)).unwrap().mode() & 0o777;
        assert_eq!(mode("tool.sh"), 0o700);
        assert_eq!(mode("genmubot.sqlite3"), 0o600);
    }
    assert!(!dst.path().join("dangling-or-outside-link").exists());
}

#[test]
fn large_backup_files_use_the_same_pax_size_record_as_the_reader() {
    // Check the first unrepresentable ustar length without writing 8 GiB.
    let size = 1u64 << 33;
    for name in [
        "database.sqlite".to_owned(),
        "目录/".to_owned() + &"x".repeat(150),
    ] {
        let mut header = vec![];
        write_tar_entry_header(&mut header, &name, 0o600, size, 1, b'0').unwrap();
        assert_eq!(header[156], b'x');
        let n = parse_tar_octal(&header[124..136]).unwrap() as usize;
        let (path, length) = parse_pax_headers(&header[512..512 + n], false).unwrap();
        assert_eq!(length, Some(size));
        let fallback = <&[u8; 512]>::try_from(&header[header.len() - 512..]).unwrap();
        assert!(verify_tar_checksum(fallback));
        assert_eq!(
            path.or_else(|| ustar_path(fallback)).as_deref(),
            Some(name.as_str())
        );
        assert_eq!(parse_tar_octal(&fallback[124..136]), Some(0));
    }
}

#[test]
fn extract_tar_gz_rejects_traversal_absolute_links_devices_and_oversized_entries() {
    // 1. Path traversal via regular header, nested `..`, absolute paths, backslashes, drive letters.
    for bad_path in [
        "../escape.txt",
        "bot-workspaces/../../escape.txt",
        "/etc/passwd",
        "\\windows\\system32\\cmd.exe",
        "C:/escape.txt",
    ] {
        let mut tar = Vec::new();
        tar.extend_from_slice(&raw_tar_header(bad_path, "", 4, b'0'));
        let mut payload = [0u8; 512];
        payload[..4].copy_from_slice(b"evil");
        tar.extend_from_slice(&payload);
        let gz = finish_raw_tar_gz(&tar);
        let dst = tempfile::tempdir().unwrap();
        let err = extract_tar_gz(gz.as_slice(), dst.path()).unwrap_err();
        assert_eq!(
            err.0,
            axum::http::StatusCode::BAD_REQUEST,
            "must reject {bad_path}"
        );
        assert_eq!(fs::read_dir(dst.path()).unwrap().count(), 0);
    }

    // 2. Path traversal hidden inside a PAX `path=` extended header.
    {
        let pax = format_pax_record("path", "space/../../outside.txt");
        let mut tar = Vec::new();
        tar.extend_from_slice(&raw_tar_header(
            "PaxHeaders/entry",
            "",
            pax.len() as u64,
            b'x',
        ));
        tar.extend_from_slice(&pax);
        let rem = pax.len() % 512;
        if rem != 0 {
            tar.extend_from_slice(&vec![0u8; 512 - rem]);
        }
        tar.extend_from_slice(&raw_tar_header("safe.txt", "", 0, b'0'));
        let gz = finish_raw_tar_gz(&tar);
        let dst = tempfile::tempdir().unwrap();
        let err = extract_tar_gz(gz.as_slice(), dst.path()).unwrap_err();
        assert_eq!(err.0, axum::http::StatusCode::BAD_REQUEST);
    }

    // 3. Symlinks, hardlinks, device nodes, FIFOs, and non-empty linkname on regular file.
    for (typeflag, link) in [
        (b'2', "/etc/passwd"),
        (b'1', "genmubot.sqlite3"),
        (b'3', ""),
        (b'4', ""),
        (b'6', ""),
        (b'0', "sneaky-link"),
    ] {
        let mut tar = Vec::new();
        tar.extend_from_slice(&raw_tar_header("entry", link, 0, typeflag));
        let gz = finish_raw_tar_gz(&tar);
        let dst = tempfile::tempdir().unwrap();
        let err = extract_tar_gz(gz.as_slice(), dst.path()).unwrap_err();
        assert_eq!(
            err.0,
            axum::http::StatusCode::BAD_REQUEST,
            "typeflag={typeflag}"
        );
    }

    // 4. Uncompressed payload size over the limit rejected before reading payload bytes.
    {
        let mut tar = Vec::new();
        tar.extend_from_slice(&raw_tar_header("genmubot.sqlite3", "", 1025, b'0'));
        let gz = finish_raw_tar_gz(&tar);
        let dst = tempfile::tempdir().unwrap();
        let err = extract_limited(gz.as_slice(), dst.path(), 1024).unwrap_err();
        assert_eq!(err.0, axum::http::StatusCode::PAYLOAD_TOO_LARGE);
    }

    // 5. Archive missing genmubot.sqlite3 rejected by resolve_staged_backup_root.
    {
        let mut tar = Vec::new();
        tar.extend_from_slice(&raw_tar_header("notes.txt", "", 0, b'0'));
        let gz = finish_raw_tar_gz(&tar);
        let dst = tempfile::tempdir().unwrap();
        extract_tar_gz(gz.as_slice(), dst.path()).unwrap();
        let err = resolve_staged_backup_root(dst.path()).unwrap_err();
        assert_eq!(err.0, axum::http::StatusCode::BAD_REQUEST);
        assert_eq!(err.1, "备份归档缺少 genmubot.sqlite3");
    }
}

const PASSWORD: &str = "portable test passphrase";

async fn transfer_call(
    a: &crate::App,
    method: &str,
    path: &str,
    body: impl Into<axum::body::Body>,
) -> (axum::http::StatusCode, axum::body::Bytes) {
    use tower::ServiceExt;
    let request = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("host", a.origins()[0].strip_prefix("http://").unwrap())
        .header("x-csrf-token", &a.csrf)
        .header(
            "content-type",
            if path.contains("/chunks/") {
                "application/octet-stream"
            } else {
                "application/json"
            },
        )
        .body(body.into())
        .unwrap();
    let response = crate::router(a.clone()).oneshot(request).await.unwrap();
    (
        response.status(),
        axum::body::to_bytes(response.into_body(), transfer::CHUNK + 4096)
            .await
            .unwrap(),
    )
}

async fn wait_for_transfer(
    a: &crate::App,
    path: &str,
) -> (axum::http::StatusCode, serde_json::Value) {
    tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let (status, bytes) = transfer_call(a, "GET", path, "").await;
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            if !matches!(body["state"].as_str(), Some("packing" | "restoring")) {
                return (status, body);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("transfer deadline")
}

async fn export_archive(a: &crate::App, name: &str, include_secrets: bool) -> Vec<u8> {
    use serde_json::json;
    use sha2::{Digest, Sha256};
    let id = uuid::Uuid::new_v4();
    let request =
        json!({"id":id,"passphrase":PASSWORD,"include_secrets":include_secrets}).to_string();
    let path = format!("/api/backups/transfers/{id}");
    let (status, _) =
        transfer_call(a, "POST", &format!("/api/backups/{name}/archive"), request).await;
    assert_eq!(status, 200);
    let (status, info) = wait_for_transfer(a, &path).await;
    assert_eq!(status, 200, "{info}");
    assert_eq!(info["state"], "download");
    let mut bytes = Vec::new();
    while bytes.len() < info["size"].as_u64().unwrap() as usize {
        let chunk_path = format!("{path}/chunks/{}", bytes.len());
        let (status, chunk) = transfer_call(a, "GET", &chunk_path, "").await;
        assert_eq!(status, 200);
        assert!(!chunk.is_empty());
        assert_eq!(transfer_call(a, "GET", &chunk_path, "").await.1, chunk);
        bytes.extend_from_slice(&chunk);
    }
    assert_eq!(format!("{:x}", Sha256::digest(&bytes)), info["sha256"]);
    assert_eq!(transfer_call(a, "DELETE", &path, "").await.0, 200);
    assert_ne!(transfer_call(a, "GET", &path, "").await.0, 200);
    assert!(bytes.starts_with(b"age-encryption.org/"));
    bytes
}

async fn restore_archive(
    a: &crate::App,
    bytes: &[u8],
    passphrase: Option<&str>,
) -> axum::http::StatusCode {
    use serde_json::json;
    use sha2::{Digest, Sha256};
    let id = uuid::Uuid::new_v4();
    let path = format!("/api/backups/transfers/{id}");
    let request = json!({"id":id,"size":bytes.len()}).to_string();
    assert_eq!(
        transfer_call(a, "POST", "/api/backups/transfers", request.clone())
            .await
            .0,
        200
    );
    assert_ne!(
        transfer_call(a, "POST", &format!("{path}/chunks/1"), "skip")
            .await
            .0,
        200
    );
    for (i, part) in bytes.chunks(transfer::CHUNK).enumerate() {
        let chunk_path = format!("{path}/chunks/{}", i * transfer::CHUNK);
        for _ in 0..2 {
            assert_eq!(
                transfer_call(a, "POST", &chunk_path, part.to_vec()).await.0,
                200
            );
        }
        let mut changed = part.to_vec();
        changed[0] ^= 1;
        assert_eq!(transfer_call(a, "POST", &chunk_path, changed).await.0, 409);
        let (_, resumed) =
            transfer_call(a, "POST", "/api/backups/transfers", request.clone()).await;
        let resumed: serde_json::Value = serde_json::from_slice(&resumed).unwrap();
        assert_eq!(resumed["offset"], i * transfer::CHUNK + part.len());
    }
    let restore = format!("{path}/restore");
    assert_eq!(
        transfer_call(a, "POST", &restore, json!({"sha256":"wrong"}).to_string())
            .await
            .0,
        409
    );
    let commit =
        json!({"passphrase":passphrase,"sha256":format!("{:x}",Sha256::digest(bytes))}).to_string();
    assert_eq!(
        transfer_call(a, "POST", &restore, commit.clone()).await.0,
        200
    );
    let (status, info) = wait_for_transfer(a, &path).await;
    if status == 200 {
        assert_eq!(info["restored"], true);
        let (_, reply) = transfer_call(a, "POST", &restore, commit).await;
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&reply).unwrap()["restored"],
            true
        );
    }
    assert_eq!(transfer_call(a, "DELETE", &path, "").await.0, 200);
    status
}

#[tokio::test]
async fn http_export_and_import_round_trip_restores_live_wal_db_workspaces_and_keeps_safety_copy() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let home = tempfile::tempdir().unwrap();
    let a = live_test_app(home.path(), None);
    let csrf = a.csrf.clone();
    let origin = a.origins()[0].clone();

    // Seed initial workbench state: Bot Alpha, workspace file, space file, personal vault, machine + connector creds.
    crate::bot_config::ensure_main(&a).await.unwrap();
    let alpha_ws = a.workspace_root.join("alpha");
    fs::create_dir_all(&alpha_ws).unwrap();
    fs::write(alpha_ws.join("MEMORY.md"), "alpha-memory-v1").unwrap();
    fs::write(a.space.root.join("handbook.md"), "space-v1").unwrap();
    save_vault_item(&a.data_dir(), "Vault-V1");
    a.connectors
        .store
        .update("genmu", |e| {
            e.fields
                .insert("token".into(), "machine-session-stay".into());
        })
        .unwrap();
    a.connectors
        .store
        .update("github", |e| {
            e.fields.insert("token".into(), "gh-token-v1".into());
        })
        .unwrap();
    {
        let c = a.db();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('alpha','Alpha V1','codex',?1)",
            [alpha_ws.to_string_lossy()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('alpha',?1)",
            [alpha_ws.to_string_lossy()],
        )
        .unwrap();
    }
    // Exercise pooled WAL reader before taking backup so read_db has active pooled FDs.
    let before_count: i64 = a
        .read_db()
        .query_row("SELECT COUNT(*) FROM bots WHERE id='alpha'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(before_count, 1);

    // 1. Create a full manual backup via POST /api/backups.
    let create_resp = crate::router(a.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/backups")
                .header("host", origin.strip_prefix("http://").unwrap())
                .header("x-csrf-token", &csrf)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"include_space":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::OK);
    let create_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(create_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let backup_id = create_json["backup"]["id"].as_str().unwrap().to_owned();

    // No plaintext download. A password is required.
    let route = format!("/api/backups/{backup_id}/archive");
    assert_eq!(
        transfer_call(&a, "GET", &route, "").await.0,
        StatusCode::METHOD_NOT_ALLOWED
    );
    let weak = serde_json::json!({"id":uuid::Uuid::new_v4(),"passphrase":"short"});
    assert_eq!(
        transfer_call(&a, "POST", &route, weak.to_string()).await.0,
        StatusCode::BAD_REQUEST
    );
    let valid = serde_json::json!({"id":uuid::Uuid::new_v4(),"passphrase":PASSWORD});
    assert_eq!(
        transfer_call(
            &a,
            "POST",
            "/api/backups/not-a-managed-backup/archive",
            valid.to_string()
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );

    let mut legacy = Vec::new();
    write_tar_gz(&app_dir(&a).join(&backup_id), &mut legacy, true).unwrap();
    let archive_bytes = export_archive(&a, &backup_id, true).await;

    // 4. Mutate live workbench state significantly (rename/delete Alpha, add Beta, alter files & creds).
    {
        let c = a.db();
        c.execute("UPDATE bots SET name='Alpha Mutated' WHERE id='alpha'", [])
            .unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('beta','Beta Later','codex',?1)",
            [a.workspace_root.join("beta").to_string_lossy()],
        )
        .unwrap();
    }
    fs::write(alpha_ws.join("MEMORY.md"), "alpha-memory-MUTATED").unwrap();
    fs::write(a.space.root.join("handbook.md"), "space-MUTATED").unwrap();
    a.connectors
        .store
        .update("github", |e| {
            e.fields.insert("token".into(), "gh-token-MUTATED".into());
        })
        .unwrap();

    // 5. While a task is running, a restore must return 409 Conflict without touching live data.
    {
        let c = a.db();
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t-live','alpha','hi','running','idem-live')",
            [],
        )
        .unwrap();
    }
    assert_eq!(
        restore_archive(&a, &legacy, None).await,
        StatusCode::CONFLICT
    );
    {
        let c = a.db();
        c.execute("UPDATE tasks SET status='completed' WHERE id='t-live'", [])
            .unwrap();
    }

    // Password failure or a modified final frame must not touch live state.
    let boot_rev_before = a.sync.boot_revision();
    let bots_rev_before = a.sync.bots_revision();
    assert_eq!(
        restore_archive(&a, &archive_bytes, Some("the wrong passphrase")).await,
        StatusCode::BAD_REQUEST
    );
    let mut damaged = archive_bytes.clone();
    *damaged.last_mut().unwrap() ^= 1;
    assert_eq!(
        restore_archive(&a, &damaged, Some(PASSWORD)).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(a.sync.boot_revision(), boot_rev_before);
    assert_eq!(
        fs::read_to_string(alpha_ws.join("MEMORY.md")).unwrap(),
        "alpha-memory-MUTATED"
    );
    assert_eq!(
        restore_archive(&a, &archive_bytes, Some(PASSWORD)).await,
        StatusCode::OK
    );
    assert!(a.sync.boot_revision() > boot_rev_before);
    assert!(a.sync.bots_revision() > bots_rev_before);

    // 7. Verify both writer DB and pooled ReadDbPool observe restored V1 state and allow clean WAL writes.
    let alpha_name: String = a
        .read_db()
        .query_row("SELECT name FROM bots WHERE id='alpha'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(alpha_name, "Alpha V1");
    let beta_exists: bool = a
        .read_db()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM bots WHERE id='beta')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!beta_exists);
    a.db()
        .execute(
            "INSERT INTO app_settings(key,value) VALUES('post_restore_probe','ok')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
    let post_probe: String = a
        .read_db()
        .query_row(
            "SELECT value FROM app_settings WHERE key='post_restore_probe'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(post_probe, "ok");

    // 8. Verify workspace files, Space files, vault, credentials, and `before-move` safety snapshot.
    assert_eq!(
        fs::read_to_string(alpha_ws.join("MEMORY.md")).unwrap(),
        "alpha-memory-v1"
    );
    assert_eq!(
        fs::read_to_string(a.space.root.join("handbook.md")).unwrap(),
        "space-v1"
    );
    assert_eq!(vault_title(&a.data_dir()), "Vault-V1");
    assert_eq!(
        a.connectors
            .store
            .get("genmu")
            .unwrap()
            .fields
            .get("token")
            .map(String::as_str),
        Some("machine-session-stay"),
        "machine credentials must survive backup import"
    );
    assert_eq!(
        a.connectors
            .store
            .get("github")
            .unwrap()
            .fields
            .get("token")
            .map(String::as_str),
        Some("gh-token-v1")
    );
    let backup_folders = names(&app_dir(&a));
    assert!(
        backup_folders.iter().any(|n| n.ends_with("-before-move")),
        "expected before-move safety snapshot in {backup_folders:?}"
    );
    // Archives from before encryption still load.
    assert_eq!(restore_archive(&a, &legacy, None).await, StatusCode::OK);
}

#[tokio::test]
async fn default_restore_preserves_destination_signins_but_an_explicit_empty_map_clears_them() {
    let home = tempfile::tempdir().unwrap();
    let a = live_test_app(home.path(), None);
    crate::bot_config::ensure_main(&a).await.unwrap();
    let store = &a.connectors.store;
    store
        .update("slack", |e| e.account = Some("source".into()))
        .unwrap();
    let (status, body) =
        transfer_call(&a, "POST", "/api/backups", r#"{"include_space":false}"#).await;
    assert_eq!(status, 200);
    let backup: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let name = backup["backup"]["id"].as_str().unwrap();
    let archive = export_archive(&a, name, false).await;
    store.remove(&["slack"]).unwrap();
    store
        .update("github", |e| e.account = Some("destination".into()))
        .unwrap();
    let current = || crate::credentials::Store::open(a.data_dir().join(CREDENTIALS)).unwrap();
    assert_eq!(restore_archive(&a, &archive, Some(PASSWORD)).await, 200);
    for signins in [store, &current()] {
        assert!(signins.get("slack").is_none());
        assert_eq!(
            signins.get("github").and_then(|e| e.account).as_deref(),
            Some("destination")
        );
    }

    fs::write(app_dir(&a).join(name).join(CREDENTIALS), b"{}").unwrap();
    let archive = export_archive(&a, name, true).await;
    assert_eq!(restore_archive(&a, &archive, Some(PASSWORD)).await, 200);
    assert!(store.get("github").is_none());
    assert!(current().get("github").is_none());
}

#[tokio::test]
async fn protected_backup_omits_signins_by_default_and_resumes_over_chunk_boundaries() {
    let home = tempfile::tempdir().unwrap();
    let a = live_test_app(home.path(), None);
    crate::bot_config::ensure_main(&a).await.unwrap();
    let name = "20261208-120000-manual";
    let dir = app_dir(&a).join(name);
    fs::create_dir_all(dir.join(WORKSPACES)).unwrap();
    let database = dir.join(FILES[0]);
    Connection::open(&database).unwrap().execute_batch(
        "CREATE TABLE market_state(key TEXT PRIMARY KEY,value TEXT NOT NULL);
         INSERT INTO market_state VALUES ('token','private-market-session'), ('key','private-market-signing-data'), ('setting','keep');"
    ).unwrap();
    let source = fs::read(&database).unwrap();
    for path in [
        CREDENTIALS,
        "market.key",
        "market.sqlite3",
        "vault-items.bin",
        "vault-items.key",
    ] {
        fs::write(dir.join(path), "sensitive material").unwrap();
    }
    let mut seed = 23u64;
    let mut data = Vec::new();
    while data.len() <= transfer::CHUNK + 4096 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        data.extend_from_slice(&seed.to_le_bytes());
    }
    fs::write(dir.join(WORKSPACES).join("payload"), &data).unwrap();
    let bytes = export_archive(&a, name, false).await;
    assert!(bytes.len() > transfer::CHUNK);
    let target = tempfile::tempdir().unwrap();
    transfer::unpack(
        bytes.as_slice(),
        target.path(),
        Some(age::secrecy::SecretString::from(PASSWORD.to_owned())),
        2 * transfer::CHUNK as u64,
    )
    .unwrap();
    for path in [
        CREDENTIALS,
        "market.key",
        "market.sqlite3",
        "vault-items.bin",
        "vault-items.key",
    ] {
        assert!(!target.path().join(path).exists(), "exported {path}");
    }
    assert_eq!(fs::read(&database).unwrap(), source);
    let exported = target.path().join(FILES[0]);
    let marker = b"private-market-";
    assert!(source.windows(marker.len()).any(|s| s == marker));
    assert!(!fs::read(&exported)
        .unwrap()
        .windows(marker.len())
        .any(|s| s == marker));
    let copy = Connection::open(&exported).unwrap();
    let value: String = copy
        .query_row(
            "SELECT value FROM market_state WHERE key='setting'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(value, "keep");
    drop(copy);
    assert_eq!(
        fs::read(target.path().join(WORKSPACES).join("payload")).unwrap(),
        data
    );
    // The incomplete fixture intentionally lacks the Bot schema. It must
    // survive transport and authentication but fail validation before restore.
    assert_eq!(restore_archive(&a, &bytes, Some(PASSWORD)).await, 400);
}

struct ExportOnlyTestHooks;
impl crate::hooks::ExecutionHooks for ExportOnlyTestHooks {
    fn export_only_reason(&self, _a: &crate::App) -> Option<&'static str> {
        Some("云工作台订阅已到期，当前处于 15 分钟备份导出窗口")
    }
}
impl crate::hooks::ServerHooks for ExportOnlyTestHooks {
    fn execution(&self) -> &dyn crate::hooks::ExecutionHooks {
        self
    }
}

#[tokio::test]
async fn export_only_hook_blocks_turns_routines_and_import_while_keeping_bootstrap_and_export_open()
{
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let home = tempfile::tempdir().unwrap();
    let a = live_test_app(home.path(), Some(Arc::new(ExportOnlyTestHooks)));
    crate::bot_config::ensure_main(&a).await.unwrap();
    let main_id = crate::bot_config::main_bot(&a.db()).unwrap().unwrap();
    let routine =
        crate::routines::create(&a.db(), &main_id, "Daily", "0 9 * * *", "hi", false).unwrap();
    let routine_id = routine["id"].as_str().unwrap().to_owned();
    a.db()
        .execute(
            "UPDATE routines SET next_run_at=1 WHERE id=?1",
            [&routine_id],
        )
        .unwrap();

    assert!(!a.accepting_work());
    crate::routines::tick(&a, 1_000_000).unwrap();
    let fired_tasks: i64 = a
        .read_db()
        .query_row("SELECT COUNT(*) FROM tasks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        fired_tasks, 0,
        "background scheduler must stay idle in export_only mode"
    );

    let host = a.origins()[0].strip_prefix("http://").unwrap().to_owned();
    let csrf = a.csrf.clone();
    let router = crate::router(a.clone());

    // Starting a chat turn returns 402 Payment Required with the hook's message.
    let msg_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/bots/{main_id}/messages"))
                .header("host", &host)
                .header("x-csrf-token", &csrf)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"content":"hello","request_id":"req-1"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(msg_resp.status(), StatusCode::PAYMENT_REQUIRED);
    let msg_err: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(msg_resp.into_body(), 16 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        msg_err["error"],
        "云工作台订阅已到期，当前处于 15 分钟备份导出窗口"
    );

    // Manually firing a routine returns 402 Payment Required.
    let run_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/routines/{routine_id}/run"))
                .header("host", &host)
                .header("x-csrf-token", &csrf)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(run_resp.status(), StatusCode::PAYMENT_REQUIRED);

    // /api/bootstrap, POST /api/backups, GET /api/backups, and encrypted exports remain available.
    let boot_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/bootstrap")
                .header("host", &host)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(boot_resp.status(), StatusCode::OK);

    let create_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/backups")
                .header("host", &host)
                .header("x-csrf-token", &csrf)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::OK);
    let created: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(create_resp.into_body(), 64 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let backup_id = created["backup"]["id"].as_str().unwrap();

    let list_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/backups")
                .header("host", &host)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);

    assert!(!export_archive(&a, backup_id, false).await.is_empty());
    assert_eq!(
        transfer_call(&a, "DELETE", &format!("/api/backups/{backup_id}"), "")
            .await
            .0,
        StatusCode::PAYMENT_REQUIRED
    );
    let request = serde_json::json!({"id":uuid::Uuid::new_v4(),"size":1024});
    assert_eq!(
        transfer_call(&a, "POST", "/api/backups/transfers", request.to_string())
            .await
            .0,
        StatusCode::PAYMENT_REQUIRED
    );
}

#[test]
fn import_checks_every_gzip_trailer_byte_and_rejects_truncation() {
    let archive = finish_raw_tar_gz(&raw_tar_header("notes", "", 0, b'0'));
    for index in archive.len() - 8..archive.len() {
        let mut damaged = archive.clone();
        damaged[index] ^= 1;
        for bad in [damaged.as_slice(), &archive[..index]] {
            let out = tempfile::tempdir().unwrap();
            assert!(extract_tar_gz(bad, out.path()).is_err());
        }
    }
}

#[test]
fn import_refuses_empty_and_unrelated_sqlite_databases() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join(WORKSPACES)).unwrap();
    let db = dir.path().join(FILES[0]);
    fs::write(&db, []).unwrap();
    assert!(validate_staged_backup(dir.path()).is_err());
    write_value(db, "not a workbench");
    assert!(validate_staged_backup(dir.path()).is_err());
}

#[test]
fn import_failure_restores_live_database_files_and_account() {
    for fail_credentials in [true, false] {
        let home = tempfile::tempdir().unwrap();
        let staged = tempfile::tempdir().unwrap();
        let mut a = live_test_app(home.path(), None);
        let into = app_dir(&a);
        let marker = a.workspace_root.join("local");
        let doc = a.space.root.join("local");
        fs::write(&marker, "local bot").unwrap();
        fs::write(&doc, "local doc").unwrap();
        a.db().execute("CREATE TABLE local_marker(id)", []).unwrap();
        if fail_credentials {
            let path = home.path().join("offline").join(CREDENTIALS);
            a.connectors = Arc::new(crate::connectors::Hub::new_for_app(
                crate::credentials::Store::open(path).unwrap(),
                false,
            ));
        }
        let incoming = Connection::open(staged.path().join(FILES[0])).unwrap();
        if fail_credentials {
            crate::init_db(&incoming).unwrap();
            fs::write(staged.path().join(CREDENTIALS), b"{}").unwrap();
        } else {
            incoming.execute("CREATE TABLE bots(id)", []).unwrap();
            incoming
                .pragma_update(None, "user_version", crate::schema::CURRENT)
                .unwrap();
        }
        drop(incoming);
        fs::create_dir(staged.path().join(SPACE)).unwrap();
        fs::create_dir(staged.path().join(WORKSPACES)).unwrap();
        let signins = validate_staged_backup(staged.path()).unwrap();
        assert!(import_staged_into_live_app(&a, staged.path(), signins, &into).is_err());
        assert!(crate::schema::table_exists(&a.db(), "local_marker").unwrap());
        assert!(crate::schema::table_exists(&a.read_db(), "local_marker").unwrap());
        assert_eq!(fs::read_to_string(marker).unwrap(), "local bot");
        assert_eq!(fs::read_to_string(doc).unwrap(), "local doc");
    }
}

/// A start undoes everything but the sign-ins, so they may only change once none would.
#[test]
fn an_import_replaces_the_sign_ins_only_once_no_start_undoes_it() {
    let home = tempfile::tempdir().unwrap();
    let staged = tempfile::tempdir().unwrap();
    let a = live_test_app(home.path(), None);
    let incoming = Connection::open(staged.path().join(FILES[0])).unwrap();
    crate::init_db(&incoming).unwrap();
    drop(incoming);
    fs::create_dir_all(staged.path().join(WORKSPACES).join("new")).unwrap();
    fs::write(staged.path().join(CREDENTIALS), b"{}").unwrap();
    let signins = validate_staged_backup(staged.path()).unwrap();
    let data = a.data_dir();
    let (held, holding) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|s| {
        s.spawn(|| {
            // The import stops where it comes to write the sign-ins.
            a.connectors.store.update_entries("test", move |_| {
                held.send(()).unwrap();
                let _ = released.recv();
                Ok(false)
            })
        });
        holding.recv().unwrap();
        let import =
            s.spawn(|| import_staged_into_live_app(&a, staged.path(), signins, &app_dir(&a)));
        let settled = (0..1000).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            a.workspace_root.join("new").exists() && !unfinished(&data)
        });
        let waits = !import.is_finished();
        release.send(()).unwrap();
        assert!(import.join().unwrap().is_ok());
        assert!(settled && waits, "{settled} {waits}");
    });
}

#[test]
fn import_waits_for_the_last_wal_reader_before_replacing_files() {
    let home = tempfile::tempdir().unwrap();
    let staged = tempfile::tempdir().unwrap();
    let a = live_test_app(home.path(), None);
    let db = Connection::open(staged.path().join(FILES[0])).unwrap();
    crate::init_db(&db).unwrap();
    drop(db);
    let into = app_dir(&a);
    let reader = a.read_db();
    assert!(matches!(reader, crate::db_pool::ReadGuard::Pooled { .. }));
    let err = import_staged_into_live_app(&a, staged.path(), None, &into).unwrap_err();
    assert_eq!(err.0, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    drop(reader);
    import_staged_into_live_app(&a, staged.path(), None, &into).unwrap();
}

#[test]
fn import_refuses_malformed_optional_entries() {
    for name in [
        CREDENTIALS,
        WORKSPACES_AT,
        WORKSPACES,
        SPACE_KEEP,
        WORK_ELSEWHERE,
    ] {
        let staged = tempfile::tempdir().unwrap();
        let db = Connection::open(staged.path().join(FILES[0])).unwrap();
        crate::init_db(&db).unwrap();
        drop(db);
        if name != WORKSPACES {
            fs::create_dir(staged.path().join(WORKSPACES)).unwrap();
        }
        if matches!(name, CREDENTIALS | WORKSPACES_AT) {
            fs::create_dir(staged.path().join(name)).unwrap();
        } else {
            fs::write(staged.path().join(name), "not a folder").unwrap();
        }
        assert!(validate_staged_backup(staged.path()).is_err(), "{name}");
    }
}

#[tokio::test]
async fn import_keeps_unsaved_edits_after_a_failed_flush() {
    use crate::space::live::Store;
    use genmubot_collab as collab;
    let home = tempfile::tempdir().unwrap();
    let staged = tempfile::tempdir().unwrap();
    let a = live_test_app(home.path(), None);
    let file = a.space.root.join("doc.md");
    fs::write(&file, "a").unwrap();
    let hub = &a.space.live;
    let key = "mine/doc.md";
    let session = hub
        .open(
            key,
            collab::Kind::Page,
            Store::file(file.clone(), 1, None).unwrap(),
            true,
            &a.db,
        )
        .unwrap();
    assert!(session
        .local("bot", |doc| collab::set(doc, collab::Kind::Page, "long"))
        .is_err());
    hub.flush();
    let db = Connection::open(staged.path().join(FILES[0])).unwrap();
    crate::init_db(&db).unwrap();
    drop(db);
    assert!(import_staged_into_live_app(&a, staged.path(), None, &app_dir(&a)).is_err());
    assert_eq!(hub.get(key).unwrap().text().as_deref(), Some("long"));
    assert_eq!(fs::read_to_string(file).unwrap(), "a");
    assert!(matches!(
        a.read_db(),
        crate::db_pool::ReadGuard::Pooled { .. }
    ));
}

#[test]
fn upgrade_snapshots_are_not_portable_workbench_backups() {
    let home = tempfile::tempdir().unwrap();
    let a = live_test_app(home.path(), None);
    let into = app_dir(&a);
    let snapshot = take(
        &a.data_dir(),
        &a.workspace_root,
        &into,
        "before-v16-from-v15",
        Scope::Databases,
    )
    .unwrap();
    let id = snapshot.file_name().unwrap().to_str().unwrap();
    assert!(validate_staged_backup(&snapshot).is_err());
    assert!(pack_backup_in(
        &into,
        id,
        age::secrecy::SecretString::from(String::from("test passphrase")),
        false
    )
    .is_err());
    let portable = take(
        &a.data_dir(),
        &a.workspace_root,
        &into,
        MANUAL_LABEL,
        Scope::Daily,
    )
    .unwrap();
    assert!(validate_staged_backup(&portable).is_ok());
}

#[test]
fn online_restore_keeps_the_desktop_owner_and_refuses_another_account() {
    let home = tempfile::tempdir().unwrap();
    let staged = tempfile::tempdir().unwrap();
    let a = live_test_app(home.path(), None);
    crate::settings::set(&a.db(), "desktop_local_account", "local").unwrap();
    let incoming = Connection::open(staged.path().join(FILES[0])).unwrap();
    crate::init_db(&incoming).unwrap();
    crate::settings::set(&incoming, "desktop_local_account", "other").unwrap();
    drop(incoming);
    let err = import_staged_into_live_app(&a, staged.path(), None, &app_dir(&a)).unwrap_err();
    assert_eq!(err.0, axum::http::StatusCode::FORBIDDEN);
    let incoming = Connection::open(staged.path().join(FILES[0])).unwrap();
    incoming
        .execute(
            "DELETE FROM app_settings WHERE key='desktop_local_account'",
            [],
        )
        .unwrap();
    drop(incoming);
    import_staged_into_live_app(&a, staged.path(), None, &app_dir(&a)).unwrap();
    let owner: String = a
        .db()
        .query_row(
            "SELECT value FROM app_settings WHERE key='desktop_local_account'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(owner, "local");
}

/// Bots leave sockets and files nobody else may read in their own folders.
#[cfg(unix)]
#[test]
fn odd_files_in_a_bots_folder_do_not_stop_the_daily_copy() {
    use std::os::unix::fs::PermissionsExt;
    let data = data();
    let workspaces = data.path().join("bot-workspaces");
    let bot = workspaces.join("b");
    fs::create_dir_all(&bot).unwrap();
    fs::write(bot.join("notes.md"), "notes").unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(bot.join("s")).unwrap();
    let into = tempfile::tempdir().unwrap();
    let copy = |scope, label| take(data.path(), &workspaces, into.path(), label, scope);
    let before = copy(Scope::BeforeMove, "before-move").unwrap();
    assert_eq!(names(&before.join("bot-workspaces/b")), ["notes.md"]);

    let secret = bot.join("secret");
    fs::write(&secret, "secret").unwrap();
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&secret).is_ok() {
        return; // Root reads everything.
    }
    let daily = copy(Scope::Daily, "").unwrap();
    assert_eq!(names(&daily.join("bot-workspaces/b")), ["notes.md"]);
    // One that is about to replace the data must hold all of it.
    assert!(copy(Scope::BeforeMove, "before-move").is_err());
}

#[cfg(unix)]
#[test]
fn a_copy_with_read_only_folders_can_be_removed() {
    use std::os::unix::fs::PermissionsExt;
    let into = tempfile::tempdir().unwrap();
    let id = "20261201-000000-manual";
    let module = into.path().join(id).join("bot-workspaces/b/module");
    fs::create_dir_all(&module).unwrap();
    fs::write(module.join("go.mod"), "module").unwrap();
    lock_in_finder(&module.join("go.mod"));
    lock_in_finder(&module);
    fs::set_permissions(module.parent().unwrap(), fs::Permissions::from_mode(0o500)).unwrap();
    delete_backup_in(into.path(), id).unwrap();
    assert!(names(into.path()).is_empty());
}

/// Finder's Locked box. Copies keep it.
#[cfg(unix)]
fn lock_in_finder(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: `path` is a NUL-terminated string that outlives the call.
        assert_eq!(
            unsafe { libc::lchflags(path.as_ptr(), libc::UF_IMMUTABLE) },
            0
        );
    }
    #[cfg(not(target_os = "macos"))]
    let _ = path;
}

#[test]
fn copies_without_the_bots_folders_never_push_out_the_ones_with_them() {
    let data = data();
    let workspaces = data.path().join("away/Bot");
    let into = tempfile::tempdir().unwrap();
    for (n, folder) in ["bot-workspaces/ann", "bot-workspaces"]
        .into_iter()
        .cycle()
        .take(2 * KEEP_DAILY)
        .enumerate()
    {
        let old = into.path().join(format!("200001{:02}-000000", n + 1));
        fs::create_dir_all(old.join(folder)).unwrap();
        dated(&old, SystemTime::now() - DAY * (30 - n as u32));
    }
    let full = |into: &Path| {
        let all = backups(into, false);
        (all.iter().filter(|p| holds_folders(p)).count(), all.len())
    };
    let away = take(data.path(), &workspaces, into.path(), "", Scope::Daily).unwrap();
    assert!(away.join(WORKSPACES).is_dir());
    assert_eq!(full(into.path()), (KEEP_DAILY, 2 * KEEP_DAILY));
    // Back again: only now does the oldest one with folders go.
    fs::remove_dir_all(away).unwrap();
    fs::create_dir_all(workspaces.join("ann")).unwrap();
    take(data.path(), &workspaces, into.path(), "", Scope::Daily).unwrap();
    assert_eq!(full(into.path()), (KEEP_DAILY, 2 * KEEP_DAILY - 1));
    assert!(!into.path().join("20000101-000000").exists());
}

#[cfg(unix)]
#[test]
fn copies_that_left_out_a_bots_folder_never_push_out_the_ones_with_it() {
    use std::os::unix::fs::PermissionsExt;
    let data = data();
    let workspaces = data.path().join("bot-workspaces");
    for bot in ["ann", "bob", "never"] {
        fs::create_dir_all(workspaces.join(bot)).unwrap();
        fs::write(workspaces.join(bot).join("notes.md"), bot).unwrap();
    }
    let mode = |bot: &str, mode| {
        fs::set_permissions(workspaces.join(bot), fs::Permissions::from_mode(mode)).unwrap()
    };
    let into = tempfile::tempdir().unwrap();
    let mut day = 0;
    let mut daily = |times: usize| {
        for _ in 0..times {
            let made = take(data.path(), &workspaces, into.path(), "", Scope::Daily).unwrap();
            day += 1;
            let old = into.path().join(format!("200001{day:02}-000000"));
            fs::rename(made, &old).unwrap();
            dated(&old, SystemTime::now() - DAY * (60 - day));
        }
        let all = backups(into.path(), false);
        let with = |bot: &str| {
            let notes = format!("bot-workspaces/{bot}/notes.md");
            all.iter().filter(|copy| copy.join(&notes).exists()).count()
        };
        (with("ann"), with("bob"))
    };
    mode("never", 0o000);
    if fs::read_dir(workspaces.join("never")).is_ok() {
        return; // Root reads everything.
    }
    daily(KEEP_DAILY);
    mode("bob", 0o000);
    let kept = daily(2 * KEEP_DAILY);
    mode("bob", 0o700);
    // One no copy ever held changes nothing.
    assert_eq!(kept, (2 * KEEP_DAILY, KEEP_DAILY));
    // Readable again: the new copies take the place of the old ones.
    daily(2 * KEEP_DAILY);
    assert!(!into.path().join("20000101-000000").exists());
    mode("never", 0o700);
}

/// Every file under `root`, but for the databases' own and what an import works in.
fn files_under(root: &Path) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    let mut left = vec![root.to_path_buf()];
    while let Some(dir) = left.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let (path, name) = {
                let entry = entry.unwrap();
                (entry.path(), entry.file_name().into_string().unwrap())
            };
            if path.is_dir() {
                left.push(path);
            } else if !name.contains("sqlite3") {
                let bytes = fs::read(&path).unwrap();
                found.push((path, String::from_utf8_lossy(&bytes).into_owned()));
            }
        }
    }
    found.sort();
    found
}

/// Killed at any rename of an import or of its rollback, the next start has all of the old data.
/// Once the import is settled, no start undoes it.
#[test]
fn an_import_cut_off_anywhere_is_undone_at_the_next_start() {
    let fill = |home: &Path, who: &str| {
        let (data, space) = (home.join("data"), home.join("Genmubot"));
        for (file, text) in [
            (space.join("mine.md"), "page"),
            (space.join("Bot/ann/MEMORY.md"), "memory"),
            (data.join(SPACE_KEEP).join("history/v"), "version"),
            (data.join(WORK_ELSEWHERE).join("mac/ann.gz"), "elsewhere"),
        ] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, format!("{who} {text}")).unwrap();
        }
        fs::write(space.join("Bot").join(format!("only {who}")), who).unwrap();
        write_value(data.join(FILES[0]), who);
        write_value(data.join(USAGE), who);
        save_vault_item(&data, who);
        (data, space)
    };
    let remote = tempfile::tempdir().unwrap();
    let (their_data, their_space) = fill(remote.path(), "new");
    let copy = |label, scope| {
        let into = remote.path().join("copies");
        take(&their_data, &their_space.join("Bot"), &into, label, scope).unwrap()
    };
    let copies = [
        copy("move", Scope::Move(&their_space)),
        copy("", Scope::Daily),
    ];
    for from in &copies {
        for cut in 0.. {
            let home = tempfile::tempdir().unwrap();
            let (data, space) = fill(home.path(), "old");
            let sweep = || sweep_imports(data.clone(), home.path().join("backups"));
            let before = files_under(home.path());
            RENAMES_LEFT.set(cut);
            let imported = restore_into(from, &data, &space, &space.join("Bot"), None);
            RENAMES_LEFT.set(usize::MAX);
            if imported.is_ok() {
                // The new database is in use when the end comes.
                let c = Connection::open(data.join(FILES[0])).unwrap();
                c.set_db_config(
                    rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                    true,
                )
                .unwrap();
                c.execute_batch("PRAGMA journal_mode=WAL; INSERT INTO t VALUES('later');")
                    .unwrap();
            } else {
                assert!(cut == 0 || unfinished(&data), "{cut}");
            }
            for again in 0.. {
                RENAMES_LEFT.set(again);
                let recovered = recover(&data);
                RENAMES_LEFT.set(usize::MAX);
                if recovered.is_ok() {
                    break;
                }
            }
            sweep().join().unwrap();
            assert_eq!(files_under(home.path()), before, "{cut}");
            for database in LIVE_FILES {
                assert_eq!(read_value(data.join(database)), "old", "{cut}");
            }
            assert_eq!(vault_title(&data), "old", "{cut}");
            for place in [home.path(), &data, &space] {
                assert!(
                    !names(place).iter().any(|name| name.contains("import")),
                    "{cut}: {:?}",
                    names(place)
                );
            }
            if imported.is_ok() {
                assert!(cut > 8, "every rename was cut off: {cut}");
                let kept = restore_into(from, &data, &space, &space.join("Bot"), None).unwrap();
                kept.import.settle(&data).unwrap();
                recover(&data).unwrap();
                sweep().join().unwrap();
                assert_eq!(read_value(data.join(FILES[0])), "new");
                assert_eq!(names(&space.join("Bot")), ["ann", "only new"]);
                assert!(!names(&space).iter().any(|name| name.contains("import")));
                assert!(!data.join(UNFINISHED).exists());
                break;
            }
        }
    }
}

/// The space's disk can be away at the next start.
#[test]
fn an_import_cut_off_is_undone_once_its_disk_is_back() {
    let home = tempfile::tempdir().unwrap();
    let (data, disk) = (home.path().join("data"), home.path().join("disk"));
    let workspaces = disk.join("Genmubot/Bot");
    fs::create_dir_all(workspaces.join("ann")).unwrap();
    fs::create_dir(&data).unwrap();
    write_value(data.join(FILES[0]), "old");
    let from = home.path().join("copy");
    fs::create_dir_all(from.join(WORKSPACES).join("new")).unwrap();
    write_value(from.join(FILES[0]), "new");
    let import = || restore_into(&from, &data, &disk.join("Genmubot"), &workspaces, None);
    import().unwrap();
    let away = home.path().join("away");
    fs::rename(&disk, &away).unwrap();
    recover(&data).unwrap();
    recover(&data).unwrap();
    assert_eq!(read_value(data.join(FILES[0])), "old");
    assert!(unfinished(&data) && import().is_err());
    let sweep = || sweep_imports(data.clone(), home.path().join("backups")).join();
    sweep().unwrap();
    // What is written until then stays.
    Connection::open(data.join(FILES[0]))
        .unwrap()
        .execute("UPDATE t SET v='used since'", [])
        .unwrap();
    fs::rename(&away, &disk).unwrap();
    // The disk came back while the server ran, and a Bot worked in what was there.
    fs::write(workspaces.join("new/work.md"), "work").unwrap();
    recover(&data).unwrap();
    sweep().unwrap();
    sweep().unwrap();
    assert_eq!(read_value(data.join(FILES[0])), "used since");
    assert_eq!(names(&workspaces), ["ann"]);
    let found = names(&disk.join("Genmubot"));
    assert!(
        found.len() == 2 && found[0] == "Bot" && found[1].starts_with("Bot-"),
        "{found:?}"
    );
    let work = disk.join("Genmubot").join(&found[1]).join("new/work.md");
    assert_eq!(fs::read_to_string(work).unwrap(), "work");
    assert!(!data.join(UNFINISHED).exists());
}

#[test]
fn a_start_deletes_what_a_killed_import_had_unpacked() {
    let home = tempfile::tempdir().unwrap();
    let left = home.path().join(".import-abc");
    fs::create_dir(&left).unwrap();
    fs::write(left.join(CREDENTIALS), "{}").unwrap();
    let kept = home.path().join("20261201-000000");
    fs::create_dir(&kept).unwrap();
    let data = home.path().join("data");
    sweep_imports(data, home.path().to_path_buf())
        .join()
        .unwrap();
    assert!(!left.exists() && kept.exists());
}

/// Go's module cache is read-only, and Finder locks files.
#[cfg(unix)]
#[test]
fn import_replaces_or_puts_back_folders_that_cannot_be_deleted() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let a = live_test_app(home.path(), None);
    let bot = a.workspace_root.join("ann");
    fs::create_dir_all(bot.join("module")).unwrap();
    for file in ["a.md", "module/go.mod", "z.md"] {
        fs::write(bot.join(file), file).unwrap();
    }
    fs::set_permissions(bot.join("module"), fs::Permissions::from_mode(0o500)).unwrap();
    lock_in_finder(&bot.join("a.md"));
    let staged = tempfile::tempdir().unwrap();
    fs::create_dir_all(staged.path().join("bot-workspaces/new")).unwrap();
    let fill = |sql: &str| {
        let c = Connection::open(staged.path().join(FILES[0])).unwrap();
        c.execute_batch(sql).unwrap();
        c
    };
    // One the workbench cannot open, found out after everything is replaced.
    fill("CREATE TABLE bots(id,project);");
    let import = || import_staged_into_live_app(&a, staged.path(), None, &app_dir(&a));
    assert!(import().is_err());
    assert_eq!(names(&bot), ["a.md", "module", "z.md"]);
    assert!(bot.join("module/go.mod").exists());
    assert!(!a.storage_failed.load(std::sync::atomic::Ordering::SeqCst));

    // A rollback that fails too stops the work until a start undoes the rest.
    RENAMES_LEFT.set(1);
    let stopped = import();
    RENAMES_LEFT.set(usize::MAX);
    assert!(stopped.is_err());
    assert!(a
        .storage_failed
        .swap(false, std::sync::atomic::Ordering::SeqCst));
    assert!(a
        .shutting_down
        .swap(false, std::sync::atomic::Ordering::SeqCst));
    assert!(unfinished(&a.data_dir()) && !a.workspace_root.exists());
    recover(&a.data_dir()).unwrap();
    assert_eq!(names(&bot), ["a.md", "module", "z.md"]);
    *a.db() = Connection::open(a.data_dir().join(FILES[0])).unwrap();

    crate::init_db(&fill("DROP TABLE bots;")).unwrap();
    import().unwrap();
    assert_eq!(names(&a.workspace_root), ["new"]);
    assert!(!names(&a.data_dir())
        .iter()
        .any(|name| name.contains("import")));

    // A copy made while the disk with the Bots' folders was away replaces none of them.
    fs::remove_dir(staged.path().join("bot-workspaces/new")).unwrap();
    fill(
        "INSERT INTO bots(id,name,provider,project) VALUES('ann','Ann','codex','/away/ann');
         INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('ann','/away/ann');",
    );
    import().unwrap();
    assert_eq!(names(&a.workspace_root), ["new"]);
    // The safety copies hold the locked file too, which `TempDir` cannot delete.
    remove_tree(&app_dir(&a)).unwrap();
}

#[test]
fn an_older_backup_does_not_take_linked_chats_or_entry_ids_back() {
    let home = tempfile::tempdir().unwrap();
    let staged = tempfile::tempdir().unwrap();
    let a = live_test_app(home.path(), None);
    let incoming = Connection::open(staged.path().join(FILES[0])).unwrap();
    crate::init_db(&incoming).unwrap();
    fs::create_dir(staged.path().join(WORKSPACES)).unwrap();
    let fill = |c: &Connection, links: [(&str, &str, &str, &str); 4], ids: &str| {
        for (bot, account, chat, seen) in links {
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES(?1,?1,'codex','')",
                [bot],
            )
            .unwrap();
            c.execute(
                "INSERT INTO channel_links(bot_id,kind,id,account,name,chat,seen)
                 VALUES(?1,'telegram',?1||?3,?2,?1,?3,?4)",
                [bot, account, chat, seen],
            )
            .unwrap();
        }
        c.execute_batch(ids).unwrap();
    };
    fill(
        &a.db(),
        [
            ("behind", "1", "c", "1000"),
            ("ahead", "2", "c", "99"),
            ("other", "3", "old", "9"),
            ("relinked", "4", "c", "9"),
        ],
        "INSERT INTO sqlite_sequence VALUES('bot_chat_entries',50),('events',7);",
    );
    fill(
        &incoming,
        [
            ("behind", "1", "c", "999"),
            ("ahead", "2", "c", "100"),
            ("other", "3", "new", "5"),
            ("relinked", "5", "c", "5"),
        ],
        "INSERT INTO sqlite_sequence VALUES('events',9);",
    );
    drop(incoming);
    import_staged_into_live_app(&a, staged.path(), None, &app_dir(&a)).unwrap();
    let c = a.db();
    let got = |sql: &str| c.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
    assert_eq!(
        got("SELECT group_concat(bot_id||seen) FROM (SELECT * FROM channel_links ORDER BY bot_id)"),
        "ahead100,behind1000,other5,relinked5"
    );
    assert_eq!(
        got(
            "SELECT group_concat(name||seq) FROM (SELECT * FROM sqlite_sequence
             WHERE name IN ('events','bot_chat_entries') ORDER BY name)"
        ),
        "bot_chat_entries50,events9"
    );
}
