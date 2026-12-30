use super::*;
use rune::{Env, Runtime};

#[test]
fn a_few_emoji_alone_are_said_large() {
    for yes in ["👌", " 🎉🎉 ", "👍🏽", "👨‍👩‍👧", "❤️", "😀😀😀"] {
        assert!(emoji_only(yes), "{yes}");
    }
    for no in ["", "好 👌", "ok", "😀😀😀😀", "1️⃣"] {
        assert!(!emoji_only(no), "{no}");
    }
}

fn notes(s: &State, _: &mut rune::Cx<State>) -> El {
    (0..s.messages.len()).fold(col().w_full(), |page, index| {
        page.child(message_row(s, index, &crate::theme::kit(false), 1200.0))
    })
}

#[test]
fn chat_and_mail_dates_use_the_selected_month_name() {
    let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 3).unwrap();
    assert_eq!(crate::view::written_day(day, "fr", true), "3 décembre 2026");
    assert_eq!(crate::view::written_day(day, "fr", false), "3 déc.");
    assert_eq!(crate::view::written_day(day, "en", false), "Dec 3");
    assert_eq!(crate::view::written_day(day, "pl", true), "3 grudnia 2026");
    assert_eq!(crate::view::written_day(day, "ru", true), "3 декабря 2026");
    assert_eq!(crate::view::written_day(day, "ko", true), "2026년 12월 3일");
}

#[test]
fn decision_rows_recheck_access_and_expiry_when_the_timeline_is_reused() {
    reset_timeline_index_cache_for_test();
    let mut s = State {
        messages: vec![
            serde_json::json!({"role":"question","action":{"status":"pending"}}),
            serde_json::json!({"role":"user","action":{"status":"pending"}}),
            serde_json::json!({"role":"approval","action":{"status":"answered"}}),
        ],
        ..State::default()
    };
    let pending = |s: &State| {
        TimelineIndex::decisions(s)
            .rev()
            .filter_map(|(i, a)| super::super::sidebar::needs_decision(a).then_some(i))
            .collect::<Vec<_>>()
    };
    assert_eq!(pending(&s), [0]);
    s.chat_ui_fingerprint = Some((1, 1));
    assert_eq!(pending(&s), [0]);
    s.messages[0]["action"]["can_decide"] = false.into();
    s.messages[2]["action"]["status"] = "pending".into();
    s.chat_ui_fingerprint = Some((2, 1));
    assert_eq!(pending(&s), [2]);
    s.messages[2]["action"]["expires_at"] = 1.into();
    assert!(pending(&s).is_empty());
    assert_eq!(timeline_index_build_count(), 1);
    s.messages[1]["role"] = "approval".into();
    s.chat_ui_fingerprint = Some((3, 1));
    assert_eq!(pending(&s), [1]);
}

#[test]
fn timestamp_hits_recheck_the_local_offset_after_ten_seconds() {
    let mut cache = TimestampCache::default();
    let raw = "2025-01-01T01:23:45Z";
    let first = cache.get_or_parse(raw).hhmm.unwrap();
    // Simulate a cached result from another time zone without changing the process TZ.
    cache.tz_offset_secs = i32::MAX;
    let hit = cache.get_or_parse(raw).hhmm.unwrap();
    assert!(std::sync::Arc::ptr_eq(&first, &hit));
    cache.tz_checked_at = Some(std::time::Instant::now() - TZ_OFFSET_REFRESH);
    let refreshed = cache.get_or_parse(raw).hhmm.unwrap();
    assert!(!std::sync::Arc::ptr_eq(&first, &refreshed));
}

#[test]
fn an_undated_row_does_not_walk_back_through_chat_history() {
    let first = "2025-01-01T01:23:45Z";
    let mut state = State {
        selected: Some("alpha".into()),
        messages: vec![serde_json::json!({"role":"user","created_at":first,"text":"start"})],
        ..State::default()
    };
    state.messages.extend((1..500).map(|id| {
        serde_json::json!({
            "id": id, "task_id":id.to_string(), "role":"user", "text":"imported"
        })
    }));
    TIMESTAMP_CACHE.with(|c| *c.borrow_mut() = TimestampCache::default());
    let k = crate::theme::kit(false);
    let end = state.messages.len() - 1;
    let _ = message_row(&state, end, &k, 1200.0);
    TIMESTAMP_CACHE.with(|c| assert!(c.borrow_mut().entries.get(first).is_none()));
    state.messages[end]["created_at"] = "2025-01-02T02:00:00Z".into();
    let _ = message_row(&state, end, &k, 1200.0);
    TIMESTAMP_CACHE.with(|c| assert!(c.borrow_mut().entries.get(first).is_some()));
}

#[test]
fn a_bots_first_reply_each_day_shows_the_date_and_time() {
    let at = |id: i64, role: &str, day: u32| serde_json::json!({"id":id,"role":role,"text":"hi","created_at":format!("2026-11-{day}T12:00:00Z")});
    let state = State {
        selected: Some("alpha".into()),
        messages: vec![
            at(1, "user", 21),
            at(2, "assistant", 21),
            at(3, "assistant", 21),
            at(4, "user", 22),
            at(5, "assistant", 22),
        ],
        ..State::default()
    };
    let mut rt = Runtime::new(state, notes, (540.0, 1200.0), Env::new(false, 1.0));
    rt.frame(0.0);
    let stamps = rt
        .elements()
        .iter()
        .filter(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.contains("2026"))
        })
        .count();
    assert_eq!(stamps, 2);
}

#[test]
fn system_notes_start_closed_and_open_without_revealing_raw_setup_prompts() {
    let state = State {
        selected: Some("alpha".into()),
        messages: vec![
            serde_json::json!({"id":1,"task_id":"setup","role":"system","origin":"setup","text":"Approved local summary"}),
            serde_json::json!({"id":2,"task_id":"routine","role":"system","origin":"routine","text":"literal **task prompt**"}),
            // An approved action's result goes back to the Bot; the card already shows it.
            serde_json::json!({"id":3,"task_id":"approval","role":"system","origin":"system","text":"executed"}),
        ],
        ..State::default()
    };
    let mut rt = Runtime::new(state, notes, (540.0, 800.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("message-bubble").is_none());
    assert!(rt.find("system-note-alpha-1-body").is_none());
    assert!(rt.find("system-note-alpha-3").is_none());
    assert!(
        !rt.elements()
            .iter()
            .any(|element| element.text.as_deref() == Some("Approved local summary"))
    );
    let (x, y) = rt.find("system-note-alpha-1").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(rt.find("system-note-alpha-1-body").is_some());
    assert!(
        rt.elements()
            .iter()
            .any(|element| element.text.as_deref() == Some("Approved local summary"))
    );
    rt.key(rune::KeyEvent {
        key: rune::Key::Enter,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    assert!(rt.find("system-note-alpha-1-body").is_none());
    let (x, y) = rt.find("system-note-alpha-2").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(
        rt.elements()
            .iter()
            .any(|element| element.text.as_deref() == Some("literal **task prompt**"))
    );
}

#[test]
fn compact_divider_shows_running_state_and_toggles_markdown_summary() {
    let state = State {
        selected: Some("alpha".into()),
        messages: vec![
            serde_json::json!({"id":1,"task_id":"cmp-done","role":"system","origin":"compact","text":"Saved decision summary"}),
            serde_json::json!({"id":2,"task_id":"cmp-live","role":"system","origin":"compact","text":"","running":true}),
        ],
        ..State::default()
    };
    let mut rt = Runtime::new(state, notes, (540.0, 800.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("compact-note-alpha-1").is_some());
    assert!(rt.find("compact-note-alpha-2").is_some());
    assert!(rt.find("compact-note-alpha-1-body").is_none());
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref() == Some(crate::theme::tr("已压缩上下文").as_str()))
    );
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref() == Some(crate::theme::tr("正在压缩上下文…").as_str()))
    );
    assert!(
        !rt.elements()
            .iter()
            .any(|el| el.text.as_deref() == Some("Saved decision summary"))
    );
    // Clicking the completed divider expands the Markdown summary.
    let (x, y) = rt.find("compact-note-alpha-1").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(rt.find("compact-note-alpha-1-body").is_some());
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref() == Some("Saved decision summary"))
    );
    // Pressing Enter collapses it again.
    rt.key(rune::KeyEvent {
        key: rune::Key::Enter,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    assert!(rt.find("compact-note-alpha-1-body").is_none());
}

#[test]
fn the_chat_never_says_a_new_session_started() {
    let state = State {
        messages: vec![
            serde_json::json!({"id":1,"task_id":"one","role":"user","text":"Question","continuation":"fresh","continuation_reason":"Fresh conversation"}),
            serde_json::json!({"id":2,"task_id":"one","role":"assistant","text":"Answer","continuation":"fresh","continuation_reason":"Fresh conversation"}),
            serde_json::json!({"id":3,"task_id":"setup","role":"system","origin":"setup","text":"Summary","continuation":"fresh","continuation_reason":"Hidden setup handover"}),
            serde_json::json!({"id":4,"task_id":"two","role":"assistant","text":"Continued answer","continuation":"handoff","continuation_reason":"Changed model"}),
            serde_json::json!({"id":5,"task_id":"three","role":"user","text":"Queued","continuation":"queued","continuation_reason":"Hidden queue reason"}),
        ],
        ..State::default()
    };
    let mut rt = Runtime::new(state, notes, (540.0, 1000.0), Env::new(false, 1.0));
    rt.frame(0.0);
    let shown: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|element| {
            matches!(
                element.text.as_deref(),
                Some("Fresh conversation" | "Changed model")
            )
        })
        .filter_map(|element| element.text)
        .collect();
    // Starting a new session is the backend's business; memory carries over either way.
    assert!(shown.is_empty());
}

