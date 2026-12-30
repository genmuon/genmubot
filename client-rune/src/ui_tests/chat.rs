//! UI interaction tests: chat timeline, sign-in, and connector pickers.
use super::*;

/// A scene, the control to press in it, and what the test needs beside them.
type Scene<T> = (fn(&mut State), &'static str, T);

#[test]
fn chat_shows_a_loader_until_the_first_read_confirms_it_is_empty() {
    let mut rt = open_rt((1180.0, 800.0), |s| s.fixture = false);
    rt.tap_key("bot-beta");
    assert!(rt.has("chat-loading") && rt.no("chat-empty"));

    rt.upd(|s| s.chat_loading = false);
    assert!(rt.no("chat-loading") && rt.has("chat-empty"));
}

#[test]
fn a_preview_without_runners_preserves_the_unsent_draft() {
    let mut s = state();
    s.boot = json!({"runners":[{"id":"codex","enabled":false}]});
    s.composer = TextEdit::new("继续写草稿");
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.has("local-execution-unavailable"));
    rt.state.queue_send();
    assert!(rt.state.actions.is_empty());
    assert_eq!(rt.state.composer.text, "继续写草稿");
    rt.upd(|s| s.boot["runners"][0]["enabled"] = true.into());
    assert!(rt.no("local-execution-unavailable"));
    rt.state.queue_send();
    assert!(matches!(rt.state.actions.as_slice(), [Action::Send { .. }]));
}

#[test]
fn a_running_task_turns_the_send_key_into_stop_until_something_is_typed() {
    let press_edge = |rt: &mut Runtime<State>, key| {
        settle_rt(rt);
        let [x, y, width, height] = rect(rt, key);
        let [face_x, _, face_width, _] = rect(rt, "composer-primary-face");
        assert_eq!(width - face_width, 4.0);
        assert!(x + 1.0 < face_x);
        let (px, py) = (x + 1.0, y + height / 2.0);
        tap(rt, px, py);
        settle_rt(rt);
    };
    let mut s = state();
    s.running = true;
    s.thinking = vec![("visible".into(), "b".into(), String::new())];
    s.composer = TextEdit::new("下一条");
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.no("stop"));
    press_edge(&mut rt, "send");
    assert!(matches!(rt.state.actions.as_slice(), [Action::Send { .. }]));
    rt.upd(|s| {
        s.actions.clear();
        s.composer = TextEdit::new("");
    });
    assert!(rt.no("send"));
    press_edge(&mut rt, "stop");
    assert!(matches!(rt.state.actions.as_slice(), [Action::Stop(task)] if task == "visible"));
    rt.upd(|s| s.composer = TextEdit::new("  再说一句"));
    assert!(rt.no("stop") && rt.has("send"));

    rt.upd(|s| {
        s.composer = TextEdit::new("");
        s.running = false;
        s.bots[0]["queued_count"] = 1.into();
    });
    rt.hidden(&["stop", "send"]);
}

#[test]
fn a_queue_keeps_the_empty_composer_and_stop_key_on_one_line() {
    for (width, key_size) in [(320., 36.), (390., 36.), (1180., 24.)] {
        let mut s = state();
        s.running = true;
        s.thinking = vec![("active".into(), "alpha".into(), String::new())];
        s.supplement_task = Some("active".into());
        s.follow_up = Some(true);
        let mut rt = runtime(s, (width, 800.));
        let [_, _, _, height] = rect(&rt, "composer-controls");
        rt.upd(|s| {
            s.queued_messages = Some(vec![crate::model::QueuedMessage {
                task: "pending".into(),
                text: "Next".into(),
                receiving: false,
                follow_up: None,
                has_attachments: false,
                held: false,
            }]);
        });
        settle_rt(&mut rt);
        let [_, top, _, after] = rect(&rt, "composer-controls");
        assert_eq!(height, after, "queue changed the editor height at {width}");
        let [_, y, w, h] = rect(&rt, "composer-input");
        let [_, sy, _, sh] = rect(&rt, "stop");
        assert!(w > 0. && (y + h / 2. - sy - sh / 2.).abs() < 0.5);
        let mut right = 0.;
        for key in [
            "queue-promote-pending",
            "queue-edit-pending",
            "queue-cancel-pending",
        ] {
            let [x, y, w, h] = rect(&rt, key);
            assert!(
                x >= right + 4. && x + w <= width && y + h <= top,
                "{key} at {width}"
            );
            assert_eq!(h, key_size);
            right = x + w;
        }
        rt.tap_key("stop");
        assert!(matches!(rt.state.actions.as_slice(), [Action::Stop(id)] if id == "active"));
    }
}

#[test]
fn a_held_message_can_resume_with_attachments_without_sending_the_draft() {
    let mut s = state();
    s.composer = TextEdit::new("keep draft");
    s.queued_messages = Some(vec![crate::model::QueuedMessage {
        receiving: false,
        task: "held".into(),
        text: String::new(),
        follow_up: None,
        has_attachments: true,
        held: true,
    }]);
    let mut rt = runtime(s, (780.0, 760.0));
    settle_rt(&mut rt);
    assert!(rt.has("queue-edit-held") && rt.has("queue-cancel-held"));
    assert!(rt.no("queue-promote-held"));
    rt.tap_key("queue-resume-held");
    assert!(
        matches!(rt.state.actions.pop(),Some(Action::EditQueued{task,resume:true,expected,content,..}) if task=="held" && expected.is_empty() && content.is_empty())
    );
    assert_eq!(rt.state.composer.text, "keep draft");
}

#[test]
fn send_options_cannot_send_while_the_draft_controls_appear() {
    for size in [(1180.0, 800.0), (480.0, 800.0)] {
        let mut rt = open_rt(size, |s| {
            s.running = true;
            s.supplement_task = Some("running".into());
            s.follow_up = Some(true);
            s.thinking = vec![("running".into(), "b".into(), String::new())];
            s.queued_messages = Some(vec![]);
        });
        rt.tap_key(MESSAGE_BOX);
        settle_rt(&mut rt);
        rt.paste("补充");
        rt.frame(0.0);
        rt.frame(0.016);
        let [x, y, w, h] = rect(&rt, "composer-queue-send");
        let send = rect(&rt, "send");
        assert!(x + w <= send[0], "{size:?} options {x}+{w} vs {send:?}");
        rt.pointer_down(x + w / 2., y + h / 2.);
        rt.pointer_up(x + w / 2., y + h / 2.);
        rt.frame(0.0);
        assert_eq!(rt.panel(), Some("composer-send-options"));
        assert_eq!(rt.state.composer.text, "补充");
        assert!(
            !rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::Send { .. }))
        );
    }
}

#[test]
fn composer_send_options_preserve_the_draft_and_allow_pending_message_changes() {
    let mut s = state();
    s.running = true;
    s.supplement_task = Some("running".into());
    s.follow_up = Some(true);
    s.thinking = vec![("running".into(), "b".into(), String::new())];
    s.composer = TextEdit::new("保留这段草稿");
    s.queued_messages = Some(vec![crate::model::QueuedMessage {
        receiving: false,
        task: "pending".into(),
        text: "原来的正文".into(),
        follow_up: None,
        has_attachments: false,
        held: false,
    }]);
    let mut rt = runtime(s, (1180.0, 800.0));
    let open = |rt: &mut Runtime<State>| {
        settle_rt(rt);
        right_click(rt, "send");
        settle_rt(rt);
        assert_eq!(rt.panel(), Some("composer-send-options"));
    };
    settle_rt(&mut rt);
    rt.tap_key("composer-queue-send");
    settle_rt(&mut rt);
    assert_eq!(rt.panel(), Some("composer-send-options"));
    let [x, y, w, _] = rect(&rt, "composer-queue-send");
    let [mx, my, mw, _] = rect(&rt, "composer-follow-up");
    assert!(
        mx <= x + w && mx + mw >= x && my < y,
        "{mx} {my} {mw} vs {x} {y} {w}"
    );
    rt.tap_key("composer-follow-up");
    assert!(matches!(
        rt.state.actions.pop(),
        Some(Action::Send {
            origin: SendOrigin::FollowUpComposer(task),
            ..
        }) if task == "running"
    ));
    open(&mut rt);
    rt.tap_key("composer-stop");
    assert!(matches!(rt.state.actions.pop(), Some(Action::Stop(task)) if task == "running"));
    assert_eq!(rt.state.composer.text, "保留这段草稿");

    open(&mut rt);
    rt.tap_key("composer-supplement");
    assert!(matches!(
        rt.state.actions.pop(),
        Some(Action::Send { origin: SendOrigin::SupplementComposer(task), .. })
        if task == "running"
    ));
    open(&mut rt);
    rt.tap_key("composer-queue");
    assert!(matches!(
        rt.state.actions.pop(),
        Some(Action::Send {
            origin: SendOrigin::QueuedComposer,
            ..
        })
    ));

    rt.tap_key("queue-edit-pending");
    rt.upd(|s| s.queue_editor.as_mut().unwrap().text = TextEdit::new("更新后的正文"));
    rt.tap_key("queue-edit-save");
    assert!(matches!(
        rt.state.actions.pop(),
        Some(Action::EditQueued { task, content, .. }) if task == "pending" && content == "更新后的正文"
    ));
    rt.tap_key("queue-cancel-pending");
    assert!(matches!(
        rt.state.actions.pop(),
        Some(Action::CancelQueued { task, .. }) if task == "pending"
    ));
    assert_eq!(rt.state.composer.text, "保留这段草稿");

    // Older hosts do not advertise an editable queue.
    rt.update(|s, _| {
        s.queued_messages = None;
        s.supplement_task = None;
    });
    open(&mut rt);
    rt.tap_key("composer-queue");
    assert!(rt.state.actions.is_empty());
    assert_eq!(rt.state.composer.text, "保留这段草稿");
}

#[test]
fn the_first_streaming_frame_defaults_to_queue_but_a_question_still_takes_a_reply() {
    for answering in [false, true] {
        let mut s = state();
        s.running = true;
        s.supplement_task = None;
        s.queued_messages = Some(Vec::new());
        if answering {
            s.messages
                .push(json!({"role":"question","action":{"status":"pending"}}));
        }
        s.composer = TextEdit::new("next");
        s.queue_send();
        let Some(Action::Send { origin, .. }) = s.actions.pop() else {
            panic!("not sent")
        };
        assert_eq!(
            origin,
            if answering {
                SendOrigin::Composer
            } else {
                SendOrigin::QueuedComposer
            }
        );
    }
}

#[test]
fn enter_respects_the_running_engines_capability_and_up_edits_only_a_pending_draft() {
    for (supported, attachment) in [
        (None, false),
        (Some(false), false),
        (Some(true), true),
        (Some(true), false),
    ] {
        let mut s = state();
        s.running = true;
        s.supplement_task = Some("running".into());
        s.follow_up = supported;
        s.thinking = vec![("running".into(), "b".into(), String::new())];
        s.queued_messages = Some(vec![crate::model::QueuedMessage {
            receiving: false,
            task: "pending".into(),
            text: "再补充一句".into(),
            follow_up: None,
            has_attachments: false,
            held: false,
        }]);
        s.composer = TextEdit::new("保留输入");
        if attachment {
            s.draft_attachments.insert(
                s.draft_key(),
                vec![json!({"id":"attachment","filename":"file.pdf"})],
            );
        }
        let mut rt = runtime(s, (390., 810.));
        rt.tap_key("input");
        settle_rt(&mut rt);
        assert!(
            rt.state.composer.focused,
            "focus {supported:?} {attachment}"
        );
        key_press(&mut rt, Key::Up);
        assert!(rt.state.queue_editor.is_none());
        key_press(&mut rt, Key::Enter);
        let Some(Action::Send { origin, .. }) = rt.state.actions.pop() else {
            panic!(
                "no send {supported:?} {attachment} focused={} error={:?} text={}",
                rt.state.composer.focused, rt.state.error, rt.state.composer.text
            )
        };
        if supported == Some(true) && !attachment {
            assert!(matches!(origin, SendOrigin::FollowUpComposer(task) if task=="running"));
        } else {
            assert!(matches!(origin, SendOrigin::QueuedComposer));
        }
        rt.upd(|s| {
            s.draft_attachments.clear();
            s.composer = TextEdit::new("");
            s.composer.focused = true;
        });
        rt.tap_key("input");
        rt.ime(Ime::Preedit("xie".into(), Some((0, 3)), Vec::new()));
        rt.frame(0.0);
        assert!(rt.state.composer.preedit().is_some());
        key_press(&mut rt, Key::Up);
        key_press(&mut rt, Key::Enter);
        assert!(rt.state.queue_editor.is_none() && rt.state.actions.is_empty());
        rt.ime(Ime::Commit(String::new()));
        settle_rt(&mut rt);
        key_press(&mut rt, Key::Up);
        assert_eq!(
            rt.state.queue_editor.as_ref().unwrap().text.text,
            "再补充一句"
        );
        assert!(rt.state.composer.text.is_empty() && rt.state.actions.is_empty());
    }
}

/// A group takes Queue message while its round goes on, and Steer now only while the host names
/// a member's turn to add to. What waits shows in the same list as in a chat.
#[test]
fn a_group_offers_queue_and_supplement_while_its_members_speak() {
    let mut s = state();
    s.bots
        .push(json!({"id":"room","name":"合成群","members":["alpha","beta"],"room_mode":"commander","coordination":{"commander":"alpha","phase":"idle"}}));
    s.selected = Some("room".into());
    s.running = true;
    s.supplement_task = Some("speaking".into());
    s.composer = TextEdit::new("补一句");
    s.queued_messages = Some(vec![crate::model::QueuedMessage {
        receiving: false,
        task: "pending".into(),
        text: "等大家说完再问".into(),
        follow_up: None,
        has_attachments: false,
        held: false,
    }]);
    let mut rt = runtime(s, (1180.0, 800.0));
    let open = |rt: &mut Runtime<State>| {
        settle_rt(rt);
        right_click(rt, "send");
        settle_rt(rt);
    };
    assert!(rt.has("queue-edit-pending"));
    if !cfg!(any(target_os = "ios", target_os = "android")) {
        rt.tap_key("input");
        key_mods(
            &mut rt,
            Key::Enter,
            Mods {
                alt: true,
                ..Mods::default()
            },
        );
        assert!(matches!(
            rt.state.actions.pop(),
            Some(Action::Send {
                origin: SendOrigin::QueuedComposer,
                ..
            })
        ));
    }
    open(&mut rt);
    rt.tap_key("composer-queue");
    assert!(matches!(
        rt.state.actions.pop(),
        Some(Action::Send {
            origin: SendOrigin::QueuedComposer,
            ..
        })
    ));
    open(&mut rt);
    rt.tap_key("composer-supplement");
    assert!(matches!(
        rt.state.actions.pop(),
        Some(Action::Send { origin: SendOrigin::SupplementComposer(task), .. })
        if task == "speaking"
    ));

    // The round is between two members, or the speaker waits on a card: nothing to add to.
    rt.update(|s, _| s.supplement_task = None);
    open(&mut rt);
    rt.tap_key("composer-supplement");
    assert!(rt.state.actions.is_empty());
    rt.update(|s, _| super::panels::close(s));

    rt.update(|s, _| s.running = false);
    open(&mut rt);
    assert_ne!(rt.panel(), Some("composer-send-options"));
    rt.hidden(&["composer-queue", "composer-supplement"]);
}

#[test]
fn a_background_run_shows_a_card_with_its_own_stop_beside_a_free_composer() {
    let mut s = state();
    s.running = false;
    s.background = vec![crate::model::BackgroundRun {
        task_id: "bg-1".into(),
        title: "搜日志".into(),
    }];
    s.composer = TextEdit::new("先聊别的");
    let mut rt = runtime(s, (1180.0, 800.0));
    settle_rt(&mut rt);
    assert!(rt.has_text("后台进行中：搜日志") && rt.has("send") && rt.no("stop"));
    rt.tap_key("background-stop-bg-1");
    assert!(matches!(
        rt.state.actions.as_slice(),
        [Action::Stop(task)] if task == "bg-1"
    ));
    assert_eq!(rt.state.composer.text, "先聊别的");
    rt.upd(|s| s.background.clear());
    assert!(rt.no("composer-background"));
}

#[test]
fn a_narrow_follow_up_keeps_the_model_separate_from_the_send_and_settings_keys() {
    let mut s = state();
    fixtures::models(&mut s);
    s.running = true;
    s.thinking = vec![("running".into(), "b".into(), String::new())];
    s.follow_up = Some(true);
    s.queued_messages = Some(Vec::new());
    s.supplement_task = Some("running".into());
    s.composer = TextEdit::new("one\ntwo");
    let mut rt = runtime(s, (350., 720.));
    for expanded in [false, true, false] {
        settle_rt(&mut rt);
        let mut previous = 0.;
        for key in [
            "composer-plus",
            "composer-model",
            "composer-options",
            "composer-voice",
            "composer-queue-send",
            "send",
        ] {
            let [x, _, w, _] = rect(&rt, key);
            assert!(
                x + 0.5 >= previous && x + w <= 350.,
                "{key} overlaps or overflows at {x} + {w} after {previous}"
            );
            previous = x + w;
        }
        assert_eq!(rt.has("composer-approval"), expanded);
        rt.tap_key("composer-options");
    }
    assert!(rt.state.actions.is_empty());
}

#[test]
fn the_composer_keeps_attachments_and_the_model_to_the_left_of_actions() {
    for size in [(1180.0, 800.0), (375.0, 812.0)] {
        let mut s = state();
        fixtures::models(&mut s);
        // Two lines: past the one-line box, so every control shows.
        s.composer = TextEdit::new("继续写草稿\n下一段");
        let rt = runtime(s, size);
        let [left, top, width, height] = rect(&rt, "composer-controls");
        let mut previous = left;
        for key in [
            "composer-plus",
            "composer-model",
            "composer-speed",
            "composer-approval",
            "composer-voice",
            "send",
        ] {
            let [x, y, w, h] = rt
                .presented(key)
                .unwrap_or_else(|| panic!("missing {key}"))
                .0;
            assert!(
                x + 0.5 >= previous,
                "{key} overlaps its neighbor at {size:?}"
            );
            assert!(
                y >= top && y + h <= top + height + 0.5,
                "{key} leaves the controls"
            );
            assert!(x + w <= left + width + 0.5, "{key} leaves the controls");
            previous = x + w;
        }
    }
}

#[test]
fn a_wider_window_lets_the_opened_composer_fold_back_to_one_line() {
    let mut rt = open_rt((920.0, 800.0), fixtures::models);
    let height = |rt: &Runtime<State>| rect(rt, "composer")[3];
    let line = height(&rt);
    rt.tap_key("composer-input/scroll/input");
    let mut typed = 0;
    while height(&rt) < line + 14.0 {
        typed += 1;
        assert!(typed < 200, "the words never opened the box");
        commit_ime(&mut rt, "写");
        settle_rt(&mut rt);
    }
    rt.set_viewport((1600.0, 800.0), 1.0);
    for _ in 0..3 {
        rt.frame(0.0);
        rt.settle_all();
    }
    rt.frame(0.0);
    assert!(
        (height(&rt) - line).abs() < 1.0,
        "{} vs {line}",
        height(&rt)
    );
}

#[test]
fn an_empty_composer_opens_on_one_line_even_with_a_saved_height() {
    for width in [390.0, 1180.0] {
        let size = (width, 800.0);
        let line = rect(&runtime(state(), size), "composer")[3];
        for saved in [34.0, 180.0] {
            let mut rt = open_rt(size, |s| {
                crate::controller::apply_shared_preferences(s, &json!({"composerHeight": saved}));
                s.begin_chat_view();
            });
            let empty = rect(&rt, "composer")[3];
            rt.tap_key("composer-input/scroll/input");
            rt.ime(Ime::Preedit("zi".into(), Some((0, 2)), Vec::new()));
            rt.frame(0.0);
            settle_rt(&mut rt);
            let composing = rect(&rt, "composer")[3];
            commit_ime(&mut rt, "字");
            settle_rt(&mut rt);
            let first = rect(&rt, "composer")[3];
            assert_eq!(rt.state.composer.text, "字");
            key_press(&mut rt, Key::Backspace);
            settle_rt(&mut rt);
            assert!(rt.state.composer.text.is_empty());
            let cleared = rect(&rt, "composer")[3];
            assert_eq!(
                [empty, composing, first, cleared],
                [line; 4],
                "{width}pt, saved {saved}pt"
            );

            commit_ime(&mut rt, "One\nTwo");
            settle_rt(&mut rt);
            assert!(rect(&rt, "composer")[3] > line.max(saved));
        }
    }
}

