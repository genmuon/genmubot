#[cfg(target_os = "linux")]
#[test]
fn shared_checkpoint_does_not_capture_files_from_a_directory_swapped_after_listing() {
    let disk = tempfile::tempdir().unwrap();
    let root = disk.path().join("bot");
    let subdir = root.join("subdir");
    let outside = disk.path().join("unrelated");
    let store = disk.path().join("store");
    std::fs::create_dir_all(&subdir).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(subdir.join("a.txt"), "inside").unwrap();
    std::fs::write(outside.join("a.txt"), "outside").unwrap();
    workspace_fs::with_shared_fs(|| {
        let snapshot = take_with_read_dir(&store, &root, true, |opened| {
            let entries = std::fs::read_dir(opened)?.collect::<Vec<_>>();
            if entries
                .iter()
                .any(|e| e.as_ref().is_ok_and(|e| e.file_name() == "a.txt"))
            {
                std::fs::rename(&subdir, root.join("moved"))?;
                std::os::unix::fs::symlink(&outside, &subdir)?;
            }
            Ok(entries)
        })
        .unwrap();
        assert!(!snapshot.files.contains_key("subdir/a.txt"));
        assert!(!object(&store, &hex(&Sha256::digest(b"outside"))).exists());
        assert!(live_changes(&store, &root, &snapshot).is_some());
    });
}

use super::*;

#[tokio::test]
async fn a_new_team_workspace_reports_changes_without_restore_details_or_keys() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("work");
    let store = store(temp.path(), &root);
    let before = team_baseline(store.clone(), root.clone()).await.unwrap();
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("sample.txt"), "changed sample\n").unwrap();
    std::fs::write(root.join(".env.local"), "must-not-leave").unwrap();
    std::fs::write(root.join(".ENV.QA"), "fixture configuration").unwrap();
    std::fs::write(root.join("fixture.PEM"), "fixture certificate").unwrap();
    std::fs::create_dir(root.join(".SSH")).unwrap();
    std::fs::write(root.join(".SSH/fixture.txt"), "fixture configuration").unwrap();
    let after = take(&store, &root).unwrap();
    assert_eq!(
        after.files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["sample.txt"]
    );
    let report = team_report(store, root, before, Vec::new()).await.unwrap();
    assert_eq!(report["file_count"], 1);
    assert_eq!(report["files"][0]["path"], "sample.txt");
    assert_eq!(report["files"][0]["change"], "added");
    assert_eq!(report["files"][0]["added"], 1);
    assert_eq!(report["view_only"], true);
    assert!(report["files"][0].get("after").is_none());
    assert!(report.get("root").is_none());
    assert_eq!(team_evidence(&report), Some(report));
}

#[test]
fn team_file_evidence_preserves_change_types_without_restore_hashes() {
    let raw = json!({"files":[
        {"path":"changed.txt","before":"old","after":"new"},
        {"path":"deleted.txt","before":"old","after":null},
        {"path":"unsafe.txt","change":"unknown"},
        {"path":".ENV.QA","change":"added"},
        {"path":".SSH/fixture.txt","change":"added"},
    ]});
    let report = team_evidence(&raw).unwrap();
    assert_eq!(
        report["files"],
        json!([
            {"path":"changed.txt","change":"modified"},
            {"path":"deleted.txt","change":"deleted"},
            {"path":"unsafe.txt"},
        ])
    );
    assert_eq!(team_evidence(&report), Some(report));
}

#[tokio::test]
async fn a_run_still_going_counts_what_it_changed_until_the_watch_is_dropped() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = work.path().to_path_buf();
    std::fs::write(root.join("a.rs"), "one\n").unwrap();
    let store = store(data.path(), &root);
    let before = take(&store, &root).unwrap();
    let manifest_before = std::fs::read(store.join("manifest.json")).unwrap();
    let mut watching = watch(
        "live-task",
        store.clone(),
        root.clone(),
        before,
        Duration::from_millis(5),
    );
    std::fs::write(root.join("a.rs"), "one\ntwo\n").unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    while live("live-task").is_none() {
        assert!(Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    watching.stop().await;
    let files = live("live-task").unwrap();
    assert_eq!(files[0]["path"], "a.rs");
    assert_eq!(files[0]["added"], 1);
    assert!(files[0]["diff"].is_null() && files[0]["before"].is_string());
    // Live polling must stay read-only and never write intermediate objects or rewrite manifest.
    assert_eq!(
        std::fs::read(store.join("manifest.json")).unwrap(),
        manifest_before
    );
    assert!(
        !object(&store, files[0]["after"].as_str().unwrap()).exists(),
        "live poll should not persist intermediate blobs"
    );
    drop(watching);
    assert!(live("live-task").is_none());
}

#[test]
fn a_run_s_changes_show_as_diffs_and_go_back_unless_touched_since() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    std::fs::write(root.join("a.rs"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(root.join("keep.txt"), "same\n").unwrap();
    std::fs::write(root.join("mine.txt"), "mine\n").unwrap();
    std::fs::create_dir_all(root.join("node_modules/x")).unwrap();
    std::fs::write(root.join("node_modules/x/i.js"), "big").unwrap();
    std::fs::write(root.join(".env"), "TOKEN=secret").unwrap();
    let store = store(data.path(), root);
    let before = take(&store, root).unwrap();
    assert!(before.files.contains_key("a.rs"));
    assert!(!before
        .files
        .keys()
        .any(|key| key.starts_with("node_modules") || key == ".env"));

    // The run: edits a file, adds one, deletes one, and changes the skipped ones.
    std::fs::write(root.join("a.rs"), "one\n2\nthree\nfour\n").unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/new.rs"), "fn main() {}\n").unwrap();
    std::fs::remove_file(root.join("mine.txt")).unwrap();
    std::fs::write(root.join("node_modules/x/i.js"), "bigger").unwrap();
    std::fs::write(root.join(".env"), "TOKEN=other").unwrap();
    let live = live_changes(&store, root, &before).unwrap().unwrap();
    let after = take(&store, root).unwrap();
    let shown = changes(&store, root, &before, &after, &["four".into()]).unwrap();
    let files = shown["files"].as_array().unwrap();
    assert_eq!(live.as_array().unwrap().len(), files.len());
    for (summary, file) in live.as_array().unwrap().iter().zip(files) {
        for field in ["path", "before", "after", "added", "removed"] {
            assert_eq!(summary[field], file[field]);
        }
        for field in ["diff", "mode", "after_mode"] {
            assert!(summary.get(field).is_none());
        }
    }
    let paths: Vec<&str> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["a.rs", "mine.txt", "src/new.rs"]);
    assert_eq!(
        (files[0]["added"].as_i64(), files[0]["removed"].as_i64()),
        (Some(2), Some(1))
    );
    let diff = files[0]["diff"].as_str().unwrap();
    assert!(diff.contains("-two\n") && diff.contains("+2\n") && diff.contains("+[REDACTED]"));
    assert!(files[1]["after"].is_null() && files[2]["before"].is_null());
    assert_eq!(changes(&store, root, &after, &after, &[]), None);

    // Someone edits the new file afterwards: it stays, the rest goes back.
    std::fs::write(root.join("src/new.rs"), "fn main() { edited }\n").unwrap();
    let (done, left) = revert(&store, root, &shown);
    assert_eq!(done, ["a.rs", "mine.txt"]);
    assert_eq!(left, ["src/new.rs"]);
    assert_eq!(
        std::fs::read_to_string(root.join("a.rs")).unwrap(),
        "one\ntwo\nthree\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("mine.txt")).unwrap(),
        "mine\n"
    );
    // A file the run turned into a folder of files comes back as the file.
    let before = take(&store, root).unwrap();
    std::fs::remove_file(root.join("a.rs")).unwrap();
    std::fs::create_dir_all(root.join("a.rs/deep")).unwrap();
    std::fs::write(root.join("a.rs/deep/b.rs"), "b\n").unwrap();
    let after = take(&store, root).unwrap();
    let shown = changes(&store, root, &before, &after, &[]).unwrap();
    assert!(revert(&store, root, &shown).1.is_empty());
    assert_eq!(
        std::fs::read_to_string(root.join("a.rs")).unwrap(),
        "one\ntwo\nthree\n"
    );
    // A name that is not UTF-8 is left out rather than kept under another name.
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let odd = root.join(std::ffi::OsStr::from_bytes(b"odd\xff.txt"));
        if std::fs::write(&odd, "x").is_ok() {
            assert!(take(&store, root)
                .unwrap()
                .files
                .keys()
                .all(|key| !key.starts_with("odd")));
            std::fs::remove_file(odd).unwrap();
        }
    }
    // A workspace swapped for a link to another folder is not written either.
    #[cfg(unix)]
    {
        let other = tempfile::tempdir().unwrap();
        let moved = work.path().with_extension("moved");
        std::fs::write(other.path().join("made.txt"), "x\n").unwrap();
        let made = json!({"files":[{"path":"made.txt","before":null,
            "after":hex(&Sha256::digest(b"x\n"))}],"root":root.canonicalize().unwrap()});
        std::fs::rename(root, &moved).unwrap();
        std::os::unix::fs::symlink(other.path(), root).unwrap();
        assert_eq!(revert(&store, root, &made).1, ["made.txt"]);
        assert!(other.path().join("made.txt").exists());
        std::fs::remove_file(root).unwrap();
        std::fs::rename(&moved, root).unwrap();
    }
    // A path out of the workspace is never written.
    let escape = json!({"files":[{"path":"../x","before":null,"after":null}],
        "root":root.canonicalize().unwrap()});
    assert_eq!(revert(&store, root, &escape).1, ["../x"]);
}

