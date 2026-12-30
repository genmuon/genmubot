use super::*;
use rune::{Env, Runtime};
use serde_json::json;

#[test]
fn checks_fold_retries_but_keep_all_attempts_inside_developer_details() {
    let mut s = State {
        developer: false,
        ..State::default()
    };
    let change = json!({"task_id":"t", "result":{"checks":[
        {"command":"cargo test","passed":false},
        {"command":"cargo check","passed":false},
        {"command":"cargo test","passed":true}
    ]}});
    let compact = shown(&s, &change).unwrap();
    assert_eq!(
        latest_checks(&compact["result"])
            .filter(|passed| !passed)
            .count(),
        1
    );
    assert!(!compact.to_string().contains("cargo"));
    s.developer = true;
    let full = shown(&s, &change).unwrap();
    assert_eq!(
        latest_checks(&full["result"])
            .filter(|passed| !passed)
            .count(),
        1
    );
    assert_eq!(full["result"]["checks"].as_array().unwrap().len(), 3);
}

#[test]
fn github_preview_click_opens_only_a_freshly_approved_link_for_the_same_revision() {
    const URL: &str = "https://github.com/team/website/pull/17";
    const OLD: &str = "https://preview.example.com/old";
    const FRESH: &str = "https://preview.example.com/fresh";
    let mut state = State {
        ready: true,
        selected: Some("bot".into()),
        boot: json!({"team":{}}),
        ..State::default()
    };
    let path = ci_path(&state, "turn", URL).unwrap();
    state.panel_cache.insert(
        path.clone(),
        json!({"head_sha":"current","preview":{"status":"ready","url":OLD}}),
    );
    let mut runtime = Runtime::new(
        state,
        |s, _| github_ci(s, &crate::theme::kit(false), "ci", "turn", URL).unwrap_or_else(col),
        (390.0, 260.0),
        Env::new(false, 1.0),
    );
    runtime.frame(0.0);
    let (x, y) = runtime.find("ci-preview").unwrap();
    runtime.pointer_down(x, y);
    runtime.pointer_up(x, y);
    runtime.frame(0.0);
    let [Action::ReadGithubPreview(read)] = &runtime.state.actions[..] else {
        panic!("the click must ask for a fresh preview");
    };
    let read = read.clone();
    assert!(runtime.state.panel_cache[&path].is_null());

    let fresh = json!({"head_sha":"current","preview":{"status":"ready","url":FRESH}});
    let mut changed = fresh.clone();
    changed["head_sha"] = json!("changed");
    for answer in [
        Err("PR closed".into()),
        Ok(json!({"head_sha":"current","preview":{"status":"private_repository"}})),
        Ok(json!({"head_sha":"current"})),
        Ok(changed.clone()),
    ] {
        runtime.state.panel_cache.insert(path.clone(), Value::Null);
        assert_eq!(
            github_preview_answered(&mut runtime.state, read.clone(), answer),
            None
        );
    }
    assert_eq!(runtime.state.panel_cache[&path], changed);
    runtime.state.panel_cache.insert(path.clone(), Value::Null);
    assert_eq!(
        github_preview_answered(&mut runtime.state, read.clone(), Ok(fresh.clone())),
        Some(FRESH.into()),
    );
    assert_eq!(
        github_preview_answered(&mut runtime.state, read.clone(), Ok(fresh.clone())),
        None
    );
    runtime.state.panel_cache.insert(path.clone(), Value::Null);
    runtime.state.begin_chat_view();
    assert_eq!(
        github_preview_answered(&mut runtime.state, read, Ok(fresh)),
        None
    );
    assert!(!runtime.state.panel_cache.contains_key(&path));
}

#[test]
fn github_preview_opens_from_its_result_card_and_hides_the_link_without_access() {
    const URL: &str = "https://github.com/org/project/pull/10";
    const LINK: &str =
        "https://preview.example.com/builds/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/";
    let mut state = State {
        ready: true,
        selected: Some("bot".into()),
        boot: json!({"team":{"me":"alice"}}),
        messages: vec![
            json!({"task_id":"turn","role":"user","author":{"user":"alice"}}),
            json!({"task_id":"turn","role":"assistant","result":{"pulls":[{"url":URL,"verified":true}]}}),
        ],
        ..State::default()
    };
    let path = ci_path(&state, "turn", URL).unwrap();
    assert!(path.ends_with("&preview_only=true"));
    let ready = json!({
        "head_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "status":"failed",
        "checks":[{"name":"Unit tests","status":"failed"}],
        "preview":{"status":"ready","url":LINK},
    });
    state.panel_cache.insert(path.clone(), ready.clone());
    let mut runtime = Runtime::new(
        state,
        |s, _| list(s, &s.messages[1], &crate::theme::kit(false)),
        (390.0, 260.0),
        Env::new(false, 1.0),
    );
    let preview = "changes-turn-ci-0-preview";
    let checks = |rt: &Runtime<State>| {
        rt.elements().iter().any(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.starts_with("Unit tests"))
        })
    };
    runtime.frame(0.0);
    assert!(!checks(&runtime));
    let (x, y) = runtime.find(preview).unwrap();
    runtime.pointer_down(x, y);
    runtime.pointer_up(x, y);
    runtime.frame(0.0);
    let [Action::ReadGithubPreview(read)] = runtime.state.actions.as_slice() else {
        panic!("opening the preview must revalidate the result");
    };
    let read = read.clone();
    assert_eq!(
        github_preview_answered(&mut runtime.state, read, Ok(ready.clone())).as_deref(),
        Some(LINK)
    );

    runtime.update(|s, _| s.developer = true);
    let checks_path = ci_path(&runtime.state, "turn", URL).unwrap();
    assert_ne!(checks_path, path);
    runtime.frame(0.0);
    assert!(!checks(&runtime));
    runtime.update(|s, _| {
        s.panel_cache.insert(checks_path.clone(), ready.clone());
    });
    runtime.frame(0.0);
    assert!(runtime.find(preview).is_some());
    assert!(checks(&runtime));

    runtime.update(|s, _| {
        s.developer = false;
        s.panel_cache.insert(
            path.clone(),
            json!({"preview":{"status":"private_repository"}}),
        );
    });
    runtime.frame(0.0);
    assert!(runtime.find(preview).is_none());
    assert!(runtime.elements().iter().any(|element| {
        element.text.as_deref() == Some(tr("预览访问尚未验证").as_str())
    }));

    // Shared team thread allows another member to see and open the preview.
    runtime.update(|s, _| {
        s.boot["team"]["me"] = json!("brian");
        s.thread = None;
        s.panel_cache.insert(path.clone(), ready.clone());
    });
    runtime.frame(0.0);
    assert!(runtime.find(preview).is_some());
    assert!(runtime.find("changes-turn-ci-0-refresh").is_some());

    // Private u-* tab keeps another member from seeing the author's preview.
    runtime.update(|s, _| {
        s.thread = Some("u-alice-bot".into());
        s.panel_cache.insert(path.clone(), ready);
    });
    runtime.frame(0.0);
    assert!(runtime.find(preview).is_none());
    assert!(runtime.find("changes-turn-ci-0-refresh").is_none());
}