#[test]
fn long_replies_and_owner_messages_end_at_the_same_right_edge() {
    let right = |view: fn(&State, &mut rune::Cx<State>) -> El| {
        let long = "long conversation ".repeat(60);
        let s = State {
            avatars_owner: true,
            avatars_bot: true,
            messages: vec![
                serde_json::json!({"role":"assistant","text":long}),
                serde_json::json!({"role":"user","text":long}),
            ],
            ..State::default()
        };
        let mut rt = Runtime::new(s, view, (600.0, 900.0), Env::new(false, 1.0));
        rt.set_system_reduced_motion(true);
        rt.frame(0.0);
        let ([x, _, w, _], _) = rt.presented("message-bubble").unwrap();
        x + w
    };
    let reply = right(|s, _| message_row(s, 0, &crate::theme::kit(false), 1200.0));
    let owner = right(|s, _| message_row(s, 1, &crate::theme::kit(false), 1200.0));
    assert_eq!(reply, owner);
}

#[test]
fn a_long_owner_message_stays_within_the_reading_width() {
    let s = State {
        avatars_owner: true,
        messages: vec![serde_json::json!({"role":"user","text":"long conversation ".repeat(60)})],
        ..State::default()
    };
    let mut rt = Runtime::new(
        s,
        |s, _| message_row(s, 0, &crate::theme::kit(false), 1200.0),
        (390.0, 720.0),
        Env::new(false, 1.0),
    );
    rt.set_system_reduced_motion(true);
    rt.frame(0.0);
    let (line, _) = rt.presented("message-line").unwrap();
    let (bubble, _) = rt.presented("message-bubble").unwrap();
    assert!(bubble[2] <= line[2] * 0.78 + 1.0, "{line:?} {bubble:?}");
    assert!(bubble[2] > line[2] * 0.70, "{line:?} {bubble:?}");
    assert!(bubble[3] > 60.0);
}

#[test]
fn timeline_positions_track_streams_local_replacements_and_session_changes() {
    use serde_json::json;
    use std::sync::Arc;
    for versioned in [false, true] {
        let mut s = State {
            selected: Some("bot".into()),
            bots: vec![json!({"id":"bot"}), json!({"id":"other"})],
            backend_session: Some(1),
            unread_divider_after: Some(1),
            reactions: vec![json!({"entry":2})],
            ..State::default()
        };
        let version = |n| versioned.then_some((1, n));
        s.replace_messages(vec![
            json!({"id":1,"role":"user","task_id":"a"}),
            json!({"id":2,"role":"assistant","task_id":"a"}),
            json!({"id":3,"role":"assistant","task_id":"a","text":"start","streaming":true}),
        ]);
        s.chat_ui_fingerprint = version(1);
        let original = TimelineIndex::cached(&s);
        s.composer.text.push('x');
        assert!(Arc::ptr_eq(&original, &TimelineIndex::cached(&s)));
        s.messages[2]["text"] = json!("more");
        s.chat_ui_fingerprint = version(2);
        assert!(Arc::ptr_eq(&original, &TimelineIndex::cached(&s)));
        assert_eq!(original.host(&s, &json!("a")).unwrap()["text"], "more");

        s.messages[1]["steps"] = json!([]);
        s.chat_ui_fingerprint = version(3);
        let richer = TimelineIndex::cached(&s);
        assert_eq!(richer.host(&s, &json!("a")).unwrap()["id"], 2);
        s.reactions[0]["entry"] = json!(3);
        s.chat_ui_fingerprint = version(4);
        let moved = TimelineIndex::cached(&s);
        assert_eq!(moved.reaction_indices(&s.messages[2]).as_ref(), &[0]);
        assert!(moved.reaction_indices(&s.messages[1]).is_empty());

        let mut local = s.messages.clone();
        local[1]["role"] = json!("changes");
        s.replace_messages(local);
        assert_eq!(s.chat_ui_fingerprint, None);
        let replaced = TimelineIndex::cached(&s);
        assert_eq!(replaced.changes(&s, &json!("a")).unwrap()["id"], 2);
        assert_eq!(replaced.host(&s, &json!("a")).unwrap()["id"], 3);
        assert_eq!(replaced.unread_divider_row, Some(2));

        s.chat_ui_fingerprint = version(5);
        s.bots.swap(0, 1);
        let reordered = TimelineIndex::cached(&s);
        assert_eq!(reordered.selected_bot, Some(1));
        s.backend_session = Some(2);
        assert!(!Arc::ptr_eq(&reordered, &TimelineIndex::cached(&s)));
    }
}

#[test]
fn timeline_index_matches_linear_lookups() {
    use serde_json::json;
    let s = State {
        selected: Some("b2".into()),
        bots: vec![json!({"id": "b1"}), json!({"id": "b2"})],
        messages: vec![
            json!({"id": 10, "role": "user", "task_id": "t1", "text": "hi"}),
            json!({"id": 11, "role": "assistant", "task_id": "t1", "text":"first", "steps": []}),
            json!({"id": 12, "role": "assistant", "task_id": "t1", "text": "plain"}),
            json!({"id": 13, "role": "changes", "task_id": "t1", "files": []}),
            json!({"id": 20, "entry_ids": [21, 22], "role": "assistant", "task_id": "t2", "text": "next"}),
        ],
        reactions: vec![
            json!({"entry": 22, "emoji": "👍", "who": "user"}),
            json!({"entry": 20, "emoji": "🎉", "who": "bot"}),
            json!({"entry": 21, "emoji": "🔥", "who": "user"}),
        ],
        ..State::default()
    };
    let index = TimelineIndex::build(&s);
    assert_eq!(index.selected_bot, Some(1));
    assert!(std::ptr::eq(
        index.host(&s, &json!("t1")).unwrap(),
        super::super::changes::host(&s, &json!("t1")).unwrap()
    ));
    assert!(std::ptr::eq(
        index.changes(&s, &json!("t1")).unwrap(),
        &s.messages[3]
    ));
    assert_eq!(index.reaction_indices(&s.messages[4]).as_ref(), &[0, 1, 2]);
    assert!(index.reaction_indices(&s.messages[0]).is_empty());
}

#[test]
fn failed_non_cat_turn_sends_its_error_to_the_cat_only_on_press() {
    use serde_json::json;

    let s = State {
        ready: true,
        bots_loaded: true,
        backend_session: Some(1),
        bots: vec![
            json!({"id": "main", "name": "主助手", "main": true}),
            json!({"id": "cat", "name": "小猫", "special": "cat", "hidden": false}),
        ],
        selected: Some("main".into()),
        messages: vec![json!({
            "id": 1,
            "role": "assistant",
            "task_id": "t-err",
            "text": "连接模型超时，请检查网络",
            "failed": true,
            "retryable": true
        })],
        ..State::default()
    };
    let mut rt = Runtime::new(s, notes, (640.0, 400.0), Env::new(false, 1.0));
    rt.frame(0.0);

    assert!(rt.find("retry-t-err").is_some());
    let (x, y) = rt
        .find("ask-cat-error-t-err")
        .expect("ask-cat button should appear beside retry on failed non-cat turn");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);

    assert_eq!(rt.state.selected.as_deref(), Some("cat"));
    assert!(rt.state.composer.text.is_empty());
    assert!(rt.state.actions.iter().any(|a| matches!(
        a, Action::Send { bot, sent, .. }
            if bot == "cat" && sent.contains("连接模型超时，请检查网络")
    )));

    // Failed cat turn must NOT show the ask-cat button.
    let cat_state = State {
        ready: true,
        bots_loaded: true,
        bots: vec![json!({"id": "cat", "name": "小猫", "special": "cat", "hidden": false})],
        selected: Some("cat".into()),
        messages: vec![json!({
            "id": 2,
            "role": "assistant",
            "task_id": "t-cat-err",
            "text": "小猫出错了",
            "failed": true,
            "retryable": true
        })],
        ..State::default()
    };
    let mut cat_rt = Runtime::new(cat_state, notes, (640.0, 400.0), Env::new(false, 1.0));
    cat_rt.frame(0.0);
    assert!(cat_rt.find("retry-t-cat-err").is_some());
    assert!(
        cat_rt.find("ask-cat-error-t-cat-err").is_none(),
        "failed cat turn must not show ask-cat button"
    );
}

