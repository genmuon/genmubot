use super::*;

#[test]
fn explicit_server_history_home_is_local_absolute_and_does_not_read_user_transcripts() {
    let home = tempfile::tempdir().unwrap();
    let expected = home.path().canonicalize().unwrap();
    let roots = Roots::from_history_home(home.path()).unwrap();
    assert_eq!(roots.codex, expected.join(".codex"));
    assert_eq!(roots.claude, expected.join(".claude"));
    assert!(
        !roots.codex.exists(),
        "resolving roots does not create or read a CLI store"
    );
    assert!(Roots::from_history_home(FsPath::new("relative-owner-home")).is_err());
    assert!(Roots::from_history_home(&home.path().join("missing")).is_err());
    let file = home.path().join("file");
    fs::write(&file, "not a directory").unwrap();
    assert!(Roots::from_history_home(&file).is_err());
    #[cfg(not(windows))]
    assert!(Roots::from_history_home(FsPath::new(r"C:\Users\owner")).is_err());
}

#[test]
fn backend_history_environment_overrides_only_import_roots_in_an_isolated_child() {
    const CHILD: &str = "GENMUBOT_TEST_HISTORY_ROOT";
    if let Some(expected) = std::env::var_os(CHILD) {
        let expected = PathBuf::from(expected).canonicalize().unwrap();
        let roots = Roots::from_profile(&crate::service::Profile::from_env()).unwrap();
        assert_eq!(roots.codex, expected.join(".codex"));
        assert_eq!(roots.claude, expected.join(".claude"));
        // The import source must not rewrite the backend's execution HOME.
        assert_ne!(std::env::home_dir().unwrap(), expected);
        return;
    }
    let history = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "local_chats::sources::tests::backend_history_environment_overrides_only_import_roots_in_an_isolated_child"])
        .env(CHILD, history.path())
        .env("GENMUBOT_LOCAL_CHATS_HOME", history.path())
        .env("HOME", profile.path())
        .env("USERPROFILE", profile.path())
        .env("CODEX_HOME", profile.path().join("ambient-codex"))
        .env("CLAUDE_CONFIG_DIR", profile.path().join("ambient-claude"))
        .output()
        .unwrap();
    assert!(
        result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
        "isolated history environment test failed: {}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

fn roots(d: &FsPath) -> Roots {
    Roots {
        codex: d.join("codex"),
        claude: d.join("claude"),
    }
}
fn codex_fixture(d: &FsPath) -> PathBuf {
    let root = d.join("codex");
    fs::create_dir_all(root.join("sessions")).unwrap();
    let rollout = root.join("sessions/rollout-a.jsonl");
    let line = |role: &str, kind: &str, text: &str| {
        json!({"type":"response_item","payload":{"type":"message","role":role,"content":[{"type":kind,"text":text}]}}).to_string()
    };
    fs::write(
        &rollout,
        [
            line("developer", "input_text", "system rules"),
            line("user", "input_text", "<environment_context>noise"),
            line("user", "input_text", "看看日志"),
            line("assistant", "output_text", "日志正常"),
            json!({"type":"event_msg","payload":{"text":"ignored"}}).to_string(),
        ]
        .join("\n"),
    )
    .unwrap();
    let c = Connection::open(root.join("state_5.sqlite")).unwrap();
    c.execute_batch("CREATE TABLE threads(id TEXT,rollout_path TEXT,updated_at INTEGER,source TEXT,thread_source TEXT,cwd TEXT,title TEXT,first_user_message TEXT,archived INTEGER,name TEXT,originator TEXT);").unwrap();
    for (id, source, origin, archived, path) in [
        ("real-1", "vscode", "user", 0, rollout.to_str().unwrap()),
        ("exec-1", "exec", "user", 0, "/etc/passwd"),
        ("sub-1", "{\"subagent\":{}}", "subagent", 0, "/etc/passwd"),
        ("old-1", "vscode", "user", 1, "/etc/passwd"),
    ] {
        c.execute(
            "INSERT INTO threads VALUES(?1,?2,100,?3,?4,'/work/app','','排查日志\n第二行',?5,NULL,'Codex Desktop')",
            params![id, path, source, origin, archived],
        )
        .unwrap();
    }
    c.execute(
        "INSERT INTO threads(id,rollout_path,updated_at,source,cwd,archived,originator) VALUES('auto-1','/etc/passwd',100,'vscode','/work/app',0,'fixturebot')",
        [],
    )
    .unwrap();
    rollout
}
fn claude_fixture(d: &FsPath) -> PathBuf {
    let dir = d.join("claude/projects/-work-app");
    fs::create_dir_all(dir.join("subagents")).unwrap();
    let file = dir.join("session-1.jsonl");
    let user = |text: Value, extra: Value| {
        let mut v = json!({"type":"user","cwd":"/work/app","entrypoint":"claude-desktop","message":{"content":text}});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v.to_string()
    };
    fs::write(
        &file,
        [
            user(json!("<system-reminder>noise"), json!({})),
            user(json!("meta"), json!({"isMeta":true})),
            user(json!("修一下按钮"), json!({})),
            user(json!([{"type":"tool_result","content":"secret tool output"}]), json!({})),
            json!({"type":"assistant","cwd":"/work/app","message":{"content":[{"type":"thinking","thinking":"private"},{"type":"text","text":"修好了"}]}}).to_string(),
            json!({"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"subagent chatter"}]}}).to_string(),
            json!({"type":"custom-title","customTitle":"按钮修复"}).to_string(),
        ]
        .join("\n"),
    )
    .unwrap();
    fs::write(dir.join("subagents/agent.jsonl"), "{}").unwrap();
    let bot = dir.join("session-2.jsonl");
    fs::write(
        bot,
        user(json!("automated"), json!({"entrypoint":"sdk-ts"})),
    )
    .unwrap();
    file
}
#[test]
fn lists_real_chats_and_hides_automated_runs_by_default() {
    let d = tempfile::tempdir().unwrap();
    codex_fixture(d.path());
    claude_fixture(d.path());
    let r = roots(d.path());
    let own = d.path().join("bot-workspaces");
    let found = listing(&r, &own, "", "", false);
    let ids: Vec<_> = found["chats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&"real-1") && ids.contains(&"session-1"));
    assert_eq!(found["hidden_automated"], 5);
    assert_eq!(
        listing(&r, &own, "", "", true)["chats"]
            .as_array()
            .unwrap()
            .len(),
        7
    );
    let titled = listing(&r, &own, "claude", "按钮", false);
    assert_eq!(titled["chats"][0]["title"], "按钮修复");
    let codex = listing(&r, &own, "codex", "", false);
    assert_eq!(codex["chats"][0]["title"], "排查日志");
    assert_eq!(
        listing(&r, &own, "", "没有这个词", false)["chats"],
        json!([])
    );
}
#[test]
fn bot_origin_is_only_a_hint_for_chats_without_a_thread_source() {
    let d = tempfile::tempdir().unwrap();
    codex_fixture(d.path());
    let r = roots(d.path());
    let own = d.path().join("bot-workspaces");
    let c = Connection::open(r.codex.join("state_5.sqlite")).unwrap();
    c.execute_batch(
        "UPDATE threads SET originator = 'ExampleBot' WHERE id IN ('real-1', 'auto-1');
         INSERT INTO threads(id,updated_at,source,archived,originator)
         VALUES('plain-1',100,'vscode',0,NULL),('plain-2',100,'vscode',0,'bot-editor');",
    )
    .unwrap();

    let visible = listing(&r, &own, "codex", "", false);
    assert_eq!(visible["chats"].as_array().unwrap().len(), 3);
    let all = listing(&r, &own, "codex", "", true);
    let chats = all["chats"].as_array().unwrap();
    for id in ["real-1", "plain-1", "plain-2", "auto-1"] {
        let chat = chats.iter().find(|chat| chat["id"] == id).unwrap();
        assert_eq!(chat["automated"], id == "auto-1", "{id}");
    }
}
#[test]
fn chats_in_the_bots_own_workspaces_count_as_automated() {
    let d = tempfile::tempdir().unwrap();
    claude_fixture(d.path());
    let own = FsPath::new("/work");
    assert_eq!(
        listing(&roots(d.path()), own, "claude", "", false)["chats"],
        json!([])
    );
}
#[test]
fn a_computer_without_the_stores_just_has_no_chats() {
    let d = tempfile::tempdir().unwrap();
    let found = listing(&roots(d.path()), d.path(), "", "", false);
    assert_eq!(found["chats"], json!([]));
    assert_eq!(found["errors"], json!([]));
}
#[test]
fn transcripts_keep_only_what_people_said() {
    let d = tempfile::tempdir().unwrap();
    codex_fixture(d.path());
    claude_fixture(d.path());
    let r = roots(d.path());
    let (_, _, cwd, codex) = transcript(&r, "codex", "real-1", MESSAGE_LIMIT).unwrap();
    assert_eq!(codex[0]["text"], "看看日志");
    assert_eq!(codex[1]["text"], "日志正常");
    assert_eq!(codex.len(), 2);
    assert_eq!(cwd.as_deref(), Some("/work/app"));
    let (_, title, _, claude) = transcript(&r, "claude", "session-1", MESSAGE_LIMIT).unwrap();
    assert_eq!(claude.len(), 2);
    assert_eq!(claude[0]["text"], "修一下按钮");
    assert_eq!(claude[1]["text"], "修好了");
    let text = json!([title, claude]).to_string();
    for private in ["secret tool output", "private", "subagent chatter", "noise"] {
        assert!(!text.contains(private), "{private}");
    }
}
#[test]
fn claude_transcripts_accept_json_whitespace() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("session.jsonl");
    fs::write(&file, "{\"type\": \"user\", \"timestamp\": \"2026-11-13T07:19:05.123Z\", \"message\": {\"content\": \"hello\"}}\n{\"type\": \"assistant\", \"message\": {\"content\": [{\"type\": \"text\", \"text\": \"world\"}]}}\n").unwrap();
    assert_eq!(
        read_claude(&file, MESSAGE_LIMIT).unwrap().json(),
        vec![
            json!({"role":"user","text":"hello","at":"2026-11-13 07:19"}),
            json!({"role":"assistant","text":"world","at":""})
        ]
    );
}
#[test]
fn injected_blocks_do_not_hide_what_the_person_said() {
    let reminder = "<system-reminder>\nrules\n</system-reminder>";
    let split = json!({"message":{"content":[{"type":"text","text":reminder},{"type":"text","text":"修一下"}]}});
    assert_eq!(claude_user_text(&split).as_deref(), Some("修一下"));
    let inline = json!({"message":{"content":format!("{reminder}\n修一下")}});
    assert_eq!(claude_user_text(&inline).as_deref(), Some("修一下"));
    let files = "\n# Files mentioned by the user:\n\n## a.png: /tmp/a.png\n\nDistinguish.\n\n## My request:\n看看这张图\n";
    let image = "<image name=[Image #1] path=\"/tmp/a.png\">";
    assert_eq!(
        spoken(&[files, image, "</image>"], CODEX_NOISE),
        "看看这张图"
    );
    let reply = "<send_user_message_question_reply>\n[{\"question\":\"删吗\",\"answer\":\"删\"}]\n</send_user_message_question_reply>\n";
    assert_eq!(spoken(&[reply], CODEX_NOISE), "删");
    assert_eq!(codex_title("迁移域名", "x", "y"), "迁移域名");
    assert_eq!(codex_title("", "# Files mentioned", files), "看看这张图");
    assert_eq!(
        codex_title("", "<system-reminder>", &format!("{reminder}\n开工")),
        "开工"
    );
}
#[test]
fn ids_and_stored_paths_cannot_leave_the_stores() {
    let d = tempfile::tempdir().unwrap();
    let rollout = codex_fixture(d.path());
    claude_fixture(d.path());
    let r = roots(d.path());
    assert!(transcript(&r, "codex", "exec-1", MESSAGE_LIMIT).is_err());
    assert!(transcript(&r, "claude", "../../etc/passwd", MESSAGE_LIMIT).is_err());
    assert!(transcript(&r, "claude", "missing", MESSAGE_LIMIT).is_err());
    assert!(transcript(&r, "other", "x", MESSAGE_LIMIT).is_err());
    fs::remove_file(rollout).unwrap();
    let gone = transcript(&r, "codex", "real-1", MESSAGE_LIMIT).unwrap_err();
    assert!(gone.contains("排查日志"), "{gone}");
}
#[test]
fn long_transcripts_keep_the_newest_messages() {
    let mut t = Transcript::new(MESSAGE_LIMIT);
    for i in 0..MESSAGE_LIMIT + 2 {
        t.push(
            if i % 2 == 0 { "user" } else { "assistant" },
            i.to_string(),
            String::new(),
        );
    }
    let messages = t.json();
    assert_eq!(messages.len(), MESSAGE_LIMIT);
    assert_eq!(messages[0]["text"], "2");
    let mut t = Transcript::new(MESSAGE_LIMIT);
    t.push("assistant", "a".into(), "2026-11-13 07:19".into());
    t.push("assistant", "b".into(), "2026-11-13 07:20".into());
    assert_eq!(
        t.json(),
        vec![json!({"role":"assistant","text":"a\n\nb","at":"2026-11-13 07:19"})]
    );
    let mut t = Transcript::new(MESSAGE_LIMIT);
    t.push("user", "中".repeat(TEXT_LIMIT), String::new());
    assert!(t.json()[0]["text"].as_str().unwrap().len() <= TEXT_LIMIT + 3);
}
#[test]
fn oversized_lines_are_skipped_without_losing_the_rest() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("big.jsonl");
    let big = "x".repeat(LINE_LIMIT + 10);
    fs::write(&path, format!("first\n{big}\nlast")).unwrap();
    let mut seen = Vec::new();
    each_line(&path, |l| {
        seen.push(String::from_utf8_lossy(l).into_owned())
    })
    .unwrap();
    assert_eq!(seen, vec!["first", "last"]);
}
#[test]
fn every_transcript_a_list_read_is_known_to_the_next() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("claude/projects/p");
    fs::create_dir_all(&dir).unwrap();
    for n in 0..300 {
        let line = json!({"type":"user","cwd":"/work","message":{"content":format!("chat {n}")}});
        fs::write(dir.join(format!("s{n}.jsonl")), line.to_string()).unwrap();
    }
    let dir = dir.canonicalize().unwrap();
    let list = || list_claude(&d.path().join("claude"), d.path()).len();
    let known = || {
        let known = sources::HEADS.lock().unwrap();
        known.keys().filter(|path| path.starts_with(&dir)).count()
    };
    assert_eq!((list(), known()), (300, 300));
    fs::remove_file(dir.join("s0.jsonl")).unwrap();
    assert_eq!((list(), known()), (299, 299));
}
#[test]
fn very_long_sessions_are_listed_from_their_two_ends() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("claude/projects/p");
    fs::create_dir_all(&dir).unwrap();
    let first =
        json!({"type":"user","cwd":"/work","entrypoint":"cli","message":{"content":"开头"}});
    let filler = json!({"type":"attachment","x":"y".repeat(1000)}).to_string();
    let title = json!({"type":"ai-title","aiTitle":"结尾的标题"});
    let mut body = vec![first.to_string()];
    body.extend(std::iter::repeat_n(filler, 800));
    body.push(title.to_string());
    fs::write(dir.join("long.jsonl"), body.join("\n")).unwrap();
    let info = claude_head(&dir.join("long.jsonl"));
    assert_eq!(claude_title(&info), "结尾的标题");
    assert_eq!(info.first.as_deref(), Some("开头"));
}