#[test]
fn inline_turn_row_shows_view_pr_and_preview_controls_in_personal_and_shared_team_modes() {
    const URL: &str = "https://github.com/me/site/pull/42";
    const PREVIEW: &str = "https://preview.example.com/pr-42/";

    let mut state = State {
        ready: true,
        selected: Some("bot-1".into()),
        messages: vec![json!({
            "role": "changes",
            "task_id": "t42",
            "result": {
                "pulls": [
                    {"url": URL, "verified": true},
                    {"url": "https://github.com/me/site/pull/99", "verified": false},
                ]
            }
        })],
        ..State::default()
    };
    let path = ci_path(&state, "t42", URL).unwrap();
    let ready = json!({
        "state": "OPEN",
        "head_sha": "sha111",
        "preview": {"status": "ready", "url": PREVIEW},
    });
    state.panel_cache.insert(path.clone(), ready.clone());

    let mut rt = Runtime::new(
        state,
        |s, _| {
            let k = crate::theme::kit(false);
            let changes = s.messages.iter().find(|m| m["role"] == "changes").unwrap();
            let (head, files) = line(s, changes, &k);
            col().w_full().child(head).children(files)
        },
        (720.0, 260.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("changes-t42-view-pr-0").is_some());
    assert!(rt.find("changes-t42-inline-preview-0").is_some());
    assert!(rt.find("changes-t42-view-pr-1").is_none());
    assert!(rt.find("changes-t42-inline-preview-1").is_none());

    let (vx, vy) = rt.find("changes-t42-view-pr-0").unwrap();
    rt.pointer_down(vx, vy);
    rt.pointer_up(vx, vy);
    rt.frame(0.0);
    assert!(
        rt.state
            .connector_widgets
            .reading
            .contains("/project-updates/pull?repo=me%2Fsite&number=42")
    );
    rt.update(|s, _| s.actions.clear());

    let (px, py) = rt.find("changes-t42-inline-preview-0").unwrap();
    rt.pointer_down(px, py);
    rt.pointer_up(px, py);
    rt.frame(0.0);
    let [Action::ReadGithubPreview(read)] = rt.state.actions.as_slice() else {
        panic!("clicking inline 打开预览 must revalidate head_sha");
    };
    let read = read.clone();
    let mut stale = ready.clone();
    stale["head_sha"] = json!("sha222");
    assert_eq!(
        github_preview_answered(&mut rt.state, read.clone(), Ok(stale)),
        None
    );
    rt.state.panel_cache.insert(path.clone(), Value::Null);
    assert_eq!(
        github_preview_answered(&mut rt.state, read, Ok(ready.clone())).as_deref(),
        Some(PREVIEW)
    );

    // Pending & failed statuses render inline badges; closed/disabled hide inline preview.
    for (status, expected_text) in [
        ("pending", Some(tr("预览构建中"))),
        ("failed", Some(tr("预览失败"))),
        ("disabled", None),
        ("closed", None),
    ] {
        rt.update(|s, _| {
            s.panel_cache.insert(
                path.clone(),
                json!({"state": "OPEN", "head_sha": "sha111", "preview": {"status": status}}),
            );
        });
        rt.frame(0.0);
        if let Some(label) = expected_text {
            assert!(rt.find("changes-t42-inline-preview-0").is_some());
            assert!(
                rt.elements()
                    .iter()
                    .any(|el| el.text.as_deref() == Some(label.as_str())),
                "{status}"
            );
        } else {
            assert!(
                rt.find("changes-t42-inline-preview-0").is_none(),
                "{status}"
            );
        }
    }

    rt.update(|s, _| {
        s.boot = json!({"team": {"me": "brian"}});
        s.thread = None;
        s.messages.insert(
            0,
            json!({"task_id": "t42", "role": "user", "author": {"user": "alice"}}),
        );
        s.panel_cache.insert(path.clone(), ready);
        s.actions.clear();
    });
    rt.frame(0.0);
    assert!(rt.find("changes-t42-inline-preview-0").is_some());
    let (vx, vy) = rt.find("changes-t42-view-pr-0").unwrap();
    rt.pointer_down(vx, vy);
    rt.pointer_up(vx, vy);
    rt.frame(0.0);
    assert!(
        rt.state
            .connector_widgets
            .reading
            .contains("/team/project-updates/pull?repo=me%2Fsite&number=42")
    );
}

#[test]
fn preview_poll_rechecks_links_and_private_authors_without_reindexing_on_ticks() {
    const URL: &str = "https://github.com/team/website/pull/17";
    for versioned in [false, true] {
        super::super::timeline::reset_timeline_index_cache_for_test();
        let stamp = |n| versioned.then_some((1, n));
        let mut s = State {
            ready: true,
            backend_session: Some(1),
            selected: Some("bot".into()),
            thread: Some("u-private".into()),
            boot: json!({"team":{"me":"a"}}),
            chat_ui_fingerprint: stamp(1),
            messages: vec![
                json!({"role":"user","task_id":"t","author":{"user":"a"}}),
                json!({"role":"assistant","task_id":"t"}),
            ],
            ..State::default()
        };
        let now = Instant::now();
        let mut tx = rune::Tx::default();
        poll(&mut s, now, &mut tx);
        assert!(s.actions.is_empty());
        s.messages[1]["result"] = json!({"pulls":[{"url":URL,"verified":false}]});
        s.chat_ui_fingerprint = stamp(2);
        poll(&mut s, now, &mut tx);
        assert!(s.actions.is_empty());
        s.messages[1]["result"]["pulls"][0]["verified"] = json!(true);
        s.chat_ui_fingerprint = stamp(3);
        s.boot["team"]["me"] = json!("b");
        poll(&mut s, now, &mut tx);
        assert!(s.actions.is_empty());
        s.boot["team"]["me"] = json!("a");
        poll(&mut s, now, &mut tx);
        assert_eq!(s.actions.len(), 1);
        s.actions.clear();
        let path = ci_path(&s, "t", URL).unwrap();
        s.panel_cache
            .insert(path.clone(), json!({"preview":{"status":"pending"}}));
        ci_answered(&mut s, &path, now);
        let builds = super::super::timeline::timeline_index_build_count();
        assert_eq!(builds, if versioned { 2 } else { 0 });
        poll(&mut s, now + Duration::from_secs(1), &mut tx);
        assert_eq!(builds, super::super::timeline::timeline_index_build_count());
        s.messages[0]["author"]["user"] = json!("b");
        s.chat_ui_fingerprint = stamp(4);
        poll(&mut s, now + Duration::from_secs(9), &mut tx);
        assert!(s.actions.is_empty());
        assert!(!s.preview_polls.pending.contains_key(&path));
        assert!(ci_path(&s, "t", URL).is_none());
        s.messages[0]["task_id"] = json!("other");
        s.chat_ui_fingerprint = stamp(5);
        assert!(ci_path(&s, "t", URL).is_some());
    }
}

#[test]
fn auto_poll_fetches_recent_verified_pr_and_backs_off_while_pending() {
    let read_paths = |actions: &mut Vec<Action>| -> Vec<String> {
        actions
            .drain(..)
            .filter_map(|a| match a {
                Action::ReadPanel(p) => Some(p),
                Action::Scoped { action, .. } => match *action {
                    Action::ReadPanel(p) => Some(p),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    };
    let mut s = State {
            ready: true,
            backend_session: Some(1),
            selected: Some("bot-1".into()),
            messages: (1..=5)
                .map(|i| {
                    json!({
                        "role": "changes",
                        "task_id": format!("t{i}"),
                        "result": {"pulls": [{"url": format!("https://github.com/org/app/pull/{i}"), "verified": true}]}
                    })
                })
                .collect(),
            ..State::default()
        };
    let t0 = Instant::now();
    let mut tx = rune::Tx::default();
    poll(&mut s, t0, &mut tx);
    // Bounded to the 3 most recent verified PRs (t5, t4, t3).
    let initial_reads = read_paths(&mut s.actions);
    assert_eq!(initial_reads.len(), MAX_AUTO_INITIAL_TURNS);
    assert!(initial_reads[0].contains("/turns/t5/"));
    assert!(initial_reads[2].contains("/turns/t3/"));

    // Answer t5 as pending, t4 as ready, t3 as disabled.
    let p5 = initial_reads[0].clone();
    let p4 = initial_reads[1].clone();
    let p3 = initial_reads[2].clone();
    s.panel_cache.insert(
        p5.clone(),
        json!({"state":"OPEN","head_sha":"aaa","preview":{"status":"pending"}}),
    );
    s.panel_cache.insert(
            p4.clone(),
            json!({"state":"OPEN","head_sha":"bbb","preview":{"status":"ready","url":"https://preview.example.com/4"}}),
        );
    s.panel_cache.insert(
        p3.clone(),
        json!({"state":"OPEN","head_sha":"ccc","preview":{"status":"disabled"}}),
    );
    ci_answered(&mut s, &p5, t0);
    ci_answered(&mut s, &p4, t0);
    ci_answered(&mut s, &p3, t0);

    // Before 8s: no poll fired yet.
    poll(&mut s, t0 + Duration::from_secs(7), &mut tx);
    assert!(s.actions.is_empty());

    // At 8s: first pending refresh fires ONLY for p5.
    poll(&mut s, t0 + Duration::from_secs(8), &mut tx);
    assert_eq!(read_paths(&mut s.actions), vec![p5.clone()]);

    // Still pending after reply at t0 + 8s -> next backoff is 15s (due at t0 + 23s).
    let t1 = t0 + Duration::from_secs(8);
    ci_answered(&mut s, &p5, t1);
    poll(&mut s, t1 + Duration::from_secs(14), &mut tx);
    assert!(s.actions.is_empty());
    poll(&mut s, t1 + Duration::from_secs(15), &mut tx);
    assert_eq!(read_paths(&mut s.actions), vec![p5.clone()]);

    // Once status becomes ready, polling stops completely.
    let t2 = t1 + Duration::from_secs(15);
    s.panel_cache.insert(
            p5.clone(),
            json!({"state":"OPEN","head_sha":"aaa","preview":{"status":"ready","url":"https://preview.example.com/5"}}),
        );
    ci_answered(&mut s, &p5, t2);
    poll(&mut s, t2 + Duration::from_secs(60), &mut tx);
    assert!(s.actions.is_empty());
}

#[test]
fn preview_poll_stops_permanently_after_max_pending_polls() {
    let read_paths = |actions: &mut Vec<Action>| -> Vec<String> {
        actions
            .drain(..)
            .filter_map(|a| match a {
                Action::ReadPanel(p) => Some(p),
                Action::Scoped { action, .. } => match *action {
                    Action::ReadPanel(p) => Some(p),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    };
    let mut s = State {
        ready: true,
        backend_session: Some(1),
        selected: Some("bot-1".into()),
        messages: vec![json!({
            "role": "changes",
            "task_id": "t1",
            "result": {"pulls": [{"url": "https://github.com/org/app/pull/1", "verified": true}]}
        })],
        ..State::default()
    };
    let mut now = Instant::now();
    let mut tx = rune::Tx::default();

    poll(&mut s, now, &mut tx);
    let initial = read_paths(&mut s.actions);
    assert_eq!(initial.len(), 1);
    let path = initial[0].clone();
    let pending_reply =
        json!({"state": "OPEN", "head_sha": "aaa", "preview": {"status": "pending"}});
    s.panel_cache.insert(path.clone(), pending_reply.clone());
    ci_answered(&mut s, &path, now);

    for attempt in 0..MAX_PENDING_POLLS {
        now += pending_backoff(attempt);
        poll(&mut s, now, &mut tx);
        assert_eq!(
            read_paths(&mut s.actions),
            vec![path.clone()],
            "expected pending poll #{attempt}"
        );
        s.panel_cache.insert(path.clone(), pending_reply.clone());
        ci_answered(&mut s, &path, now);
    }

    for extra in 0..5 {
        now += Duration::from_secs(60);
        poll(&mut s, now, &mut tx);
        assert!(
            s.actions.is_empty(),
            "polling must stay stopped after MAX_PENDING_POLLS (extra tick {extra})"
        );
    }
}

#[test]
fn diff_note_by_keyboard() {
    let mut rt = Runtime::new(
        State {
            developer: true,
            ..State::default()
        },
        |s, _| {
            let k = crate::theme::kit(false);
            diff_interactive(s, &k, "diff", "t1", "lib.rs", "@@ -0,0 +1 @@\n+new")
        },
        (480.0, 320.0),
        Env::new(false, 1.0),
    );
    rt.set_full_keyboard_access(true);
    rt.window_focus(true);
    rt.frame(0.0);
    let line = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("diff-line-1"))
        .unwrap();
    assert_eq!(line.role, "button");
    assert!(line.focusable);
    assert!(line.label.as_deref().is_some_and(|v| v.contains("lib.rs")));
    assert_eq!(line.expanded, Some(false));
    rt.key(rune::KeyEvent::from(rune::Key::Tab));
    rt.frame(0.0);
    rt.key(rune::KeyEvent::from(rune::Key::Text(" ".into())));
    rt.frame(0.0);
    assert!(rt.find("diff-note-diff-1-bar").is_some());
}

#[test]
fn diff_interactive_line_click_stages_reply_and_sends_and_the_summary_opens_changes_tab() {
    let state = State {
        developer: true,
        fixture: true,
        ready: true,
        backend_session: Some(1),
        selected: Some("bot-1".into()),
        bots: vec![json!({"id":"bot-1"})],
        messages: vec![json!({
            "role": "changes",
            "task_id": "t1",
            "files": [{
                "path": "src/lib.rs",
                "added": 1,
                "removed": 1,
                "diff": "@@ -10,2 +10,2 @@\n keep\n-old_fn()\n+new_fn()\n"
            }]
        })],
        ..State::default()
    };
    assert_eq!(
        side_turns(&state)
            .next()
            .and_then(|(m, _, _)| m["task_id"].as_str()),
        Some("t1")
    );

    let mut rt = Runtime::new(
        state,
        |s, _| {
            let k = crate::theme::kit(false);
            let m = &s.messages[0];
            col()
                .w_full()
                .child(line(s, m, &k).0)
                .child(listed(side_list(s, m, &k)))
        },
        (720.0, 480.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    let (sx, sy) = rt.find("changes-t1").unwrap();
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.0);
    assert!(rt.state.chat_side);
    assert_eq!(rt.state.chat_side_tab, crate::model::ChatSideTab::Changes);

    // Clicking the added line ("+new_fn()", index 3) opens the inline annotation bar.
    let (lx, ly) = rt.find("side-changes-t1-src/lib.rs-line-3").unwrap();
    rt.pointer_down(lx, ly);
    rt.pointer_up(lx, ly);
    rt.frame(0.0);
    let note_key = "diff-note-side-changes-t1-src/lib.rs-11";
    assert!(rt.state.edits.contains_key(note_key));
    assert!(rt.find(&format!("{note_key}-bar")).is_some());

    rt.update(|s, _| {
        s.edits
            .insert(note_key.into(), rune::TextEdit::new("请把这里改成异步调用"));
    });
    rt.settle_all();
    rt.frame(0.0);
    let (bx, by) = rt.find(&format!("{note_key}-send")).unwrap();
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    rt.frame(0.0);

    assert!(!rt.state.edits.contains_key(note_key));
    let sent = rt.state.actions.iter().find_map(|a| match a {
        Action::Send { snapshot, .. } => Some(snapshot),
        Action::Scoped { action, .. } => match action.as_ref() {
            Action::Send { snapshot, .. } => Some(snapshot),
            _ => None,
        },
        _ => None,
    });
    let snapshot = sent.expect("submitting diff note must queue a send");
    assert_eq!(snapshot.original_text, "请把这里改成异步调用");
    let reply = snapshot
        .references
        .reply
        .as_ref()
        .expect("send must carry quoted diff line reply");
    assert_eq!(reply.entry, 0);
    assert_eq!(reply.from, crate::composition::ReplyFrom::Selection);
    assert_eq!(reply.name.as_deref(), Some("src/lib.rs:11"));
    assert!(reply.text.contains("+new_fn()"));
}

#[test]
fn submit_diff_note_preserves_unsent_draft_and_never_replaces_editing_turn() {
    // Case 1: Non-empty composer draft must not be clobbered or auto-sent.
    let mut s = State {
        developer: true,
        ready: true,
        backend_session: Some(1),
        selected: Some("bot-1".into()),
        composer: rune::TextEdit::new("先别发，还有一句话"),
        ..State::default()
    };
    let note_key = "diff-note-changes-t1-src/lib.rs-11";
    s.edits
        .insert(note_key.into(), rune::TextEdit::new("顺便把这里改掉"));

    submit_diff_note(&mut s, note_key, "src/lib.rs:11", "+new_fn()");

    assert!(!s.edits.contains_key(note_key));
    assert!(
        s.actions.is_empty(),
        "non-empty draft must not auto-send diff note"
    );
    assert!(s.composer.text.contains("先别发，还有一句话"));
    assert!(s.composer.text.contains("顺便把这里改掉"));
    assert!(s.composer.focused);
    assert_eq!(
        s.selected_references().reply.and_then(|reply| reply.name),
        Some("src/lib.rs:11".into())
    );

    // Case 2: Active editing_turn (even with empty composer) must not auto-send or emit replaces.
    let mut s2 = State {
        developer: true,
        ready: true,
        backend_session: Some(1),
        selected: Some("bot-1".into()),
        composer: rune::TextEdit::new(""),
        editing_turn: Some(crate::model::TurnEdit {
            conversation: crate::composition::Conversation::new("bot-1", None),
            task: "turn-orig".into(),
            original: String::new(),
            saved_text: String::new(),
            saved_references: crate::composition::References::default(),
            saved_attachments: Vec::new(),
            saved_repositories: Vec::new(),
        }),
        ..State::default()
    };
    s2.edits
        .insert(note_key.into(), rune::TextEdit::new("改成非阻塞"));

    submit_diff_note(&mut s2, note_key, "src/lib.rs:11", "+new_fn()");

    assert!(!s2.edits.contains_key(note_key));
    assert!(
        !s2.actions.iter().any(|a| matches!(
            a,
            Action::Send { snapshot, .. } if snapshot.replaces.is_some()
        )),
        "active editing_turn must never emit replaces via submit_diff_note"
    );
    assert!(
        s2.actions.is_empty(),
        "active editing_turn must not auto-send"
    );
    assert_eq!(s2.composer.text, "改成非阻塞");
    assert!(s2.composer.focused);
}

#[test]
fn selective_revert_cumulative_preview_and_reapply_ui_flow() {
    let now_ts = chrono::Utc::now().to_rfc3339();
    let state = State {
        developer: true,
        ready: true,
        backend_session: Some(1),
        selected: Some("bot-1".into()),
        messages: vec![
            json!({
                "role": "user",
                "task_id": "t1",
                "text": "修复登录超时并添加重试逻辑",
                "created_at": now_ts
            }),
            json!({
                "role": "changes",
                "task_id": "t1",
                "created_at": now_ts,
                "files": [
                    {"path": "src/a.rs", "added": 2, "removed": 0},
                    {"path": "src/b.rs", "added": 1, "removed": 1}
                ]
            }),
            json!({
                "role": "changes",
                "task_id": "t2",
                "files": [
                    {"path": "src/c.rs", "added": 3, "removed": 0},
                    {"path": "src/d.rs", "added": 1, "removed": 0}
                ],
                "reverted_files": ["src/c.rs"]
            }),
        ],
        ..State::default()
    };

    assert_eq!(
        turn_prompt_snippet(Some(&state.messages[0])).as_deref(),
        Some("修复登录超时并添加重试逻辑")
    );
    assert_eq!(
        turn_relative_time(&state.messages[1], Some(&state.messages[0])).as_deref(),
        Some("刚刚")
    );
    assert!(has_later_changes(&state, "t1"));
    assert!(!has_later_changes(&state, "t2"));

    let mut rt = Runtime::new(
        state,
        |s, _| {
            let k = crate::theme::kit(false);
            col()
                .w_full()
                .gap(8.0)
                .child(list(s, &s.messages[1], &k))
                .child(list(s, &s.messages[2], &k))
        },
        (720.0, 600.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    fn click_key(rt: &mut Runtime<State>, key: &str) {
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }
    fn unwrap_action(a: &Action) -> &Action {
        match a {
            Action::Scoped { action, .. } => action.as_ref(),
            other => other,
        }
    }

    click_key(&mut rt, "changes-t1-src/a.rs-select");
    let expected_selected_label = genmubot_client_core::i18n::t("撤回选中 ({0})", &["1"]);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(expected_selected_label.as_str()))
    );
    click_key(&mut rt, "changes-t1-revert");
    assert!(rt.find("changes-t1-revert-go").is_some());
    // Clearing the last choice would turn a single-file revert into a whole-turn revert.
    click_key(&mut rt, "changes-t1-src/a.rs-select");
    assert!(rt.find("changes-t1-revert-go").is_none());
    assert!(rt.find("changes-t1-revert").is_some());
    assert!(rt.state.actions.is_empty());

    click_key(&mut rt, "changes-t1-src/a.rs-select");
    click_key(&mut rt, "changes-t1-revert");
    click_key(&mut rt, "changes-t1-revert-go");
    assert!(
        rt.state.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::RevertTurn(rev)
                if rev.task == "t1"
                    && rev.files == vec!["src/a.rs".to_owned()]
                    && !rev.cumulative
                    && !rev.dry_run
        )),
        "expected selective RevertTurn, actions_len={}, error={:?}",
        rt.state.actions.len(),
        rt.state.error,
    );

    rt.update(|s, _| s.actions.clear());
    click_key(&mut rt, "changes-t1-rollback-here");
    assert!(rt.state.actions.iter().any(|a| matches!(
        unwrap_action(a),
        Action::RevertTurn(rev) if rev.task == "t1" && rev.cumulative && rev.dry_run
    )));

    // Applying a dirty server dry-run response displays affected_turns count + merged changed/missing conflicts and disables confirm.
    rt.update(|s, _| {
        s.actions.clear();
        apply_preview(
            s,
            "bot-1",
            "t1",
            Ok(json!({
                "ok": true,
                "dry_run": true,
                "clean": false,
                "affected_turns": [
                    {"task_id": "t1", "files": ["src/a.rs", "src/b.rs"]},
                    {"task_id": "t2", "files": ["src/d.rs"]}
                ],
                "changed": ["src/c.rs"],
                "missing": ["src/e.rs"],
                "files": ["src/a.rs", "src/b.rs", "src/d.rs"]
            })),
        );
    });
    rt.frame(0.0);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref().is_some_and(|t| t.contains("2")))
    );
    assert!(rt.elements().iter().any(|e| {
        e.text
            .as_deref()
            .is_some_and(|t| t.contains("src/c.rs") && t.contains("src/e.rs"))
    }));
    click_key(&mut rt, "changes-t1-rollback-confirm");
    assert!(
        rt.state.actions.is_empty(),
        "dirty dry-run preview must keep rollback-confirm disabled"
    );
    assert!(rt.state.changes.preview.is_some());

    // Applying a clean server dry-run response enables confirm and dispatches cumulative revert.
    rt.update(|s, _| {
        s.actions.clear();
        apply_preview(
            s,
            "bot-1",
            "t1",
            Ok(json!({
                "ok": true,
                "dry_run": true,
                "clean": true,
                "affected_turns": [
                    {"task_id": "t1", "files": ["src/a.rs", "src/b.rs"]},
                    {"task_id": "t2", "files": ["src/d.rs"]}
                ],
                "changed": [],
                "missing": [],
                "files": ["src/a.rs", "src/b.rs", "src/d.rs"]
            })),
        );
    });
    rt.frame(0.0);
    click_key(&mut rt, "changes-t1-rollback-confirm");
    assert!(rt.state.actions.iter().any(|a| matches!(
        unwrap_action(a),
        Action::RevertTurn(rev) if rev.task == "t1" && rev.cumulative && !rev.dry_run
    )));
    assert!(rt.state.changes.preview.is_none());

    rt.update(|s, _| s.actions.clear());
    click_key(&mut rt, "changes-t2-reapply");
    assert!(rt.state.actions.iter().any(|a| matches!(
        unwrap_action(a),
        Action::ReapplyTurn(reapply) if reapply.task == "t2" && reapply.files.is_empty()
    )));
}

#[test]
fn rollback_here_requires_revertable_files_and_later_unreverted_turn() {
    let mut s_reverted = State {
        developer: true,
        ready: true,
        backend_session: Some(1),
        selected: Some("bot-1".into()),
        messages: vec![
            json!({
                "role": "changes",
                "task_id": "t1",
                "files": [{"path": "src/a.rs", "added": 1, "removed": 0}],
                "reverted_files": ["src/a.rs"]
            }),
            json!({
                "role": "changes",
                "task_id": "t2",
                "files": [{"path": "src/b.rs", "added": 1, "removed": 0}]
            }),
        ],
        ..State::default()
    };
    assert!(has_later_changes(&s_reverted, "t1"));
    assert!(!s_reverted.queue_revert_turn_with("", Vec::new(), true, true));
    let mut rt1 = Runtime::new(
        s_reverted,
        |s, _| {
            let k = crate::theme::kit(false);
            list(s, &s.messages[0], &k)
        },
        (720.0, 300.0),
        Env::new(false, 1.0),
    );
    rt1.frame(0.0);
    assert!(
        rt1.find("changes-t1-rollback-here").is_none(),
        "fully reverted turn must not render rollback-here button"
    );

    // Case 2: t1 has un-reverted files, but later turn t2 is fully reverted -> has_later_changes is false.
    let s_later_reverted = State {
        developer: true,
        ready: true,
        backend_session: Some(1),
        selected: Some("bot-1".into()),
        messages: vec![
            json!({
                "role": "changes",
                "task_id": "t1",
                "files": [{"path": "src/a.rs", "added": 1, "removed": 0}]
            }),
            json!({
                "role": "changes",
                "task_id": "t2",
                "files": [{"path": "src/b.rs", "added": 1, "removed": 0}],
                "reverted_files": ["src/b.rs"]
            }),
        ],
        ..State::default()
    };
    assert!(!has_later_changes(&s_later_reverted, "t1"));
    let mut rt2 = Runtime::new(
        s_later_reverted,
        |s, _| {
            let k = crate::theme::kit(false);
            list(s, &s.messages[0], &k)
        },
        (720.0, 300.0),
        Env::new(false, 1.0),
    );
    rt2.frame(0.0);
    assert!(
        rt2.find("changes-t1-rollback-here").is_none(),
        "when all later turns are reverted, rollback-here must not render"
    );

    // Case 3: queue_revert_turn_with returns false when busy, so preview is not set.
    let mut busy_state = State {
        developer: true,
        ready: true,
        busy: true,
        backend_session: Some(1),
        selected: Some("bot-1".into()),
        ..State::default()
    };
    assert!(!busy_state.queue_revert_turn_with("t1", Vec::new(), true, true));
    assert!(busy_state.actions.is_empty());
}

#[test]
fn side_results_jump_to_older_checks_and_keep_pr_controls_separate() {
    const URL: &str = "https://github.com/org/project/pull/7";
    let mut s = State {
        developer: true,
        ready: true,
        selected: Some("bot".into()),
        bots: vec![json!({"id":"bot"})],
        messages: vec![
            json!({"role":"user","task_id":"t","text":"Run  tests\nonly"}),
            json!({"role":"changes","task_id":"t","result":{
                "pulls":[{"url":URL,"verified":true}],
                "checks":[{"command":"cargo test","passed":true}]
            }}),
        ],
        ..State::default()
    };
    super::island_dock::measure(&s, 1280.0, 800.0, 0.0, false);
    s.messages.extend((0..14).map(|n| {
        json!({
            "role":"changes","task_id":format!("turn-{n}"),
            "result":{"delivered":[{"id":"doc","filename":"notes.md"}]}
        })
    }));
    let path = ci_path(&s, "t", URL).unwrap();
    s.panel_cache.insert(
        path.clone(),
        json!({
            "state":"OPEN","head_sha":"current","status":"passed",
            "preview":{"status":"ready","url":"https://preview.example.com/7"}
        }),
    );
    let mut rt = Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            let (head, _) = line(s, &s.messages[1], &k);
            row()
                .child(col().w(520.0).child(head))
                .children(s.chat_side.then(|| super::chat_side::panel(s, &k, 360.0)))
        },
        (960.0, 360.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.);
    let (x, y) = rt.find("changes-t").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
    for key in ["side-changes-t-ci-0-preview", "side-changes-t-check-0"] {
        let (_, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        assert!((0.0..360.0).contains(&y), "{key} outside viewport at {y}");
    }
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref() == Some("Run tests only"))
    );
    rt.update(|s, _| {
        s.messages
            .push(json!({"role":"changes","task_id":"new","files":[{"path":"a.rs"}]}));
        s.preview_polls.in_flight.insert(path.clone());
        s.actions.clear();
        request_ci(s, &path);
        assert!(s.actions.is_empty());
    });
    rt.frame(0.);
    assert!(rt.presented("side-changes-t-check-0").is_some());
    assert!(rt.presented("side-changes-t-ci-0-preview").is_some());
}

#[test]
fn changes_unfold_in_place_only_where_there_is_no_code_tab() {
    let base = |is_narrow: bool| {
        let s = State {
            developer: true,
            ready: true,
            selected: Some("bot-1".into()),
            bots: vec![json!({"id":"bot-1"})],
            messages: vec![json!({
                "role": "changes",
                "task_id": "t-narrow",
                "files": [{"path": "src/main.rs", "added": 3, "removed": 1}]
            })],
            ..State::default()
        };
        super::island_dock::measure(
            &s,
            if is_narrow { 420.0 } else { 1280.0 },
            800.0,
            0.0,
            is_narrow,
        );
        s
    };
    let pressed = |s: State, width: f32| {
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let (head, files) = line(s, &s.messages[0], &crate::theme::kit(false));
                col().w_full().child(head).children(files)
            },
            (width, 240.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let (x, y) = rt.find("changes-t-narrow").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        let unfolded = rt.find("changes-t-narrow-src/main.rs").is_some();
        (rt.state.chat_side, unfolded)
    };
    assert_eq!(pressed(base(false), 720.0), (true, false));
    let mut room = base(false);
    room.bots[0]["members"] = json!(["member"]);
    assert_eq!(pressed(room, 720.0), (false, true));
    assert_eq!(pressed(base(true), 420.0), (false, true));
}

#[test]
fn system_origin_turns_show_snippets_and_jumped_latest_turn_stays_open_on_new_turn() {
    let s = State {
        developer: true,
        ready: true,
        chat_side: true,
        selected: Some("bot".into()),
        bots: vec![json!({"id": "bot"})],
        messages: vec![
            json!({"role": "system", "origin": "routine", "task_id": "r-1", "text": "Nightly audit check"}),
            json!({"role": "changes", "task_id": "r-1",
                "files": [{"path": "src/lib.rs", "added": 15, "removed": 1, "diff": "@@ -1 +1,2 @@\n-old\n+new\n+line"}],
                "result": {"checks": [{"command": "cargo test", "passed": false}]}
            }),
        ],
        ..State::default()
    };
    super::island_dock::measure(&s, 1280.0, 800.0, 0.0, false);
    let mut rt = Runtime::new(
        s,
        |s, _| super::chat_side::panel(s, &crate::theme::kit(false), 720.0),
        (280.0, 720.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    // The overview leaves 240pt for the summary, including totals and a failed check.
    let elements = rt.elements();
    let rect = |key: &str| {
        elements
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .rect
    };
    let task = rect("chat-side-task-r-1");
    let failed = rect("changes-r-1-failure");
    assert!(failed[0] >= task[0] && failed[0] + failed[2] <= task[0] + task[2]);
    assert!(rt.find("changes-r-1-check-0").is_none());
    let (sx, sy) = rt.find("changes-r-1").unwrap();
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    assert_eq!(rt.state.chat_side_tab, crate::model::ChatSideTab::Changes);
    assert!(rt.find("side-changes-r-1-check-0").is_some());
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref() == Some("Nightly audit check")),
        "system/routine prompt snippet should render in Changes sidebar"
    );
    assert!(rt.find("side-changes-r-1-src/lib.rs").is_some());

    // Appending a newer turn keeps the explicitly jumped-to turn `r-1` expanded.
    rt.update(|s, _| {
        s.messages.push(json!({
            "role": "changes",
            "task_id": "r-2",
            "files": [{"path": "src/next.rs", "added": 1, "removed": 0}]
        }));
    });
    rt.frame(0.0);
    assert!(rt.find("side-changes-r-1-src/lib.rs").is_some());
    let row_key = "side-changes-r-2-src/next.rs";
    assert!(rt.find(row_key).is_some());
    let path = "client/views/conversation/long_directory_name/example_test.rs";
    rt.update(|s, _| s.messages[2]["files"][0]["path"] = json!(path));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let key = format!("side-changes-r-2-{path}");
    let row = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(&key))
        .unwrap();
    assert_eq!(row.help.as_deref(), Some(path));
    assert_eq!(row.rect[3], 28.0);
}