#[test]
fn the_composer_stays_one_line_until_the_words_outgrow_it_then_reflows_the_same_editor() {
    for size in [(1180.0, 800.0), (390.0, 812.0)] {
        let mut rt = open_rt(size, fixtures::models);
        let bounds = |rt: &Runtime<State>, key| rect(rt, key);
        let editor_path = |rt: &Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|el| el.path.ends_with("/composer-input/scroll/input"))
                .unwrap()
                .path
        };
        let height = bounds(&rt, "composer")[3];
        let path = editor_path(&rt);
        let [_, input_y, _, input_h] = bounds(&rt, "composer-input");
        for key in ["composer-plus", "composer-voice"] {
            let [_, y, _, h] = bounds(&rt, key);
            assert!((y + h / 2.0 - input_y - input_h / 2.0).abs() < 1.0);
        }
        assert!(rt.no("send"));
        let settle = |rt: &mut Runtime<State>| {
            rt.frame(0.0);
            settle_rt(rt);
        };
        // Focus alone keeps the one line.
        rt.tap_key("composer-input/scroll/input");
        assert!(rt.state.composer.focused);
        assert_eq!(editor_path(&rt), path);
        assert!((bounds(&rt, "composer")[3] - height).abs() < 1.0);
        assert!(rt.no("send"));
        rt.ime(Ime::Preedit("xie".into(), Some((0, 3)), Vec::new()));
        rt.frame(0.0);
        assert!(rt.state.composer.text.is_empty() && rt.state.composer.preedit().is_some());
        rt.ime(Ime::Commit("写".into()));
        settle(&mut rt);
        assert_eq!(rt.state.composer.text, "写");
        assert!(rt.state.actions.is_empty());
        // A word that fits stays on the line, and can be sent from it.
        assert!((bounds(&rt, "composer")[3] - height).abs() < 1.0);
        assert!(rt.has("send"));
        // Words past the line open the box, the same editor in it.
        rt.ime(Ime::Commit("写".repeat(60)));
        settle(&mut rt);
        assert_eq!(editor_path(&rt), path);
        assert!(bounds(&rt, "composer")[3] > height + 14.0);
        assert!(rt.has("composer-model") && rt.has("send"));

        rt.upd(|s| s.composer = TextEdit::new(""));
        tap(&mut rt, size.0 - 18.0, size.1 / 2.0);
        settle_rt(&mut rt);
        assert!(!rt.state.composer.focused);
        assert!((bounds(&rt, "composer")[3] - height).abs() < 1.0);
        rt.upd(|s| {
            s.draft_attachments.insert(
                s.draft_key(),
                vec![json!({"id": "file", "filename": "对话记录.txt"})],
            );
        });
        settle_rt(&mut rt);
        assert!(rt.has("send"));
        assert!(bounds(&rt, "composer")[3] > height + 14.0);
        // Sending from the one-line box: it goes as it is, with no larger box first.
        rt.upd(|s| {
            s.draft_attachments.clear();
            s.composer = TextEdit::new("你好");
            s.busy = true;
            s.running = true;
        });
        settle_rt(&mut rt);
        assert!((bounds(&rt, "composer")[3] - height).abs() < 1.0);
        // The run goes on in the same box, its stop key there.
        rt.upd(|s| {
            s.composer = TextEdit::new("");
            s.busy = false;
        });
        settle_rt(&mut rt);
        assert!(rt.has("stop"));
        assert!((bounds(&rt, "composer")[3] - height).abs() < 1.0);
    }
}

#[test]
fn a_narrow_idle_composer_reveals_model_controls_without_starting_the_editor() {
    let mut rt = open_rt((375.0, 800.0), fixtures::models);
    assert!(rt.no("composer-model"));
    rt.tap_key("composer-options");
    assert!(!rt.state.composer.focused);
    assert!(rt.has("composer-model") && rt.has("composer-approval"));
    rt.tap_key("composer-model");
    assert_eq!(rt.panel(), Some("composer-model"));
    rt.update(|s, _| super::panels::close(s));
    rt.tap_key("composer-options");
    assert!(rt.no("composer-model") && !rt.state.composer.focused);
}

#[test]
fn the_owner_bar_asks_the_cat_opening_it_or_bringing_it_once() {
    let claims = |rt: &Runtime<State>| {
        rt.state
            .actions
            .iter()
            .filter(|action| {
                matches!(
                    action,
                    Action::Scoped { session: 7, action } if matches!(
                        action.as_ref(), Action::ClaimCat { name, .. } if name == &tr("小猫")
                    )
                )
            })
            .count()
    };
    for width in [1180.0, 390.0] {
        let mut s = state();
        s.fixture = false;
        s.backend_session = Some(7);
        s.selected = None;
        s.panel = Some("settings".into());
        let mut rt = runtime(s, (width, 800.0));
        rt.update(|s, _| s.panel = None);
        let ask = |rt: &mut Runtime<State>| {
            if width > 760.0 {
                rt.tap_key("settings-entry");
                return rt.tap_key("owner-menu-cat");
            }
            rt.clicks(&["tab-me", "settings-cat"]);
            rt.update(|s, _| s.panel = None);
        };
        // Before the list arrives nothing is known about the cat: the key waits.
        ask(&mut rt);
        assert_eq!(claims(&rt), 0);

        rt.update(|s, _| {
            s.bots_loaded = true;
            s.bots
                .push(json!({"id":"cat","name":"小猫","special":"cat","hidden":true}));
        });
        ask(&mut rt);
        ask(&mut rt);
        assert_eq!(claims(&rt), 1, "one claim at {width}");

        // A visible cat opens at once, closing what covered the chat.
        rt.update(|s, _| {
            s.actions.clear();
            s.busy = false;
            s.bots.last_mut().unwrap()["hidden"] = false.into();
            s.panel = Some("settings".into());
        });
        rt.update(|s, _| super::sidebar::ask_cat(s, Some("遇到这个报错".into())));
        assert_eq!(rt.state.selected.as_deref(), Some("cat"));
        assert!(rt.state.panel.is_none());
        assert!(rt.state.composer.text.is_empty());
        assert!(has_action(
            &rt,
            |a| matches!(a, Action::Send { bot, sent, .. } if bot == "cat" && sent == "遇到这个报错")
        ));
        assert_eq!(claims(&rt), 0);

        // A later report never sends or overwrites an unfinished draft.
        rt.update(|s, _| {
            s.actions.clear();
            s.quick_actions.clear();
            s.composer = TextEdit::new("还没发的话");
        });
        rt.update(|s, _| super::sidebar::ask_cat(s, Some("又一个报错".into())));
        assert_eq!(rt.state.composer.text, "还没发的话");
        assert!(has_action(
            &rt,
            |a| matches!(a, Action::Send { bot, sent, .. } if bot == "cat" && sent == "又一个报错")
        ));
    }
}

#[test]
fn help_returns_to_the_original_thread_without_joining_bot_choices() {
    for width in [1180.0, 390.0] {
        let mut s = state();
        s.bots_loaded = true;
        s.bots.push(json!({
            "id":"support","name":"Help","special":"cat","pinned":true,"used":100
        }));
        s.thread = Some("original".into());
        s.composer = TextEdit::new("work draft");
        s.drafts.insert("support".into(), "help draft".into());
        let mut rt = runtime(s, (width, 800.0));
        assert_eq!(
            super::sidebar::ordered_visible_bot_ids(&rt.state),
            ["alpha", "beta"]
        );
        let pick = super::selection_bar::target(&rt.state, "bot:support").unwrap();
        assert_ne!(pick.0, "support");
        rt.upd(|s| super::sidebar::ask_cat(s, None));
        rt.shown(&["help-back"]);
        rt.hidden(&["bot-support", "bot-side-settings"]);
        assert_eq!(rt.state.selected.as_deref(), Some("support"));
        assert_eq!(rt.state.composer.text, "help draft");
        rt.upd(|s| super::sidebar::ask_cat(s, None));
        rt.tap_key("help-back");
        assert_eq!(rt.state.selected.as_deref(), Some("alpha"));
        assert_eq!(rt.state.thread.as_deref(), Some("original"));
        assert_eq!(rt.state.composer.text, "work draft");
        assert!(rt.state.help_return.is_none());
    }
}

#[test]
fn help_can_close_to_an_empty_bot_list_after_an_access_change() {
    let mut s = state();
    s.bots_loaded = true;
    s.bots
        .push(json!({"id":"support","name":"Help","special":"cat"}));
    super::sidebar::ask_cat(&mut s, None);
    s.bots.retain(|bot| bot["special"] == "cat");
    s.leave_help();
    assert!(s.selected.is_none());
    assert!(super::sidebar::ordered_visible_bot_ids(&s).is_empty());
    assert!(super::selection_bar::favourite(&s).is_none());
    super::sidebar::ask_cat(&mut s, None);
    assert_eq!(s.selected.as_deref(), Some("support"));
    s.leave_help();
    assert!(s.selected.is_none());
}

#[test]
fn a_danger_notice_offers_to_ask_the_cat_about_its_words() {
    fn view(_: &State, _: &mut rune::Cx<State>) -> El {
        super::notice::danger(&crate::theme::kit(false), "连不上服务器").w(360.0)
    }
    let mut s = state();
    s.bots_loaded = true;
    s.bots
        .push(json!({"id":"cat","name":"小猫","special":"cat","hidden":false}));
    let mut rt = Runtime::new(s, view, (360.0, 80.0), Env::new(false, 1.0));
    rt.frame(0.0);
    let (x, y) = rt.find("notice-ask-cat").unwrap();
    tap(&mut rt, x, y);
    assert_eq!(rt.state.selected.as_deref(), Some("cat"));
    assert!(rt.state.composer.text.is_empty());
    assert!(has_action(
        &rt,
        |a| matches!(a, Action::Send { bot, sent, .. } if bot == "cat" && sent.ends_with("连不上服务器"))
    ));
}

#[test]
fn a_sign_in_code_is_typed_and_sent_from_settings_only() {
    let mut s = state();
    s.fixture = false;
    s.backend_session = Some(7);
    s.panel = Some("providers".into());
    s.put("/providers", json!({"providers":[{"id":"claude","name":"Claude Code","installed":true,"enabled":true,"signed_in":false,"hidden":[],"added":[],"models":[]}],"vendors":[],"presets":[]}));
    s.boot = json!({
        "cli_jobs":[{"provider":"claude","id":"job-1","stage":"signing_in","url":"https://claude.com/cai/oauth/authorize","takes_code":true}],
        "cli_updates":[{"id":"opencode","name":"OpenCode","current":"2.4.3","latest":"2.4.4"}]
    });
    // The sign-in lives on the provider's own page, drilled into from the list.
    s.ed("providers-open", "claude");
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.tap_key("provider-code-claude/value/input");
    // Pasted, as people do with the code from the sign-in page; a secure field takes no IME text.
    rt.paste("synthetic-code#state");
    rt.frame(0.0);
    assert_eq!(
        rt.state.edit("provider-code-claude").text,
        "synthetic-code#state"
    );
    rt.tap_key("provider-code-submit-claude");
    assert!(has_action(&rt, |action| matches!(action,
        Action::Scoped {session:7,action} if matches!(action.as_ref(),
            Action::ProviderOperation {id,operation,body,..}
                if id=="claude" && operation=="code"
                    && *body==json!({"code":"synthetic-code#state","job":"job-1"})))));
    rt.upd(|s| {
        s.actions.clear();
        s.panel = None;
    });
    assert!(rt.no("provider-code-claude"));
    rt.tap_key("cli-upgrade");
    assert!(
        matches!(rt.state.actions.as_slice(),[Action::Scoped {session:7,action}]
        if matches!(action.as_ref(),Action::ProviderOperation {id,operation,body,..}
            if id.is_empty() && operation=="cli-updates" && *body==json!({})))
    );
}

#[test]
fn only_an_empty_desktop_offers_creation_as_its_welcome_action() {
    let mut s = state();
    s.bots.clear();
    s.selected = None;
    s.messages.clear();
    let mut rt = runtime(s, (1120.0, 780.0));
    assert!(rt.has("welcome") && rt.no("composer"));
    rt.tap_key("welcome-create");
    assert_eq!(rt.panel(), Some("new-bot"));
    assert!(rt.state.selected.is_none());
}

#[test]
fn welcome_returns_to_a_visible_main_or_only_bot_and_never_guesses_among_peers() {
    for hidden in [false, true] {
        let mut s = state();
        s.selected = None;
        s.bots[1]["main"] = json!(true);
        s.bots[1]["hidden"] = json!(hidden);
        let mut rt = runtime(s, (1120.0, 780.0));
        rt.hidden(&["welcome-create", "welcome-search"]);
        rt.tap_key("welcome-chat");
        assert_eq!(
            rt.state.selected.as_deref(),
            Some(if hidden { "alpha" } else { "beta" })
        );
        rt.shown(&["composer"]);
    }
    let mut s = state();
    s.selected = None;
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.hidden(&["welcome-chat", "welcome-create"]);
    rt.tap_key("welcome-search");
    assert_eq!(rt.panel(), Some("search"));
    assert!(rt.state.selected.is_none());
}

#[test]
fn selecting_bots_keeps_each_draft_and_dispatches_the_selected_id() {
    let mut rt = open_rt((1120.0, 780.0), |s| {
        s.composer = TextEdit::new("未发出的消息")
    });
    rt.tap_key("bot-beta");
    assert_eq!(rt.state.selected.as_deref(), Some("beta"));
    assert!(rt.state.composer.text.is_empty());
    assert!(has_action(
        &rt,
        |a| matches!(a, Action::SelectBot(id, None, _) if id == "beta")
    ));
    rt.tap_key("bot-alpha");
    assert_eq!(rt.state.composer.text, "未发出的消息");
}

#[test]
fn reselecting_the_open_bot_keeps_the_draft_selection_and_chat() {
    let mut s = state();
    s.composer = TextEdit::new("draft");
    s.composer.anchor = 1;
    s.composer.focus = 3;
    let view = s.chat_view;
    let messages = s.messages.len();
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("bot-alpha");
    assert_eq!(rt.state.chat_view, view);
    assert_eq!(rt.state.messages.len(), messages);
    assert_eq!((rt.state.composer.anchor, rt.state.composer.focus), (1, 3));
    assert!(!has_action(&rt, |action| matches!(
        action,
        Action::SelectBot(..) | Action::LoadDrafts { .. }
    )));
}

const MESSAGE_BOX: &str = "composer-input/scroll/input";

/// The example widgets, with half a sentence in the message box and the keyboard still in it.
fn half_typed(size: (f32, f32)) -> Runtime<State> {
    let mut s = State {
        fixture: true,
        ..State::default()
    };
    fixtures::shelf(&mut s);
    let mut rt = runtime(s, size);
    rt.on_key = Some(window_key);
    rt.tap_key(MESSAGE_BOX);
    type_on(&mut rt, "one ");
    rt
}

/// Key by key, as the next words arrive: a space presses whatever key has the focus.
fn type_on(rt: &mut Runtime<State>, words: &str) {
    for c in words.chars() {
        key_press(rt, Key::Text(c.to_string()));
    }
    settle_rt(rt);
}

fn focused(rt: &Runtime<State>) -> Option<String> {
    let focused = rt.elements().into_iter().find(|e| e.focused)?;
    focused.key
}

#[test]
fn a_press_on_a_bookmark_or_a_key_leaves_the_keyboard_in_the_message_box() {
    let mut rt = half_typed((1280.0, 860.0));
    let bot = rt.state.selected.clone();
    rt.tap_key("island-bookmark-fixture-calendar");
    type_on(&mut rt, "two ");
    let minimize = "island-minimize-fixture-calendar";
    assert!(rt.has(minimize) && !island_dock::glance::shown(&rt.state));
    rt.tap_key(minimize);
    type_on(&mut rt, "three ");
    assert!(rt.no(minimize));
    rt.tap_key("chat-side-toggle");
    type_on(&mut rt, "four ");
    assert!(rt.state.chat_side);
    rt.tap_key("chat-side-tab-changes");
    type_on(&mut rt, "five ");
    rt.tap_key("chat-side-tab-changes");
    type_on(&mut rt, "six ");
    assert!(!rt.state.chat_side);
    rt.clicks(&["island-bookmark-space", "space-search", MESSAGE_BOX]);
    key_press(&mut rt, Key::End);
    rt.tap_key("space-search");
    type_on(&mut rt, "seven ");
    assert!(rt.no("space-search-input"));
    let typed = "one two three four five six seven ";
    assert_eq!(rt.state.composer.text, typed);
    assert_eq!(rt.state.selected, bot);
}

#[test]
fn a_key_takes_the_focus_from_another_field_only_if_it_takes_that_field_away() {
    let searching = |rt: &Runtime<State>| {
        let mut shown = rt.elements().into_iter();
        shown.any(|e| e.focused && e.path.contains("/space-search-input/"))
    };
    let mut rt = half_typed((1280.0, 860.0));
    rt.clicks(&["island-bookmark-space", "space-search"]);
    assert!(searching(&rt));
    rt.tap_key("chat-side-toggle");
    assert!(searching(&rt) && rt.state.chat_side);
    rt.tap_key("space-search");
    assert_eq!(focused(&rt).as_deref(), Some("space-search"));
    rt.tap_key("space-minimize");
    // The search of the group chats goes the same way.
    rt.clicks(&["island-bookmark-collaboration", "rooms-search"]);
    type_on(&mut rt, "one ");
    assert_eq!(rt.state.collaboration_filter.as_ref().unwrap().text, "one ");
    rt.tap_key("rooms-search");
    assert_eq!(focused(&rt).as_deref(), Some("rooms-search"));
    rt.tap_key("rooms-minimize");
    // The terminal types into itself.
    for key in ["chat-side-tab-changes", "chat-side-toggle"] {
        rt.tap_key("chat-side-tab-terminal");
        assert_eq!(focused(&rt).as_deref(), Some("terminal-keyboard"));
        rt.tap_key(key);
        assert_eq!(focused(&rt).as_deref(), Some(key));
    }
}

#[test]
fn a_press_on_a_chip_beside_the_side_panel_key_leaves_the_keyboard_in_the_message_box() {
    let mut rt = open_rt((1280.0, 860.0), fixtures::chat_dev_corner);
    rt.tap_key(MESSAGE_BOX);
    // The repository opens the panel, the context key turns to its own tab and then closes it.
    for (chip, open) in [
        ("chat-side-tab-changes", true),
        (conversation::CONTEXT_MENU, true),
        (conversation::CONTEXT_MENU, false),
    ] {
        rt.tap_key(chip);
        type_on(&mut rt, "go ");
        assert_eq!(rt.state.chat_side, open, "{chip}");
    }
    assert_eq!(rt.state.composer.text, "go go go ");
}

#[test]
fn starring_a_mail_leaves_the_keyboard_in_the_message_box() {
    let mut rt = open_rt((1280.0, 860.0), fixtures::mail_inbox);
    rt.clicks(&[MESSAGE_BOX, "mail-star-1"]);
    type_on(&mut rt, "see you ");
    assert_eq!(rt.state.composer.text, "see you ");
    assert!(rt.state.panel.is_none(), "a space opened the mail");
}

#[test]
fn an_archived_conversation_has_no_message_box_to_leave_the_keyboard_in() {
    let mut rt = half_typed((1280.0, 860.0));
    rt.upd(|s| s.threads = vec![json!({"id":"old","title":"Old","archived":true})]);
    rt.clicks(&["chat-side-toggle", conversation::THREAD_MENU, "thread-old"]);
    assert!(rt.no(MESSAGE_BOX));
    for key in ["chat-side-tab-changes", "chat-side-toggle"] {
        rt.tap_key(key);
        assert_eq!(focused(&rt).as_deref(), Some(key));
    }

    // Neither has a group chat from before there were commanders.
    let mut rt = half_typed((1280.0, 860.0));
    rt.upd(|s| {
        s.bots.push(json!({"id":"room","name":"Room","members":[]}));
    });
    rt.clicks(&["island-bookmark-collaboration", "bot-room"]);
    assert!(rt.no(MESSAGE_BOX));
    rt.clicks(&["chat-side-toggle", "chat-side-toggle"]);
    assert_eq!(focused(&rt).as_deref(), Some("chat-side-toggle"));
}