#[test]
fn error_details_hide_behind_the_disclosure_for_ordinary_users() {
    use serde_json::json;

    let state = |developer: bool| State {
        ready: true,
        bots_loaded: true,
        backend_session: Some(1),
        developer,
        bots: vec![
            json!({"id": "main", "name": "Main", "main": true}),
            json!({"id": "cat", "name": "Kitty", "special": "cat", "hidden": false}),
        ],
        selected: Some("main".into()),
        messages: vec![json!({
            "id": "reply:t:0",
            "role": "assistant",
            "task_id": "t",
            "text": "",
            "end_note": "Run did not finish",
            "end_detail": "Error: EACCES: permission denied, open '/Users/someone/.claude/settings.json'",
            "failed": true,
            "retryable": true
        })],
        ..State::default()
    };
    let shown = |rt: &Runtime<State>| {
        rt.elements().iter().any(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|t| t.contains("EACCES"))
        })
    };
    let mut rt = Runtime::new(state(false), notes, (640.0, 400.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(!shown(&rt));
    let (x, y) = rt
        .find("error-details-t-0")
        .expect("ordinary users get a disclosure");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(shown(&rt));
    // The cat hears the details as well as the note.
    let (x, y) = rt.find("ask-cat-error-t").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(rt.state.actions.iter().any(|a| matches!(
        a, Action::Send { bot, sent, .. } if bot == "cat" && sent.contains("EACCES")
    )));

    let mut rt = Runtime::new(state(true), notes, (640.0, 400.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(shown(&rt), "developers read the details inline");
    assert!(rt.find("error-details-t-0").is_none());
}

#[test]
fn cat_action_pills_only_render_for_cat_assistant_replies_not_other_bots_or_end_notes() {
    use serde_json::json;

    const ACTION_MD: &str = "试试这样：\n\n```genmubot-cat-actions\n[{\"type\":\"open\",\"target\":\"general\",\"label\":\"通用设置\"}]\n```";

    // Non-Cat assistant reply must render the fence as a normal code block, never pills.
    let other_state = State {
        ready: true,
        bots_loaded: true,
        bots: vec![json!({"id": "main", "name": "主助手", "main": true})],
        selected: Some("main".into()),
        messages: vec![json!({
            "id": 1,
            "role": "assistant",
            "text": ACTION_MD
        })],
        ..State::default()
    };
    let mut other_rt = Runtime::new(other_state, notes, (640.0, 400.0), Env::new(false, 1.0));
    other_rt.frame(0.0);
    assert!(other_rt.find("cat-actions-1").is_none());
    assert!(other_rt.find("cat-action-1-0").is_none());
    assert!(other_rt.find("code-copy-1").is_some());

    // Cat assistant reply renders pills in body, while end_note stays a normal code block.
    let cat_state = State {
        ready: true,
        bots_loaded: true,
        bots: vec![json!({"id": "cat", "name": "小猫", "special": "cat"})],
        selected: Some("cat".into()),
        messages: vec![json!({
            "id": 2,
            "role": "assistant",
            "text": ACTION_MD,
            "end_note": ACTION_MD
        })],
        ..State::default()
    };
    let mut cat_rt = Runtime::new(cat_state, notes, (640.0, 500.0), Env::new(false, 1.0));
    cat_rt.frame(0.0);
    assert!(cat_rt.find("cat-actions-1").is_some());
    assert!(cat_rt.find("cat-action-1-0").is_some());
    assert!(
        cat_rt.find("code-copy-1").is_some(),
        "end_note must never render Cat action pills"
    );
}

#[test]
fn receipt_links_keep_both_rounded_ends_clear() {
    use serde_json::json;
    for scale in [1.0, 1.25, 2.0] {
        for width in [320.0, 720.0] {
            let s = State {
                bots: vec![json!({"id": "main", "main": true})],
                selected: Some("main".into()),
                messages: vec![json!({
                    "id": 42, "role": "assistant", "text": "Done",
                    "memory_receipt": {
                        "memory_updated": true, "shared_updated": true,
                        "skills": ["email", "dispatch".repeat(16)]
                    }
                })],
                ..State::default()
            };
            let mut rt = Runtime::new(s, notes, (width, 500.0), Env::new(false, scale));
            rt.frame(0.0);
            let elements = rt.elements();
            let [x, _, w, _] = rt.presented("memory-receipt-42").unwrap().0;
            for key in [
                "receipt-memory-42",
                "receipt-shared-42",
                "receipt-skill-42-0",
                "receipt-skill-42-1",
            ] {
                let pill = elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap();
                let [left, _, right, _] = pill.inset;
                assert_eq!((left, right), (10.0, 10.0), "{key} at {scale}x");
                let [start, _, size, _] = pill.rect;
                assert!(
                    start >= x - 0.5 && start + size <= (x + w).min(width) + 0.5,
                    "{key}: {:?} in {x}+{w}",
                    pill.rect
                );
                let label = elements
                    .iter()
                    .find(|e| e.text.is_some() && e.text == pill.label)
                    .unwrap();
                assert_eq!(
                    label.text_cut,
                    key == "receipt-skill-42-1",
                    "{key}: {:?}",
                    label.rect
                );
            }
        }
    }
}

#[test]
fn memory_receipt_pills_render_and_open_space_targets() {
    use serde_json::json;

    let s = State {
        ready: true,
        bots_loaded: true,
        bots: vec![json!({"id": "main", "name": "主助手", "main": true})],
        selected: Some("main".into()),
        messages: vec![json!({
            "id": 42,
            "role": "assistant",
            "task_id": "t-receipt",
            "text": "已经记下你的发布规范，并学会了新技能。",
            "memory_receipt": {
                "memory_updated": true,
                "shared_updated": true,
                "skills": ["deploy", "triage", "review", "ignored-fourth"]
            }
        })],
        ..State::default()
    };
    let mut rt = Runtime::new(s, notes, (640.0, 400.0), Env::new(false, 1.0));
    rt.frame(0.0);

    assert!(rt.find("memory-receipt-42").is_some());
    assert!(rt.find("receipt-memory-42").is_some());
    assert!(rt.find("receipt-shared-42").is_some());
    assert!(rt.find("receipt-skill-42-0").is_some());
    assert!(rt.find("receipt-skill-42-1").is_some());
    assert!(rt.find("receipt-skill-42-2").is_some());
    assert!(
        rt.find("receipt-skill-42-3").is_none(),
        "receipt should cap skill pills at 3"
    );

    let (mx, my) = rt.find("receipt-memory-42").unwrap();
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.frame(0.0);
    assert_eq!(rt.state.space_shown().as_deref(), Some("bots/main/memory"));

    let (sx, sy) = rt.find("receipt-shared-42").unwrap();
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.0);
    assert_eq!(rt.state.space_shown().as_deref(), Some("shared"));

    let (kx, ky) = rt.find("receipt-skill-42-0").unwrap();
    rt.pointer_down(kx, ky);
    rt.pointer_up(kx, ky);
    rt.frame(0.0);
    assert_eq!(
        rt.state.space_shown().as_deref(),
        Some("bots/main/skills/deploy.md")
    );
}

#[test]
fn memory_receipts_use_the_same_bot_and_access_as_its_settings() {
    use serde_json::json;

    for (room, speaker, role, visible) in [
        (false, "other", "admin", true),
        (false, "help", "member", false),
        (true, "help", "admin", true),
        (true, "help", "member", false),
        (true, "other", "admin", false),
        (true, "missing", "admin", false),
    ] {
        let s = State {
            ready: true,
            bots_loaded: true,
            bots: vec![
                json!({"id": "room", "members": ["help", "missing"]}),
                json!({"id": "help", "team": {"role": role}}),
                json!({"id": "other"}),
            ],
            selected: Some(if room { "room" } else { "help" }.into()),
            messages: vec![json!({
                "id": 17, "role": "assistant", "speaker": speaker, "text": "Done",
                "memory_receipt": {"memory_updated": true, "skills": ["email"]}
            })],
            ..State::default()
        };
        let mut rt = Runtime::new(s, notes, (640.0, 400.0), Env::new(false, 1.0));
        rt.frame(0.0);
        for (key, path) in [
            ("receipt-memory-17", "bots/help/memory"),
            ("receipt-skill-17-0", "bots/help/skills/email.md"),
        ] {
            let button = rt.find(key);
            assert_eq!(button.is_some(), visible, "{room} {speaker} {role} {key}");
            if let Some((x, y)) = button {
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.0);
                assert_eq!(rt.state.space_shown().as_deref(), Some(path));
            }
        }
    }
}

#[test]
fn memory_receipt_pills_hide_bot_pills_for_special_bots_and_reject_bad_skill_names() {
    use serde_json::json;

    let s = State {
        ready: true,
        bots_loaded: true,
        bots: vec![json!({"id": "cat", "name": "小猫", "special": "cat"})],
        selected: Some("cat".into()),
        messages: vec![json!({
            "id": 70,
            "role": "assistant",
            "text": "完成",
            "memory_receipt": {
                "memory_updated": true,
                "shared_updated": true,
                "skills": ["secret-skill"]
            }
        })],
        ..State::default()
    };
    let mut rt = Runtime::new(s, notes, (640.0, 400.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("receipt-memory-70").is_none());
    assert!(rt.find("receipt-skill-70-0").is_none());
    assert!(rt.find("receipt-shared-70").is_some());

    // Group speaker that is a special bot must also suppress bot-scoped pills.
    let group_state = State {
        ready: true,
        bots_loaded: true,
        bots: vec![
            json!({"id": "room1", "name": "协作", "provider": "room", "members": ["cat"]}),
            json!({"id": "cat", "name": "小猫", "special": "cat"}),
        ],
        selected: Some("room1".into()),
        messages: vec![json!({
            "id": 71,
            "role": "assistant",
            "speaker": "cat",
            "text": "群内回复",
            "memory_receipt": {
                "memory_updated": true,
                "shared_updated": false,
                "skills": ["hidden-skill"]
            }
        })],
        ..State::default()
    };
    let mut group_rt = Runtime::new(group_state, notes, (640.0, 400.0), Env::new(false, 1.0));
    group_rt.frame(0.0);
    assert!(group_rt.find("memory-receipt-71").is_none());

    // Malformed skill names are rejected before constructing space::show paths.
    let bad_skill_state = State {
        ready: true,
        bots_loaded: true,
        bots: vec![json!({"id": "main", "name": "主助手", "main": true})],
        selected: Some("main".into()),
        messages: vec![json!({
            "id": 72,
            "role": "assistant",
            "text": "已尝试",
            "memory_receipt": {
                "memory_updated": false,
                "shared_updated": false,
                "skills": ["../escape", "a/b", "a\\b", "a\0b", ".dot", "foo..bar", "valid"]
            }
        })],
        ..State::default()
    };
    let mut bad_rt = Runtime::new(bad_skill_state, notes, (640.0, 400.0), Env::new(false, 1.0));
    bad_rt.frame(0.0);
    assert!(bad_rt.find("receipt-skill-72-0").is_some());
    assert!(bad_rt.find("receipt-skill-72-1").is_none());
    let (x, y) = bad_rt.find("receipt-skill-72-0").unwrap();
    bad_rt.pointer_down(x, y);
    bad_rt.pointer_up(x, y);
    bad_rt.frame(0.0);
    assert_eq!(
        bad_rt.state.space_shown().as_deref(),
        Some("bots/main/skills/valid.md")
    );
}

#[test]
fn tools_menu_toggles_message_bookmark_and_marks_bookmarked_messages() {
    use serde_json::json;

    fn unwrap_action(action: &Action) -> &Action {
        match action {
            Action::Scoped { action, .. } => action.as_ref(),
            other => other,
        }
    }
    let mut s = State {
        ready: true,
        bots_loaded: true,
        backend_session: Some(2),
        bots: vec![json!({"id": "b1", "name": "助手"})],
        selected: Some("b1".into()),
        messages: vec![json!({
            "id": 42,
            "entry": 42,
            "role": "assistant",
            "text": "重要结论"
        })],
        ..State::default()
    };
    open_tools(&mut s, 42, None);

    let mut rt = Runtime::new(
        s,
        |s, cx| {
            let k = crate::theme::kit(false);
            col()
                .w_full()
                .gap(8.0)
                .child(notes(s, cx))
                .children(tools_menu(s, &k).map(|m| m.build(&k)))
        },
        (640.0, 560.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    assert!(rt.find("message-bookmarked-42").is_none());
    assert!(rt.find("message-bookmark").is_some());
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t == &tr("收藏")));

    let (bx, by) = rt.find("message-bookmark").unwrap();
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    rt.frame(0.0);
    assert!(rt.state.actions.iter().any(|a| matches!(
        unwrap_action(a),
        Action::ToggleBookmark {
            bot,
            entry_id: 42,
            bookmarked: true,
        } if bot == "b1"
    )));

    rt.update(|s, _| {
        s.actions.clear();
        s.panel_cache.insert(
            crate::model::bookmarks_path("b1"),
            json!({
                "bookmarks": [{
                    "entry_id": 42,
                    "thread": "",
                    "from": "bot",
                    "preview": "重要结论",
                    "created_at": "2026-12-08T00:00:00Z"
                }]
            }),
        );
        open_tools(s, 42, None);
    });
    rt.frame(0.0);

    assert!(rt.find("message-bookmarked-42").is_some());
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t == &tr("取消收藏")));

    let (bx, by) = rt.find("message-bookmark").unwrap();
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    rt.frame(0.0);
    assert!(rt.state.actions.iter().any(|a| matches!(
        unwrap_action(a),
        Action::ToggleBookmark {
            bot,
            entry_id: 42,
            bookmarked: false,
        } if bot == "b1"
    )));

    // Archived threads and watch-only private member tabs for Team Bot admins hide bookmark write.
    rt.update(|s, _| {
        s.bots = vec![json!({"id": "b1", "name": "团队助手", "team": {"role": "admin"}})];
        s.threads = vec![
            json!({"id": "team-main-original", "archived": true}),
            json!({"id": "u-tanaka-b1", "archived": false}),
        ];
        s.thread = Some("team-main-original".into());
        open_tools(s, 42, None);
    });
    rt.frame(0.0);
    assert!(rt.find("message-bookmark").is_none());

    rt.update(|s, _| {
        s.thread = Some("u-tanaka-b1".into());
        open_tools(s, 42, None);
    });
    rt.frame(0.0);
    assert!(rt.find("message-bookmark").is_none());

    // Non-admin member on their own private thread can still bookmark.
    rt.update(|s, _| {
        s.bots = vec![json!({"id": "b1", "name": "团队助手", "team": {"role": "member"}})];
        open_tools(s, 42, None);
    });
    rt.frame(0.0);
    assert!(rt.find("message-bookmark").is_some());
}