#[cfg(unix)]
#[test]
fn symlinked_workspace_roots_and_deleted_child_cwds_still_count_as_automated() {
    let d = tempfile::tempdir().unwrap();
    let real_own = d.path().join("real-workspaces");
    let bot_dir = real_own.join("bot-a");
    fs::create_dir_all(&bot_dir).unwrap();
    let sym_own = d.path().join("linked-workspaces");
    std::os::unix::fs::symlink(&real_own, &sym_own).unwrap();

    let canonical_own = real_own.canonicalize().unwrap();
    let sym_bot = sym_own.join("bot-a");
    assert!(under(&canonical_own, sym_bot.to_str()));
    assert!(under(&sym_own, canonical_own.join("bot-a").to_str()));

    // Even after the child bot workspace is deleted, its symlinked parent still resolves to `canonical_own`.
    fs::remove_dir(&bot_dir).unwrap();
    assert!(under(&canonical_own, sym_bot.to_str()));

    // A sibling outside `own` via `..` must not match `own`.
    let escaped = sym_own.join("../outside-project");
    assert!(!under(&canonical_own, escaped.to_str()));
}

#[test]
fn claude_head_extracts_cwd_when_first_line_exceeds_sample_bytes() {
    let d = tempfile::tempdir().unwrap();
    let own = d.path().join("bot-workspaces");
    let bot_cwd = own.join("bot-big");
    fs::create_dir_all(&bot_cwd).unwrap();
    let dir = d.path().join("claude/projects/p");
    fs::create_dir_all(&dir).unwrap();

    let huge_payload = "x".repeat(SAMPLE_BYTES as usize + 64 * 1024);
    let line1 = json!({
        "type": "user",
        "cwd": bot_cwd.to_str().unwrap(),
        "entrypoint": "cli",
        "message": {"content": format!("review payload {huge_payload}")}
    })
    .to_string();
    let line2 = json!({"type": "custom-title", "customTitle": "Big First Line"}).to_string();
    let file = dir.join("big-session.jsonl");
    fs::write(&file, format!("{line1}\n{line2}\n")).unwrap();

    let info = claude_head(&file);
    assert_eq!(info.cwd.as_deref(), bot_cwd.to_str());
    assert_eq!(claude_title(&info), "Big First Line");

    // Because `cwd` was recovered from the >256 KiB first line, listing hides it under `own`.
    let found = listing(
        &roots(d.path()),
        &own.canonicalize().unwrap(),
        "claude",
        "",
        false,
    );
    assert_eq!(found["chats"], json!([]));
    assert_eq!(found["hidden_automated"], 1);
}