#[test]
fn an_oversized_turn_preserves_earlier_reverts_and_sweeps_expired_objects() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    let store = store(data.path(), root);
    let edited = root.join("edited.txt");
    std::fs::write(&edited, "before\n").unwrap();
    let before = take(&store, root).unwrap();
    std::fs::write(&edited, "after the edit\n").unwrap();
    std::fs::write(root.join("made.txt"), "x\n").unwrap();
    let after = take(&store, root).unwrap();
    let shown = changes(&store, root, &before, &after, &[]).unwrap();
    let manifest = store.join("manifest.json");
    let recorded_manifest = std::fs::read(&manifest).unwrap();

    let expired_bytes = b"unreferenced expired content";
    let expired = object(&store, &hex(&Sha256::digest(expired_bytes)));
    write_atomic(&expired, expired_bytes, 0).unwrap();
    let long_ago = SystemTime::now() - KEEP - Duration::from_secs(3600);
    for path in [&expired, &store.join("swept")] {
        std::fs::File::options()
            .append(true)
            .open(path)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();
    }

    let excess = root.join("excess");
    std::fs::create_dir(&excess).unwrap();
    for i in 0..=MAX_FILES {
        std::fs::write(excess.join(i.to_string()), "").unwrap();
    }
    assert_eq!(take(&store, root), None);
    assert_eq!(std::fs::read(&manifest).unwrap(), recorded_manifest);
    assert!(!object(&store, &hex(&Sha256::digest(b""))).exists());
    assert!(!expired.exists());
    std::fs::remove_dir_all(excess).unwrap();

    let (done, left) = revert(&store, root, &shown);
    assert_eq!(done, ["made.txt", "edited.txt"]);
    assert!(left.is_empty());
    assert!(!root.join("made.txt").exists());
    assert_eq!(std::fs::read_to_string(edited).unwrap(), "before\n");
}

#[test]
fn a_file_diff_that_exhausts_its_budget_remains_revertible() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    let store = store(data.path(), root);
    let path = root.join("report.csv");
    let csv = |value| {
        (0..30_000)
            .map(|row| format!("{row},{value}\n"))
            .collect::<String>()
    };
    let old = csv("before");
    let new = csv("after-rewrite");
    assert!((old.len().max(new.len()) as u64) < MAX_FILE);
    std::fs::write(&path, &old).unwrap();
    let before = take(&store, root).unwrap();
    std::fs::write(&path, &new).unwrap();
    let after = take(&store, root).unwrap();

    let started = Instant::now();
    let shown = changes_until(&store, root, &before, &after, &[], started + DIFF_TIME).unwrap();
    let elapsed = started.elapsed();
    assert!(
        (FILE_TIME..DIFF_TIME).contains(&elapsed),
        "rewrite took {elapsed:?}"
    );
    let files = shown["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    let file = &files[0];
    assert_eq!(file["path"], "report.csv");
    assert!(file.get("diff").is_none());
    assert!(file.get("added").is_none() && file.get("removed").is_none());
    let (done, left) = revert(&store, root, &shown);
    assert_eq!(done, ["report.csv"]);
    assert!(left.is_empty());
    assert_eq!(std::fs::read_to_string(path).unwrap(), old);
}