#[test]
fn message_context_menu_offers_fork_only_for_completed_bot_turns_with_task_id() {
    use serde_json::json;

    fn unwrap_action(a: &Action) -> &Action {
        match a {
            Action::Scoped { action, .. } => action.as_ref(),
            other => other,
        }
    }
    let mut s = State {
        ready: true,
        backend_session: Some(1),
        bots: vec![
            json!({"id": "b1", "name": "助手"}),
            json!({"id": "r1", "name": "协作", "members": ["b1"]}),
        ],
        selected: Some("b1".into()),
        thread: Some("t-source".into()),
        messages: vec![
            json!({
                "id": 10,
                "entry": 10,
                "task_id": "task-42",
                "role": "assistant",
                "text": "完成回复"
            }),
            json!({
                "id": 11,
                "entry": 11,
                "role": "user",
                "text": "草稿消息"
            }),
            json!({
                "id": 12,
                "entry": 12,
                "task_id": "task-failed",
                "failed": true,
                "role": "assistant",
                "text": "失败消息"
            }),
        ],
        ..State::default()
    };
    open_tools(&mut s, 10, None);

    let mut rt = Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            col()
                .w_full()
                .children(tools_menu(s, &k).map(|m| m.build(&k)))
        },
        (480.0, 520.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    assert!(rt.find("message-fork").is_some());
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t == &tr("从这里新开对话")));

    let (fx, fy) = rt.find("message-fork").unwrap();
    rt.pointer_down(fx, fy);
    rt.pointer_up(fx, fy);
    rt.frame(0.0);
    assert!(rt.state.actions.iter().any(|a| matches!(
        unwrap_action(a),
        Action::ForkThread {
            bot,
            source_thread,
            up_to_task_id,
            ..
        } if bot == "b1"
            && source_thread.as_deref() == Some("t-source")
            && up_to_task_id == "task-42"
    )));

    // Unsent draft without task_id omits fork item.
    rt.update(|s, _| {
        s.handoff_in_flight = None;
        open_tools(s, 11, None);
    });
    rt.frame(0.0);
    assert!(rt.find("message-fork").is_none());

    // Failed turn omits fork item.
    rt.update(|s, _| {
        open_tools(s, 12, None);
    });
    rt.frame(0.0);
    assert!(rt.find("message-fork").is_none());

    // A collaboration omits fork item even when message has task_id.
    rt.update(|s, _| {
        s.selected = Some("r1".into());
        s.thread = None;
        open_tools(s, 10, None);
    });
    rt.frame(0.0);
    assert!(rt.find("message-fork").is_none());
}