#[test]
fn a_key_of_a_groups_plan_leaves_the_keyboard_in_the_message_box() {
    let mut rt = open_rt((1180.0, 800.0), |s| coordination::fixture::scene(s, true));
    rt.tap_key(MESSAGE_BOX);
    let mut typed = String::new();
    for key in [
        "coord-task-1",
        "coord-close",
        "coord-flow",
        "coord-node-1",
        "coord-back",
        "coord-records",
        "coord-back",
        "coord-pause",
    ] {
        rt.tap_key(key);
        type_on(&mut rt, "on ");
        typed += "on ";
        assert_eq!(rt.state.composer.text, typed, "{key}");
    }
}

fn later() -> crate::model::QueuedMessage {
    crate::model::QueuedMessage {
        task: "later".into(),
        text: "later".into(),
        held: false,
        follow_up: None,
        has_attachments: false,
        receiving: false,
    }
}

/// A request that waits for a decision.
fn request(id: &str) -> Value {
    let action = json!({"id":id,"bot_id":"alpha","connector":"github","payload_hash":id,
        "status":"pending","request":{"method":"POST","path":"/repos/o/r/pulls",
        "body":{"title":"Fix","draft":false}}});
    json!({"id":id,"role":"approval","text":"","action":action})
}

#[test]
fn a_key_around_the_message_box_leaves_the_keyboard_in_it() {
    for size in [(1180.0, 800.0), (390.0, 844.0)] {
        for key in [
            "mention-clear-plugin-slack",
            "composer-plan-exit",
            "background-stop-one",
        ] {
            let mut rt = open_rt(size, |s| {
                s.background = ["one", "two"]
                    .map(|id| crate::model::BackgroundRun {
                        task_id: id.into(),
                        title: id.into(),
                    })
                    .into();
                s.set_mentions(Some(crate::composition::Mentions {
                    plugins: Some(vec!["slack".into(), "github".into()]),
                    ..Default::default()
                }));
                s.set_plan_mode(true);
            });
            rt.tap_key(MESSAGE_BOX);
            type_on(&mut rt, "one ");
            rt.tap_key(key);
            // The stopped run goes away.
            rt.upd(|s| {
                s.background
                    .retain(|run| s.actions.is_empty() || run.task_id != "one")
            });
            let left = |s: &State| (s.actions.len(), s.selected_references().mentions);
            let before = left(&rt.state);
            type_on(&mut rt, "two ");
            assert_eq!(rt.state.composer.text, "one two ", "{key} {size:?}");
            assert_eq!(left(&rt.state), before, "{key} {size:?}");
        }
    }
}

#[test]
fn pulling_the_message_box_taller_leaves_the_keyboard_in_it() {
    for size in [(1180.0, 800.0), (390.0, 844.0)] {
        let mut rt = open_rt(size, |_| {});
        rt.tap_key(MESSAGE_BOX);
        rt.paste("one\ntwo\nthree ");
        settle_rt(&mut rt);
        let (x, y) = rt.find("composer-height-grip").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_move(x, y - 60.0);
        rt.frame(0.0);
        rt.pointer_up(x, y - 60.0);
        type_on(&mut rt, "four ");
        assert_eq!(rt.state.composer.text, "one\ntwo\nthree four ", "{size:?}");
        assert!(rt.state.composer_height.is_some(), "{size:?}");
    }
}

#[test]
fn opening_the_sidebar_leaves_no_approval_key_armed_for_space() {
    for decision in ["approve-one", "reject-one"] {
        let mut rt = open_rt((1440.0, 900.0), |s| {
            s.messages = vec![request("one")];
            s.chat_side = false;
        });
        rt.update(|_, tx| tx.focus(decision, true));
        settle_rt(&mut rt);
        assert_eq!(focused(&rt).as_deref(), Some(decision));
        rt.tap_key("chat-side-toggle");
        settle_rt(&mut rt);
        assert!(rt.state.chat_side);
        type_on(&mut rt, " ");
        assert!(
            !rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::Approve { .. }))
        );

        // Deliberately moving the keyboard back to the decision still works.
        rt.update(|_, tx| tx.focus(decision, true));
        settle_rt(&mut rt);
        type_on(&mut rt, " ");
        assert!(rt.state.actions.iter().any(
            |a| matches!(a, Action::Approve { allow, .. } if *allow == (decision == "approve-one"))
        ));
    }
}

/// Another device decides the request that has the focus, or its editor closes. The next request
/// is right below it.
#[test]
fn a_request_that_goes_away_leaves_the_next_space_no_other_to_decide() {
    const TITLE: &str = "approval-field-/body/title";
    let question = |options: Value| {
        let asked = json!([{"question":"Which one?","options":options}]);
        json!({"id":"one","role":"question","text":"","action":{"id":"one","payload_hash":"one",
            "status":"pending","request":{"body":{"questions":asked}}}})
    };
    for size in [(1180.0, 800.0), (390.0, 844.0)] {
        for (first, editing, key, cancel) in [
            (request("one"), false, "reject-one", false),
            (request("one"), false, "approve-one", false),
            (request("one"), false, "edit-one", false),
            (request("one"), true, TITLE, false),
            (request("one"), true, TITLE, true),
            (request("one"), true, "edit-approve-one", false),
            (request("one"), true, "edit-cancel-one", true),
            (
                question(json!(["One"])),
                false,
                "question-option-one-0-0",
                false,
            ),
            (question(json!([])), false, "question-answer-one-0", false),
        ] {
            let mut rt = open_rt(size, |s| s.messages = vec![first, request("two")]);
            if editing {
                rt.tap_key("edit-one");
            }
            rt.update(|_, tx| tx.focus(key, true));
            rt.frame(0.0);
            assert!(focused(&rt).is_some(), "{key}");
            if cancel {
                rt.tap_key("edit-cancel-one");
            } else {
                let mut messages = rt.state.messages.clone();
                messages[0]["action"]["status"] = json!("done");
                rt.upd(|s| s.replace_messages(messages));
            }
            let next = match key {
                TITLE if cancel => "input",
                _ if cancel => "edit-one",
                _ => "action-one",
            };
            assert_eq!(focused(&rt).as_deref(), Some(next), "{key} {size:?}");
            type_on(&mut rt, " ");
            assert!(rt.state.actions.is_empty(), "{key} {size:?}");
        }
    }
}

/// A message withdrawn or a turn deleted on another device takes the focused control with it. Its
/// neighbour can be the key that allows a request, rejects it, or answers a question.
#[test]
fn what_goes_away_beside_a_request_leaves_the_next_space_nothing_to_decide() {
    let message = json!({"id":"one","entry":1,"role":"user","task_id":"run","task_status":"done",
        "text":"Hi"});
    let question = json!({"id":"two","role":"question","text":"","action":{"id":"two",
        "payload_hash":"two","status":"pending",
        "request":{"body":{"questions":[{"question":"Which one?","options":["One"]}]}}}});
    for size in [(1180.0, 800.0), (390.0, 844.0)] {
        for (gone, key) in [
            (&message, "message-tools-1"),
            (&message, "message-reply-1"),
            (&request("one"), "reject-one"),
            (&request("one"), "edit-one"),
            (&request("one"), "approval-field-/body/title"),
            (&request("one"), "edit-approve-one"),
        ] {
            for left in [&request("two"), &question] {
                for messages in [[gone, left], [left, gone]] {
                    let mut rt = open_rt(size, |s| s.messages = messages.map(Clone::clone).into());
                    if rt.no(key) {
                        rt.tap_key("edit-one");
                    }
                    rt.update(|_, tx| tx.focus(key, true));
                    rt.frame(0.0);
                    assert!(focused(&rt).is_some(), "{key} {size:?}");
                    rt.upd(|s| s.replace_messages(vec![left.clone()]));
                    settle_rt(&mut rt);
                    type_on(&mut rt, " ");
                    let decided =
                        |a: &Action| matches!(a, Action::Approve { .. } | Action::Answer { .. });
                    assert!(
                        !rt.state.actions.iter().any(decided),
                        "{key} {size:?} {:?}",
                        focused(&rt)
                    );
                }
            }
        }
    }
}

#[test]
fn a_request_in_the_bot_list_gone_leaves_the_next_space_none_to_decide() {
    let asks = |ids: &[&str]| {
        let mut asks: Vec<Value> = ids.iter().map(|id| request(id)["action"].clone()).collect();
        asks.iter_mut().for_each(|a| {
            a["home"] = "alpha".into();
            a["author"] = json!({"user":"another-member"});
        });
        asks
    };
    let mut rt = open_rt((1180.0, 800.0), |s| {
        s.bots[0]["team"] = json!({"role":"chat","private":true});
        s.waiting = asks(&["one", "two"]);
    });
    rt.update(|_, tx| tx.focus("reject-one", true));
    rt.frame(0.0);
    assert_eq!(focused(&rt).as_deref(), Some("reject-one"));
    rt.upd(|s| s.waiting = asks(&["two"]));
    settle_rt(&mut rt);
    type_on(&mut rt, " ");
    assert!(!has_action(&rt, |a| matches!(a, Action::Approve { .. })));
}

#[test]
fn a_card_scrolled_out_of_view_keeps_what_is_typed_in_it() {
    let question = json!({"id":"one","role":"question","text":"","action":{"id":"one",
        "payload_hash":"one","status":"pending",
        "request":{"body":{"questions":[{"question":"Which one?"}]}}}});
    for (card, field, edit) in [
        (
            request("one"),
            "approval-field-/body/title",
            "approval-edit-one/body/title",
        ),
        (question, "question-answer-one-0", "answer-one-one-0"),
    ] {
        let mut rt = open_rt((1180.0, 800.0), |s| {
            let line = |n: i64| json!({"id":n,"role":"assistant","text":"line\n\n".repeat(20)});
            s.messages = (1..9).map(line).chain([card]).collect();
        });
        if rt.has("edit-one") {
            rt.tap_key("edit-one");
        }
        rt.tap_key(field);
        let [x, y, ..] = rt.presented("chat-scroll").unwrap().0;
        for _ in 0..4 {
            rt.wheel(x + 40.0, y + 40.0, 900.0);
            rt.frame(0.1);
        }
        assert!(rt.no(field));
        for c in "two ".chars() {
            key_press(&mut rt, Key::Text(c.to_string()));
        }
        assert!(rt.state.edit(edit).text.ends_with("two "), "{field}");
    }
}

#[test]
fn clearing_a_search_goes_on_typing_in_its_field() {
    for (widget, field) in [
        ("fixture-github", "github-pr-search"),
        ("fixture-notion", "notion-search"),
    ] {
        let mut rt = open_rt((1280.0, 860.0), fixtures::shelf);
        let clear = format!("{field}-clear");
        rt.tap_key(&format!("island-bookmark-{widget}"));
        rt.tap_key(&format!("{field}/value/input"));
        type_on(&mut rt, "one");
        rt.tap_key(&clear);
        assert!(rt.no(&clear), "{field}");
        type_on(&mut rt, "two");
        assert!(rt.has(&clear), "{field}");
    }
}

#[test]
fn an_action_on_a_message_leaves_the_keyboard_in_the_message_box() {
    for size in [(1180.0, 800.0), (390.0, 844.0)] {
        for (key, text) in [
            ("message-copy-2", "one two "),
            ("message-regenerate-2", "one two "),
            ("message-edit-1", "question two "),
            ("reaction-remove-2-0", "one two "),
            ("message-bookmarked-2", "one two "),
            ("retry-failed", "one two "),
            ("retry-stopped", "one two "),
            ("ask-cat-error-failed", "one two "),
            ("question-ask-0-copy-link-0", "one two "),
            ("question-option-ask-0-0", "one two "),
            ("approve-p", "one two "),
            ("reject-p", "one two "),
            ("message-quiet-stop", "one two "),
            ("queue-resume-later", "one two "),
            ("code-copy-1", "one two "),
            ("code-wrap-1", "one two "),
            ("code-expand-1", "one two "),
        ] {
            let mut rt = open_rt(size, |s| {
                s.messages = vec![
                    json!({"id":1,"entry":1,"role":"user","text":"question ","task_id":"t","task_status":"completed"}),
                    json!({"id":2,"entry":2,"role":"assistant","text":"answer","task_id":"t","task_status":"completed"}),
                ];
                if key.starts_with("retry-") || key.starts_with("ask-cat-") {
                    let (_, end) = key.rsplit_once('-').unwrap();
                    s.bots_loaded = true;
                    s.messages[1]["task_id"] = json!(end);
                    s.messages[1]["retryable"] = json!(true);
                    s.messages[1]["failed"] = json!(end == "failed");
                }
                if key.starts_with("question-") {
                    let questions =
                        json!([{"question":"Open https://example.com/page","options":["Done"]}]);
                    s.messages[1] = json!({"id":2,"role":"question","text":"","action":{"id":"ask",
                        "payload_hash":"p","status":"pending","request":{"body":{"questions":questions}}}});
                }
                if key.ends_with("-p") {
                    s.messages[1] = request("p");
                }
                if key == "message-quiet-stop" {
                    s.messages.truncate(1);
                    s.messages[0]["task_status"] = json!("running");
                    s.running = true;
                    s.thinking = vec![("t".into(), "alpha".into(), String::new())];
                    s.task_clock_ms = 3_600_000;
                    s.task_heard.insert("t".into(), 0);
                }
                if key.starts_with("queue-") {
                    s.queued_messages = Some(vec![crate::model::QueuedMessage {
                        task: "later".into(),
                        text: "later".into(),
                        held: true,
                        follow_up: None,
                        has_attachments: false,
                        receiving: false,
                    }]);
                }
                if key.starts_with("code-") {
                    let lines = format!("echo {}\n", "word ".repeat(40)).repeat(30);
                    s.messages[1]["text"] = json!(format!("answer\n\n```sh\n{lines}```"));
                }
                let sent = crate::composition::SendSnapshot::retry(
                    crate::composition::Scope::new(0, "alpha", None),
                    &json!({"id":1,"kind":"user_message","content":"question "}),
                );
                s.retry_sources.insert("t".into(), sent.unwrap());
                s.reactions = vec![json!({"entry":2,"who":"user","emoji":"+"})];
                s.panel_cache.insert(
                    crate::model::bookmarks_path("alpha"),
                    json!({"bookmarks":[{"entry_id":2,"preview":"answer"}]}),
                );
            });
            rt.tap_key(MESSAGE_BOX);
            type_on(&mut rt, "one ");
            // A message of one's own shows its keys while the pointer is over it.
            hover(&mut rt, "message-bubble");
            rt.tap_key(key);
            let asked = rt.state.actions.len();
            type_on(&mut rt, "two ");
            assert_eq!(rt.state.composer.text, text, "{key} {size:?}");
            assert_eq!(rt.state.actions.len(), asked, "{key} {size:?}");
            // Escape brings the half-typed message back.
            if key == "message-edit-1" {
                key_press(&mut rt, Key::Escape);
                type_on(&mut rt, "three ");
                assert_eq!(rt.state.composer.text, "one three ", "{size:?}");
            }
        }
    }
}

/// The second press of a double-click meets a key that already waits for the answer.
#[test]
fn a_double_click_on_a_key_that_waits_leaves_the_keyboard_in_the_message_box() {
    for size in [(1180.0, 800.0), (390.0, 844.0)] {
        for key in [
            "approve-p",
            "reject-p",
            "queue-cancel-later",
            "question-option-q-pick-0-0",
        ] {
            let mut rt = open_rt(size, |s| {
                if key.starts_with("question-") {
                    return fixtures::questions(s);
                }
                s.messages = vec![request("p")];
                s.queued_messages = Some(vec![later()]);
            });
            rt.tap_key(MESSAGE_BOX);
            type_on(&mut rt, "one ");
            let at = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_move(at.0, at.1);
            rt.frame(0.0);
            for _ in 0..2 {
                rt.pointer_down(at.0, at.1);
                rt.pointer_up(at.0, at.1);
                rt.frame(0.0);
                rt.upd(|s| s.busy = true);
                rt.frame(0.0);
            }
            type_on(&mut rt, "two ");
            assert_eq!(rt.state.composer.text, "one two ", "{key} {size:?}");
        }
    }
}

/// Everything around a chat that opens nothing: questions, the cards and results of a reply, the
/// side panel, a group's plan, the Bot list, widgets and the edges of the panes.
#[test]
fn no_press_around_a_chat_takes_the_keyboard_from_the_message_box() {
    use crate::model::ChatSideTab;
    fn results(s: &mut State, tab: ChatSideTab, developer: bool) {
        fixtures::chat(s);
        (s.developer, s.chat_side, s.chat_side_tab) = (developer, true, tab);
        let done = json!({"elapsed_secs": 8, "finished": true});
        let steps =
            json!([{"id": "s", "kind": "command", "text": "cargo check", "status": "done"}]);
        s.messages = vec![
            json!({"id": 1, "entry": 1, "role": "assistant", "text": "", "task_id": "t0",
                "activity": done, "run_steps": steps}),
            json!({"id": 2, "entry": 2, "role": "assistant", "text": "Done", "task_id": "t1",
                "thinking": "Read the file first.", "activity": done, "run_steps": steps}),
            json!({"id": 3, "role": "changes", "task_id": "t1",
            "files": [{"path": "a.rs", "added": 1, "removed": 1, "diff": "-x\n+y\n"}],
            "result": {
                "pulls": [{"url": "https://github.com/example/app/pull/42", "verified": true}],
                "checks": [{"command": "cargo test", "passed": false, "exit_code": 1}]
            }}),
        ];
    }
    let scenes: [fn(&mut State); 29] = [
        fixtures::chat,
        fixtures::groups,
        fixtures::questions,
        fixtures::reply_cards,
        fixtures::reply_form,
        fixtures::recent_cards,
        fixtures::github_widget,
        fixtures::mail_folders,
        fixtures::widget_checks,
        |s| coordination::fixture::scene(s, true),
        |s| results(s, ChatSideTab::Overview, true),
        |s| results(s, ChatSideTab::Changes, true),
        |s| {
            fixtures::usage(s);
            s.panel = None;
            island_dock::show(s, island_dock::USAGE);
        },
        |s| fixtures::space(s, ""),
        |s| fixtures::space(s, "mine"),
        |s| fixtures::space(s, "select"),
        |s| fixtures::space(s, "deep"),
        |s| fixtures::space(s, "trash"),
        fixtures::github_bot_status,
        fixtures::github_widget_new,
        fixtures::calendar_widget,
        fixtures::notion_widget,
        |s| {
            fixtures::calendar_widget(s);
            let failed = json!({"error": "x", "status": 401});
            s.put("/connector-widgets/calendar", failed);
        },
        fixtures::mail_grants,
        fixtures::mail_outlook_wait,
        |s| {
            fixtures::mail_folders(s);
            s.mail.mailbox_mut().unwrap().selecting = true;
        },
        fixtures::widgets,
        fixtures::update_ready,
        fixtures::chat_dev_corner,
    ];
    let press_all = |scenes: &[fn(&mut State)]| {
        let mut pressed = std::collections::BTreeSet::new();
        for scene in scenes {
            let open = || {
                let mut s = State {
                    fixture: true,
                    ..State::default()
                };
                scene(&mut s);
                s.panel = None;
                let mut rt = runtime(s, (1440.0, 900.0));
                settle_rt(&mut rt);
                rt
            };
            let live = |rt: &Runtime<State>| -> Vec<String> {
                let all = rt.elements().into_iter();
                // A slider takes the arrow keys.
                all.filter(|e| e.focusable && !e.disabled && e.role != "slider")
                    .filter_map(|e| e.key)
                    .collect()
            };
            let mut rt = open();
            let keys = live(&rt);
            for key in keys {
                if !pressed.insert(key.clone()) {
                    continue;
                }
                if !live(&rt).contains(&key) {
                    rt = open();
                }
                rt.tap_key(MESSAGE_BOX);
                settle_rt(&mut rt);
                let (x, y) = rt.find(&key).unwrap_or_else(|| panic!("missing {key}"));
                // Something else is drawn over it.
                if rt
                    .elements_at(x, y)
                    .iter()
                    .all(|e| e.key.as_deref() != Some(key.as_str()))
                {
                    pressed.remove(&key);
                    continue;
                }
                // A message shows its actions under the pointer.
                rt.pointer_move(x, y);
                rt.frame(0.0);
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                settle_rt(&mut rt);
                if rt.state.composer.focused {
                    continue;
                }
                // Only what opened a menu, a window or another field has the keyboard now.
                let opened = rt.panel().is_some()
                    || rt.state.stage.open.is_some()
                    || ["island-popup", "bot-avatar-dialog", "space-delete"]
                        .iter()
                        .any(|key| rt.has(key));
                let now = focused(&rt);
                let field = matches!(now.as_deref(), Some("input" | "terminal-keyboard"));
                assert!(opened || field, "{key} {now:?}");
                rt = open();
            }
        }
        pressed
    };
    // Four windows at once. Each remembers only its own presses, so a key is still pressed in the
    // first scene that shows it.
    let pressed: std::collections::BTreeSet<String> = std::thread::scope(|threads| {
        let parts: Vec<_> = scenes
            .chunks(scenes.len().div_ceil(4))
            .map(|scenes| threads.spawn(move || press_all(scenes)))
            .collect();
        let parts = parts.into_iter();
        parts.flat_map(|part| part.join().unwrap()).collect()
    });
    for key in [
        "question-skip-q-pick",
        "chat-side-recent",
        "coord-flow",
        "group-none",
        "dock-resize-right",
        "widget-approve",
        "github-pr-filter-open",
        "mail-folder-Sent",
        "side-changes-t1-revert",
        "side-changes-t1-a.rs",
        "usage-budget-edit",
        "space-select-all",
        "space-batch-move",
        "space-batch-delete",
        "space-select-done",
        "space-restore-a1",
        "dev-overview-fold",
        "connector-retry-calendar",
        "connector-reconnect-calendar",
        "notice-ask-cat",
        "mail-microsoft-cancel",
        "mail-select-cancel",
        "desktop-update-action",
    ] {
        assert!(pressed.contains(key), "{key} was not there to press");
    }
}