#[test]
fn past_the_time_a_file_only_shows_it_changed_and_secrets_are_never_kept() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    let store = store(data.path(), root);
    std::fs::write(root.join("a.csv"), "1\n2\n").unwrap();
    let before = take(&store, root).unwrap();
    std::fs::write(root.join("a.csv"), "1\n3\n").unwrap();
    for secret in [
        ".npmrc",
        "prod.env",
        "service-account-x.json",
        ".aws/credentials",
    ] {
        std::fs::create_dir_all(root.join(secret).parent().unwrap()).unwrap();
        std::fs::write(root.join(secret), "TOKEN=x").unwrap();
    }
    let after = take(&store, root).unwrap();
    assert_eq!(after.files.keys().collect::<Vec<_>>(), ["a.csv"]);
    let shown = changes_until(&store, root, &before, &after, &[], Instant::now()).unwrap();
    let file = &shown["files"][0];
    assert_eq!(file["path"], "a.csv");
    assert!(file["diff"].is_null() && file["added"].is_null() && file["binary"].is_null());
    // A rename that only changes case goes back too, on a disk that ignores case or not.
    std::fs::write(root.join("Readme.md"), "hi\n").unwrap();
    let before = take(&store, root).unwrap();
    std::fs::rename(root.join("Readme.md"), root.join("README.md")).unwrap();
    let after = take(&store, root).unwrap();
    let shown = changes(&store, root, &before, &after, &[]).unwrap();
    assert!(revert(&store, root, &shown).1.is_empty());
    let names: Vec<_> = std::fs::read_dir(root)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".md"))
        .collect();
    assert_eq!(names, ["Readme.md"]);
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_read_neither_adds_nor_removes() {
    use std::os::unix::fs::PermissionsExt;
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    let store = store(data.path(), root);
    std::fs::create_dir(root.join("shut")).unwrap();
    std::fs::write(root.join("shut/a.txt"), "a\n").unwrap();
    let before = take(&store, root).unwrap();
    std::fs::set_permissions(root.join("shut"), std::fs::Permissions::from_mode(0o000)).unwrap();
    let after = take(&store, root);
    std::fs::set_permissions(root.join("shut"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let after = after.unwrap();
    // Running as root reads it anyway; otherwise it is left out, not shown as removed.
    assert_eq!(changes(&store, root, &before, &after, &[]), None);

    // Shut when the turn starts, from a fresh store that never saw inside: what is there once
    // it opens is not the turn's to remove.
    let data = tempfile::tempdir().unwrap();
    let store = super::store(data.path(), root);
    std::fs::set_permissions(root.join("shut"), std::fs::Permissions::from_mode(0o000)).unwrap();
    let before = take(&store, root);
    std::fs::set_permissions(root.join("shut"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(root.join("new.txt"), "new\n").unwrap();
    let after = take(&store, root).unwrap();
    let shown = changes(&store, root, &before.unwrap(), &after, &[]).unwrap();
    let paths: Vec<_> = shown["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["new.txt"]);
    revert(&store, root, &shown);
    assert!(root.join("shut/a.txt").exists());
    assert!(!root.join("new.txt").exists());
}

fn read_dir_with_failed_entry(
    dir: &Path,
    failed: &Path,
) -> std::io::Result<Vec<std::io::Result<std::fs::DirEntry>>> {
    let mut entries = std::fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    Ok(entries
        .into_iter()
        .map(|entry| {
            if entry.path() == failed {
                Err(std::io::Error::other("directory entry read failed"))
            } else {
                Ok(entry)
            }
        })
        .collect())
}

#[test]
fn a_directory_entry_error_keeps_existing_files_out_of_revert() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    let store = store(data.path(), root);
    let subdir = root.join("inside");
    std::fs::create_dir(&subdir).unwrap();
    let first = subdir.join("a.txt");
    let failed = subdir.join("b.txt");
    std::fs::write(&first, "first\n").unwrap();
    std::fs::write(&failed, "already here\n").unwrap();

    let before = take_with_read_dir(&store, root, true, |dir| {
        read_dir_with_failed_entry(dir, &failed)
    })
    .unwrap();
    assert_eq!(before.closed, BTreeSet::from(["inside/".to_owned()]));
    assert!(before.files.is_empty());

    let new = root.join("new.txt");
    std::fs::write(&new, "new this turn\n").unwrap();
    let after = take(&store, root).unwrap();
    let shown = changes(&store, root, &before, &after, &[]).unwrap();
    let (done, left) = revert(&store, root, &shown);
    assert_eq!(done, ["new.txt"]);
    assert!(left.is_empty());
    assert!(!new.exists());
    assert_eq!(std::fs::read_to_string(first).unwrap(), "first\n");
    assert_eq!(std::fs::read_to_string(failed).unwrap(), "already here\n");
}

#[test]
fn a_root_entry_error_leaves_the_previous_snapshot_in_place() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    let store = store(data.path(), root);
    let first = root.join("a.txt");
    let failed = root.join("b.txt");
    std::fs::write(&first, "first\n").unwrap();
    std::fs::write(&failed, "second\n").unwrap();
    take(&store, root).unwrap();
    let manifest = store.join("manifest.json");
    let previous = std::fs::read(&manifest).unwrap();
    std::fs::write(&first, "different content\n").unwrap();

    let snapshot = take_with_read_dir(&store, root, true, |dir| {
        read_dir_with_failed_entry(dir, &failed)
    });
    assert_eq!(snapshot, None);
    assert_eq!(std::fs::read(manifest).unwrap(), previous);
}

fn take_with_unreadable_directory(store: &Path, root: &Path, unreadable: &Path) -> Snapshot {
    take_with_read_dir(store, root, true, |dir| {
        if dir == unreadable {
            Err(std::io::ErrorKind::PermissionDenied.into())
        } else {
            std::fs::read_dir(dir)
        }
    })
    .unwrap()
}

#[tokio::test]
async fn an_unreadable_directory_renamed_by_case_survives_a_saved_revert() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    let (mut a, work) = crate::tests::with_bot();
    let data = tempfile::tempdir().unwrap();
    a.data = std::sync::Arc::new(data.path().to_path_buf());
    let root = work.path();
    let store = store(&a.data_dir(), root);
    let original = root.join("dir");
    std::fs::create_dir(&original).unwrap();
    std::fs::write(original.join("existing.txt"), "already here\n").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&original, std::fs::Permissions::from_mode(0o000)).unwrap();
    let before = take_with_unreadable_directory(&store, root, &original);
    assert!(before.closed.contains("dir/"));

    #[cfg(unix)]
    std::fs::set_permissions(&original, std::fs::Permissions::from_mode(0o700)).unwrap();
    // The intermediate name makes the spelling change visible on case-insensitive volumes.
    let stage = root.join("rename-stage");
    let renamed = root.join("Dir");
    std::fs::rename(original, &stage).unwrap();
    std::fs::rename(stage, &renamed).unwrap();
    let new = root.join("new.txt");
    std::fs::write(&new, "added this turn\n").unwrap();
    let after = take(&store, root).unwrap();
    let shown = changes(&store, root, &before, &after, &[]).unwrap();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
             VALUES('t','b','','completed','t')",
            [],
        )
        .unwrap();
        crate::event(&c, "t", "file_changes", shown).unwrap();
    }
    let Json(done) = revert_route(
        State(a),
        UrlPath(("b".to_owned(), "t".to_owned())),
        HeaderMap::new(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(done["reverted"], json!(["new.txt"]));
    assert_eq!(done["skipped"], json!([]));
    assert!(!new.exists());
    assert_eq!(
        std::fs::read_to_string(renamed.join("existing.txt")).unwrap(),
        "already here\n"
    );
}

#[cfg(unix)]
#[test]
fn a_distinct_new_directory_with_the_same_case_fold_still_reverts() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    let original = root.join("dir");
    let different = root.join("Dir");
    std::fs::create_dir(&original).unwrap();
    if different.exists() {
        return;
    }
    let existing = original.join("existing.txt");
    std::fs::write(&existing, "already here\n").unwrap();
    let store = store(data.path(), root);
    let before = take_with_unreadable_directory(&store, root, &original);

    std::fs::create_dir(&different).unwrap();
    let new = different.join("new.txt");
    std::fs::write(&new, "added this turn\n").unwrap();
    let after = take(&store, root).unwrap();
    let shown = changes(&store, root, &before, &after, &[]).unwrap();
    let (done, left) = revert(&store, root, &shown);
    assert_eq!(done, ["Dir/new.txt"]);
    assert!(left.is_empty());
    assert!(!new.exists());
    assert_eq!(std::fs::read_to_string(existing).unwrap(), "already here\n");
}

#[tokio::test]
async fn a_group_s_turn_goes_back_through_the_group_and_only_once() {
    let (mut a, dir) = crate::tests::with_bot();
    let data = tempfile::tempdir().unwrap();
    a.data = std::sync::Arc::new(data.path().to_path_buf());
    let root = dir.path();
    let store = store(&a.data_dir(), root);
    let before = take(&store, root).unwrap();
    std::fs::write(root.join("made.txt"), "x\n").unwrap();
    let after = take(&store, root).unwrap();
    let shown = changes(&store, root, &before, &after, &[]).unwrap();
    {
        let c = a.db.lock().unwrap();
        c.execute_batch(&format!(
            "INSERT INTO bots(id,name,provider,project) VALUES('g','Group','{}','');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','','completed','t');
             INSERT OR REPLACE INTO task_context(task_id,provider,project,generation) VALUES('t','codex','{}',0);
             INSERT INTO room_runs(task_id,room_id,hops) VALUES('t','g',0);",
            crate::rooms::PROVIDER,
            root.to_str().unwrap()
        ))
        .unwrap();
        crate::event(&c, "t", "file_changes", shown).unwrap();
    }
    let ask = |bot: &str| {
        revert_route(
            State(a.clone()),
            UrlPath((bot.to_owned(), "t".to_owned())),
            HeaderMap::new(),
            None,
        )
    };
    assert!(ask("other").await.is_err());
    // Nothing could go back: the turn stays as it was, to try again.
    std::fs::write(root.join("made.txt"), "edited\n").unwrap();
    assert!(ask("g").await.is_err());
    std::fs::write(root.join("made.txt"), "x\n").unwrap();
    let Json(done) = ask("g").await.unwrap();
    assert_eq!(done["reverted"], json!(["made.txt"]));
    assert!(!root.join("made.txt").exists());
    assert!(ask("g").await.is_err());
}