#[test]
fn fork_guards_block_archived_watch_only_no_private_thread_and_notice() {
    use serde_json::json;

    let base_state = || State {
        ready: true,
        backend_session: Some(1),
        bots: vec![json!({"id": "b1", "name": "助手"})],
        selected: Some("b1".into()),
        thread: Some("t-source".into()),
        threads: vec![json!({"id": "t-source", "title": "原对话"})],
        messages: vec![json!({
            "id": 10,
            "entry": 10,
            "task_id": "task-42",
            "role": "assistant",
            "text": "完成回复"
        })],
        ..State::default()
    };

    // 1. Archived thread is blocked in both forkable_task and queue_fork_thread.
    let mut archived = base_state();
    archived.threads = vec![json!({"id": "t-source", "archived": true})];
    assert!(forkable_task(&archived, &archived.messages[0], "b1").is_none());
    assert!(!archived.queue_fork_thread("task-42".into()));

    // 2. Admin watching another member's private u-* tab (watch-only) is blocked.
    let mut watch_only = base_state();
    watch_only.bots = vec![json!({"id": "b1", "name": "团队助手", "team": {"role": "admin"}})];
    watch_only.thread = Some("u-tanaka-b1".into());
    watch_only.threads = vec![json!({"id": "u-tanaka-b1"})];
    assert!(forkable_task(&watch_only, &watch_only.messages[0], "b1").is_none());
    assert!(!watch_only.queue_fork_thread("task-42".into()));

    // 3. Chat-only team member without private_thread support is blocked,
    //    while one with private_thread is allowed.
    let mut no_private = base_state();
    no_private.bots = vec![json!({"id": "b1", "name": "团队助手", "team": {"role": "member"}})];
    no_private.private_thread = None;
    assert!(forkable_task(&no_private, &no_private.messages[0], "b1").is_none());
    assert!(!no_private.queue_fork_thread("task-42".into()));
    no_private.private_thread = Some("u-alice-b1".into());
    assert_eq!(
        forkable_task(&no_private, &no_private.messages[0], "b1").as_deref(),
        Some("task-42")
    );
    assert!(no_private.queue_fork_thread("task-42".into()));
    assert!(no_private.handoff_is_fork);

    // 4. Notice-origin message is blocked in both forkable_task and queue_fork_thread.
    let mut notice = base_state();
    notice.messages = vec![json!({
        "id": 10,
        "entry": 10,
        "task_id": "task-notice",
        "origin": "notice",
        "role": "assistant",
        "text": "系统通知"
    })];
    assert!(forkable_task(&notice, &notice.messages[0], "b1").is_none());
    assert!(!notice.queue_fork_thread("task-notice".into()));
}

#[test]
fn tools_menu_exposes_edit_and_regenerate_for_latest_turn_only() {
    use crate::composition::{DraftBook, Scope};
    use serde_json::json;

    let scope = Scope::new(1, "main", None);
    let book = DraftBook::default();
    let text_only = book.capture(scope.clone(), "最新问题", &[]).unwrap();
    let with_file = book
        .capture(scope.clone(), "带附件问题", &["att-1".into()])
        .unwrap();

    let base_state = || {
        let mut s = State {
            ready: true,
            backend_session: Some(1),
            bots: vec![json!({"id": "main", "name": "主助手"})],
            selected: Some("main".into()),
            messages: vec![
                json!({"id": 1, "entry": 1, "role": "user", "task_id": "t1", "task_status": "completed", "text": "旧问题"}),
                json!({"id": 2, "entry": 2, "role": "assistant", "task_id": "t1", "task_status": "completed", "text": "旧回答"}),
                json!({"id": 3, "entry": 3, "role": "user", "task_id": "t2", "task_status": "completed", "text": "最新问题"}),
                json!({"id": 4, "entry": 4, "role": "assistant", "task_id": "t2", "task_status": "completed", "text": "最新回答"}),
            ],
            ..State::default()
        };
        s.retry_sources.insert("t2".into(), text_only.clone());
        s.attachment_ready.insert("main".into());
        Box::new(s)
    };

    let render_menu = |s: Box<State>| -> Box<Runtime<State>> {
        let mut rt = Box::new(Runtime::new(
            *s,
            |s, _| {
                let k = crate::theme::kit(false);
                tools_menu(s, &k).map(|m| m.build(&k)).unwrap_or_else(col)
            },
            (320.0, 480.0),
            Env::new(false, 1.0),
        ));
        rt.frame(0.0);
        rt
    };

    // Three-dot overflow menu omits actions already rendered inline beside it.
    let mut s = base_state();
    open_tools(&mut s, 3, None);
    let rt = render_menu(s);
    assert!(rt.find("message-reply").is_none());
    assert!(rt.find("message-copy").is_none());
    assert!(rt.find("message-edit").is_none());
    assert!(rt.find("message-save").is_some());

    let at = Some([8.0, 8.0]);
    for picked in [None, Some("最新")] {
        let mut s = base_state();
        open_tools(&mut s, 3, at);
        s.message_menu.as_mut().unwrap().selected = picked.map(str::to_owned);
        let mut rt = render_menu(s);
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        let (x, y) = rt.find("message-copy").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(
            clipboard.text().as_deref().map(String::as_str),
            Some(picked.unwrap_or("最新问题"))
        );
        assert!(rt.state.copied("message-copy-3"));
        assert!(rt.state.panel.is_none());
    }

    let mut s = base_state();
    open_tools(&mut s, 3, at);
    let mut rt = render_menu(s);
    assert!(rt.find("message-edit").is_some());
    assert!(rt.find("message-regenerate").is_none());
    let (x, y) = rt.find("message-edit").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert_eq!(rt.state.composer.text, "最新问题");
    assert!(rt.state.editing_current_turn());
    assert!(rt.state.panel.is_none());

    let mut s = base_state();
    s.retry_sources.insert("t2".into(), with_file);
    open_tools(&mut s, 3, at);
    let rt = render_menu(s);
    assert!(rt.find("message-edit").is_none());

    let mut s = base_state();
    open_tools(&mut s, 4, at);
    let mut rt = render_menu(s);
    assert!(rt.find("message-regenerate").is_some());
    assert!(rt.find("message-edit").is_none());
    let (x, y) = rt.find("message-regenerate").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(rt.state.actions.iter().any(|a| {
        let inner = match a {
            Action::Scoped { action, .. } => action.as_ref(),
            other => other,
        };
        matches!(inner, Action::RetrySnapshot(sent) if sent.replaces.as_deref() == Some("t2"))
    }));
    assert!(rt.state.panel.is_none());

    for old_entry in [1, 2] {
        let mut s = base_state();
        open_tools(&mut s, old_entry, at);
        let rt = render_menu(s);
        assert!(rt.find("message-edit").is_none());
        assert!(rt.find("message-regenerate").is_none());
    }

    // Running chat or room chat suppresses both actions.
    let mut s = base_state();
    s.running = true;
    open_tools(&mut s, 4, at);
    assert!(render_menu(s).find("message-regenerate").is_none());

    let mut s = base_state();
    s.bots[0]["members"] = json!(["a", "b"]);
    open_tools(&mut s, 4, at);
    assert!(render_menu(s).find("message-regenerate").is_none());

    for entry in [3, 4] {
        let mut s = base_state();
        s.thread = Some("arch-1".into());
        s.threads = vec![json!({"id": "arch-1", "title": "旧对话", "archived": true})];
        let arch_scope = Scope::new(1, "main", Some("arch-1"));
        let arch_src = book.capture(arch_scope, "最新问题", &[]).unwrap();
        s.retry_sources.insert("t2".into(), arch_src);
        open_tools(&mut s, entry, at);
        let rt = render_menu(s);
        assert!(rt.find("message-edit").is_none());
        assert!(rt.find("message-regenerate").is_none());
    }

    // Stale closure re-validation: if a run starts after the menu rendered, clicking
    // message-regenerate or message-edit must not dispatch Retry or enter edit mode.
    let mut s = base_state();
    open_tools(&mut s, 4, at);
    let mut rt = render_menu(s);
    let (x, y) = rt.find("message-regenerate").unwrap();
    rt.state.running = true;
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(rt.state.actions.is_empty());
    assert!(rt.state.panel.is_none());

    let mut s = base_state();
    open_tools(&mut s, 3, at);
    let mut rt = render_menu(s);
    let (x, y) = rt.find("message-edit").unwrap();
    rt.state.chat_loading = true;
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(!rt.state.editing_current_turn());
    assert!(rt.state.panel.is_none());
}