/// Keys that a failure, a long chat or a second computer brings, and what a press on another key
/// reveals.
#[test]
fn a_press_on_a_rarer_key_leaves_the_keyboard_in_the_message_box() {
    fn reply(s: &mut State, more: Value) {
        fixtures::chat(s);
        let mut row = json!({"id": 2, "entry": 2, "role": "assistant", "text": "Done",
            "task_id": "t", "activity": {"elapsed_secs": 8, "finished": true}});
        let more = more.as_object().unwrap().clone();
        row.as_object_mut().unwrap().extend(more);
        s.messages = vec![row];
        (s.chat_side, s.chat_side_tab) = (true, crate::model::ChatSideTab::Overview);
    }
    type Presses = (fn(&mut State), &'static [&'static str]);
    let scenes: [Presses; 7] = [
        (
            |s| {
                fixtures::chat(s);
                s.older = Some(5);
            },
            &["load-older"],
        ),
        (
            |s| {
                fixtures::chat(s);
                s.chat_read_error = Some("x".into());
            },
            &["reconnect"],
        ),
        (
            |s| {
                fixtures::usage(s);
                s.panel = None;
                let computers = json!({"computers": [{"id": "main"},
                    {"id": "mac", "name": "Studio", "online": true}]});
                s.panel_cache.insert("/computers".into(), computers);
                s.boot = json!({});
                island_dock::show(s, island_dock::USAGE);
            },
            &["usage-computer-next"],
        ),
        (
            |s| {
                let step = |name: &str| json!([name, "completed", 3, []]);
                let steps: Vec<_> = ["a", "b", "c", "d", "e"].map(step).into();
                reply(s, json!({"steps": steps}));
            },
            &["checklist-0-t"],
        ),
        (
            |s| {
                let step = json!({"id": "s", "kind": "command", "text": "ls", "status": "done"});
                reply(s, json!({"run_steps": [step]}));
                s.developer = true;
            },
            &["plan-done-t", "run-steps-t-0", "run-steps-t-0-retry"],
        ),
        (
            |s| {
                let open = json!([{"type": "open", "target": "space", "label": "Space"}]);
                let text = format!("Try this.\n\n```genmubot-cat-actions\n{open}\n```\n");
                reply(s, json!({"text": text}));
                s.bots
                    .push(json!({"id": "cat", "name": "Cat", "special": "cat"}));
                s.selected = Some("cat".into());
            },
            &["cat-action-1-0"],
        ),
        // Its rows are drawn again only when something in them changes.
        (
            |s| {
                fixtures::mail_folders(s);
                s.mail.mailbox_mut().unwrap().selecting = true;
            },
            &["mail-message-0"],
        ),
    ];
    for (scene, keys) in scenes {
        // Linux has no key for the next computer.
        if cfg!(target_os = "linux") && keys == ["usage-computer-next"] {
            continue;
        }
        let mut rt = open_rt((1440.0, 900.0), |s| {
            scene(s);
            s.panel = None;
        });
        rt.tap_key(MESSAGE_BOX);
        type_on(&mut rt, "one ");
        for key in keys {
            rt.tap_key(key);
            // The details of a step could not be read.
            rt.upd(|s| s.panel_cache.retain(|path, _| !path.ends_with("/steps")));
            settle_rt(&mut rt);
        }
        type_on(&mut rt, "two ");
        assert_eq!(rt.state.composer.text, "one two ", "{keys:?}");
    }
}

/// It takes no press of its own, typing or not.
#[test]
fn a_switched_off_key_in_a_row_leaves_the_press_to_the_row() {
    let code = "let n = 0; widget({ view: () => \
        rows(row({title: 'Row ' + n, press: () => { n += 1; }}, button('Off'))) })";
    for typed in [false, true] {
        let mut rt = widget_runtime(json!({"id": "w", "name": "Plan", "version": "v1"}), code);
        if typed {
            rt.tap_key(MESSAGE_BOX);
        }
        rt.tap_key("widget-button-r.0.0");
        settle_rt(&mut rt);
        assert!(shows(&rt, "Row 1"), "{typed}");
        assert_eq!(rt.state.composer.focused, typed);
    }
}

/// Both stand in the same place, with the same keys.
#[test]
fn the_first_request_of_a_widget_leaves_the_next_space_no_second_to_decide() {
    let ask = |title: &str| {
        json!({"connector": "github", "method": "POST", "path": "/repos/o/r/issues",
            "body": {"title": title}})
    };
    let (first, second) = (ask("first"), ask("second"));
    let code = format!(
        "widget({{ view: () => button('Go', () => {{ request({first}); request({second}); }}) }})"
    );
    for key in ["widget-request-cancel", "widget-request-confirm"] {
        let mut rt = widget_runtime(json!({"id": "w", "name": "Plan", "version": "v1"}), &code);
        rt.tap_key("widget-button-r");
        // On nothing.
        rt.pointer_down(640.0, 4.0);
        rt.pointer_up(640.0, 4.0);
        rt.tap_key(key);
        settle_rt(&mut rt);
        assert!(shows(&rt, "second"), "{key}");
        type_on(&mut rt, " ");
        assert!(shows(&rt, "second"), "{key}");
    }
}

#[test]
fn choosing_files_in_the_space_leaves_the_keyboard_in_the_message_box() {
    let mut rt = open_rt((1280.0, 860.0), |s| fixtures::space(s, "mine"));
    rt.tap_key(MESSAGE_BOX);
    let mut typed = String::new();
    let (x, y) = rt.find("space-item-mine/周报.md").unwrap();
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    settle_rt(&mut rt);
    rt.tap_key("space-select-toggle");
    settle_rt(&mut rt);
    type_on(&mut rt, "on ");
    typed += "on ";
    assert_eq!(rt.state.composer.text, typed, "space-select-toggle");

    for key in [
        "space-select-all",
        "space-item-mine/周报.md",
        "space-batch-move",
        "space-batch-move",
    ] {
        rt.tap_key(key);
        settle_rt(&mut rt);
    }
    type_on(&mut rt, "on ");
    typed += "on ";
    assert_eq!(rt.state.composer.text, typed, "space-batch-move");

    rt.tap_key("space-batch-delete");
    settle_rt(&mut rt);
    rt.tap_key("space-batch-delete-cancel");
    settle_rt(&mut rt);
    type_on(&mut rt, "on ");
    typed += "on ";
    assert_eq!(rt.state.composer.text, typed, "space-batch-delete-cancel");

    rt.tap_key("space-select-done");
    settle_rt(&mut rt);
    type_on(&mut rt, "on ");
    typed += "on ";
    assert_eq!(rt.state.composer.text, typed, "space-select-done");
}

#[test]
fn the_editor_of_a_queued_message_goes_on_after_that_message_is_sent() {
    let mut rt = open_rt((1180.0, 800.0), |s| {
        s.queued_messages = Some(vec![later()]);
    });
    rt.tap_key("queue-edit-later");
    type_on(&mut rt, " one");
    rt.upd(|s| s.queued_messages = Some(Vec::new()));
    settle_rt(&mut rt);
    type_on(&mut rt, " two");
    let editor = rt.state.queue_editor.as_ref().unwrap();
    assert_eq!(editor.text.text, "later one two");
}

/// These keys go away once they are pressed. The focus does not pass to what is left beside them,
/// such as the next starter or Withdraw, for the next space to press.
#[test]
fn a_key_that_goes_away_leaves_the_next_space_nothing_to_press() {
    for size in [(1180.0, 800.0), (390.0, 844.0)] {
        for steps in [
            vec!["empty-starter-0"],
            vec!["edit-p"],
            vec!["edit-p", "edit-cancel-p"],
            vec!["edit-p", "approval-field-/body/title", "edit-cancel-p"],
            vec!["queue-edit-later", "queue-edit-dismiss"],
            vec!["queue-edit-later", "queued-input"],
        ] {
            let queue = steps[0] == "queue-edit-later";
            let mut rt = open_rt(size, |s| {
                s.messages.clear();
                if steps[0] == "edit-p" {
                    s.messages = vec![request("p")];
                }
                if queue {
                    s.queued_messages = Some(vec![later()]);
                }
            });
            let press = |rt: &mut Runtime<State>| {
                for key in &steps {
                    rt.tap_key(key);
                }
                if steps[1..] == ["queued-input"] {
                    key_press(rt, Key::Escape);
                    settle_rt(rt);
                }
            };
            press(&mut rt);
            let typed = queue || steps.len() == 3;
            assert_eq!(focused(&rt).is_some(), typed, "{steps:?} {size:?}");
            if steps == ["edit-p"] {
                rt.tap_key("edit-cancel-p");
            }
            rt.upd(|s| s.quick_actions.clear());
            rt.tap_key(MESSAGE_BOX);
            type_on(&mut rt, "one ");
            press(&mut rt);
            let asked = rt.state.actions.len();
            type_on(&mut rt, "two ");
            assert_eq!(rt.state.composer.text, "one two ", "{steps:?} {size:?}");
            assert_eq!(rt.state.actions.len(), asked, "{steps:?} {size:?}");
        }
    }
}

/// Save and approve leaves the form up, for a refusal to be put right in it. Whoever typed in it
/// goes on in the message box all the same, before and after the request is decided.
#[test]
fn an_approved_edit_keeps_its_form_until_the_request_is_decided() {
    for size in [(1180.0, 800.0), (390.0, 844.0)] {
        let mut rt = open_rt(size, |s| s.messages = vec![request("p")]);
        rt.tap_key("edit-p");
        rt.tap_key("approval-field-/body/title");
        type_on(&mut rt, "More");
        let typed = rt.state.edit("approval-edit-p/body/title").text.clone();
        assert!(typed.contains("More"), "{size:?}");
        rt.tap_key("edit-approve-p");
        let asked = rt.state.actions.len();
        type_on(&mut rt, "one ");
        assert!(rt.has("approval-editor"), "{size:?}");
        assert_eq!(rt.state.edit("approval-edit-p/body/title").text, typed);
        rt.upd(|s| {
            let mut messages = s.messages.clone();
            messages[0]["action"]["status"] = json!("done");
            s.replace_messages(messages);
        });
        settle_rt(&mut rt);
        assert!(rt.no("approval-editor"), "{size:?}");
        type_on(&mut rt, "two ");
        assert_eq!(rt.state.composer.text, "one two ", "{size:?}");
        assert_eq!(rt.state.actions.len(), asked, "{size:?}");
    }
}

/// With the keyboard alone, the focus stays at the same request or goes to the message box, and
/// not to a key that decides another request, withdraws the message, sends the next starter or
/// pauses the plan.
#[test]
fn a_key_that_goes_away_under_the_keyboard_decides_nothing_else() {
    for size in [(1180.0, 800.0), (390.0, 844.0)] {
        for (first, key, then) in [
            (None, "edit-p", "edit-cancel-p"),
            (None, "edit-q", "edit-cancel-q"),
            (Some("edit-p"), "edit-cancel-p", "edit-p"),
            (Some("edit-q"), "edit-cancel-q", "edit-q"),
            (Some("queue-edit-later"), "queue-edit-dismiss", "input"),
            (None, "empty-starter-0", "input"),
            (None, "coord-records", "coord-back"),
            (Some("coord-records"), "coord-back", "coord-flow"),
            (None, "coord-flow", "coord-back"),
            (None, "coord-task-1", "coord-back"),
            (Some("coord-flow"), "coord-node-1", "coord-back"),
        ] {
            let starter = key == "empty-starter-0";
            let mut rt = open_rt(size, |s| {
                if key.starts_with("coord-") {
                    coordination::fixture::scene(s, true);
                } else if starter {
                    s.messages.clear();
                } else {
                    s.messages = vec![request("p"), request("q")];
                    s.queued_messages = Some(vec![later()]);
                }
            });
            if let Some(first) = first {
                rt.tap_key(first);
            }
            rt.update(|_, tx| tx.focus(key, true));
            settle_rt(&mut rt);
            assert_eq!(focused(&rt).as_deref(), Some(key), "{size:?}");
            // Only the starter asks for something, and once.
            let asked = rt.state.actions.len() + usize::from(starter);
            type_on(&mut rt, " ");
            assert_eq!(focused(&rt).as_deref(), Some(then), "{key} {size:?}");
            type_on(&mut rt, " ");
            assert_eq!(rt.state.actions.len(), asked, "{key} {size:?}");
        }
    }
}

#[test]
fn a_menu_opened_while_typing_takes_the_keys_and_then_gives_the_keyboard_back() {
    for (size, opener, rows) in [
        ((1280.0, 860.0), conversation::MORE_MENU, true),
        ((390.0, 844.0), conversation::MORE_MENU, true),
        ((1280.0, 860.0), "composer-model", false),
        ((1280.0, 860.0), "composer-plus", true),
        ((1280.0, 860.0), "island-add", false),
        ((1280.0, 860.0), "island-bookmark-fixture-mail", true),
        ((390.0, 844.0), "message-tools-2", true),
        ((1280.0, 860.0), "choose-model-error-failed", false),
    ] {
        let mut rt = half_typed(size);
        if opener.ends_with("-failed") {
            rt.upd(|s| {
                s.replace_messages(vec![json!({
                    "id":1,"role":"assistant","task_id":"failed","failed":true,
                    "text":tr("模型服务暂时异常，请稍后重试")
                })]);
            });
        }
        if opener.starts_with("island-bookmark-") {
            right_click(&mut rt, opener);
            settle_rt(&mut rt);
        } else {
            rt.tap_key(opener);
        }
        let first = focused(&rt);
        type_on(&mut rt, "z");
        assert_eq!(rt.state.composer.text, "one ", "{opener}");
        if rows {
            key_press(&mut rt, Key::Down);
            assert_ne!(focused(&rt), first, "{opener}");
        }
        key_press(&mut rt, Key::Escape);
        settle_rt(&mut rt);
        type_on(&mut rt, "two ");
        assert_eq!(rt.state.composer.text, "one two ", "{opener}");
        assert!(rt.state.panel.is_none(), "{opener}");
        // Opened with the keyboard, the same menu goes back to its own key.
        if opener == conversation::MORE_MENU {
            rt.update(|_, tx| tx.focus(opener, true));
            rt.frame(0.0);
            type_on(&mut rt, " ");
            assert_eq!(rt.panel(), Some(opener));
            key_press(&mut rt, Key::Escape);
            settle_rt(&mut rt);
            assert_eq!(focused(&rt).as_deref(), Some(opener));
        }
    }
}

/// So do the lists of the panes, given up or chosen from.
#[test]
fn a_list_opened_while_typing_gives_the_keyboard_back_to_the_message() {
    let scenes: [Scene<Option<&str>>; 3] = [
        (
            |s| fixtures::chat_side(s, crate::view::bot_details::Tab::Profile),
            conversation::THREAD_MENU,
            // Another conversation has a draft of its own.
            None,
        ),
        (
            |s| fixtures::space(s, "deep"),
            "space-crumbs",
            Some("space-crumb-1"),
        ),
        (
            |s| {
                fixtures::widgets(s);
                let card = r#"let pick = "day"; widget({ view: () => select({
                    value: pick, options: ["day", "week"], change: (v) => { pick = v; } }) })"#;
                crate::view::widget::fixture_load(s, "fixture-widget", card, json!({}));
            },
            "-trigger",
            Some("option1"),
        ),
    ];
    for (scene, opener, choice) in scenes {
        let mut rt = open_rt((1440.0, 900.0), |s| {
            scene(s);
            s.panel = None;
        });
        rt.on_key = Some(window_key);
        let named = |rt: &Runtime<State>, end: &str| {
            let keys = rt.elements().into_iter().filter_map(|e| e.key);
            let mut keys = keys.filter(|key| key == end || key.starts_with("widget-select:"));
            keys.find(|key| key.ends_with(end))
                .unwrap_or_else(|| panic!("missing {end}"))
        };
        rt.tap_key(MESSAGE_BOX);
        type_on(&mut rt, "one ");
        let opener = named(&rt, opener);
        rt.tap_key(&opener);
        type_on(&mut rt, "z");
        assert_eq!(rt.state.composer.text, "one ", "{opener}");
        key_press(&mut rt, Key::Escape);
        settle_rt(&mut rt);
        type_on(&mut rt, "two ");
        assert_eq!(rt.state.composer.text, "one two ", "{opener}");
        let Some(choice) = choice else { continue };
        rt.tap_key(&opener);
        let choice = named(&rt, choice);
        rt.tap_key(&choice);
        type_on(&mut rt, "three ");
        assert_eq!(rt.state.composer.text, "one two three ", "{choice}");
        // Opened with the keyboard, the same list goes back to its own key.
        if rt.has(&opener) {
            rt.update(|_, tx| tx.focus(opener.as_str(), true));
            rt.frame(0.0);
            type_on(&mut rt, " ");
            key_press(&mut rt, Key::Escape);
            settle_rt(&mut rt);
            assert_eq!(focused(&rt).as_deref(), Some(opener.as_str()));
        }
    }
}

/// The next space opens the menu again when the focus went back to its key.
#[test]
fn a_menu_opened_while_a_queued_message_is_edited_gives_the_keyboard_back_to_its_text() {
    for (size, openers) in [
        ((1280.0, 860.0), &["composer-model", "composer-plus"][..]),
        ((390.0, 844.0), &["composer-plus"]),
    ] {
        for opener in openers.iter().chain(&[conversation::MORE_MENU]) {
            let mut rt = open_rt(size, |s| s.queued_messages = Some(vec![later()]));
            rt.on_key = Some(window_key);
            rt.clicks(&["queue-edit-later", opener]);
            assert!(rt.state.panel.is_some(), "{opener} {size:?}");
            key_press(&mut rt, Key::Escape);
            settle_rt(&mut rt);
            type_on(&mut rt, " two");
            assert!(rt.state.panel.is_none(), "{opener} {size:?}");
            let edit = rt.state.queue_editor.as_ref().unwrap();
            assert_eq!(edit.text.text, "later two", "{opener} {size:?}");
        }
    }
}