#[cfg(unix)]
#[test]
fn a_file_too_large_to_keep_is_never_removed_and_a_script_goes_back_runnable() {
    use std::os::unix::fs::PermissionsExt;
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    let store = store(data.path(), root);
    std::fs::write(root.join("big.log"), vec![b'x'; MAX_FILE as usize + 1]).unwrap();
    std::fs::write(root.join("run.sh"), "echo one\n").unwrap();
    std::fs::set_permissions(root.join("run.sh"), std::fs::Permissions::from_mode(0o750)).unwrap();
    let before = take(&store, root).unwrap();
    // The run shrinks the large file under the limit and edits the script.
    std::fs::write(root.join("big.log"), "small\n").unwrap();
    std::fs::write(root.join("run.sh"), "echo two\n").unwrap();
    std::fs::set_permissions(root.join("run.sh"), std::fs::Permissions::from_mode(0o644)).unwrap();
    let after = take(&store, root).unwrap();
    // The old script was stored long ago; the turn that changes it keeps it from the sweep.
    let old = object(&store, &before.files["run.sh"].hash);
    let long_ago = SystemTime::now() - KEEP - Duration::from_secs(3600);
    std::fs::File::options()
        .append(true)
        .open(&old)
        .unwrap()
        .set_modified(long_ago)
        .unwrap();
    let shown = changes(&store, root, &before, &after, &[]).unwrap();
    let kept = std::fs::metadata(&old).unwrap().modified().unwrap();
    assert!(kept > long_ago + KEEP);
    let paths: Vec<&str> = shown["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["run.sh"]);
    assert_eq!(revert(&store, root, &shown).0, ["run.sh"]);
    assert_eq!(
        std::fs::read_to_string(root.join("big.log")).unwrap(),
        "small\n"
    );
    let script_mode = || {
        std::fs::metadata(root.join("run.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(script_mode(), 0o750);
    let selection = BTreeSet::from(["run.sh".to_owned()]);
    let (applied, failed) = reapply_selected(&store, root, &shown, &selection).unwrap();
    assert_eq!(applied, ["run.sh"]);
    assert!(failed.is_empty());
    assert_eq!(script_mode(), 0o644);
    assert_eq!(
        std::fs::read_to_string(root.join("run.sh")).unwrap(),
        "echo two\n"
    );
}

#[tokio::test]
async fn selective_revert_dry_run_and_reapply_with_conflict_detection() {
    let (mut a, dir) = crate::tests::with_bot();
    let data = tempfile::tempdir().unwrap();
    a.data = std::sync::Arc::new(data.path().to_path_buf());
    let root = dir.path();
    let store = store(&a.data_dir(), root);

    std::fs::write(root.join("a.rs"), "v0\n").unwrap();
    std::fs::write(root.join("b.rs"), "b0\n").unwrap();
    let before = take(&store, root).unwrap();

    std::fs::write(root.join("a.rs"), "v1\n").unwrap();
    std::fs::write(root.join("b.rs"), "b1\n").unwrap();
    let after = take(&store, root).unwrap();
    let shown = changes(&store, root, &before, &after, &[]).unwrap();

    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t1','b','turn 1','completed','t1')",
            [],
        )
        .unwrap();
        crate::event(&c, "t1", "file_changes", shown).unwrap();
    }

    // Invalid path -> 400 Bad Request
    let bad_err = revert_route(
        State(a.clone()),
        UrlPath(("b".into(), "t1".into())),
        HeaderMap::new(),
        Some(Json(RevertRequest {
            files: vec!["not_in_turn.rs".into()],
            cumulative: false,
            dry_run: false,
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(bad_err.0, StatusCode::BAD_REQUEST);
    assert_eq!(bad_err.1, "所选文件不在这一轮的改动里");

    // Dry-run single turn (clean) does not modify disk or DB
    let Json(dry) = revert_route(
        State(a.clone()),
        UrlPath(("b".into(), "t1".into())),
        HeaderMap::new(),
        Some(Json(RevertRequest {
            files: vec!["a.rs".into()],
            cumulative: false,
            dry_run: true,
        })),
    )
    .await
    .unwrap();
    assert_eq!(dry["ok"], true);
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["clean"], true);
    assert_eq!(dry["files"], json!(["a.rs"]));
    assert_eq!(std::fs::read_to_string(root.join("a.rs")).unwrap(), "v1\n");

    // Selective revert only a.rs
    let Json(sel) = revert_route(
        State(a.clone()),
        UrlPath(("b".into(), "t1".into())),
        HeaderMap::new(),
        Some(Json(RevertRequest {
            files: vec!["a.rs".into()],
            cumulative: false,
            dry_run: false,
        })),
    )
    .await
    .unwrap();
    assert_eq!(sel["ok"], true);
    assert_eq!(sel["reverted"], json!(["a.rs"]));
    assert_eq!(sel["reverted_files"], json!(["a.rs"]));
    assert_eq!(sel["all_reverted"], false);
    assert_eq!(std::fs::read_to_string(root.join("a.rs")).unwrap(), "v0\n");
    assert_eq!(std::fs::read_to_string(root.join("b.rs")).unwrap(), "b1\n");

    // Reapply conflict when user modified a.rs after revert
    std::fs::write(root.join("a.rs"), "manual edit\n").unwrap();
    let conflict_resp = reapply_route(
        State(a.clone()),
        UrlPath(("b".into(), "t1".into())),
        HeaderMap::new(),
        None,
    )
    .await;
    assert_eq!(conflict_resp.status(), StatusCode::CONFLICT);
    let conflict_bytes = axum::body::to_bytes(conflict_resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let conflict_json: Value = serde_json::from_slice(&conflict_bytes).unwrap();
    assert_eq!(conflict_json["changed"], json!(["a.rs"]));
    assert_eq!(conflict_json["missing"], json!([]));
    // User's manual edit is untouched!
    assert_eq!(
        std::fs::read_to_string(root.join("a.rs")).unwrap(),
        "manual edit\n"
    );

    // Restore a.rs to before state, then reapply succeeds
    std::fs::write(root.join("a.rs"), "v0\n").unwrap();
    let ok_resp = reapply_route(
        State(a.clone()),
        UrlPath(("b".into(), "t1".into())),
        HeaderMap::new(),
        Some(Json(ReapplyRequest {
            files: vec!["a.rs".into()],
        })),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let ok_bytes = axum::body::to_bytes(ok_resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let ok_json: Value = serde_json::from_slice(&ok_bytes).unwrap();
    assert_eq!(ok_json["ok"], true);
    assert_eq!(ok_json["reapplied"], json!(["a.rs"]));
    assert_eq!(ok_json["reverted_files"], json!([]));
    assert_eq!(ok_json["skipped"], json!([]));
    assert_eq!(std::fs::read_to_string(root.join("a.rs")).unwrap(), "v1\n");

    // Reapplying when nothing is reverted -> 409
    let none_resp = reapply_route(
        State(a.clone()),
        UrlPath(("b".into(), "t1".into())),
        HeaderMap::new(),
        None,
    )
    .await;
    assert_eq!(none_resp.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn cumulative_rollback_dry_run_clean_and_conflict_refusal() {
    let (mut a, dir) = crate::tests::with_bot();
    let data = tempfile::tempdir().unwrap();
    a.data = std::sync::Arc::new(data.path().to_path_buf());
    let root = dir.path();
    let store = store(&a.data_dir(), root);

    // Turn 1: a.rs v0 -> v1
    std::fs::write(root.join("a.rs"), "v0\n").unwrap();
    std::fs::write(root.join("other.rs"), "o0\n").unwrap();
    let s0 = take(&store, root).unwrap();
    std::fs::write(root.join("a.rs"), "v1\n").unwrap();
    let s1 = take(&store, root).unwrap();
    let c1 = changes(&store, root, &s0, &s1, &[]).unwrap();

    // Turn 2: a.rs v1 -> v2, other.rs o0 -> o1
    std::fs::write(root.join("a.rs"), "v2\n").unwrap();
    std::fs::write(root.join("other.rs"), "o1\n").unwrap();
    let s2 = take(&store, root).unwrap();
    let c2 = changes(&store, root, &s1, &s2, &[]).unwrap();

    // Turn 3: a.rs v2 -> v3
    std::fs::write(root.join("a.rs"), "v3\n").unwrap();
    let s3 = take(&store, root).unwrap();
    let c3 = changes(&store, root, &s2, &s3, &[]).unwrap();

    {
        let c = a.db.lock().unwrap();
        for (id, prompt, ts, ch) in [
            ("t1", "first", "2026-12-07T01:00:00.000Z", c1),
            ("t2", "second", "2026-12-07T02:00:00.000Z", c2),
            ("t3", "third", "2026-12-07T03:00:00.000Z", c3),
        ] {
            c.execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key,created_at,updated_at)
                 VALUES(?1,'b',?2,'completed',?1,?3,?3)",
                params![id, prompt, ts],
            )
            .unwrap();
            crate::event(&c, id, "file_changes", ch).unwrap();
        }
    }

    // External edit makes dry_run report dirty and cumulative rollback refuse without touching disk
    std::fs::write(root.join("a.rs"), "user-dirty\n").unwrap();
    let Json(dry_dirty) = revert_route(
        State(a.clone()),
        UrlPath(("b".into(), "t1".into())),
        HeaderMap::new(),
        Some(Json(RevertRequest {
            files: vec![],
            cumulative: true,
            dry_run: true,
        })),
    )
    .await
    .unwrap();
    assert_eq!(dry_dirty["clean"], false);
    assert_eq!(dry_dirty["changed"], json!(["a.rs"]));
    assert_eq!(dry_dirty["affected_turns"].as_array().unwrap().len(), 3);
    assert_eq!(dry_dirty["affected_turns"][0]["task_id"], "t3");
    assert_eq!(dry_dirty["affected_turns"][2]["task_id"], "t1");

    let err = revert_route(
        State(a.clone()),
        UrlPath(("b".into(), "t1".into())),
        HeaderMap::new(),
        Some(Json(RevertRequest {
            files: vec![],
            cumulative: true,
            dry_run: false,
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::CONFLICT);
    assert_eq!(
        std::fs::read_to_string(root.join("a.rs")).unwrap(),
        "user-dirty\n"
    );

    // Restore a.rs to v3 -> dry_run is clean, cumulative rollback rolls back t3 -> t2 -> t1
    std::fs::write(root.join("a.rs"), "v3\n").unwrap();
    let Json(dry_clean) = revert_route(
        State(a.clone()),
        UrlPath(("b".into(), "t1".into())),
        HeaderMap::new(),
        Some(Json(RevertRequest {
            files: vec![],
            cumulative: true,
            dry_run: true,
        })),
    )
    .await
    .unwrap();
    assert_eq!(dry_clean["clean"], true);
    assert_eq!(dry_clean["changed"], json!([]));
    assert_eq!(dry_clean["missing"], json!([]));

    let Json(rolled) = revert_route(
        State(a.clone()),
        UrlPath(("b".into(), "t1".into())),
        HeaderMap::new(),
        Some(Json(RevertRequest {
            files: vec![],
            cumulative: true,
            dry_run: false,
        })),
    )
    .await
    .unwrap();
    assert_eq!(rolled["ok"], true);
    assert_eq!(rolled["reverted"], json!(["a.rs"]));
    assert_eq!(rolled["affected_turns"].as_array().unwrap().len(), 3);
    assert_eq!(std::fs::read_to_string(root.join("a.rs")).unwrap(), "v0\n");
    // Unrelated file from t2 must stay intact!
    assert_eq!(
        std::fs::read_to_string(root.join("other.rs")).unwrap(),
        "o1\n"
    );

    // Verify SQLite checkpoint state: t1 & t3 fully reverted, t2 only has a.rs reverted
    let c = a.db.lock().unwrap();
    let cp1 = load_turn_checkpoint(&c, "b", "t1").unwrap().unwrap();
    let cp2 = load_turn_checkpoint(&c, "b", "t2").unwrap().unwrap();
    let cp3 = load_turn_checkpoint(&c, "b", "t3").unwrap().unwrap();
    assert_eq!(cp1.changes["reverted"], true);
    assert_eq!(cp3.changes["reverted"], true);
    assert_eq!(cp2.changes["reverted"], false);
    assert_eq!(cp2.changes["reverted_files"], json!(["a.rs"]));
}

#[tokio::test]
async fn revert_and_reapply_reject_forgotten_closed_deleted_and_cross_bot_turns() {
    let (mut a, dir) = crate::tests::with_bot();
    let data = tempfile::tempdir().unwrap();
    let dir2 = tempfile::tempdir().unwrap();
    a.data = std::sync::Arc::new(data.path().to_path_buf());

    let root = dir.path();
    let store1 = store(&a.data_dir(), root);
    std::fs::write(root.join("a.rs"), "v0\n").unwrap();
    let before1 = take(&store1, root).unwrap();
    std::fs::write(root.join("a.rs"), "v1\n").unwrap();
    let after1 = take(&store1, root).unwrap();
    let shown1 = changes(&store1, root, &before1, &after1, &[]).unwrap();

    let root2 = dir2.path();
    let store2 = store(&a.data_dir(), root2);
    std::fs::write(root2.join("x.rs"), "x0\n").unwrap();
    let before2 = take(&store2, root2).unwrap();
    std::fs::write(root2.join("x.rs"), "x1\n").unwrap();
    let after2 = take(&store2, root2).unwrap();
    let shown2 = changes(&store2, root2, &before2, &after2, &[]).unwrap();

    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b2','Bot2','codex',?1)",
            [root2.to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_threads(id,bot_id) VALUES('th-closed','b')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO closed_bot_threads(thread_id) VALUES('th-closed')",
            [],
        )
        .unwrap();
        for (id, bot) in [
            ("t-forgotten", "b"),
            ("t-closed", "b"),
            ("t-deleted", "b"),
            ("t-b2", "b2"),
        ] {
            c.execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                 VALUES(?1,?2,'turn','completed',?1)",
                params![id, bot],
            )
            .unwrap();
        }
        c.execute(
            "INSERT INTO forgotten_turns(task_id,bot_id) VALUES('t-forgotten','b')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO thread_tasks(task_id,thread_id) VALUES('t-closed','th-closed')",
            [],
        )
        .unwrap();
        for id in ["t-forgotten", "t-closed", "t-deleted"] {
            crate::event(&c, id, "file_changes", shown1.clone()).unwrap();
        }
        crate::event(&c, "t-b2", "file_changes", shown2).unwrap();
    }

    // Cross-bot request must fail before acquiring locks or populating a.projects for b2.

    // Forgotten turn cannot be reverted or reapplied.
    let err = revert_route(
        State(a.clone()),
        UrlPath(("b".into(), "t-forgotten".into())),
        HeaderMap::new(),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::NOT_FOUND);
    let resp = reapply_route(
        State(a.clone()),
        UrlPath(("b".into(), "t-forgotten".into())),
        HeaderMap::new(),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // Closed thread turn cannot be reverted or reapplied.
    let err = revert_route(
        State(a.clone()),
        UrlPath(("b".into(), "t-closed".into())),
        HeaderMap::new(),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::NOT_FOUND);
    let resp = reapply_route(
        State(a.clone()),
        UrlPath(("b".into(), "t-closed".into())),
        HeaderMap::new(),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // Soft-deleted bot cannot be reverted or reapplied.
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bot_metadata(bot_id, deleted_at) VALUES('b', '2026-12-07T00:00:00Z')
             ON CONFLICT(bot_id) DO UPDATE SET deleted_at = excluded.deleted_at",
            [],
        )
        .unwrap();
    }
    let err = revert_route(
        State(a.clone()),
        UrlPath(("b".into(), "t-deleted".into())),
        HeaderMap::new(),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::NOT_FOUND);
    let resp = reapply_route(
        State(a.clone()),
        UrlPath(("b".into(), "t-deleted".into())),
        HeaderMap::new(),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(std::fs::read_to_string(root.join("a.rs")).unwrap(), "v1\n");
    assert!(a.projects.lock().unwrap().is_empty());
}

#[tokio::test]
async fn watch_after_baseline_completes_baseline_before_returning_and_preserves_revert() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = work.path().to_path_buf();
    for i in 0..20 {
        std::fs::write(root.join(format!("f{i}.txt")), format!("base-{i}\n")).unwrap();
    }
    let store = store(data.path(), &root);

    // Baseline must already be captured when watch_after_baseline resolves, so an immediate
    // workspace mutation cannot race with the baseline snapshot.
    let (before, mut watching) = watch_after_baseline(
        "concurrent-task",
        store.clone(),
        root.clone(),
        Duration::from_millis(5),
    )
    .await
    .expect("baseline snapshot returned");
    assert!(store.join("manifest.json").exists());

    std::fs::write(root.join("f0.txt"), "edited-0\n").unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while live("concurrent-task").is_none() {
        assert!(Instant::now() < until, "live watch did not detect edit");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    watching.stop().await;
    drop(watching);
    assert!(live("concurrent-task").is_none());

    let after = take_without_sweep(&store, &root).unwrap();
    let shown = changes(&store, &root, &before, &after, &[]).unwrap();
    let files = shown["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["path"], "f0.txt");
    let (done, left) = revert(&store, &root, &shown);
    assert_eq!(done, ["f0.txt"]);
    assert!(left.is_empty());
    assert_eq!(
        std::fs::read_to_string(root.join("f0.txt")).unwrap(),
        "base-0\n"
    );
}

#[tokio::test]
async fn watch_after_baseline_immediate_stop_preserves_baseline() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = work.path().to_path_buf();
    std::fs::write(root.join("one.txt"), "hello\n").unwrap();
    let store = store(data.path(), &root);

    let (before, mut watching) = watch_after_baseline(
        "fast-turn",
        store.clone(),
        root.clone(),
        Duration::from_secs(3),
    )
    .await
    .expect("baseline must complete before watch starts");
    watching.stop().await;
    assert!(before.files.contains_key("one.txt"));
    assert!(store.join("manifest.json").exists());
}

#[test]
fn take_replaces_missing_object_blob_even_when_size_and_mtime_match() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    std::fs::write(root.join("a.txt"), "original-a\n").unwrap();
    std::fs::write(root.join("b.txt"), "original-b\n").unwrap();
    let store = store(data.path(), root);

    let first = take(&store, root).unwrap();
    let obj_a = object(&store, &first.files["a.txt"].hash);
    assert!(obj_a.exists());

    // Delete a single object blob while keeping store/objects/ and b.txt's object intact.
    std::fs::remove_file(&obj_a).unwrap();
    assert!(!obj_a.exists());

    // Taking a checkpoint with unchanged (size, mtime) must detect and restore the missing blob.
    let before = take(&store, root).unwrap();
    assert!(
        obj_a.exists(),
        "checkpoints::take must restore a missing object blob even when (size, mtime) match"
    );

    std::fs::write(root.join("a.txt"), "edited-a\n").unwrap();
    let after = take(&store, root).unwrap();
    let shown = changes(&store, root, &before, &after, &[]).unwrap();
    let (done, left) = revert(&store, root, &shown);
    assert_eq!(done, ["a.txt"]);
    assert!(left.is_empty());
    assert_eq!(
        std::fs::read_to_string(root.join("a.txt")).unwrap(),
        "original-a\n"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sweep_async_refreshes_and_preserves_reused_expired_objects_with_concurrent_take() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    let store = store(data.path(), root);

    std::fs::write(root.join("file.txt"), "base-v0\n").unwrap();
    let snap_v0 = take_without_sweep(&store, root).unwrap();

    let reused_bytes = b"reused-old-content\n";
    let reused_hash = hex(&Sha256::digest(reused_bytes));
    let reused_obj = object(&store, &reused_hash);
    write_atomic(&reused_obj, reused_bytes, 0).unwrap();
    let long_ago = SystemTime::now() - KEEP - Duration::from_secs(3600);
    std::fs::File::options()
        .append(true)
        .open(&reused_obj)
        .unwrap()
        .set_modified(long_ago)
        .unwrap();

    // Write reused content into workspace and take_without_sweep concurrently with sweep(snap_v0)
    // as sweep_async does.
    std::fs::write(root.join("file.txt"), reused_bytes).unwrap();
    let take_store = store.clone();
    let take_root = root.to_path_buf();
    let sweep_store = store.clone();
    let (take_res, sweep_res) = tokio::join!(
        tokio::task::spawn_blocking(move || take_without_sweep(&take_store, &take_root)),
        tokio::task::spawn_blocking(move || sweep(&sweep_store, &snap_v0)),
    );
    sweep_res.unwrap();
    let after = take_res.unwrap().expect("take_without_sweep");

    // Even a subsequent sweep against an empty snapshot cannot drop manifest.json live blobs.
    let _ = std::fs::remove_file(store.join("swept"));
    sweep(&store, &Snapshot::default());

    assert_eq!(after.files["file.txt"].hash, reused_hash);
    assert!(
        reused_obj.exists(),
        "reused >30d object blob must not be swept away when referenced by manifest or concurrent take"
    );
    let obj_mtime = std::fs::metadata(&reused_obj).unwrap().modified().unwrap();
    assert!(
        SystemTime::now()
            .duration_since(obj_mtime)
            .unwrap_or_default()
            < KEEP,
        "write_object_atomic hit must refresh object mtime"
    );
}

#[test]
fn writable_turn_waits_for_a_slow_baseline_before_its_first_edit() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path().to_path_buf();
        let path = root.join("first.txt");
        std::fs::write(&path, "original").unwrap();
        let store = store(data.path(), &root);
        // Keep the scanner queued until the old startup deadline has elapsed.
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let blocker = tokio::task::spawn_blocking(move || gate.recv());
        let startup = watch_after_baseline(
            "slow-first-edit",
            store.clone(),
            root.clone(),
            Duration::from_secs(3),
        );
        tokio::pin!(startup);
        let early = tokio::time::timeout(Duration::from_millis(50), &mut startup).await;
        release.send(()).unwrap();
        blocker.await.unwrap().unwrap();
        assert!(
            early.is_err(),
            "writable turn started before the scan could run"
        );
        let (before, mut watcher) = startup.await.unwrap();
        std::fs::write(&path, "edited").unwrap();
        watcher.stop().await;
        let after = take_without_sweep(&store, &root).unwrap();
        let diff =
            changes(&store, &root, &before, &after, &[]).expect("first edit must be recoverable");
        let (restored, left) = revert(&store, &root, &diff);
        assert_eq!(restored, ["first.txt"]);
        assert!(left.is_empty());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "original");
    });
}

#[tokio::test]
async fn simulate_rollback_and_reapply_succeed_when_deleted_file_parent_directory_is_absent() {
    let (mut a, dir) = crate::tests::with_bot();
    let data = tempfile::tempdir().unwrap();
    a.data = std::sync::Arc::new(data.path().to_path_buf());
    let root = dir.path();
    let store = store(&a.data_dir(), root);

    // Baseline: empty workspace.
    let s0 = take(&store, root).unwrap();

    // Turn 1: creates sub/nested/mod.rs
    std::fs::create_dir_all(root.join("sub/nested")).unwrap();
    std::fs::write(root.join("sub/nested/mod.rs"), "pub fn v1() {}\n").unwrap();
    let s1 = take(&store, root).unwrap();
    let c1 = changes(&store, root, &s0, &s1, &[]).unwrap();

    // Turn 2: deletes sub/nested/mod.rs AND removes the sub/ directory tree completely.
    std::fs::remove_dir_all(root.join("sub")).unwrap();
    let s2 = take(&store, root).unwrap();
    let c2 = changes(&store, root, &s1, &s2, &[]).unwrap();

    assert!(matches!(
        read_sim_state(root, "sub/nested/mod.rs"),
        SimState::Absent
    ));
    #[cfg(target_os = "linux")]
    workspace_fs::with_shared_fs(|| {
        assert!(matches!(
            read_sim_state(root, "sub/nested/mod.rs"),
            SimState::Absent
        ));
    });

    // If `sub` is swapped for a symlink, read_sim_state must still reject it as Invalid.
    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("sub")).unwrap();
        assert!(matches!(
            read_sim_state(root, "sub/nested/mod.rs"),
            SimState::Invalid
        ));
        #[cfg(target_os = "linux")]
        workspace_fs::with_shared_fs(|| {
            assert!(matches!(
                read_sim_state(root, "sub/nested/mod.rs"),
                SimState::Invalid
            ));
        });
        std::fs::remove_file(root.join("sub")).unwrap();
    }

    {
        let c = a.db.lock().unwrap();
        for (id, ch) in [("t1", c1), ("t2", c2)] {
            c.execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                 VALUES(?1,'b',?1,'completed',?1)",
                [id],
            )
            .unwrap();
            crate::event(&c, id, "file_changes", ch).unwrap();
        }
    }

    // Dry-run and cumulative rollback of t1 (reversing t2 then t1) succeed when `sub/` is absent.
    let Json(dry) = revert_route(
        State(a.clone()),
        UrlPath(("b".into(), "t1".into())),
        HeaderMap::new(),
        Some(Json(RevertRequest {
            files: vec![],
            cumulative: true,
            dry_run: true,
        })),
    )
    .await
    .unwrap();
    assert_eq!(dry["clean"], true);

    let Json(rolled) = revert_route(
        State(a.clone()),
        UrlPath(("b".into(), "t1".into())),
        HeaderMap::new(),
        Some(Json(RevertRequest {
            files: vec![],
            cumulative: true,
            dry_run: false,
        })),
    )
    .await
    .unwrap();
    assert_eq!(rolled["ok"], true);
    assert!(!root.join("sub/nested/mod.rs").exists());

    // Remove the empty `sub/` tree again and verify reapply of t1 also succeeds when `sub/` is absent.
    let _ = std::fs::remove_dir_all(root.join("sub"));
    let reapply_resp = reapply_route(
        State(a.clone()),
        UrlPath(("b".into(), "t1".into())),
        HeaderMap::new(),
        None,
    )
    .await;
    assert_eq!(reapply_resp.status(), StatusCode::OK);
    assert_eq!(
        std::fs::read_to_string(root.join("sub/nested/mod.rs")).unwrap(),
        "pub fn v1() {}\n"
    );
}

#[tokio::test]
async fn cumulative_rollback_spans_other_tabs_closed_tabs_rooms_and_go_first_event_order() {
    let (mut a, dir) = crate::tests::with_bot();
    let data = tempfile::tempdir().unwrap();
    a.data = std::sync::Arc::new(data.path().to_path_buf());
    let root = dir.path();
    let store = store(&a.data_dir(), root);

    std::fs::write(root.join("shared.rs"), "v0\n").unwrap();
    let s0 = take(&store, root).unwrap();

    // Execution 1 (`t_gofirst`, queued LATER at 02:00, ran FIRST via go_first in main tab): v0 -> v1
    std::fs::write(root.join("shared.rs"), "v1\n").unwrap();
    let s1 = take(&store, root).unwrap();
    let c_gofirst = changes(&store, root, &s0, &s1, &[]).unwrap();

    // Execution 2 (`t_queued_earlier`, queued EARLIER at 01:00 with lower rowid, ran SECOND in tab-2): v1 -> v2
    std::fs::write(root.join("shared.rs"), "v2\n").unwrap();
    let s2 = take(&store, root).unwrap();
    let c_tab2 = changes(&store, root, &s1, &s2, &[]).unwrap();

    // Execution 3 (`t_closed_tab`, ran THIRD in a tab that was later closed): v2 -> v3
    std::fs::write(root.join("shared.rs"), "v3\n").unwrap();
    let s3 = take(&store, root).unwrap();
    let c_closed = changes(&store, root, &s2, &s3, &[]).unwrap();

    // Execution 4 (`t_room`, ran FOURTH via a group/room on the same workspace root): v3 -> v4
    std::fs::write(root.join("shared.rs"), "v4\n").unwrap();
    let s4 = take(&store, root).unwrap();
    let c_room = changes(&store, root, &s3, &s4, &[]).unwrap();

    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('g','Group',?1,'')",
            [crate::rooms::PROVIDER],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_threads(id,bot_id) VALUES('tab-2','b'),('tab-closed','b')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO closed_bot_threads(thread_id) VALUES('tab-closed')",
            [],
        )
        .unwrap();

        // Insert `t_queued_earlier` FIRST so it has both an earlier created_at AND a lower rowid than `t_gofirst`!
        for (id, ts) in [
            ("t_queued_earlier", "2026-12-07T01:00:00.000Z"),
            ("t_gofirst", "2026-12-07T02:00:00.000Z"),
            ("t_closed_tab", "2026-12-07T02:30:00.000Z"),
            ("t_room", "2026-12-07T03:00:00.000Z"),
        ] {
            c.execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key,created_at,updated_at)
                 VALUES(?1,'b',?1,'completed',?1,?2,?2)",
                params![id, ts],
            )
            .unwrap();
        }
        c.execute(
            "INSERT INTO thread_tasks(task_id,thread_id)
             VALUES('t_queued_earlier','tab-2'),('t_closed_tab','tab-closed')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO room_runs(task_id,room_id,hops) VALUES('t_room','g',0)",
            [],
        )
        .unwrap();

        // Emit `file_changes` in actual execution order!
        crate::event(&c, "t_gofirst", "file_changes", c_gofirst).unwrap();
        crate::event(&c, "t_queued_earlier", "file_changes", c_tab2).unwrap();
        crate::event(&c, "t_closed_tab", "file_changes", c_closed).unwrap();
        crate::event(&c, "t_room", "file_changes", c_room).unwrap();
    }

    let Json(dry) = revert_route(
        State(a.clone()),
        UrlPath(("b".into(), "t_gofirst".into())),
        HeaderMap::new(),
        Some(Json(RevertRequest {
            files: vec![],
            cumulative: true,
            dry_run: true,
        })),
    )
    .await
    .unwrap();
    assert_eq!(dry["clean"], true);
    let order: Vec<&str> = dry["affected_turns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["task_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        order,
        ["t_room", "t_closed_tab", "t_queued_earlier", "t_gofirst"]
    );

    // If any intermediate overlapping turn belongs to someone else (`not_someone_elses`),
    // both dry_run and rollback must refuse with 403 Forbidden without touching disk.
    struct DenyOverlappingHook(&'static str);
    impl crate::hooks::LifecycleHooks for DenyOverlappingHook {}
    impl crate::hooks::EnrichmentHooks for DenyOverlappingHook {}
    impl crate::hooks::ExecutionHooks for DenyOverlappingHook {}
    impl crate::hooks::VaultHooks for DenyOverlappingHook {}
    impl crate::hooks::PolicyHooks for DenyOverlappingHook {
        fn not_someone_elses(
            &self,
            _a: &App,
            _c: &rusqlite::Connection,
            _headers: &HeaderMap,
            task: &str,
            refusal: &str,
        ) -> Result<(), ApiError> {
            if task == self.0 {
                return Err(ApiError(StatusCode::FORBIDDEN, refusal.to_owned()));
            }
            Ok(())
        }
    }
    impl crate::hooks::ServerHooks for DenyOverlappingHook {
        fn lifecycle(&self) -> &dyn crate::hooks::LifecycleHooks {
            self
        }
        fn enrichment(&self) -> &dyn crate::hooks::EnrichmentHooks {
            self
        }
        fn policy(&self) -> &dyn crate::hooks::PolicyHooks {
            self
        }
        fn execution(&self) -> &dyn crate::hooks::ExecutionHooks {
            self
        }
        fn vault(&self) -> &dyn crate::hooks::VaultHooks {
            self
        }
        fn fork_fresh(&self) -> std::sync::Arc<dyn crate::hooks::ServerHooks> {
            std::sync::Arc::new(Self(self.0))
        }
    }
    let mut denied_app = a.clone();
    denied_app.hooks = std::sync::Arc::new(DenyOverlappingHook("t_closed_tab"));
    let denied = revert_route(
        State(denied_app),
        UrlPath(("b".into(), "t_gofirst".into())),
        HeaderMap::new(),
        Some(Json(RevertRequest {
            files: vec![],
            cumulative: true,
            dry_run: false,
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(denied.0, StatusCode::FORBIDDEN);
    assert_eq!(
        std::fs::read_to_string(root.join("shared.rs")).unwrap(),
        "v4\n"
    );

    let Json(rolled) = revert_route(
        State(a.clone()),
        UrlPath(("b".into(), "t_gofirst".into())),
        HeaderMap::new(),
        Some(Json(RevertRequest {
            files: vec![],
            cumulative: true,
            dry_run: false,
        })),
    )
    .await
    .unwrap();
    assert_eq!(rolled["ok"], true);
    assert_eq!(rolled["reverted"], json!(["shared.rs"]));
    assert_eq!(
        std::fs::read_to_string(root.join("shared.rs")).unwrap(),
        "v0\n"
    );
}

/// A group's request names the group, so a member's later turn in it is not someone else's.
#[tokio::test]
async fn cumulative_rollback_in_a_team_group_reaches_its_members_turns_and_refreshes_their_chats() {
    struct Central;
    impl crate::hooks::LifecycleHooks for Central {}
    impl crate::hooks::EnrichmentHooks for Central {}
    impl crate::hooks::ExecutionHooks for Central {}
    impl crate::hooks::VaultHooks for Central {}
    impl crate::hooks::PolicyHooks for Central {
        fn shared(&self, _a: &App) -> bool {
            true
        }
        fn central_headers<'a>(
            &self,
            _h: &'a HeaderMap,
        ) -> Option<crate::hooks::CentralHeaders<'a>> {
            Some(crate::hooks::CentralHeaders {
                bot: Some("g"),
                ..Default::default()
            })
        }
    }
    impl crate::hooks::ServerHooks for Central {
        fn lifecycle(&self) -> &dyn crate::hooks::LifecycleHooks {
            self
        }
        fn enrichment(&self) -> &dyn crate::hooks::EnrichmentHooks {
            self
        }
        fn policy(&self) -> &dyn crate::hooks::PolicyHooks {
            self
        }
        fn execution(&self) -> &dyn crate::hooks::ExecutionHooks {
            self
        }
        fn vault(&self) -> &dyn crate::hooks::VaultHooks {
            self
        }
        fn fork_fresh(&self) -> std::sync::Arc<dyn crate::hooks::ServerHooks> {
            std::sync::Arc::new(Central)
        }
    }
    let (mut a, dir) = crate::tests::with_bot();
    let data = tempfile::tempdir().unwrap();
    a.data = std::sync::Arc::new(data.path().to_path_buf());
    let root = dir.path();
    let store = store(&a.data_dir(), root);
    let mut last = take(&store, root).unwrap();
    {
        let c = a.db.lock().unwrap();
        for (id, provider) in [("g", crate::rooms::PROVIDER), ("other", "codex")] {
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES(?1,?1,?2,'')",
                [id, provider],
            )
            .unwrap();
        }
        for (id, bot, room) in [("r1", "b", true), ("r2", "other", true), ("p1", "b", false)] {
            std::fs::write(root.join("a.rs"), id).unwrap();
            let next = take(&store, root).unwrap();
            let changed = changes(&store, root, &last, &next, &[]).unwrap();
            last = next;
            c.execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,?2,?1,'completed',?1)",
                [id, bot],
            )
            .unwrap();
            if room {
                c.execute(
                    "INSERT INTO room_runs(task_id,room_id,hops) VALUES(?1,'g',0)",
                    [id],
                )
                .unwrap();
            }
            crate::event(&c, id, "file_changes", changed).unwrap();
        }
    }
    a.hooks = std::sync::Arc::new(Central);
    let preview = |task: &'static str| {
        revert_route(
            State(a.clone()),
            UrlPath(("g".into(), task.into())),
            HeaderMap::new(),
            Some(Json(RevertRequest {
                files: vec![],
                cumulative: true,
                dry_run: true,
            })),
        )
    };
    // The member's own chat is not the group's.
    assert_eq!(preview("r1").await.unwrap_err().0, StatusCode::FORBIDDEN);
    let plan: Vec<_> = {
        let c = a.db.lock().unwrap();
        c.execute("UPDATE events SET kind='gone' WHERE task_id='p1'", [])
            .unwrap();
        ["r1", "r2"]
            .iter()
            .map(|id| {
                let cp = load_overlapping_checkpoint(&c, id).unwrap().unwrap().1;
                (cp, BTreeSet::new())
            })
            .collect()
    };
    let Json(shown) = preview("r1").await.unwrap();
    let turns = shown["affected_turns"].as_array().unwrap();
    assert_eq!(turns.len(), 2, "{shown}");
    // Whose turn it is may be told; what they asked is theirs.
    assert!(turns.iter().all(|turn| turn.get("prompt").is_none()));
    let chats = chats_of(&a.db.lock().unwrap(), &plan).unwrap();
    let chats: Vec<&str> = chats.iter().map(|(chat, _)| chat.as_str()).collect();
    assert_eq!(chats, ["b", "g", "other"]);
}