#[test]
fn continue_on_a_stopped_turn_retries_it() {
    use crate::composition::{DraftBook, Scope};
    use serde_json::json;

    let sent = DraftBook::default()
        .capture(Scope::new(1, "main", None), "Tidy up the settings", &[])
        .unwrap();
    let mut s = State {
        ready: true,
        bots_loaded: true,
        backend_session: Some(1),
        bots: vec![
            json!({"id": "main", "name": "Main", "main": true}),
            json!({"id": "cat", "name": "Kitty", "special": "cat", "hidden": false}),
        ],
        selected: Some("main".into()),
        messages: vec![
            json!({"id": 1, "entry": 1, "role": "user", "task_id": "t", "task_status": "stopped", "text": "Tidy up the settings"}),
            json!({"id": "reply:t:0", "role": "assistant", "task_id": "t", "text": "", "end_note": "Stopped", "failed": false, "retryable": true}),
        ],
        ..State::default()
    };
    s.retry_sources.insert("t".into(), sent);
    let mut rt = Runtime::new(s, notes, (640.0, 400.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("ask-cat-error-t").is_none());
    assert!(
        rt.elements()
            .iter()
            .any(|element| element.text.as_deref() == Some(crate::theme::tr("继续").as_str()))
    );
    let (x, y) = rt.find("retry-t").expect("a stopped turn offers Continue");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(rt.state.actions.iter().any(|a| {
        let inner = match a {
            Action::Scoped { action, .. } => action.as_ref(),
            other => other,
        };
        matches!(inner, Action::RetrySnapshot(sent) if sent.retry_of.as_deref() == Some("t"))
    }));
}

#[test]
fn continue_on_a_capped_turn_resumes_it_and_a_room_keeps_retry() {
    use crate::composition::{DraftBook, Scope};
    use serde_json::json;

    for room in [false, true] {
        let sent = DraftBook::default()
            .capture(Scope::new(1, "main", None), "Tidy up the settings", &[])
            .unwrap();
        let mut bots = vec![json!({"id": "main", "name": "Main", "main": true})];
        if room {
            bots = vec![
                json!({"id": "room", "name": "Room", "members": ["main"]}),
                json!({"id": "main", "name": "Main"}),
            ];
        }
        let mut s = State {
            ready: true,
            bots_loaded: true,
            backend_session: Some(1),
            bots,
            selected: Some(if room { "room" } else { "main" }.into()),
            messages: vec![
                json!({"id": 1, "entry": 1, "role": "user", "task_id": "t", "task_status": "failed", "text": "Tidy up the settings"}),
                json!({"id": "reply:t:0", "role": "assistant", "task_id": "t", "text": "", "end_note": "The run didn't finish: this turn ran out of steps", "failed": true, "retryable": true, "end_continue": true}),
            ],
            ..State::default()
        };
        s.retry_sources.insert("t".into(), sent);
        let mut rt = Runtime::new(s, notes, (640.0, 400.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let (label, not) = if room {
            ("重试", "继续")
        } else {
            ("继续", "重试")
        };
        let shows = |words: &str| {
            let words = crate::theme::tr(words);
            rt.elements()
                .iter()
                .any(|element| element.text.as_deref() == Some(words.as_str()))
        };
        assert!(shows(label) && !shows(not), "room={room}");
        let (x, y) = rt.find("retry-t").expect("a capped turn can be sent again");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(
            rt.state.actions.iter().any(|a| {
                let inner = match a {
                    Action::Scoped { action, .. } => action.as_ref(),
                    other => other,
                };
                if room {
                    matches!(inner, Action::RetryRoomTurn(task) if task == "t")
                } else {
                    matches!(inner, Action::RetrySnapshot(sent) if sent.retry_of.as_deref() == Some("t"))
                }
            }),
            "room={room}"
        );
    }
}

#[test]
fn only_the_one_who_sent_a_message_to_a_team_bot_is_offered_to_send_it_again() {
    use serde_json::json;

    for ended in [
        json!({"failed": true}),
        json!({"failed": true, "end_continue": true}),
        json!({"stopped": true, "end_note": "Stopped"}),
    ] {
        // A Bot nobody shares names no author.
        for (author, offered) in [(Some("alice"), true), (Some("brian"), false), (None, true)] {
            let mut asked =
                json!({"id": 1, "entry": 1, "role": "user", "task_id": "t", "text": "Tidy up"});
            if let Some(author) = author {
                asked["author"] = json!({"user": author, "name": author});
            }
            let mut reply = json!({"id": "reply:t:0", "role": "assistant", "task_id": "t", "text": "", "retryable": true});
            for (key, value) in ended.as_object().unwrap() {
                reply[key] = value.clone();
            }
            let s = State {
                ready: true,
                bots_loaded: true,
                backend_session: Some(1),
                boot: json!({"team": {"me": "alice"}}),
                bots: vec![json!({"id": "main", "name": "Main", "main": true})],
                selected: Some("main".into()),
                messages: vec![asked, reply],
                ..State::default()
            };
            let mut rt = Runtime::new(s, notes, (640.0, 400.0), Env::new(false, 1.0));
            rt.frame(0.0);
            assert_eq!(rt.find("retry-t").is_some(), offered, "{ended} {author:?}");
            // How the turn ended is told to everyone.
            let told = rt.find("stopped-word").is_some();
            assert_eq!(told, ended["stopped"] == true, "{ended} {author:?}");
        }
    }
}

#[test]
fn an_automatic_compaction_shows_the_divider_with_why_on_hover() {
    use serde_json::json;

    let chip = |message: Value| {
        let s = State {
            ready: true,
            bots: vec![json!({"id": "main", "name": "Main"})],
            selected: Some("main".into()),
            messages: vec![message],
            ..State::default()
        };
        let mut rt = Runtime::new(s, notes, (640.0, 400.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.elements()
            .into_iter()
            .find(|element| {
                element
                    .key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("compact-note-"))
            })
            .expect("the divider's chip")
    };
    let auto =
        chip(json!({"id": 7, "role": "system", "task_id": "t", "text": "", "auto_compact": true}));
    assert_eq!(
        auto.label.as_deref(),
        Some(crate::theme::tr("已压缩上下文").as_str())
    );
    assert_eq!(
        auto.help.as_deref(),
        Some(
            crate::theme::tr("对话太长，Bot 自动把前面的内容压缩成了摘要，早先的细节可能记不全")
                .as_str()
        )
    );
    assert_ne!(auto.role, "button");
    // A compaction the owner asked for shows no such note.
    let manual =
        chip(json!({"id": 8, "role": "system", "task_id": "c", "origin": "compact", "text": ""}));
    assert_eq!(
        manual.label.as_deref(),
        Some(crate::theme::tr("已压缩上下文").as_str())
    );
    assert!(manual.help.is_none());
}

#[test]
fn process_rows_neither_show_empty_bubbles_nor_consume_the_unread_marker() {
    use serde_json::json;
    let mut s = State {
        unread_divider_after: Some(1),
        messages: vec![
            json!({"entry":1,"role":"user","text":"Check"}),
            json!({"entry":2,"role":"plan","task_id":"a"}),
            json!({"entry":3,"role":"assistant","text":" ","parts":[{"text":"\n"}],"streaming":true}),
            json!({"entry":4,"role":"changes","task_id":"a"}),
            json!({"entry":5,"role":"assistant","text":"Done"}),
        ],
        ..State::default()
    };
    assert_eq!(unread_divider_row(&s), Some(4));
    let first = TimelineIndex::cached(&s);
    assert!(!first.is_visible(2));
    s.messages[2]["parts"][0]["text"] = json!("First word");
    let next = TimelineIndex::cached(&s);
    assert!(next.is_visible(2));
    assert_eq!(next.unread_divider_row, Some(2));
    s.messages.remove(0);
    assert_eq!(unread_divider_row(&s), None);
}

#[test]
fn unread_divider_renders_before_first_new_message_and_respects_lifecycle() {
    use serde_json::json;

    // 1) Divider appears once right before the first message strictly after unread_divider_after.
    let s = State {
        ready: true,
        bots: vec![json!({"id": "main", "name": "主助手"})],
        selected: Some("main".into()),
        unread_divider_after: Some(10),
        messages: vec![
            json!({"id": 10, "entry": 10, "role": "user", "text": "旧消息"}),
            json!({"id": 11, "entry": 11, "role": "assistant", "text": "第一条新回复"}),
            json!({"id": 12, "entry": 12, "role": "assistant", "text": "第二条新回复"}),
        ],
        ..State::default()
    };
    let mut rt = Runtime::new(s, notes, (640.0, 500.0), Env::new(false, 1.0));
    rt.frame(0.0);
    let dividers: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| e.key.as_deref() == Some("unread-divider"))
        .collect();
    assert_eq!(dividers.len(), 1, "expected exactly one unread divider");
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("以下为新消息"))
    );
    assert_eq!(unread_divider_row(&rt.state), Some(1));

    // 2) Brand-new chat with no earlier message before the unread entry never renders a divider.
    let s_first = State {
        ready: true,
        bots: vec![json!({"id": "main", "name": "主助手"})],
        selected: Some("main".into()),
        unread_divider_after: Some(5),
        messages: vec![json!({"id": 11, "entry": 11, "role": "assistant", "text": "开场白"})],
        ..State::default()
    };
    let mut rt_first = Runtime::new(s_first, notes, (640.0, 300.0), Env::new(false, 1.0));
    rt_first.frame(0.0);
    assert!(rt_first.find("unread-divider").is_none());

    // 3) Returning to an unread Bot captures previous last-read cursor; switching or sending clears it.
    let mut s = State {
        ready: true,
        backend_session: Some(1),
        bots: vec![
            json!({"id": "alpha", "name": "Alpha", "unread": false}),
            json!({"id": "beta", "name": "Beta", "unread": false}),
        ],
        selected: Some("alpha".into()),
        messages: vec![
            json!({"id": 10, "entry": 10, "role": "user", "text": "hi"}),
            json!({"id": 11, "entry": 11, "role": "assistant", "text": "hello"}),
        ],
        ..State::default()
    };
    // Switch away to Beta: records Alpha's last seen entry (11) and clears divider.
    s.select_bot("beta".into());
    assert_eq!(s.unread_divider_after, None);
    assert_eq!(s.last_read_entries.get("alpha"), Some(&11));

    // Alpha receives unread messages in the background, then user opens Alpha.
    s.bots[0]["unread"] = json!(true);
    s.select_bot("alpha".into());
    assert_eq!(s.unread_divider_after, Some(11));

    // Sending a new user message clears the unread divider immediately.
    s.chat_loading = false;
    s.attachment_ready.insert("alpha".into());
    s.composer = rune::TextEdit::new("新的提问");
    s.queue_send();
    assert_eq!(s.unread_divider_after, None);
}

#[test]
fn compact_divider_keeps_running_state_while_streaming_and_expands_only_when_complete() {
    use serde_json::json;

    // 1. Streaming compact (running: true + partial text) stays in running state without button role.
    let s_stream = State {
        ready: true,
        bots: vec![json!({"id": "main", "name": "主助手"})],
        selected: Some("main".into()),
        messages: vec![json!({
            "id": 1,
            "role": "system",
            "origin": "compact",
            "running": true,
            "text": "正在流式输出的摘要草稿…"
        })],
        ..State::default()
    };
    let mut rt_stream = Runtime::new(s_stream, notes, (340.0, 260.0), Env::new(false, 1.0));
    rt_stream.frame(0.0);
    let chip = rt_stream
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("compact-note-main-1"))
        .expect("streaming compact chip");
    assert_eq!(chip.label.as_deref(), Some("正在压缩上下文…"));
    assert_ne!(chip.role, "button");
    assert!(chip.rect[0] + chip.rect[2] <= 340.5);
    // Clicking while streaming must not open summary body.
    let cx = chip.rect[0] + chip.rect[2] * 0.5;
    let cy = chip.rect[1] + chip.rect[3] * 0.5;
    rt_stream.pointer_down(cx, cy);
    rt_stream.pointer_up(cx, cy);
    rt_stream.frame(0.0);
    assert!(rt_stream.find("compact-note-main-1-body").is_none());

    // 2. Completed compact exposes button role and toggles expanded summary cleanly.
    let s_done = State {
        ready: true,
        bots: vec![json!({"id": "main", "name": "主助手"})],
        selected: Some("main".into()),
        messages: vec![json!({
            "id": 2,
            "role": "system",
            "origin": "compact",
            "text": "## 摘要\n- 已完成核心修改"
        })],
        ..State::default()
    };
    let mut rt_done = Runtime::new(s_done, notes, (340.0, 320.0), Env::new(false, 1.0));
    rt_done.frame(0.0);
    let done_chip = rt_done
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("compact-note-main-2"))
        .expect("completed compact chip");
    assert_eq!(done_chip.label.as_deref(), Some("已压缩上下文"));
    assert_eq!(done_chip.role, "button");
    let dx = done_chip.rect[0] + done_chip.rect[2] * 0.5;
    let dy = done_chip.rect[1] + done_chip.rect[3] * 0.5;
    rt_done.pointer_down(dx, dy);
    rt_done.pointer_up(dx, dy);
    rt_done.frame(0.0);
    assert!(rt_done.find("compact-note-main-2-body").is_some());
}