/// The side panel folds away in a narrow window, and the next focus stop is Send.
#[test]
fn a_window_made_narrow_hands_the_focus_to_the_key_of_the_side_panel() {
    for (from, to) in [(1180.0, 740.0), (780.0, 720.0)] {
        for key in ["bot-avatar-edit", "bot-side-settings"] {
            let mut rt = open_rt((from, 760.0), |_| {});
            rt.tap_key("chat-side-toggle");
            rt.upd(|s| s.composer = TextEdit::new("half"));
            rt.update(|_, tx| tx.focus(key, true));
            rt.frame(0.0);
            assert_eq!(focused(&rt).as_deref(), Some(key));
            rt.clear();
            rt.set_viewport((to, 760.0), 1.0);
            settle_rt(&mut rt);
            assert_eq!(focused(&rt).as_deref(), Some("chat-side-toggle"), "{to}");
            type_on(&mut rt, " ");
            assert!(
                !rt.state
                    .actions
                    .iter()
                    .any(|a| matches!(a, Action::Send { .. }))
            );
            assert_eq!(rt.state.composer.text, "half");
        }
    }
}

#[test]
fn escape_closes_what_a_press_opened_over_the_chat_before_it_touches_the_message() {
    let quote = |s: &mut State| {
        s.queue_reply(1, crate::composition::ReplyFrom::Bot, "hello", None);
    };
    let quoted = |s: &State| s.selected_references().reply.is_some();
    let mut rt = half_typed((800.0, 700.0));
    rt.upd(quote);
    rt.tap_key("chat-side-toggle");
    assert!(rt.has("chat-side"));
    key_press(&mut rt, Key::Escape);
    settle_rt(&mut rt);
    assert!(rt.no("chat-side") && quoted(&rt.state));
    rt.upd(|s| island_dock::glance::fixture(s, "fixture-github", false));
    assert!(island_dock::glance::shown(&rt.state));
    key_press(&mut rt, Key::Escape);
    assert!(!island_dock::glance::shown(&rt.state) && quoted(&rt.state));
    type_on(&mut rt, "two ");
    assert_eq!(rt.state.composer.text, "one two ");
    key_press(&mut rt, Key::Escape);
    assert!(!quoted(&rt.state));

    // The editor of a queued message waits as well.
    let mut rt = half_typed((800.0, 700.0));
    rt.upd(|s| {
        s.queued_messages = Some(vec![later()]);
    });
    rt.clicks(&["queue-edit-later", "chat-side-toggle"]);
    for (key, open) in [("chat-side", true), ("queued-input", false)] {
        assert_eq!((rt.has(key), rt.state.queue_editor.is_some()), (true, true));
        key_press(&mut rt, Key::Escape);
        settle_rt(&mut rt);
        assert!(rt.no(key));
        assert_eq!(rt.state.queue_editor.is_some(), open);
    }

    // So does the search of a widget. A field in the side panel hears the key first.
    for (steps, first, then) in [
        (
            [
                "island-bookmark-fixture-notion",
                "notion-search/value/input",
                "chat-side-toggle",
            ],
            "chat-side",
            "notion-search-clear",
        ),
        (
            ["chat-side-toggle", "bot-name-edit", "bot-name-input"],
            "bot-name-input",
            "chat-side",
        ),
    ] {
        let mut rt = open_rt((800.0, 860.0), fixtures::shelf);
        rt.on_key = Some(window_key);
        for key in steps {
            rt.tap_key(key);
            if key.ends_with("/input") {
                type_on(&mut rt, "one");
            }
        }
        for key in [first, then] {
            assert!(rt.has(key) && rt.has(then), "{key}");
            key_press(&mut rt, Key::Escape);
            settle_rt(&mut rt);
            assert!(rt.no(key), "{key}");
        }
    }

    // Over the records of a group's plan as well.
    let mut rt = open_rt((800.0, 760.0), |s| {
        coordination::fixture::scene(s, true);
        coordination::open_records(s);
        (s.panel, s.chat_side) = (None, true);
    });
    rt.on_key = Some(window_key);
    rt.upd(|s| s.composer.focused = true);
    rt.upd(quote);
    assert!(rt.has("chat-side"));
    key_press(&mut rt, Key::Escape);
    settle_rt(&mut rt);
    assert!(rt.no("chat-side") && quoted(&rt.state));

    // The side panel a narrow window leaves out does not swallow the key.
    let mut rt = half_typed((390.0, 844.0));
    rt.upd(|s| s.chat_side = true);
    rt.upd(quote);
    key_press(&mut rt, Key::Escape);
    assert!(!quoted(&rt.state));
}

#[test]
fn choosing_a_bot_or_a_conversation_goes_on_typing_in_its_message_box() {
    let saved = |s: &mut State| s.threads = vec![json!({"id":"saved","title":"Plan"})];
    let mut rt = open_rt((1180.0, 800.0), |s| {
        s.drafts.insert("beta".into(), "half ".into());
        saved(s);
    });
    rt.tap_key("bot-beta");
    type_on(&mut rt, "two ");
    assert_eq!(rt.state.composer.text, "half two ");
    rt.tap_key("bot-alpha");
    type_on(&mut rt, "three ");
    assert_eq!(rt.state.composer.text, "three ");
    rt.upd(saved);
    rt.clicks(&[
        "chat-side-toggle",
        conversation::THREAD_MENU,
        "thread-saved",
    ]);
    type_on(&mut rt, "four ");
    assert_eq!(rt.state.thread.as_deref(), Some("saved"));
    assert_eq!(rt.state.composer.text, "four ");
    assert_eq!(rt.state.drafts["beta"], "half two ");
    assert_eq!(rt.state.drafts["alpha"], "three ");

    // The Bot list of a narrow window is a page of its own.
    let mut rt = open_rt((390.0, 844.0), |_| {});
    rt.clicks(&["back-bots", "bot-beta"]);
    type_on(&mut rt, "two ");
    assert_eq!(rt.state.composer.text, "two ");

    // Chosen with the keyboard, the focus stays in the list.
    let mut rt = open_rt((1180.0, 800.0), |_| {});
    rt.update(|_, tx| tx.focus("bot-beta", true));
    rt.frame(0.0);
    type_on(&mut rt, " ");
    assert_eq!(rt.state.selected.as_deref(), Some("beta"));
    assert_eq!(focused(&rt).as_deref(), Some("bot-beta"));
}

/// Whatever field of this chat had the keyboard, it is gone with the chat. A field beside the chat
/// stays, and so does the keyboard in it.
#[test]
fn a_shortcut_to_another_chat_goes_on_typing_in_its_message_box() {
    let question = json!({"id":"one","role":"question","text":"","action":{"id":"one",
        "payload_hash":"one","status":"pending",
        "request":{"body":{"questions":[{"question":"Which one?"}]}}}});
    for size in [(1180.0, 800.0), (820.0, 700.0)] {
        for (key, chat) in [('2', ("beta", None)), (']', ("alpha", Some("saved")))] {
            for keys in [
                &[MESSAGE_BOX][..],
                &["queue-edit-later"],
                &["question-answer-one-0"],
                &["chat-side-toggle", "bot-name-edit"],
            ] {
                let mut rt = open_rt(size, |s| {
                    s.messages = vec![question.clone()];
                    s.threads = vec![json!({"id":"saved","title":"Plan"})];
                    s.queued_messages = Some(vec![later()]);
                });
                rt.on_key = Some(window_key);
                rt.clicks(keys);
                let mods = Mods {
                    cmd: true,
                    ..Mods::default()
                };
                key_mods(&mut rt, Key::Command(key), mods);
                type_on(&mut rt, "two ");
                let open = (rt.state.selected.as_deref(), rt.state.thread.as_deref());
                assert_eq!(open, (Some(chat.0), chat.1), "{keys:?} {key}");
                assert_eq!(rt.state.composer.text, "two ", "{keys:?} {key} {size:?}");
            }
        }
    }

    let mut rt = open_rt((1280.0, 860.0), fixtures::shelf);
    rt.on_key = Some(window_key);
    let search = "github-pr-search";
    rt.clicks(&[
        "island-bookmark-fixture-github",
        &format!("{search}/value/input"),
    ]);
    let bot = rt.state.selected.clone();
    key_mods(
        &mut rt,
        Key::Command('2'),
        Mods {
            cmd: true,
            ..Mods::default()
        },
    );
    type_on(&mut rt, "two");
    assert_ne!(rt.state.selected, bot);
    // Something is in the search, so it can be cleared.
    assert!(rt.has(&format!("{search}-clear")));
    assert!(rt.state.composer.text.is_empty());
}

#[test]
fn every_list_that_opens_another_chat_hands_the_keyboard_to_its_message_box() {
    for (keys, chat) in [
        (&["bot-hidden-hidden"][..], ("hidden", None)),
        (&["waiting-tray-item-ask"], ("alpha", Some("saved"))),
        (&["bot-intro-header-beta"], ("beta", None)),
        (
            &["island-bookmark-collaboration", "bot-room"],
            ("room", None),
        ),
        (
            &["chat-side-toggle", "chat-side-bookmark-99"],
            ("alpha", Some("saved")),
        ),
        // The cat's key is no list, nor the way back from it. They keep the keyboard in the
        // message box, which is then the other chat's.
        (&[MESSAGE_BOX, "ask-cat"], ("cat", None)),
        (&[MESSAGE_BOX, "ask-cat", "help-back"], ("alpha", None)),
    ] {
        let mut rt = open_rt((1180.0, 800.0), |s| {
            s.developer = true;
            s.bots_loaded = true;
            s.hidden_bots_open = true;
            s.owner_bar.push("cat".into());
            s.bots.extend([
                json!({"id":"hidden","name":"Hidden","hidden":true}),
                json!({"id":"cat","name":"Cat","special":"cat"}),
                json!({"id":"room","name":"Room","members":[],"room_mode":"commander"}),
            ]);
            s.waiting = crate::presentation::waiting(&json!([{
                "id":"ask","payload_hash":"hash","bot_id":"alpha","home":"alpha","thread":"saved",
                "connector":"permission","status":"pending",
                "request":{"method":"TOOL","path":"/Bash","body":{"rule":"Bash(ls)","input":{}}}
            }]));
            s.panel_cache.insert(
                crate::model::bookmarks_path("alpha"),
                json!({"bookmarks":[{"entry_id":99,"thread":"saved","preview":"Plan"}]}),
            );
        });
        // A Bot's introduction opens beside its picture.
        if keys[0].starts_with("bot-intro") {
            rt.upd(|s| crate::view::bot_intro::preload(s, "beta", "Plans the week"));
            hover(&mut rt, "bot-avatar-beta");
            rt.frame(1.0);
        }
        rt.clicks(keys);
        type_on(&mut rt, "one ");
        let open = (rt.state.selected.as_deref(), rt.state.thread.as_deref());
        assert_eq!(open, (Some(chat.0), chat.1), "{keys:?}");
        assert_eq!(rt.state.composer.text, "one ", "{keys:?}");
    }

    // The preview of the group chats is a list too.
    let mut rt = open_rt((1180.0, 800.0), |s| {
        s.bots
            .push(json!({"id":"room","name":"Room","members":[],"room_mode":"commander"}));
        island_dock::glance::fixture(s, "collaboration", false);
    });
    rt.tap_key("glance-row-collaboration-0");
    type_on(&mut rt, "one ");
    assert_eq!(rt.state.selected.as_deref(), Some("room"));
    assert_eq!(rt.state.composer.text, "one ");

    // So are the Bots at work in the GitHub widget, the search, and a pull request's own Bot.
    let search = |s: &mut State| {
        s.open_search();
        s.search.input = TextEdit::new("翻译");
    };
    let pull = |s: &mut State| {
        fixtures::pull_card(s);
        let path = "/project-updates/pull?repo=genmuon%2Fgenmubot&number=29";
        let mut answer = s.panel_cache[path].clone();
        answer["tracked_by"] = json!([{"bot_id":"beta","bot_name":"Beta","following":true}]);
        s.panel_cache.insert(path.into(), answer);
        s.bots.push(json!({"id":"beta","name":"Beta"}));
    };
    let scenes: [Scene<&str>; 3] = [
        (
            fixtures::github_bot_status,
            "dev-overview-bot-fixture-review",
            "fixture-review",
        ),
        (search, "search-bot-beta", "beta"),
        (pull, "pull-jump-thread", "beta"),
    ];
    for (scene, key, chat) in scenes {
        let mut rt = open_rt((1280.0, 860.0), scene);
        rt.tap_key(key);
        type_on(&mut rt, "one ");
        assert_eq!(rt.state.selected.as_deref(), Some(chat), "{key}");
        assert_eq!(rt.state.composer.text, "one ", "{key}");
    }
}

#[test]
fn a_new_conversation_goes_on_typing_in_its_message_box() {
    for keys in [
        &[conversation::MORE_MENU, "thread-new"][..],
        &[
            "chat-side-toggle",
            conversation::THREAD_MENU,
            "thread-menu-new",
        ],
    ] {
        for archived in [false, true] {
            let (connected, _worker) = crate::controller::test_support::connected();
            let mut rt = open_rt((1180.0, 800.0), |s| {
                s.fixture = false;
                s.settled = true;
                s.backend_session = connected.backend_session;
                s.bridge = connected.bridge;
                s.thread = archived.then(|| "old".into());
                s.threads = vec![json!({"id":"old","title":"Old","archived":archived})];
            });
            assert_eq!(rt.no(MESSAGE_BOX), archived);
            rt.clicks(keys);
            rt.update(|s, tx| _ = crate::controller::poll(s, 0.0, tx));
            settle_rt(&mut rt);
            type_on(&mut rt, "one ");
            assert!(rt.state.thread.as_ref().is_some_and(|id| id != "old"));
            assert_eq!(rt.state.composer.text, "one ", "{keys:?} {archived}");
        }
    }
}

#[test]
fn an_app_the_company_has_not_opened_says_so_and_does_not_connect() {
    let mut s = state();
    fixtures::github_connector(&mut s);
    s.boot["connectors"] = json!([{"id":"github","name":"GitHub","status":"disconnected",
        "auth":"github","policy":"closed"}]);
    let mut rt = runtime(s, (1280.0, 860.0));
    let texts: Vec<String> = all_texts(&rt);
    assert!(texts.iter().any(|t| t == "公司未开放"), "{texts:?}");
    let before = rt.state.actions.len();
    rt.tap_key("connection-primary");
    assert_eq!(rt.state.actions.len(), before);
}

#[test]
fn a_missing_cli_is_installed_only_when_the_owner_presses_the_button() {
    let open = |missing: bool| {
        let mut s = state();
        fixtures::github_connector(&mut s);
        s.fixture = false;
        s.backend_session = Some(7);
        s.boot["connectors"] = json!([{"id":"1password","name":"1Password","auth":"1password",
            "status":"disconnected","cli_missing":missing}]);
        super::panels::connections::select(&mut s, Some("1password".into()));
        runtime(s, (1280.0, 860.0))
    };
    let asked = |rt: &Runtime<State>| {
        let sent = |a: &&Action| matches!(a, Action::Scoped { action, .. } if matches!(**action, Action::Connector(_)));
        rt.state.actions.iter().filter(sent).count()
    };
    let mut rt = open(true);
    assert_eq!(asked(&rt), 0);
    rt.tap_key("connection-install");
    assert_eq!(asked(&rt), 1);
    let installed = open(false).elements();
    let key = Some("connection-install");
    assert!(!installed.iter().any(|e| e.key.as_deref() == key));
}

#[test]
fn a_connected_apps_words_all_sit_in_cards_not_bare_on_the_dialog() {
    let inside = |s: State, card: &str, words: &[&str]| {
        let all = runtime(s, (1280.0, 860.0)).elements();
        let find = |pick: &dyn Fn(&rune::ElementInfo) -> bool, what: &str| {
            let found = all.iter().find(|e| pick(e));
            found.unwrap_or_else(|| panic!("missing {what}")).rect
        };
        let card = find(&|e| e.key.as_deref() == Some(card), card);
        for words in words {
            let at = find(
                &|e| e.text.as_deref() == Some(*words) && e.key.as_deref() != Some("market-crumb"),
                words,
            );
            assert!(
                at[0] >= card[0]
                    && at[1] >= card[1]
                    && at[0] + at[2] <= card[0] + card[2]
                    && at[1] + at[3] <= card[1] + card[3],
                "{words} sits outside the card"
            );
        }
    };
    let mut s = state();
    fixtures::github_connector(&mut s);
    let words = ["GitHub", "已连接", "example-owner", "上次验证"];
    inside(s, "connection-card", &words);
    let mut s = state();
    fixtures::github_connector(&mut s);
    s.boot["connectors"] =
        json!([{"id":"github","name":"GitHub","status":"disconnected","auth":"github"}]);
    inside(s, "connection-card", &["GitHub", "未连接"]);
    let mut s = state();
    fixtures::github_connector(&mut s);
    s.boot["connectors"] =
        json!([{"id":"github","name":"GitHub","status":"disconnected","auth":"github"}]);
    assert!(runtime(s, (1280.0, 860.0)).no("connection-steps"));
    // A vendor whose key takes more than a page says how, the first step opening that page.
    let slack = || {
        let mut s = state();
        fixtures::github_connector(&mut s);
        s.boot["connectors"] = json!([{"id":"slack","name":"Slack","status":"disconnected",
            "auth":"token","help":"https://api.slack.com/apps",
            "steps":["打开 Slack API","点 Create New App 建一个应用"]}]);
        super::panels::connections::select(&mut s, Some("slack".into()));
        s
    };
    inside(
        slack(),
        "connection-steps",
        &["点 Create New App 建一个应用"],
    );
    let all = runtime(slack(), (1280.0, 860.0)).elements();
    let opens = all
        .iter()
        .filter(|e| e.text.as_deref() == Some("打开 Slack API"));
    assert_eq!(opens.count(), 1, "the step itself opens the page");
    let step = all
        .iter()
        .find(|e| e.key.as_deref() == Some("connection-help"));
    assert_eq!(step.map(|e| e.role), Some("link"));
}

#[test]
fn a_long_repository_list_scrolls_in_its_own_box() {
    let open = |count: usize| {
        let mut s = state();
        fixtures::github_connector(&mut s);
        s.put(
            super::panels::connections::REPOSITORIES,
            (0..count)
                .map(|i| json!({"name": format!("org/repository-{i}")}))
                .collect(),
        );
        runtime(s, (1280.0, 860.0))
    };
    // Three rows of 32 and the hairlines between them.
    assert_eq!(rect(&open(3), "connection-repository-list")[3], 98.0);
    // Twelve used to make the dialog twelve rows taller. Five and a half show; the rest scroll.
    let mut rt = open(12);
    let list = rect(&rt, "connection-repository-list");
    assert!(
        (181.0..=182.0).contains(&list[3]),
        "the box is {} tall",
        list[3]
    );
    let last = "connection-repository-org/repository-11";
    assert!(rect(&rt, last)[1] > list[1] + list[3]);
    rt.wheel(list[0] + 40.0, list[1] + 40.0, -600.0);
    rt.frame(0.0);
    let row = rect(&rt, last);
    assert!(row[1] >= list[1] && row[1] + row[3] <= list[1] + list[3] + 0.5);
}

#[test]
fn deleting_a_widget_asks_only_whether_to_take_the_widget_away() {
    let mut s = state();
    s.developer = true;
    s.boot = json!({"connectors":[{"id":"github","status":"connected"}]});
    s.islands = vec![
        json!({"id":"gh","kind":"github","name":"GitHub"}),
        json!({"id":"notes","kind":null,"name":"便签","version":"v1"}),
    ];
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.clicks(&["island-bookmark-gh", "island-more-gh", "island-delete"]);
    settle_rt(&mut rt);
    let texts: Vec<String> = all_texts(&rt);
    // Connector widgets clarify that external data is unaffected and never warn of irreversible data loss.
    assert!(
        texts.iter().any(|t| t == "删除「GitHub」挂件？"),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|t| t == "将从侧栏移除该挂件，不会影响已连接的外部数据，之后可重新添加。"),
        "{texts:?}"
    );
    assert!(
        !texts
            .iter()
            .any(|t| t.contains("不能恢复") || t.contains("无法恢复")),
        "{texts:?}"
    );
    assert!(rt.has("island-delete-confirm"));

    // Custom Bot-built page widgets still warn that local data will be cleared irreversibly.
    rt.clicks(&[
        "island-popup-close",
        "island-bookmark-notes",
        "island-more-notes",
        "island-delete",
    ]);
    settle_rt(&mut rt);
    let page_texts: Vec<String> = all_texts(&rt);
    assert!(
        page_texts.iter().any(|t| t == "删除「便签」挂件？"),
        "{page_texts:?}"
    );
    assert!(
        page_texts
            .iter()
            .any(|t| t == "将从侧栏移除该挂件并清除其本地数据，无法恢复。"),
        "{page_texts:?}"
    );
    assert!(rt.has("island-delete-confirm"));
}