#[test]
fn merged_site_never_reuses_a_preview_or_implies_a_public_readback() {
    let mut v = json!({"state":"merged","preview":{"status":"ready","url":"https://preview.example.com/old"}});
    assert!(!preview_is_open(&v));
    assert_eq!(
        release_lines(&v),
        [tr("PR 已合并"), tr("部署未确认"), tr("公开页面未核验")]
    );
    v["release"] = json!({"deployment":"success","public_readback":false});
    assert_eq!(
        release_lines(&v)[1..],
        [tr("部署成功"), tr("公开页面未核验")]
    );
    v["release"]["public_readback"] = true.into();
    assert_eq!(release_lines(&v)[2], tr("托管方已核验公开页面"));
    v["release"]["deployment"] = "inactive".into();
    assert_eq!(release_lines(&v)[2], tr("公开页面未核验"));
    v["state"] = "closed".into();
    assert_eq!(release_lines(&v), [tr("PR 已关闭，未合并")]);
}

#[test]
fn preview_and_release_states_fit_the_reply_even_at_phone_widths() {
    const URL: &str = "https://github.com/me/site/pull/42";
    for width in [106.0, 400.0] {
        let state = State {
            ready: true,
            selected: Some("bot-1".into()),
            messages: vec![json!({
                "role":"changes", "task_id":"t42",
                "result":{"pulls":[{"url":URL,"verified":true}]}
            })],
            ..Default::default()
        };
        let path = ci_path(&state, "t42", URL).unwrap();
        let mut rt = Runtime::new(
            state,
            |s, _| {
                let k = crate::theme::kit(false);
                let strip = bubble_strip(s, &s.messages[0], &k);
                col()
                    .w_full()
                    .child(row().w_full().min_w(0.0).flex_wrap().children(strip))
            },
            (width, 650.0),
            Env::new(false, 1.0),
        );
        for (reply, label) in [
            (
                json!({"preview":{"status":"private_repository"}}),
                "预览访问尚未验证",
            ),
            (json!({"preview":{"status":"unavailable"}}), "预览暂不可用"),
            (json!({"preview":{"status":"pending"}}), "预览构建中"),
            (json!({"preview":{"status":"failed"}}), "预览失败"),
            (json!({"state":"closed"}), "PR 已关闭，未合并"),
            (
                json!({
                    "state":"merged",
                    "release":{"deployment":"success","public_readback":true}
                }),
                "托管方已核验公开页面",
            ),
        ] {
            rt.update(|s, _| {
                s.panel_cache.insert(path.clone(), reply);
            });
            rt.frame(0.0);
            assert!(rt.find("bubble-changes-t42-open").is_some());
            assert!(rt.find("bubble-changes-t42-view-pr-0").is_some());
            let elements = rt.elements();
            assert!(
                elements
                    .iter()
                    .any(|e| e.text.as_deref() == Some(tr(label).as_str())),
                "{label}"
            );
            for e in elements {
                assert!(
                    e.rect[0] >= -0.5 && e.rect[0] + e.rect[2] <= width + 0.5,
                    "result exceeds {width}: {:?} {:?}",
                    e.text,
                    e.rect
                );
            }
        }
    }
}