#[test]
fn reaction_and_tools_triggers_stay_distinct_and_bookmark_badge_unbookmarks() {
    use serde_json::json;

    let mut s = State {
        ready: true,
        backend_session: Some(1),
        bots: vec![json!({"id": "main", "name": "主助手"})],
        selected: Some("main".into()),
        messages: vec![json!({
            "id": 42,
            "entry": 42,
            "role": "assistant",
            "text": "重要结论"
        })],
        ..State::default()
    };
    s.panel_cache.insert(
        crate::model::bookmarks_path("main"),
        json!({
            "bookmarks": [{
                "entry_id": 42,
                "thread": "",
                "from": "bot",
                "preview": "重要结论",
                "created_at": "2026-12-08T00:00:00Z"
            }]
        }),
    );
    let mut rt = Runtime::new(s, notes, (720.0, 360.0), Env::new(false, 1.0));
    rt.frame(0.0);

    // Both triggers exist with distinct keys (`message-react-42` vs `message-tools-42`).
    let (rx, ry) = rt.find("message-react-42").expect("reaction trigger");
    let (tx, ty) = rt.find("message-tools-42").expect("tools trigger");
    assert!((rx - tx).abs() > 1.0 || (ry - ty).abs() > 1.0);

    // Clicking reaction trigger opens reactions-only menu; clicking tools trigger opens full menu.
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.0);
    assert!(
        rt.state
            .message_menu
            .as_ref()
            .is_some_and(|m| m.reactions_only)
    );

    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(0.0);
    assert!(
        rt.state
            .message_menu
            .as_ref()
            .is_some_and(|m| !m.reactions_only)
    );

    // Clicking `message-bookmarked-42` dispatches ToggleBookmark { entry_id: 42, bookmarked: false }.
    let (bx, by) = rt
        .find("message-bookmarked-42")
        .expect("bookmarked badge rendered");
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    rt.frame(0.0);
    assert!(rt.state.actions.iter().any(|a| {
        let a = match a {
            Action::Scoped { action, .. } => action.as_ref(),
            other => other,
        };
        matches!(
            a,
            Action::ToggleBookmark {
                bot,
                entry_id: 42,
                bookmarked: false,
            } if bot == "main"
        )
    }));
}

#[test]
fn chat_bubbles_keep_four_equal_corners_while_sending_and_after_stopping() {
    use serde_json::json;

    fn bubble(row: &El) -> Option<&El> {
        if row.key.as_deref() == Some(MESSAGE_BUBBLE) {
            return Some(row);
        }
        row.children.iter().find_map(bubble)
    }

    let s = State {
        ready: true,
        messages: vec![
            json!({"id":"1", "entry":1, "role":"user", "text":"Hello"}),
            json!({"id":"2", "entry":2, "role":"assistant", "text":"Hi"}),
            json!({"id":"ending:t", "task_id":"t", "role":"assistant", "text":"Stopped",
                "notice":true, "retryable":true, "stopped":true}),
        ],
        ..State::default()
    };
    let k = crate::theme::kit(false);
    let radii = [
        optimistic_user_row(&s, &s.messages[0], &k, false),
        message_row(&s, 0, &k, 640.0),
        message_row(&s, 1, &k, 640.0),
        message_row(&s, 2, &k, 640.0),
    ]
    .map(|row| bubble(&row).expect("message bubble").vis.radii());
    assert_eq!(radii, [[crate::theme::radius::MD; 4]; 4]);
}

#[test]
fn first_visible_bubble_gets_top_padding_after_hidden_process_rows() {
    use serde_json::json;

    let make_state = |with_plan: bool| {
        let mut messages = Vec::new();
        if with_plan {
            messages.push(json!({"id": 1, "role": "plan", "task_id": "t0"}));
        }
        messages.push(json!({"id": 2, "entry": 2, "role": "user", "text": "Hello"}));
        State {
            ready: true,
            bots: vec![json!({"id": "main", "name": "主助手"})],
            selected: Some("main".into()),
            messages,
            ..State::default()
        }
    };
    let mut rt = Runtime::new(
        make_state(true),
        |s, _| message_row(s, 1, &crate::theme::kit(false), 640.0),
        (640.0, 300.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let padded_y = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(MESSAGE_BUBBLE))
        .expect("visible user bubble")
        .rect[1];

    let mut rt_direct = Runtime::new(
        make_state(false),
        |s, _| message_row(s, 0, &crate::theme::kit(false), 640.0),
        (640.0, 300.0),
        Env::new(false, 1.0),
    );
    rt_direct.frame(0.0);
    let direct_y = rt_direct
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(MESSAGE_BUBBLE))
        .expect("direct first bubble")
        .rect[1];

    assert!(
        padded_y >= 26.0 && (padded_y - direct_y).abs() < 0.5,
        "first visible row after hidden plan row must keep pt(26.0): padded={padded_y}, direct={direct_y}"
    );
}