#[test]
fn the_github_widget_keeps_its_repository_choices_in_a_menu_off_the_page() {
    let mut s = state();
    s.developer = true;
    s.islands = vec![json!({"id":"gh","kind":"github","name":"GitHub"})];
    let names: Vec<Value> = (0..12)
        .map(|i| json!({"name": format!("org/repository-{i:02}")}))
        .collect();
    s.put("/project-updates/repositories", Value::Array(names));
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.tap_key("island-bookmark-gh");
    // Nothing chosen: the pane holds one button and no list of repositories.
    let last = "repository-org/repository-11";
    assert!(rt.no(last));
    rt.tap_key("choose-repositories");
    let menu = super::connector_widget::MENU;
    assert_eq!(rt.panel(), Some(menu));
    rt.tap_key(last);
    assert_eq!(rt.state.repositories.chosen, ["org/repository-11"]);
    // It stays open for the next tick, and the header key opens the same menu.
    assert_eq!(rt.panel(), Some(menu));
    rt.tap_key("repository-org/repository-00");
    assert_eq!(rt.state.repositories.chosen.len(), 2);
    rt.upd(|s| s.panel = None);
    assert!(rt.no(last) && rt.no("choose-repositories"));
    rt.clicks(&["island-more-gh", "island-repositories-gh"]);
    assert_eq!(rt.panel(), Some(menu));
}

#[test]
fn github_widget_picker_fits_five_repositories_without_widening_on_selection() {
    let mut rt = open_rt((1180.0, 800.0), fixtures::github_repositories);
    settle_rt(&mut rt);
    let [_, _, w, h] = rect(&rt, "menu-list");
    assert!(w <= 212.0 && h <= 200.0, "picker size {w} × {h}");
    let item = "repository-example/themes";
    let label = rect(&rt, item);
    assert_eq!(label[3], 24.0);
    rt.tap_key(item);
    settle_rt(&mut rt);
    assert!(
        rt.state
            .repositories
            .chosen
            .iter()
            .any(|repo| repo == "example/themes")
    );
    assert_eq!(rect(&rt, "menu-list")[2], w);
    assert_eq!(rect(&rt, "repository-pr-count")[2], w - 24.0);
}

#[test]
fn github_widget_can_pick_and_filter_the_last_of_a_thousand_repositories() {
    let mut s = state();
    s.ready = true;
    s.developer = true;
    s.boot = json!({"connectors":[{"id":"github","status":"connected"}]});
    s.islands = vec![json!({"id":"gh","kind":"github","name":"GitHub"})];
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.clicks(&[
        "island-bookmark-gh",
        "island-more-gh",
        "island-repositories-gh",
    ]);
    assert_eq!(rt.panel(), Some(super::connector_widget::MENU));
    let path = "/project-updates/repositories";
    assert_eq!(reads(&rt).iter().filter(|p| *p == path).count(), 1);
    let names = (0..1000)
        .rev()
        .map(|i| json!({"name": format!("org/app-{i:04}")}))
        .collect();
    rt.upd(|s| super::connector_widget::answer(s, path.into(), Ok(Value::Array(names))));
    settle_rt(&mut rt);
    let first = "repository-org/app-0000";
    let last = "repository-org/app-0999";
    assert!(rt.has(first), "first row not mounted");
    assert!(rt.no(last), "all repositories built on open");
    let [x, y, _, _] = rect(&rt, first);
    rt.wheel(x + 30.0, y + 10.0, -40000.0);
    settle_rt(&mut rt);
    assert!(rt.no(first), "first row still mounted after scrolling");
    assert!(rt.has(last), "last repository is unreachable");
    rt.tap_key(last);
    assert_eq!(rt.state.repositories.chosen, ["org/app-0999"]);
    rt.upd(|s| s.connector_widgets.repo_query = TextEdit::new("APP-0000"));
    assert!(rt.has(first) && rt.no(last));
    rt.tap_key(first);
    assert_eq!(
        rt.state.repositories.chosen,
        ["org/app-0999", "org/app-0000"]
    );
    // Switching between a long list and filtered results keeps the sheet's touch target.
    rt.set_viewport((390.0, 750.0), 1.0);
    settle_rt(&mut rt);
    let [mx, my, mw, mh] = rect(&rt, "workbench-menu");
    assert!((mx - 8.).abs() < 1. && (mw - 374.).abs() < 1. && (my + mh - 742.).abs() < 1.);
    let short_height = rect(&rt, first)[3];
    assert!(short_height >= 44.0);
    rt.upd(|s| s.connector_widgets.repo_query = TextEdit::new(""));
    settle_rt(&mut rt);
    let [x, y, _, height] = rect(&rt, first);
    assert_eq!(height, short_height);
    rt.wheel(x + 30.0, y + 10.0, -60000.0);
    settle_rt(&mut rt);
    assert!(rt.has(last));
}

#[test]
fn the_github_menu_slider_sets_how_many_prs_each_repository_reads() {
    let mut s = state();
    s.developer = true;
    s.ready = true;
    s.boot = json!({"connectors":[{"id":"github","status":"connected"}]});
    s.islands = vec![json!({"id":"gh","kind":"github","name":"GitHub"})];
    s.repositories.chosen = vec!["org/a".into()];
    s.put("/project-updates/repositories", json!([{"name":"org/a"}]));
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.clicks(&[
        "island-bookmark-gh",
        "island-more-gh",
        "island-repositories-gh",
    ]);
    settle_rt(&mut rt);
    rt.clear();
    // Above the list; dragging only moves the key, letting go at the far left reads one each.
    let slider = rect(&rt, "repository-pr-count");
    let list = rect(&rt, "repository-org/a");
    assert!(slider[1] < list[1]);
    let (middle, y) = (slider[0] + slider[2] / 2.0, slider[1] + slider[3] / 2.0);
    rt.pointer_down(middle, y);
    rt.pointer_move(middle, y);
    rt.frame(0.0);
    assert!(reads(&rt).is_empty(), "{:?}", reads(&rt));
    rt.pointer_move(slider[0] + 1.0, y);
    rt.pointer_up(slider[0] + 1.0, y);
    rt.frame(0.0);
    assert_eq!(rt.state.repositories.pr_count, Some(1));
    assert_eq!(reads(&rt), ["/project-updates?repos=org%2Fa&count=1"]);

    rt.upd(|s| s.panel = None);
    rt.clicks(&["composer-plus", "attach-repository"]);
    assert_eq!(rt.panel(), Some("repository-picker"));
    settle_rt(&mut rt);
    let [x, y, ..] = rect(&rt, "composer");
    let [mx, my, _, mh] = rect(&rt, "workbench-menu");
    assert!(
        (x - mx).abs() < 1. && (y - my - mh - 6.).abs() < 1.,
        "picker {mx} {my} {mh} vs {x} {y}"
    );
    assert!(!super::popout::has_sheet(&rt.state));
    assert_eq!(rt.state.repositories.pr_count, Some(1));
    let Some(Action::ReadRepositories(read)) = last_act(&rt).cloned() else {
        panic!("expected repository read");
    };
    rt.upd(|s| {
        assert!(repositories::apply(
            s,
            read,
            Ok(json!([{"name":"org/attached"}]))
        ));
    });
    rt.tap_key("repository-org/attached");
    assert!(rt.has("composer-repository-org/attached"));
    assert_eq!(rt.state.repositories.pr_count, Some(1));
    assert_eq!(rt.state.repositories.chosen, ["org/a"]);
}

#[test]
fn github_picker_reaches_the_twelfth_repository_inside_the_list_box() {
    let mut s = state();
    s.developer = true;
    s.boot = json!({"connectors":[{"id":"github","status":"connected"}]});
    s.composer = TextEdit::new("保留列表选择前的草稿");
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.clicks(&["composer-plus", "attach-repository"]);
    let Some(Action::ReadRepositories(read)) = last_act(&rt).cloned() else {
        panic!("expected authorized repository list");
    };
    let names = (0..12).map(|i| json!({"name": format!("org/repository-{i:02}")}));
    rt.upd(|s| assert!(repositories::apply(s, read, Ok(names.collect()))));
    // The picker shows eight and a half rows; the rest remain reachable by scrolling.
    let list = rect(&rt, "repository-list");
    assert!(
        (280.0..=281.0).contains(&list[3]),
        "the box is {} tall",
        list[3]
    );
    let last = "repository-org/repository-11";
    assert!(rect(&rt, last)[1] > list[1] + list[3]);
    rt.wheel(list[0] + 40.0, list[1] + 40.0, -600.0);
    rt.frame(0.0);
    rt.tap_key(last);
    assert_eq!(rt.state.composer.text, "保留列表选择前的草稿");
    assert!(rt.state.panel.is_none() && rt.has("composer-repository-org/repository-11"));
}

#[test]
fn github_picker_adds_a_listed_repository_as_a_chip_sent_as_a_link() {
    let mut s = state();
    s.developer = true;
    s.boot = json!({"connectors":[{"id":"github","status":"connected"}]});
    s.composer = TextEdit::new("检查这个仓库");
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.clicks(&["composer-plus", "attach-repository"]);
    let Some(Action::ReadRepositories(read)) = last_act(&rt).cloned() else {
        panic!("expected repository read");
    };
    rt.upd(|s| {
        assert!(repositories::apply(
            s,
            read,
            Ok(json!([{"name":"org/demo"},{"name":"org/../invalid"}]))
        ));
    });
    assert!(rt.no("repository-org/../invalid"));
    rt.tap_key("repository-org/demo");
    assert_eq!(rt.state.composer.text, "检查这个仓库");
    assert!(rt.state.panel.is_none() && rt.has("composer-repository-org/demo"));
    rt.update(|s, _| s.queue_send());
    let Some(Action::Send { sent, snapshot, .. }) = last_act(&rt) else {
        panic!("expected a send");
    };
    assert_eq!(sent, "检查这个仓库");
    assert_eq!(
        snapshot.original_text,
        "检查这个仓库\n\nhttps://github.com/org/demo"
    );
    rt.tap_key("composer-repository-remove-org/demo");
    assert!(rt.no("composer-repository-org/demo"));
}

#[test]
fn each_repository_in_the_github_widget_folds_by_its_title() {
    let mut rt = open_rt((1280.0, 860.0), fixtures::github_widget);
    settle_rt(&mut rt);
    let folds: Vec<String> = rt
        .elements()
        .into_iter()
        .filter_map(|e| e.key.clone())
        .filter(|key| key.starts_with("widget-fold-"))
        .collect();
    assert_eq!(folds.len(), 2, "one fold per chosen repository");
    assert!(rt.shows("Fix a typo in README"));
    rt.tap_key(&folds[0]);
    assert!(
        !rt.shows("Fix a typo in README"),
        "the first repository shuts"
    );
    assert!(rt.shows("新增可改标题的倒计时挂件"), "the other stays open");
    rt.tap_key(&folds[0]);
    assert!(rt.shows("Fix a typo in README"));
}

#[test]
fn the_github_widget_reads_its_prs_again_while_it_is_in_view() {
    use crate::view::connector_widget::{answer, poll};
    use std::time::{Duration, Instant};
    let mut rt = open_rt((1280.0, 860.0), fixtures::github_widget);
    settle_rt(&mut rt);
    let path = "/project-updates?repos=genmuon%2Fgenmubot%2Cexample%2Fwidgets";
    let asked = |rt: &Runtime<State>| read_count(rt, path);
    let old = rt.state.panel_cache[path].clone();
    let reply = |rt: &mut Runtime<State>, value: Result<Value, String>| {
        rt.upd(|s| {
            s.connector_widgets.reading.insert(path.into());
            answer(s, path.into(), value.clone());
        });
    };
    reply(&mut rt, Ok(old.clone()));
    let start = Instant::now();
    let at = |seconds: u64| start + Duration::from_secs(seconds);
    let before = asked(&rt);
    rt.update(|s, _| {
        poll(s, at(10), true);
        poll(s, at(60), true);
    });
    assert_eq!(asked(&rt), before, "not before two minutes");
    rt.update(|s, _| {
        poll(s, at(125), true);
    });
    assert_eq!(asked(&rt), before + 1, "every two minutes");
    rt.frame(0.0);
    assert!(rt.no("connector-reading"), "the old PRs stay up meanwhile");
    assert!(rt.shows("Fix a typo in README"));
    reply(&mut rt, Err("断网".into()));
    assert!(rt.shows("Fix a typo in README"), "a failed read keeps them");
    rt.update(|s, _| {
        assert!(poll(s, at(300), false).is_none());
    });
    assert_eq!(asked(&rt), before + 1, "nothing while the window is hidden");
    rt.update(|s, _| {
        poll(s, at(300), true);
    });
    assert_eq!(
        asked(&rt),
        before + 2,
        "at once when it is back after a while"
    );
}

#[test]
fn the_github_widget_shows_bot_status_and_filters_prs_by_state() {
    let mut rt = open_rt((1280.0, 860.0), fixtures::github_bot_status);
    settle_rt(&mut rt);
    assert!(rt.has_text("Bot 状态") && !rt.shows("并行 Bot 状态"));
    rt.shown(&[
        "dev-overview-working-fixture-work",
        "dev-overview-prs-fixture-work",
    ]);
    rt.hidden(&[
        "dev-overview-working-fixture-review",
        "dev-overview-working-fixture-main",
    ]);
    // All five filters on one line at the widget's own width.
    let line = rect(&rt, "github-pr-filter-all")[1];
    for filter in ["merged", "open", "draft", "closed"] {
        let at = rect(&rt, &format!("github-pr-filter-{filter}"))[1];
        assert!((at - line).abs() < 1.0, "{filter} on the first line");
    }
    for (filter, shown, gone) in [
        (
            "merged",
            "Fix a typo in README",
            "重新打开后仍保留侧边栏的宽度",
        ),
        (
            "open",
            "大图加载时先显示占位图，保持原来的滚动位置，加载失败时说明原因",
            "Fix a typo in README",
        ),
        (
            "draft",
            "重新打开后仍保留侧边栏的宽度",
            "尝试把首页改成双栏的布局",
        ),
        (
            "closed",
            "尝试把首页改成双栏的布局",
            "重新打开后仍保留侧边栏的宽度",
        ),
        ("all", "尝试把首页改成双栏的布局", "（无）"),
    ] {
        rt.tap_key(&format!("github-pr-filter-{filter}"));
        assert!(rt.shows(shown), "{filter} shows {shown}");
        assert!(!rt.shows(gone), "{filter} hides {gone}");
    }
    rt.tap_key("dev-overview-fold");
    assert!(rt.no("dev-overview-bot-fixture-work") && rt.has("dev-overview-fold"));
}

/// Hand off to Bot stands in the PR card's top header row as an icon key and opens a menu of Bots;
/// the one chosen gets the PR in its chat.
#[test]
fn a_pr_goes_to_the_bot_chosen_from_the_menu_at_the_end_of_its_tab_row() {
    use crate::view::connector_widget::pull;
    let mut rt = open_rt((1280.0, 860.0), fixtures::pull_card);
    settle_rt(&mut rt);
    let [gh_x, gh_y, _, gh_h] = rect(&rt, "pull-card-github");
    let [key_x, key_y, _, key_h] = rect(&rt, "pull-handoff-bot");
    assert!(
        (key_y + key_h / 2.0 - (gh_y + gh_h / 2.0)).abs() < 2.0,
        "on the card header row"
    );
    assert!(key_x < gh_x, "beside the GitHub link key");
    assert!(
        rt.no("pull-tracking-bar"),
        "no empty box left under the tabs"
    );
    rt.tap_key("pull-handoff-bot");
    assert_eq!(rt.panel(), Some(pull::BOT_MENU));
    assert!(rt.has("pull-card-close"), "the card stays under the menu");
    rt.shown(&[
        "pull-handoff-to-fixture-main",
        "pull-handoff-to-fixture-work",
    ]);
    rt.tap_key("pull-handoff-to-fixture-work");
    assert_eq!(rt.state.selected.as_deref(), Some("fixture-work"));
    assert!(
        rt.state.connector_widgets.pull.is_none(),
        "the card gives way to the chat"
    );
    assert_eq!(rt.panel(), None);
    assert!(rt.state.menu_over.is_none());
}

/// The subject is shown nowhere else on the card, so a long one wraps instead of being cut.
#[test]
fn a_long_pr_subject_takes_a_second_line_above_the_tabs() {
    let title_height = |subject: &str| {
        let mut rt = open_rt((1280.0, 860.0), |s| {
            fixtures::pull_card(s);
            let path = "/project-updates/pull?repo=genmuon%2Fgenmubot&number=29";
            s.panel_cache.get_mut(path).unwrap()["subject"] = subject.into();
        });
        settle_rt(&mut rt);
        let [_, y, _, h] = rect(&rt, "pull-card-title");
        assert!(
            y + h <= rect(&rt, "pull-tab-discussion")[1],
            "the tabs stay under the title"
        );
        h
    };
    // The localized sample subject fits on one line with some system fonts.
    let line = title_height("Fix layout");
    let wrapped = title_height(&"Wrap pull request titles without overlapping the tabs ".repeat(4));
    assert!(
        (wrapped - 2.0 * line).abs() < 1.0,
        "expected two lines of height {line}, got {wrapped}"
    );
}

#[test]
fn a_pr_row_opens_its_card_in_the_app_and_github_stays_one_key_away() {
    use crate::view::connector_widget::{answer, pull};
    let mut rt = open_rt((1280.0, 860.0), fixtures::github_widget);
    settle_rt(&mut rt);
    let title = "Fix a typo in README";
    let row = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(title));
    let [x, y, _, h] = row.expect("the PR's row").rect;
    tap(&mut rt, x + 4.0, y + h / 2.0);
    let path = "/project-updates/pull?repo=genmuon%2Fgenmubot&number=28";
    assert_eq!(rt.panel(), Some(pull::CARD));
    assert!(rt.read(path));
    let browser = |rt: &Runtime<State>| {
        let opened = |a: &&Action| matches!(a, Action::OpenUrl(_));
        rt.state.actions.iter().filter(opened).count()
    };
    assert_eq!(browser(&rt), 0, "the row no longer opens a browser");
    rt.upd(|s| {
        let pr = json!({"number":28,"subject":"Fix a typo in README","labels":[{"label":"已合并"}],
            "author":"octo","head":"fix","base":"main","files":2,"additions":3,"deletions":1,
            "body":"<!-- hidden -->正文","comments":[{"author":"bot","body":"看过了"}]});
        answer(s, path.into(), Ok(pr));
    });
    assert_shows(&rt, &["octo", "fix → main", "正文", "看过了"]);
    assert!(!rt.shows("hidden"));
    // The backend came back: what was read is gone, and the open card asks for its PR again.
    let asked = |rt: &Runtime<State>| read_count(rt, path);
    assert_eq!(asked(&rt), 1);
    rt.update(|s, _| {
        s.panel_cache.clear();
        s.connector_widgets.reading.clear();
        super::connector_widget::read(s);
    });
    assert_eq!(asked(&rt), 2);
    // A right-click on the card opens its menu over it, and the card stays where it was.
    let right_click = |rt: &mut Runtime<State>| {
        settle_rt(rt);
        let (x, y) = rt.find("pull-card-title").expect("title");
        right_tap(rt, x, y);
        settle_rt(rt);
    };
    right_click(&mut rt);
    assert_eq!(rt.panel(), Some(super::context_menu::PANEL));
    assert!(rt.has("pull-card-close"), "the card stays under it");
    assert_shows(&rt, &["在 GitHub 打开", "复制链接"]);
    assert!(!rt.has_text("复制") && !rt.has_text("关闭"));
    rt.tap_key("context-item-0");
    assert!(matches!(last_act(&rt),
        Some(Action::OpenUrl(url)) if url == "https://github.com/genmuon/genmubot/pull/28"));
    assert_eq!(rt.panel(), Some(pull::CARD));
    rt.tap_key("pull-card-github");
    assert!(matches!(last_act(&rt),
        Some(Action::OpenUrl(url)) if url == "https://github.com/genmuon/genmubot/pull/28"));
    rt.tap_key("pull-card-close");
    assert_eq!(rt.state.panel, None);
    // A widget a Bot wrote cannot open a PR's card by naming one.
    let named = json!({"repo":"genmuon/genmubot","number":28});
    assert!(!pull::open(&mut rt.state, "not-the-github-widget", &named));
    // A PR that cannot be read says so, and GitHub is still a key away.
    assert!(pull::open(&mut rt.state, "fixture-github", &named));
    rt.upd(|s| {
        answer(
            s,
            path.into(),
            Err("无法读取这个 PR，请在 GitHub 查看。".into()),
        )
    });
    assert!(rt.shows("无法读取这个 PR") && rt.has("pull-card-github"));
    // A main server older than the card has no route for it: the PR opens on GitHub instead of
    // showing that refusal, and from then on a row goes straight there.
    rt.upd(|s| {
        pull::close(s);
        s.actions.clear();
        assert!(pull::open(s, "fixture-github", &named));
        answer(s, path.into(), Ok(json!({"missing": true})));
    });
    assert_eq!(rt.state.panel, None);
    assert!(matches!(last_act(&rt),
        Some(Action::OpenUrl(url)) if url == "https://github.com/genmuon/genmubot/pull/28"));
    assert!(!pull::open(&mut rt.state, "fixture-github", &named));
}