#[cfg(unix)]
#[test]
fn claude_files_reject_symlinks_escaping_canonical_claude_root() {
    let d = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let outside_session = outside.path().join("leaked-session.jsonl");
    fs::write(
        &outside_session,
        json!({
            "type": "user",
            "cwd": "/Users/owner/app",
            "entrypoint": "claude-desktop",
            "message": {"content": "outside secret"}
        })
        .to_string(),
    )
    .unwrap();

    let projects = d.path().join("claude/projects");
    fs::create_dir_all(&projects).unwrap();
    // Symlink an entire project directory to `outside`.
    std::os::unix::fs::symlink(outside.path(), projects.join("-outside-escape")).unwrap();
    // Also symlink a single jsonl file inside a real project directory to `outside_session`.
    let real_proj = projects.join("-real-proj");
    fs::create_dir_all(&real_proj).unwrap();
    std::os::unix::fs::symlink(&outside_session, real_proj.join("file-escape.jsonl")).unwrap();

    let r = roots(d.path());
    let listed = listing(&r, &d.path().join("own"), "claude", "", true);
    assert_eq!(listed["chats"], json!([]));
    assert!(transcript(&r, "claude", "leaked-session", MESSAGE_LIMIT).is_err());
    assert!(transcript(&r, "claude", "file-escape", MESSAGE_LIMIT).is_err());
}

#[cfg(unix)]
#[test]
fn a_claude_projects_folder_moved_to_another_disk_is_still_listed() {
    let d = tempfile::tempdir().unwrap();
    let disk = tempfile::tempdir().unwrap();
    let moved = disk.path().join("claude-projects");
    fs::create_dir_all(moved.join("-home-me-app")).unwrap();
    fs::write(
        moved.join("-home-me-app/moved.jsonl"),
        json!({"type":"user","cwd":"/home/me/app","entrypoint":"cli","message":{"content":"hello"}})
            .to_string(),
    )
    .unwrap();
    fs::create_dir_all(d.path().join("claude")).unwrap();
    std::os::unix::fs::symlink(&moved, d.path().join("claude/projects")).unwrap();
    let listed = listing(&roots(d.path()), &d.path().join("own"), "claude", "", true);
    assert_eq!(listed["chats"].as_array().unwrap().len(), 1, "{listed}");
}