#[test]
fn finished_tool_reply_folds_leading_progress_narration_until_expanded() {
    use serde_json::json;
    let s = State {
        ready: true,
        bots: vec![json!({"id": "ads", "name": "google ads"})],
        selected: Some("ads".into()),
        messages: vec![json!({
            "id": "reply:t1:0",
            "entry": 10,
            "role": "assistant",
            "task_id": "t1",
            "text": "我去拉一下数据。\n\n最终结论：一切正常。",
            "parts": [
                {"id": 10, "text": "我去拉一下数据。"},
                {"id": 11, "text": "最终结论：一切正常。"}
            ],
            "run_steps": [
                {"kind": "connector", "text": "google-ads", "status": "done"}
            ]
        })],
        ..State::default()
    };
    let mut rt = Runtime::new(
        s,
        |s, _| message_row(s, 0, &crate::theme::kit(false), 640.0),
        (640.0, 400.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let has_text = |rt: &Runtime<State>, needle: &str| {
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref().is_some_and(|t| t.contains(needle)))
    };
    assert!(has_text(&rt, "最终结论：一切正常。"));
    assert!(
        !has_text(&rt, "我去拉一下数据。"),
        "leading progress narration should fold by default after completion"
    );
    assert!(has_text(&rt, "任务过程 (1)"));

    let toggle = rt
        .elements()
        .into_iter()
        .find(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("narration-toggle-"))
        })
        .expect("narration disclosure toggle");
    let [x, y, w, h] = toggle.rect;
    rt.pointer_down(x + w / 2.0, y + h / 2.0);
    rt.pointer_up(x + w / 2.0, y + h / 2.0);
    rt.frame(0.1);
    assert!(
        has_text(&rt, "我去拉一下数据。"),
        "clicking disclosure should expand folded progress narration"
    );
}

#[test]
fn narration_fold_rejects_reports_lists_math_and_tilde_fences_and_distinct_reactions_work() {
    use crate::composition::{DraftBook, Scope};
    use serde_json::json;

    let long_prose = "Checking deployment status across every region. ".repeat(5);
    for (case, report) in [
        ("over-160-chars", long_prose.as_str()),
        ("three-lines", "Line one\nLine two\nLine three"),
        ("multi-paragraph", "First paragraph.\n\nSecond paragraph."),
        ("heading", "# Deployment Summary\nAll services healthy."),
        ("bullet-dash", "- Checked primary database"),
        ("bullet-star", "* Checked replica lag"),
        ("bullet-plus", "+ Checked cache hit rate"),
        ("blockquote", "> Note from release log"),
        ("pipe-table", "| Service | Status |"),
        ("numbered-list", "1. Checked database\n2. Checked cache"),
        ("tilde-fence", "~~~sh\nkubectl get pods\n~~~"),
        ("display-math-dollar", "$$x^2 + y^2 = z^2$$"),
        ("display-math-bracket", "\\[E = mc^2\\]"),
    ] {
        assert!(
            !is_short_narration(report),
            "case {case} must not be treated as short progress narration"
        );
        let s = State {
            ready: true,
            bots: vec![json!({"id": "ads", "name": "ops"})],
            selected: Some("ads".into()),
            messages: vec![json!({
                "id": "reply:t1:0",
                "entry": 10,
                "role": "assistant",
                "task_id": "t1",
                "text": format!("{report}\n\nDone."),
                "parts": [
                    {"id": 10, "text": report},
                    {"id": 11, "text": "Done."}
                ],
                "run_steps": [
                    {"kind": "connector", "text": "ops", "status": "done"}
                ]
            })],
            ..State::default()
        };
        let mut rt = Runtime::new(
            s,
            |s, _| message_row(s, 0, &crate::theme::kit(false), 640.0),
            (640.0, 480.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(
            rt.elements().iter().all(|e| {
                !e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("narration-toggle-"))
            }),
            "case {case} should remain unfolded"
        );
    }

    // Decimal numbers at the start of a line are plain narration, not numbered lists.
    assert!(is_short_narration(
        "3.14 seconds elapsed while reading metrics."
    ));

    // Multiple user reaction pills on one message get distinct keys, and edit_turn focuses desktop composer.
    let sent = DraftBook::default()
        .capture(Scope::new(1, "ads", None), "Check pods", &[])
        .unwrap();
    let mut s = State {
        ready: true,
        backend_session: Some(1),
        bots: vec![json!({"id": "ads", "name": "ops"})],
        selected: Some("ads".into()),
        messages: vec![json!({
            "id": 1,
            "entry": 1,
            "role": "user",
            "task_id": "t1",
            "task_status": "completed",
            "text": "Check pods"
        })],
        reactions: vec![
            json!({"entry": 1, "who": "user", "emoji": "+"}),
            json!({"entry": 1, "who": "user", "emoji": "!"}),
        ],
        ..State::default()
    };
    s.retry_sources.insert("t1".into(), sent);
    s.attachment_ready.insert("ads".into());
    let mut rt = Runtime::new(
        s,
        |s, _| message_row(s, 0, &crate::theme::kit(false), 640.0),
        (640.0, 320.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("reaction-remove-1-0").is_some());
    assert!(rt.find("reaction-remove-1-1").is_some());

    assert!(!rt.state.composer.focused);
    edit_turn(&mut rt.state, "t1");
    assert!(rt.state.editing_current_turn());
    assert_eq!(rt.state.composer.focused, !super::quota::PHONE);
}

#[test]
fn report_from_reply_uses_its_own_request_and_cannot_expose_a_private_thread() {
    use serde_json::json;
    let mut s = State {
        ready: true,
        backend_session: Some(1),
        selected: Some("a".into()),
        bots: vec![json!({"id":"a","name":"Analysis"})],
        messages: vec![
            json!({"id":1,"entry":1,"role":"user","task_id":"first","text":"Compare last week","mentions":{"widgets":[{"name":"Sales"}]}}),
            json!({"id":2,"entry":2,"role":"assistant","task_id":"first","task_status":"completed","text":"~~~~md\n~~~\n# Example\n[Link](https://code.example.org)\n~~~~\n# Summary\n| Region | Total |\n| --- | --- |\n| East | 1280 |\n[Sources](https://reports.example.org/items?session=never-copy)"}),
            json!({"id":3,"entry":3,"role":"user","task_id":"next","text":"A different task"}),
        ],
        ..State::default()
    };
    s.composer = rune::TextEdit::new("Not part of the routine");
    open_tools(&mut s, 2, None);
    reuse::open(&mut s);
    let form = s.routines.form.as_ref().unwrap();
    let body = form.build_body().unwrap();
    assert_eq!(body["bot_id"], "a");
    assert_eq!(body["name"], "Summary");
    assert_eq!(body["prompt"], "Compare last week");
    assert_eq!(body["schedule"], "0 9 * * 1");
    assert_eq!(body["report"]["sources"], "Sales, reports.example.org");
    assert!(
        body["report"]["layout"]
            .as_str()
            .unwrap()
            .contains("Region | Total")
    );
    for old in [
        "1280",
        "never-copy",
        "Not part",
        "different task",
        "Example",
    ] {
        assert!(!body.to_string().contains(old));
    }
    assert!(s.actions.iter().all(|a| !a.is_mutation()));
    assert_eq!(s.composer.text, "Not part of the routine");
    assert_eq!(
        crate::view::panels::routines::RoutineForm::from_routine(&body)
            .build_body()
            .unwrap()["report"],
        body["report"]
    );
    for status in ["queued", "running", "stopped", "failed", ""] {
        s.messages[1]["task_status"] = json!(status);
        assert!(reuse::source(&s, &s.messages[1]).is_none());
    }
    s.messages[1]["task_status"] = json!("completed");
    s.bots[0]["team"] = json!({"main_thread":"shared","role":"admin"});
    s.thread = Some("private".into());
    assert!(reuse::source(&s, &s.messages[1]).is_none());
    s.thread = Some("shared".into());
    assert!(reuse::source(&s, &s.messages[1]).is_some());
    s.bots[0]["team"]["role"] = json!("member");
    assert!(reuse::source(&s, &s.messages[1]).is_none());
    s.bots[0]["team"]["role"] = json!("admin");
    s.messages[0]["text"] = json!("Use [redacted]");
    assert!(reuse::source(&s, &s.messages[1]).is_none());
}

#[test]
fn cancelling_a_new_report_returns_to_the_conversation_with_its_draft() {
    let mut s = State::default();
    crate::fixtures::report(&mut s, true);
    s.composer.text = "still typing".into();
    assert!(s.routines.form.is_some());
    assert!(crate::view::panels::routines::step_back(&mut s));
    assert!(s.panel.is_none() && s.routines.form.is_none());
    assert_eq!(s.composer.text, "still typing");
    assert!(!s.actions.iter().any(Action::is_mutation));
}