#[test]
fn a_chat_pull_link_opens_the_github_card_without_a_widget() {
    use crate::view::connector_widget::{answer, pull};

    let url = "https://github.com/org/demo/pull/806";
    let other = "https://example.invalid/guide";
    let path = "/project-updates/pull?repo=org%2Fdemo&number=806";
    let mut s = state();
    s.messages = vec![json!({
        "id": "pr-link",
        "role": "assistant",
        "text": format!("[查看 #806]({url}) · [其他页面]({other})")
    })];
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.state.islands.is_empty());
    let no_browser = |rt: &Runtime<State>| {
        assert!(!has_action(rt, |action| matches!(
            action,
            Action::OpenUrl(_)
        )));
    };
    assert!(!rt.read(path));
    rt.tap_key(url);
    assert_eq!(rt.panel(), Some(pull::CARD));
    assert!(rt.read(path));
    no_browser(&rt);
    rt.upd(|s| {
        answer(
            s,
            path.into(),
            Ok(json!({
                "number": 806, "subject": "合成分支", "private": true,
                "head": "feature", "base": "main",
                "body": "合成说明", "comments": [{"author": "octo", "body": "合成评论"}]
            })),
        );
    });
    assert!(rt.shows("合成评论"));
    rt.tap_key("pull-card-github");
    assert!(matches!(last_act(&rt),
        Some(Action::OpenUrl(address)) if address == "https://github.com/login?return_to=%2Forg%2Fdemo%2Fpull%2F806"));
    rt.tap_key("pull-card-close");

    rt.clear();
    right_click(&mut rt, url);
    rt.tap_key("context-item-0");
    assert_eq!(rt.panel(), Some(pull::CARD));
    assert!(rt.read(path));
    rt.upd(|s| answer(s, path.into(), Ok(json!({"missing": true}))));
    assert_eq!(rt.panel(), Some(pull::CARD));
    assert!(rt.shows("无法读取 PR"));
    no_browser(&rt);
    rt.tap_key("pull-card-close");
    rt.tap_key(other);
    assert!(matches!(last_act(&rt), Some(Action::OpenUrl(open)) if open == other));
}

#[test]
fn a_new_notion_page_waits_for_the_first_workspace_reply() {
    use crate::view::connector_widget::{answer, notion};
    for (kind, button, list, grant) in [
        (
            "team-notion",
            "notion-new-team",
            "/team/connector-widgets/notion?q=",
            Some("team"),
        ),
        ("notion", "notion-new", "/connector-widgets/notion?q=", None),
    ] {
        let mut s = state();
        s.islands = vec![json!({"id":"notes","kind":kind,"name":"Notion"})];
        let mut rt = runtime(s, (1180.0, 800.0));
        rt.tap_key("island-bookmark-notes");
        assert!(rt.read(list));
        rt.tap_key(button);
        assert_ne!(rt.panel(), Some(notion::CARD));

        rt.upd(|s| answer(s, list.into(), Ok(json!({"sections":[],"grant_id":grant}))));
        rt.tap_key(button);
        assert_eq!(rt.panel(), Some(notion::CARD));
        rt.upd(|s| s.connector_widgets.notion.title = Some(TextEdit::new("Draft")));
        rt.tap_key("notion-save");
        assert!(matches!(last_act(&rt),
            Some(Action::ConnectorWrite(_, body)) if body["title"] == "Draft" && body["grant_id"].as_str() == grant));
    }
}

#[test]
fn a_notion_page_is_read_edited_made_and_deleted_in_the_app() {
    use crate::view::connector_widget::{answer, notion};
    let mut rt = open_rt((1280.0, 860.0), fixtures::notion_widget);
    settle_rt(&mut rt);
    let [x, y, _, h] = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some("📅 展览周报"))
        .expect("the page's row")
        .rect;
    tap(&mut rt, x + 4.0, y + h / 2.0);
    let url = "https://www.notion.so/page";
    let path = "/connector-widgets/notion/page?id=https%3A%2F%2Fwww.notion.so%2Fpage";
    assert_eq!(rt.panel(), Some(notion::CARD));
    assert!(rt.read(path));
    assert!(!has_action(&rt, |a| matches!(a, Action::OpenUrl(_))));
    let reply = |rt: &mut Runtime<State>, p: &str, v: Result<Value, String>| {
        rt.upd(|s| answer(s, p.into(), v));
    };
    reply(
        &mut rt,
        path,
        Ok(
            json!({"title":"周报","url":url,"editable":true,"content":"## 本周\n- 一<br />行\n- 二\n```\n代码\n```"}),
        ),
    );
    assert!(rt.shows("本周") && !rt.shows("<br"));
    fn wrote(rt: &Runtime<State>) -> (&str, &Value) {
        match last_act(rt) {
            Some(Action::ConnectorWrite(path, body)) => (path.as_str(), body),
            _ => panic!("not a write"),
        }
    }
    rt.tap_key("notion-edit");
    let typed = |rt: &Runtime<State>| -> Vec<String> {
        rt.state
            .connector_widgets
            .notion
            .editing
            .as_ref()
            .unwrap()
            .iter()
            .map(|b| b.edit.text.clone())
            .collect()
    };
    assert_eq!(typed(&rt), ["本周", "一\n行", "二", ""]);
    assert_hides(&rt, &["##", "<br", "- "]);
    assert!(rt.shows("代码"), "code reads as it is");
    // Typing at an item's end, Return makes the next item; Backspace in an empty one takes it
    // back, the caret going to the end of the one before.
    rt.tap_key("notion-block-1");
    rt.update(|s, _| {
        let item = &mut s.connector_widgets.notion.editing.as_mut().unwrap()[1].edit;
        item.set_caret(item.text.len());
    });
    commit_ime(&mut rt, "改");
    key_press(&mut rt, Key::Enter);
    commit_ime(&mut rt, "三");
    key_press(&mut rt, Key::Enter);
    assert_eq!(typed(&rt), ["本周", "一\n行改", "三", "", "二", ""]);
    key_press(&mut rt, Key::Backspace);
    assert_eq!(typed(&rt), ["本周", "一\n行改", "三", "二", ""]);
    commit_ime(&mut rt, "！");
    rt.tap_key("notion-save");
    let save = "/connector-widgets/notion/page";
    let content = "## 本周\n- 一<br>行改\n- 三！\n- 二\n```\n代码\n```";
    assert_eq!(wrote(&rt), (save, &json!({"id": url, "content": content})));
    // What Notion refused stays on the card, with what was typed.
    reply(&mut rt, save, Err("Notion said no".into()));
    assert!(rt.shows("Notion said no"));
    assert_eq!(typed(&rt)[2], "三！", "what was typed stays");
    rt.tap_key("notion-save");
    reply(&mut rt, save, Ok(json!({"id": "x"})));
    assert!(rt.state.connector_widgets.notion.editing.is_none());
    assert_eq!(rt.state.connector_widgets.notion.error, None);
    // The widget and the page are read again.
    assert_eq!(read_count(&rt, path), 2);
    assert_eq!(read_count(&rt, "/connector-widgets/notion?q="), 1);
    rt.update(|s, _| {
        answer(
            s,
            path.into(),
            Ok(json!({"title":"周报","url":url,"editable":true,"content":"x"})),
        )
    });
    rt.tap_key("notion-delete-open");
    assert!(rt.state.connector_widgets.notion.deleting);
    rt.tap_key("notion-delete-confirm");
    let delete = "/connector-widgets/notion/page/delete";
    assert_eq!(wrote(&rt), (delete, &json!({"id": url})));
    reply(&mut rt, delete, Ok(json!({"id": "x"})));
    assert_eq!(rt.state.panel, None);
    rt.state.actions.clear();
    rt.tap_key("notion-new");
    assert_eq!(rt.panel(), Some(notion::CARD));
    rt.tap_key("notion-save");
    assert!(
        !matches!(last_act(&rt), Some(Action::ConnectorWrite(..))),
        "no title yet"
    );
    rt.update(|s, _| s.connector_widgets.notion.title = Some(TextEdit::new("计划")));
    rt.tap_key("notion-block-0");
    commit_ime(&mut rt, "第一段");
    rt.tap_key("notion-add-paragraph");
    commit_ime(&mut rt, "第二段");
    rt.tap_key("notion-save");
    assert_eq!(
        wrote(&rt),
        (save, &json!({"title": "计划", "content": "第一段\n第二段"}))
    );
    reply(
        &mut rt,
        save,
        Ok(json!({"url": "https://www.notion.so/new"})),
    );
    assert_eq!(rt.panel(), Some(notion::CARD));
    assert!(
        reads(&rt)
            .iter()
            .any(|read| read.ends_with("www.notion.so%2Fnew"))
    );
    // A save out when its card is closed and another opened: nothing more is typed or sent
    // until it is in, and its answer leaves the new card be.
    rt.upd(|s| {
        notion::create(s, "notion");
        s.connector_widgets.notion.title = Some(TextEdit::new("甲"));
    });
    rt.tap_key("notion-save");
    assert!(matches!(last_act(&rt), Some(Action::ConnectorWrite(..))));
    rt.upd(|s| {
        notion::close(s);
        notion::create(s, "notion");
        s.connector_widgets.notion.title = Some(TextEdit::new("乙"));
    });
    rt.state.actions.clear();
    rt.tap_key("notion-save");
    assert!(
        !has_action(&rt, |a| matches!(a, Action::ConnectorWrite(..))),
        "one write at a time"
    );
    rt.tap_key("notion-block-0");
    commit_ime(&mut rt, "丢");
    assert_eq!(typed(&rt), [""]);
    reply(&mut rt, save, Ok(json!({"url": "https://www.notion.so/a"})));
    let card = &rt.state.connector_widgets.notion;
    assert_eq!(card.title.as_ref().map(|t| t.text.as_str()), Some("乙"));
    assert!(card.editing.is_some());
    // A widget a Bot wrote cannot open a page's card by naming one.
    assert!(!notion::open(&mut rt.state, "not-the-notion-widget", url));
}

#[test]
fn a_missing_team_pr_card_keeps_personal_pr_cards_available() {
    use crate::view::connector_widget::{answer, pull};

    let mut s = state();
    s.islands = vec![
        json!({"id":"gh","kind":"github"}),
        json!({"id":"tgh","kind":"team-github"}),
    ];
    let mut rt = runtime(s, (1180.0, 800.0));
    let pr = json!({"repo":"org/example","number":14});
    let shared = "/team/project-updates/pull?repo=org%2Fexample&number=14";
    let personal = "/project-updates/pull?repo=org%2Fexample&number=14";
    rt.update(|s, _| {
        assert!(pull::open(s, "tgh", &pr));
        assert_eq!(s.panel.as_deref(), Some(pull::CARD));
        assert!(s.connector_widgets.reading.contains(shared));
        answer(s, shared.into(), Err("无法读取 PR。".into()));
        assert_eq!(s.panel.as_deref(), Some(pull::CARD));
        assert!(s.panel_cache[shared]["error"].is_string());
        assert!(
            !s.actions
                .iter()
                .any(|action| matches!(action, Action::OpenUrl(_)))
        );
        assert!(pull::open(s, "gh", &pr));
        assert_eq!(s.panel.as_deref(), Some(pull::CARD));
        assert!(s.connector_widgets.reading.contains(personal));
    });
}

#[test]
fn a_team_feed_drops_only_drafts_for_repositories_that_lost_access() {
    use crate::view::connector_widget::{answer, pull};
    let open = |s: &mut State, repo| {
        assert!(pull::open(s, "gh", &json!({"repo":repo,"number":1})));
    };
    for active in ["co/old", "co/current"] {
        let mut s = state();
        s.developer = true;
        s.islands = vec![json!({"id":"gh","kind":"team-github"})];
        for repo in ["co/old", "co/current"] {
            open(&mut s, repo);
            s.edits
                .insert("pull-review-body".into(), TextEdit::new(repo));
        }
        open(&mut s, active);
        let feed = "/team/project-updates";
        s.connector_widgets.reading.insert(feed.into());
        answer(
            &mut s,
            feed.into(),
            Ok(
                json!({"projects":[{"repo":"co/old","status":"unauthorized"},{"repo":"co/current"}]}),
            ),
        );
        open(&mut s, "co/current");
        assert_eq!(s.edit("pull-review-body").text, "co/current");
        open(&mut s, "co/old");
        assert!(s.edit("pull-review-body").text.is_empty());
    }
}

#[test]
fn a_shared_github_widget_tracks_the_grant_and_discards_in_flight_private_data() {
    use crate::view::{
        connector_widget::{answer, pull, replace_islands},
        island_dock,
    };
    let mut s = state();
    s.developer = false;
    s.boot = json!({"team":{"admin":false}});
    let shared =
        json!({"id":"team-github-shared","kind":"team-github","name":"GitHub","read_only":true});
    let personal = json!({"id":"own","kind":"github","name":"GitHub"});
    s.islands = vec![personal.clone(), shared.clone()];
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.no("island-bookmark-own"));
    rt.tap_key("island-bookmark-team-github-shared");
    assert!(rt.no("island-repositories-team-github-shared"));
    let feed = "/team/project-updates";
    assert_eq!(reads(&rt), [feed]);
    let detail = "/team/project-updates/pull?repo=co%2Fold&number=1";
    let old = json!({"projects":[{"repo":"co/old","pulls":[]}]});
    rt.update(|s, _| {
        answer(s, feed.into(), Ok(old.clone()));
        assert!(pull::open(
            s,
            "team-github-shared",
            &json!({"repo":"co/old","number":1})
        ));
        s.connector_widgets.reading.insert(feed.into());
        s.put("/project-updates?repos=private", json!({"personal":true}));
        replace_islands(s, vec![personal.clone()]);
        assert_ne!(s.panel.as_deref(), Some(pull::CARD));
        assert!(!s.panel_cache.contains_key(feed));
        replace_islands(s, vec![personal.clone(), shared.clone()]);
        island_dock::fixture_show(s, "team-github-shared");
        answer(s, detail.into(), Ok(json!({"title":"previous grant"})));
        answer(s, feed.into(), Ok(old));
        assert!(!s.panel_cache.contains_key(detail) && !s.panel_cache.contains_key(feed));
        assert!(s.connector_widgets.reading.contains(feed));
        answer(
            s,
            feed.into(),
            Ok(json!({"projects":[{"repo":"co/current","pulls":[]}]})),
        );
        assert_eq!(s.panel_cache[feed]["projects"][0]["repo"], "co/current");
        assert_eq!(
            s.panel_cache["/project-updates?repos=private"]["personal"],
            true
        );
        assert!(pull::open(
            s,
            "team-github-shared",
            &json!({"repo":"co/current","number":1})
        ));
        s.panel = Some(super::context_menu::PANEL.into());
        s.menu_over = Some(pull::CARD.into());
        s.context_menu = Some(super::context_menu::Target::Card {
            selected: Some("old private notes".into()),
            link: None,
        });
        s.connector_widgets.reading.insert(feed.into());
        answer(
            s,
            feed.into(),
            Ok(json!({
                "projects":[{"repo":"co/current","status":"unauthorized","updates":[]}]
            })),
        );
        assert_ne!(s.panel.as_deref(), Some(pull::CARD));
        assert!(
            !s.panel_cache
                .contains_key("/team/project-updates/pull?repo=co%2Fcurrent&number=1")
        );
        assert!(s.context_menu.is_none() && s.menu_over.is_none());
        s.connector_widgets.reading.insert(feed.into());
        answer(s, feed.into(), Err("已撤权".into()));
        assert_eq!(s.panel_cache[feed]["error"], "已撤权");
    });
}

#[test]
fn team_calendar_and_notion_reads_and_notion_writes_use_team_routes() {
    use crate::view::{
        connector_widget::{answer, notion},
        island_dock,
    };

    let mut s = state();
    s.islands = vec![
        json!({"id":"tcal","kind":"team-calendar","name":"日历"}),
        json!({"id":"tno","kind":"team-notion","name":"Notion"}),
    ];
    let mut rt = runtime(s, (1180.0, 800.0));
    let list = "/team/connector-widgets/notion?q=";
    let read = "/team/connector-widgets/notion/page?id=https%3A%2F%2Fwww.notion.so%2Fpage";
    let write = "/team/connector-widgets/notion/page";
    let delete = "/team/connector-widgets/notion/page/delete";
    let url = "https://www.notion.so/page";
    rt.update(|s, _| {
        island_dock::fixture_show(s, "tcal");
        island_dock::fixture_show(s, "tno");
        assert!(notion::open(s, "tno", url));
        assert!(s.connector_widgets.reading.contains(read));
        answer(
            s,
            read.into(),
            Ok(json!({"title":"周报","url":url,"editable":true,"content":"正文"})),
        );
    });
    let paths = reads(&rt);
    assert!(
        paths
            .iter()
            .any(|path| path == "/team/connector-widgets/calendar")
    );
    assert!(paths.iter().any(|path| path == list));
    assert!(
        paths
            .iter()
            .all(|path| !path.starts_with("/connector-widgets/"))
    );

    rt.frame(0.0);
    rt.clicks(&["notion-edit", "notion-save"]);
    assert!(matches!(last_act(&rt),
        Some(Action::ConnectorWrite(path, body)) if path == write && body["id"] == url));
    rt.upd(|s| {
        answer(s, write.into(), Ok(json!({})));
        answer(
            s,
            read.into(),
            Ok(json!({"title":"周报","url":url,"editable":true,"content":"正文"})),
        );
    });
    rt.clicks(&["notion-delete-open", "notion-delete-confirm"]);
    assert!(matches!(last_act(&rt),
        Some(Action::ConnectorWrite(path, body)) if path == delete && body["id"] == url));
    rt.upd(|s| {
        answer(s, delete.into(), Ok(json!({})));
        assert!(s.panel.is_none(), "a team delete closes the deleted page");
        notion::create(s, "team-notion");
        s.connector_widgets.notion.title = Some(TextEdit::new("团队周报"));
    });
    rt.tap_key("notion-save");
    assert!(matches!(last_act(&rt),
        Some(Action::ConnectorWrite(path, body)) if path == write && body["title"] == "团队周报"));
}