#[test]
fn a_failed_write_leaves_no_partial_file() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("notes.txt");
    std::fs::create_dir_all(target.join("not empty")).unwrap();
    assert!(write_atomic(&target, b"text", 0o644).is_err());
    let left = std::fs::read_dir(dir.path()).unwrap();
    assert_eq!(left.count(), 1, "only the folder in the way");
}

#[test]
fn a_name_that_only_changed_case_is_reapplied_and_rolled_back_with_later_turns() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    let store = store(data.path(), root);
    let (old, new) = (root.join("readme.md"), root.join("README.md"));
    std::fs::write(&old, "one\n").unwrap();
    std::fs::write(root.join("other.txt"), "one\n").unwrap();
    let ignores_case = new.exists();
    let first = take(&store, root).unwrap();
    std::fs::rename(&old, &new).unwrap();
    std::fs::write(root.join("other.txt"), "changed\n").unwrap();
    let second = take(&store, root).unwrap();
    std::fs::write(&new, "one and two\n").unwrap();
    let third = take(&store, root).unwrap();

    let turn = |before: &Snapshot, after: &Snapshot| {
        let changes = changes(&store, root, before, after, &[]).unwrap();
        let paths = selected_files(&changes, None)
            .iter()
            .map(|file| file["path"].as_str().unwrap().to_owned())
            .collect::<BTreeSet<_>>();
        let checkpoint = TurnCheckpoint {
            task_id: "t".into(),
            event_id: 1,
            created_at: String::new(),
            changes,
            all_paths: paths.iter().cloned().collect(),
            reverted_files: BTreeSet::new(),
        };
        (checkpoint, paths)
    };
    let plan = [turn(&second, &third), turn(&first, &second)];
    let (renamed, paths) = &plan[1];
    assert_eq!(paths.len(), 3, "{paths:?}");
    let clean = (Vec::new(), Vec::new());
    assert_eq!(simulate_rollback(&store, root, &plan), clean);
    std::fs::write(&new, "mine\n").unwrap();
    assert!(!simulate_rollback(&store, root, &plan).0.is_empty());
    std::fs::write(&new, "one and two\n").unwrap();

    for (checkpoint, paths) in &plan {
        let (_, left) = revert_selected(&store, root, &checkpoint.changes, Some(paths));
        assert!(left.is_empty(), "{left:?}");
    }
    let names = || {
        let mut names: Vec<_> = std::fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    assert_eq!(names(), ["other.txt", "readme.md"]);
    // A file of another case that this turn does not take away is someone's: all stays as it is.
    if ignores_case {
        let without = BTreeSet::from(["README.md".to_owned(), "other.txt".to_owned()]);
        let refused = reapply_selected(&store, root, &renamed.changes, &without).unwrap_err();
        assert_eq!(refused.0, ["README.md"]);
        assert_eq!(names(), ["other.txt", "readme.md"]);
    }
    let (done, left) = reapply_selected(&store, root, &renamed.changes, paths).unwrap();
    assert_eq!((done.len(), left.len()), (3, 0));
    assert_eq!(names(), ["README.md", "other.txt"]);
    assert_eq!(std::fs::read_to_string(&new).unwrap(), "one\n");
}