#[test]
fn the_github_widget_carries_project_updates_and_keeps_four_authorized_repositories() {
    let ordinary = runtime(state(), (1180.0, 800.0));
    assert!(ordinary.no("project-updates-entry"));
    let mut s = state();
    s.developer = true;
    s.boot = json!({"connectors":[{"id":"github","status":"connected"}]});
    s.repositories.chosen = vec!["org/unauthorized".into()];
    s.backend_session = Some(7);
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.no("project-updates-entry"), "the sidebar key is gone");
    rt.tap_key("island-add");
    assert!(rt.no("island-add-notion"), "Notion is not connected");
    rt.tap_key("island-add-github");
    assert!(matches!(last_act(&rt),
        Some(Action::CreateConnectorIsland(kind)) if kind == "github"));
    rt.upd(|s| {
        let added = crate::controller::UiApply::connector_added(7, "github".into());
        assert!(added.run(s, &mut rune::Tx::default()));
    });
    assert!(rt.no("island-pane-gh"), "the reply waits for the list");
    rt.upd(|s| {
        s.islands = vec![json!({"id":"gh","kind":"github","name":"GitHub"})];
        super::island_dock::sync(s);
    });
    assert!(rt.has("island-pane-gh"), "the new widget opens");
    assert!(
        rt.no("island-edit-gh"),
        "no 让 Bot 修改 on an app's own widget"
    );
    assert!(rt.no("island-refresh-gh"));
    rt.tap_key("island-more-gh");
    assert!(rt.has("island-refresh-gh"));
    rt.tap_key("island-more-gh");
    // The last choice's PRs are asked for alongside the list, not after it; the server checks
    // the grant, and a choice no longer on the list is dropped once it is back.
    assert_eq!(
        reads(&rt),
        [
            "/project-updates/repositories",
            "/project-updates?repos=org%2Funauthorized"
        ]
    );
    let answer = |rt: &mut Runtime<State>, p: &str, v| {
        rt.upd(|s| super::connector_widget::answer(s, p.into(), v));
    };
    answer(
        &mut rt,
        "/project-updates/repositories",
        Ok(json!([
            {"name":"org/a"},{"name":"org/b"},{"name":"org/c"},{"name":"org/d"},
            {"name":"org/e"},{"name":"org/f"},{"name":"org/g"},{"name":"org/h"},
            {"name":"org/i"},
            {"name":"org/../invalid"}
        ])),
    );
    rt.clicks(&["island-more-gh", "island-repositories-gh"]);
    assert!(rt.no("repository-org/../invalid"));
    for key in ["a", "b", "c", "d", "e", "f", "g", "h", "i"] {
        rt.tap_key(&format!("repository-org/{key}"));
    }
    rt.update(|s, _| s.panel = None);
    assert_eq!(
        rt.state.repositories.chosen,
        [
            "org/a", "org/b", "org/c", "org/d", "org/e", "org/f", "org/g", "org/h"
        ]
    );
    let path = "/project-updates?repos=org%2Fa%2Corg%2Fb%2Corg%2Fc%2Corg%2Fd%2Corg%2Fe%2Corg%2Ff%2Corg%2Fg%2Corg%2Fh";
    assert!(rt.read(path));
    answer(
        &mut rt,
        path,
        Ok(json!({"projects":[
            {"repo":"org/a","status":"ok","private":true,"more":true,
             "updates":[{"number":17,"subject":"合成更新","labels":[
                {"label":"开放中"},{"label":"检查失败"},{"label":"审阅未报告"},{"label":"分支落后"}]}]},
            {"repo":"org/b","status":"unavailable"},
            {"repo":"org/c","status":"ok","private":false,"more":true,
             "updates":[{"number":18,"subject":"公开更新"}]},
            {"repo":"org/d","status":"ok","more":true,
             "updates":[{"number":19,"subject":"旧版更新"}]},
            {"repo":"org/e","status":"ok","updates":[]},
            {"repo":"org/f","status":"ok","updates":[]},
            {"repo":"org/g","status":"ok","updates":[]},
            {"repo":"org/h","status":"ok","updates":[]},
            {"repo":"org/unauthorized","status":"ok"}
        ]})),
    );
    // A row says the one most pressing thing about its PR; the rest is in the PR's card.
    assert_shows(&rt, &["合成更新", "#17", "检查失败"]);
    assert_hides(&rt, &["分支落后", "审阅未报告", "org/unauthorized"]);
    let cards = super::connector_widget::cards(&rt.state, "github");
    let parts = |kind: &'static str| {
        cards
            .iter()
            .flat_map(|card| card["c"].as_array().unwrap())
            .filter(move |part| part["t"] == kind)
    };
    let links: Vec<_> = parts("rows")
        .flat_map(|part| part["c"].as_array().unwrap())
        .map(|row| row["p"]["open"].as_str().unwrap())
        .collect();
    assert_eq!(
        links,
        [
            "https://github.com/login?return_to=%2Forg%2Fa%2Fpull%2F17",
            "https://github.com/org/c/pull/18",
            "https://github.com/org/d/pull/19",
        ]
    );
    // No link to the rest of a repository's PRs: a PR's row opens its card.
    assert_eq!(parts("link").count(), 0);
    rt.tap_key("widget-row-r.0.0.0");
    assert_eq!(rt.panel(), Some(super::connector_widget::pull::CARD));
    rt.update(|s, _| super::connector_widget::pull::close(s));
    // A reply nobody is waiting for, such as one from before the backend changed, is dropped.
    answer(&mut rt, path, Err("迟到的回复".into()));
    assert!(rt.shows("合成更新"));
    // A failed read stays as a notice until the owner refreshes; then it is read again.
    rt.clear();
    rt.clicks(&["island-more-gh", "island-refresh-gh"]);
    assert_eq!(reads(&rt), ["/project-updates/repositories", path]);
    assert!(
        rt.shows("合成更新"),
        "keep the current rows while refreshing"
    );
    rt.clicks(&["island-more-gh", "island-refresh-gh"]);
    assert_eq!(reads(&rt), ["/project-updates/repositories", path]);
    rt.upd(|s| {
        s.actions.clear();
        super::connector_widget::answer(
            s,
            "/project-updates/repositories".into(),
            Err("合成失败".into()),
        );
        super::connector_widget::read(s);
    });
    assert!(reads(&rt).is_empty(), "a failure is not retried on its own");
    assert!(rt.has_text("合成失败"));
    rt.clicks(&["island-more-gh", "island-refresh-gh"]);
    // The PRs asked for with the first refresh are still on their way.
    assert_eq!(reads(&rt), ["/project-updates/repositories"]);
    // With developer mode off the widget and its bookmark are hidden, and come back with it.
    rt.upd(|s| s.developer = false);
    rt.hidden(&["island-pane-gh", "island-bookmark-gh"]);
    rt.upd(|s| s.developer = true);
    assert!(rt.has("island-pane-gh"));
}

type Leave = (&'static str, fn(&mut Runtime<State>));
/// Every way a card with half-typed words can go away.
const LEAVE: [Leave; 5] = [
    ("Escape", |rt| key_press(rt, Key::Escape)),
    ("a click beside the card", |rt| tap(rt, 4.0, 430.0)),
    ("another Bot", |rt| rt.upd(|s| sidebar::open_row(s, "beta"))),
    ("the Market", |rt| {
        rt.upd(|s| super::stage::open(s, super::stage::MARKET));
        rt.upd(super::stage::close);
    }),
    ("the same entry", |_| {}),
];

#[test]
fn a_review_half_written_is_there_when_its_pull_request_opens_again() {
    use crate::view::connector_widget::{answer, pull};
    let read = "/project-updates/pull?repo=genmuon%2Fgenmubot&number=29";
    let mut rt = open_rt((1280.0, 1400.0), |s| {
        fixtures::pull_card(s);
        s.bots.push(json!({"id":"beta","name":"翻译"}));
    });
    settle_rt(&mut rt);
    let detail = rt.state.panel_cache[read].clone();
    let open = |rt: &mut Runtime<State>, number: u64| {
        let pull = json!({"repo":"genmuon/genmubot","number":number,"private":true});
        rt.upd(|s| assert!(pull::open(s, "fixture-github", &pull)));
        rt.upd(|s| answer(s, read.into(), Ok(detail.clone())));
        settle_rt(rt);
    };
    let words = |rt: &Runtime<State>| {
        rt.state
            .edits
            .get("pull-review-body")
            .map(|edit| edit.text.clone())
            .filter(|words| !words.is_empty())
    };
    rt.tap_key("pull-review-input");
    commit_ime(&mut rt, "先补测试");
    for (how, leave) in LEAVE {
        leave(&mut rt);
        open(&mut rt, 29);
        assert_eq!(words(&rt).as_deref(), Some("先补测试"), "{how}");
        // Another pull request has a review of its own.
        open(&mut rt, 28);
        assert_eq!(words(&rt), None, "{how}");
        open(&mut rt, 29);
        assert_eq!(words(&rt).as_deref(), Some("先补测试"), "{how}");
    }
    // Put away while it is on its way: a refusal leaves the words, and what was taken is gone.
    let comment = "/project-updates/pull/comment";
    for (reply, left) in [
        (Err("没有权限".to_owned()), Some("先补测试")),
        (Ok(json!({"ok": true})), None),
    ] {
        rt.tap_key("pull-action-comment");
        assert!(matches!(last_act(&rt), Some(Action::ConnectorWrite(path, _)) if path == comment));
        open(&mut rt, 28);
        rt.upd(|s| answer(s, comment.into(), reply));
        assert_eq!(words(&rt), None);
        open(&mut rt, 29);
        assert_eq!(words(&rt).as_deref(), left);
        assert_eq!(rt.shows("没有权限"), left.is_some());
    }
}

#[test]
fn a_notion_page_half_written_is_there_when_it_opens_again() {
    use crate::view::connector_widget::{answer, notion};
    let url = "https://www.notion.so/page";
    let read = "/connector-widgets/notion/page?id=https%3A%2F%2Fwww.notion.so%2Fpage";
    let save = "/connector-widgets/notion/page";
    let mut rt = open_rt((1280.0, 860.0), |s| {
        fixtures::notion_page(s);
        s.bots.push(json!({"id":"beta","name":"翻译"}));
    });
    settle_rt(&mut rt);
    let page = rt.state.panel_cache[read].clone();
    let open = |rt: &mut Runtime<State>, page: &Value| {
        rt.upd(|s| assert!(notion::open(s, "fixture-notion", url)));
        rt.upd(|s| answer(s, read.into(), Ok(page.clone())));
        settle_rt(rt);
    };
    let words = |rt: &Runtime<State>| {
        let card = &rt.state.connector_widgets.notion;
        let blocks = card.editing.as_ref()?;
        let text = blocks.iter().map(|block| block.edit.text.as_str());
        Some(text.collect::<Vec<_>>().join("\n"))
    };
    // A page only opened for editing is read again: nothing was typed in it.
    rt.tap_key("notion-edit");
    key_press(&mut rt, Key::Escape);
    open(&mut rt, &page);
    assert_eq!(words(&rt), None);

    rt.tap_key("notion-edit");
    rt.tap_key("notion-block-0");
    commit_ime(&mut rt, "加一句");
    let typed = words(&rt);
    assert!(typed.as_ref().is_some_and(|text| text.contains("加一句")));
    for (how, leave) in LEAVE {
        leave(&mut rt);
        rt.upd(|s| {
            assert!(notion::open(
                s,
                "fixture-notion",
                "https://www.notion.so/other"
            ))
        });
        assert_eq!(words(&rt), None, "{how}");
        open(&mut rt, &page);
        assert_eq!(words(&rt), typed, "{how}");
        assert!(rt.no("notion-changed-since"), "{how}");
    }
    // Saving replaces the whole page, so words that came to it since are not lost unseen.
    let mut newer = page.clone();
    newer["content"] = json!("另一台电脑写的");
    open(&mut rt, &newer);
    assert_eq!(words(&rt), typed);
    assert!(rt.has("notion-changed-since"));
    rt.tap_key("notion-cancel");
    assert!(rt.no("notion-changed-since"));
    key_press(&mut rt, Key::Escape);
    open(&mut rt, &newer);
    assert_eq!(words(&rt), None, "Cancel lets them go");

    // A new page, begun and left.
    let create = |rt: &mut Runtime<State>| {
        rt.upd(|s| notion::create(s, "notion"));
        settle_rt(rt);
    };
    let title = |rt: &Runtime<State>| {
        let title = &rt.state.connector_widgets.notion.title;
        title.as_ref().map(|title| title.text.clone())
    };
    create(&mut rt);
    rt.tap_key("notion-title");
    commit_ime(&mut rt, "计划");
    for (how, leave) in LEAVE {
        leave(&mut rt);
        create(&mut rt);
        assert_eq!(title(&rt).as_deref(), Some("计划"), "{how}");
    }
    // Another one begun while it is on its way: a refusal leaves it, and a saved one is gone.
    for (reply, left) in [
        (Err("没有权限".to_owned()), "计划"),
        (Ok(json!({"url": "https://www.notion.so/new"})), ""),
    ] {
        rt.tap_key("notion-save");
        create(&mut rt);
        assert_eq!(title(&rt).as_deref(), Some(""));
        rt.upd(|s| answer(s, save.into(), reply));
        create(&mut rt);
        assert_eq!(title(&rt).as_deref(), Some(left));
        assert_eq!(rt.shows("没有权限"), !left.is_empty());
    }
    rt.tap_key("notion-title");
    commit_ime(&mut rt, "不要了");
    rt.tap_key("notion-cancel");
    create(&mut rt);
    assert_eq!(title(&rt).as_deref(), Some(""), "Cancel lets it go");
}

#[test]
fn a_new_event_half_written_is_there_when_the_form_opens_again() {
    use crate::view::connector_widget::{answer, calendar};
    let events = "/connector-widgets/calendar/events";
    let mut rt = open_rt((1280.0, 860.0), |s| {
        fixtures::calendar_widget(s);
        s.bots.push(json!({"id":"beta","name":"翻译"}));
    });
    let create = |rt: &mut Runtime<State>| {
        rt.upd(|s| calendar::create(s, "calendar"));
        settle_rt(rt);
    };
    create(&mut rt);
    rt.tap_key("calendar-create-title");
    commit_ime(&mut rt, "和小林对稿");
    for (how, leave) in LEAVE {
        leave(&mut rt);
        // An event opened to be read in between.
        rt.upd(|s| calendar::open(s, "calendar", &json!({"title":"站会"})));
        settle_rt(&mut rt);
        assert!(!rt.shows("和小林对稿"), "{how}");
        create(&mut rt);
        assert!(rt.shows("和小林对稿"), "{how}");
    }
    for (reply, left) in [
        (Err("没有权限".to_owned()), true),
        (Ok(json!({"error": "没有权限"})), true),
        (Ok(json!({"id": "new"})), false),
    ] {
        rt.tap_key("calendar-create-submit");
        assert!(matches!(last_act(&rt), Some(Action::ConnectorWrite(path, _)) if path == events));
        create(&mut rt);
        assert!(!rt.shows("和小林对稿"), "one on its way is not begun twice");
        rt.upd(|s| answer(s, events.into(), reply));
        create(&mut rt);
        assert_eq!(rt.shows("和小林对稿"), left);
        assert_eq!(rt.shows("没有权限"), left);
    }
    rt.tap_key("calendar-create-title");
    commit_ime(&mut rt, "不要了");
    rt.tap_key("calendar-create-cancel");
    create(&mut rt);
    assert!(!rt.shows("不要了"), "Cancel lets it go");
}

#[test]
fn a_field_takes_every_word_while_something_else_is_saved_or_the_connection_is_lost() {
    use crate::view::connector_widget as connector;
    type Scene = (&'static str, fn(&mut State), fn(&State) -> String);
    fn edit(s: &State, key: &str) -> String {
        s.edits
            .get(key)
            .map_or_else(String::new, |edit| edit.text.clone())
    }
    let scenes: [Scene; 8] = [
        ("field-new-bot-name", fixtures::new_bot, |s| {
            edit(s, "new-bot-name")
        }),
        ("field-new-bot-purpose", fixtures::new_bot, |s| {
            edit(s, "new-bot-purpose")
        }),
        (
            "notion-title",
            |s| {
                fixtures::notion_widget(s);
                connector::notion::create(s, "notion");
            },
            |s| {
                let title = s.connector_widgets.notion.title.as_ref();
                title.map_or_else(String::new, |title| title.text.clone())
            },
        ),
        ("pull-review-input", fixtures::pull_card, |s| {
            edit(s, "pull-review-body")
        }),
        ("mail-draft-to-fixture-mail", fixtures::mail_compose, |s| {
            s.mail.drafts["fixture-mail"].to.text.clone()
        }),
        (
            "mail-draft-subject-fixture-mail",
            fixtures::mail_compose,
            |s| s.mail.drafts["fixture-mail"].subject.text.clone(),
        ),
        (
            "mail-draft-text-fixture-mail",
            fixtures::mail_compose,
            |s| s.mail.drafts["fixture-mail"].text.text.clone(),
        ),
        ("mail-search", fixtures::mail_inbox, |s| {
            s.mail.boxes["fixture-mail"].search.text.clone()
        }),
    ];
    for (field, scene, words) in scenes {
        for (what, change) in [
            (
                "a change being saved",
                (|s| s.busy = true) as fn(&mut State),
            ),
            ("no connection", |s| s.ready = false),
            ("the mailbox reading itself again", |s| {
                s.mail.in_flight = Some(crate::mail_operations::InFlight::new(
                    1,
                    Some("fixture-mail".into()),
                    None,
                ));
                s.mail.busy = true;
            }),
        ] {
            let mut rt = open_rt((1280.0, 860.0), scene);
            settle_rt(&mut rt);
            rt.tap_key(field);
            commit_ime(&mut rt, "一");
            let panel = rt.state.panel.clone();
            rt.upd(change);
            key_press(&mut rt, Key::Text(" ".into()));
            commit_ime(&mut rt, "二");
            let words = words(&rt.state);
            assert!(
                words.contains("一") && words.contains("二"),
                "{field}, {what}: {words}"
            );
            assert_eq!(rt.state.panel, panel, "{field}, {what}");
        }
    }
}

/// A reply someone stopped ends on one line: its word, Continue beside it at a chip's height,
/// and what the reply changed. Words it had written stay above that line.
#[test]
fn a_stopped_reply_keeps_its_word_and_its_keys_on_one_line() {
    for size in [(1180.0, 800.0), (420.0, 800.0)] {
        let mut s = state();
        crate::fixtures::chat_gallery_page(&mut s, Some("13"));
        let rt = runtime(s, size);
        let middle = |key: &str| {
            let at = rect(&rt, key);
            at[1] + at[3] / 2.0
        };
        let (word, resume) = (rect(&rt, "stopped-word"), rect(&rt, "retry-s1"));
        assert!(resume[0] >= word[0] + word[2], "{size:?}");
        assert!((middle("stopped-word") - middle("retry-s1")).abs() < 1.0);
        let chip = rect(&rt, "bubble-changes-s2-open");
        assert_eq!(rect(&rt, "retry-s2")[3], chip[3], "{size:?}");
        assert!((middle("retry-s2") - middle("bubble-changes-s2-open")).abs() < 1.0);
        assert!(chip[0] > rect(&rt, "retry-s2")[0], "{size:?}");
        assert!(rt.shows("4.5") && rect(&rt, "retry-s3")[1] > 0.0);
    }
}

/// The keys inside a reply bubble are the compact size: a capsule's height, not a panel key's.
#[test]
fn the_keys_inside_a_reply_bubble_are_compact() {
    let mut s = state();
    crate::fixtures::chat_gallery_page(&mut s, Some("2"));
    let rt = runtime(s, (1180.0, 800.0));
    for key in ["retry-t5", "ask-cat-error-t5"] {
        assert_eq!(rect(&rt, key)[3], 24.0, "{key}");
    }
    // In the recycle bin Restore is a glyph, matching the overflow menu key beside it.
    let mut s = state();
    crate::fixtures::space(&mut s, "trash");
    let mut rt = runtime(s, (1180.0, 800.0));
    let (restore, more) = (
        rect(&rt, "space-restore-a1"),
        rect(&rt, "space-trash-more-a1"),
    );
    assert_eq!((restore[2], restore[3]), (more[2], more[3]));
    rt.tap_key("space-trash-more-a1");
    assert!(rt.has("space-purge-a1"));
}
