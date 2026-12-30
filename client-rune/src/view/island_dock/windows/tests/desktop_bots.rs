//! Run the shared windows through the same input dispatch as detached widgets.
use super::*;
use crate::model::{Action, SendOrigin};
use rune::Runtime;

fn screens() -> Vec<rune::Display> {
    vec![rune::Display {
        id: None,
        name: None,
        primary: true,
        position: (0, 0),
        size: (1920, 1080),
        scale: 1.25,
    }]
}
fn sync(rt: &mut Runtime<State>) {
    rt.update(|s, tx| {
        companions::poll_on(s, tx, screens);
    });
    rt.frame(0.0);
}

fn setup() -> Runtime<State> {
    let mut rt = runtime();
    rt.state.bots_loaded = true;
    rt.state.boot = json!({"_desktop_bots":true});
    rt.state.bots = vec![
        json!({"id":"art","name":"Studio","team":{"private":true}}),
        json!({"id":"home","name":"Home","main":true}),
        json!({"id":"room","provider":"room","members":["home","art"]}),
        json!({"id":"unavailable","hidden":true}),
    ];
    rt.state.selected = Some("home".into());
    sync(&mut rt);
    rt
}

fn first(rt: &Runtime<State>) -> String {
    rt.shared_window_keys()[0].to_string()
}

fn popup(rt: &Runtime<State>, face: &str) -> String {
    rt.shared_window_keys()
        .into_iter()
        .find(|k| *k != face)
        .unwrap()
        .to_owned()
}

#[test]
fn defaults_to_main_and_keeps_the_choice_after_hiding() {
    let mut rt = setup();
    assert_eq!(rt.shared_window_keys().len(), 1);
    let face = first(&rt);
    let saved = |rt: &Runtime<State>| {
        serde_json::to_value(&rt.state.island_dock.companions.settings).unwrap()
    };
    assert!(saved(&rt)["places"]["home"].is_object());
    for id in ["room", "unavailable", "art"] {
        companions::toggle(&mut rt.state, id);
    }
    sync(&mut rt);
    assert_eq!(rt.shared_window_keys().len(), 2);
    let places = saved(&rt);
    let frame = |id: &str| {
        places["places"][id]["frame"]["position"][1]
            .as_i64()
            .unwrap()
    };
    assert!(frame("art").abs_diff(frame("home")) >= 100);
    rt.state.island_dock.companions.set_enabled(false);
    sync(&mut rt);
    assert!(rt.shared_window_keys().is_empty());
    rt.state.island_dock.companions.set_enabled(true);
    sync(&mut rt);
    assert_eq!(saved(&rt), places);
    assert!(!rt.shared_window_keys().contains(&face.as_str()));
    rt.state.bots.remove(0);
    sync(&mut rt);
    assert_eq!(rt.shared_window_keys().len(), 1);
    rt.state.ready = false;
    sync(&mut rt);
    assert!(rt.shared_window_keys().is_empty());
}

#[test]
fn a_carried_bot_follows_before_release_and_disposes_only_the_preview() {
    let mut rt = setup();
    rt.set_window_pixels(Some((680, 120)));
    rt.state.bots.push(json!({"id":"guest","name":"Guest"}));
    rt.frame(0.0);
    rt.settle_all();
    let saved = |rt: &Runtime<State>| {
        serde_json::to_value(&rt.state.island_dock.companions.settings).unwrap()
    };
    let before = saved(&rt);
    let original = first(&rt);
    for cancel in [true, false] {
        let (x, y) = rt.find("bot-guest").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_move(x - 2.0, y);
        rt.frame(0.0);
        assert_eq!(rt.shared_window_keys(), [original.as_str()]);
        rt.pointer_move(x - 15.0, y);
        rt.frame(0.0);
        let preview = popup(&rt, &original);
        for at in [-8.0, 7.0, -144.0] {
            rt.pointer_move(at, y);
            rt.frame(0.0);
            assert_eq!(rt.shared_window_keys().len(), 2);
            assert_eq!(popup(&rt, &original), preview);
            assert_eq!(saved(&rt), before);
        }
        rt.with_window(&preview, |w| {
            w.frame(0.0);
            assert!(w.find("desktop-drag").is_some());
            assert!(w.find("desktop-face").is_none());
        })
        .unwrap();
        if cancel {
            rt.cancel_pointer();
        } else {
            rt.pointer_move(x, y);
            rt.pointer_up(x, y);
        }
        rt.frame(0.0);
        assert!(rt.state.bot_carried.is_none());
        assert_eq!(rt.shared_window_keys(), [original.as_str()]);
        assert_eq!(saved(&rt), before);
        assert_eq!(rt.state.selected.as_deref(), Some("home"));
    }
}

#[test]
fn dropped_links_text_and_files_go_to_the_face_without_hijacking_the_workbench_composer() {
    let mut rt = setup();
    let face = first(&rt);
    rt.state.selected = Some("art".into());
    rt.state.composer = rune::TextEdit::new("other");
    rt.with_window(&face, |w| {
        w.frame(0.0);
        w.drop_text("https://example.org/a", Some((40.0, 40.0)));
        w.frame(0.0);
    })
    .unwrap();
    sync(&mut rt);
    assert_eq!(rt.state.selected.as_deref(), Some("art"));
    assert_eq!(rt.state.composer.text, "other");
    assert_eq!(
        rt.state.drafts.get("home").map(String::as_str),
        Some("https://example.org/a")
    );
    let panel = popup(&rt, &face);
    rt.with_window(&panel, |w| {
        w.frame(0.0);
        assert!(w.find("desktop-input").is_some());
        // On the well padding, not in the middle of the editable URL.
        let [x, y, _, h] = w.presented("desktop-composer").unwrap().0;
        w.drop_text("notes", Some((x + 3., y + h * 0.5)));
        w.frame(0.0);
    })
    .unwrap();
    assert_eq!(rt.state.selected.as_deref(), Some("art"));
    assert_eq!(rt.state.composer.text, "other");
    assert_eq!(
        rt.state.drafts.get("home").map(String::as_str),
        Some("https://example.org/a\nnotes")
    );
    rt.with_window(&face, |w| {
        w.frame(0.0);
        let at = w.find("desktop-face").unwrap();
        let path = std::env::temp_dir().join("preview.png");
        w.drag_files(vec![path.clone()], Some(at));
        w.frame(0.0);
        assert_eq!(w.drop_hovered().as_deref(), Some("desktop-face"));
        w.drop_files(vec![path], Some(at));
        w.frame(0.0);
    })
    .unwrap();
    sync(&mut rt);
    assert_eq!(
        rt.state.pending_uploads_for("home").len(),
        1,
        "{:?}",
        rt.state.error
    );
    assert!(rt.state.pending_uploads().is_empty());
    assert!(
        rt.state
            .actions
            .iter()
            .any(|a| matches!(a, Action::UploadFiles { scope, files }
                if scope.bot == "home" && files.len() == 1))
    );
    assert!(
        !rt.state
            .actions
            .iter()
            .any(|a| matches!(a, Action::Send { .. }))
    );
    // Switching Bots in the main window does not dismiss the open Desktop Bot quick chat.
    rt.state.select_bot("art".into());
    sync(&mut rt);
    assert_eq!(rt.state.composer.text, "other");
    assert_eq!(rt.shared_window_keys().len(), 2);
}

fn right_click(rt: &mut Runtime<State>, face: &str) -> String {
    rt.with_window(face, |w| {
        w.frame(0.0);
        w.secondary_down(40.0, 40.0);
        w.secondary_up(40.0, 40.0);
        w.frame(0.0);
    })
    .unwrap();
    sync(rt);
    popup(rt, face)
}

fn choose_action(rt: &mut Runtime<State>, face: &str, key: &str) {
    let menu = right_click(rt, face);
    rt.with_window(&menu, |w| press(w, key)).unwrap();
    sync(rt);
}

#[test]
fn desktop_menu_respects_contrast_and_reduced_transparency() {
    let mut rt = setup();
    let face = first(&rt);
    let menu = right_click(&mut rt, &face);
    rt.with_window(&menu, |w| {
        w.state.glass_mode = "flow".into();
        for (contrast, reduced) in [(false, false), (false, true), (true, false), (false, false)] {
            w.set_system_increased_contrast(contrast);
            w.set_system_reduced_transparency(reduced);
            w.frame(0.03);
            let opaque = contrast || reduced;
            assert_eq!(theme::system_opaque(&w.state), opaque);
            let veil = w
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("widget-compact-veil"));
            assert_eq!(veil.is_some(), cfg!(target_os = "macos") && !opaque);
            // During the reveal only the contents may fade.
            if let Some(surface) = veil {
                assert_eq!(surface.opacity * surface.layer_opacity, 1.0);
            }
            assert!(w.find("desktop-panel").is_some());
        }
    })
    .unwrap();
}

#[test]
#[ignore = "changes the process language; run localization_tests serially"]
fn localization_tests_desktop_menu_and_picker_keep_their_words_and_header() {
    use genmubot_client_core::i18n::{LANGUAGES, set_language};
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            set_language("zh");
        }
    }
    let _restore = Restore;
    for &(lang, _) in &LANGUAGES {
        set_language(lang);
        let mut rt = setup();
        let face = first(&rt);
        let mut window = right_click(&mut rt, &face);
        let mut header = None;
        for action in ["desktop-switch", "desktop-back"] {
            rt.with_window(&window, |w| {
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                let items = w.elements();
                assert_eq!(
                    items
                        .iter()
                        .filter(|e| e.role == "menu" && e.label.is_some())
                        .count(),
                    1
                );
                for item in &items {
                    assert!(!item.text_cut, "{lang} {action} {:?}", item.text);
                }
                let close = w.presented("desktop-close").unwrap().0;
                assert_eq!(*header.get_or_insert(close), close, "{lang}");
                press(w, action);
            })
            .unwrap();
            sync(&mut rt);
            window = popup(&rt, &face);
        }
    }
}

#[test]
fn quick_chat_actions_share_the_field_and_leave_the_text_its_own_width() {
    for draft in [
        "",
        "A long line of text to wrap in the small desktop composer. "
            .repeat(8)
            .as_str(),
    ] {
        let mut rt = setup();
        rt.state.bots[1]["name"] = "Studio ".repeat(18).into();
        let face = first(&rt);
        choose_action(&mut rt, &face, "desktop-chat");
        let editor = popup(&rt, &face);
        rt.state.composer = rune::TextEdit::new(draft);
        sync(&mut rt);
        rt.with_window(&editor, |w| {
            if !draft.is_empty() {
                w.set_viewport((356., 184.), 1.25);
                w.frame(0.);
            }
            w.frame(0.);
            w.settle_all();
            w.frame(0.);
            let items = w.elements();
            let item = |key: &str| {
                items
                    .iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap()
            };
            let [x, y, width, height] = item("desktop-composer").rect;
            let [left, _, text_width, _] = item("desktop-input").rect;
            assert!(left > x && text_width > 100.0);
            assert_eq!(height <= 40., draft.is_empty(), "field height {height}");
            let mut end = left + text_width;
            for key in ["desktop-select", "desktop-mic", "desktop-send"] {
                let [bx, by, bw, bh] = item(key).rect;
                assert!(bx >= end && by >= y && by + bh <= y + height, "{key}");
                assert!((by + bh - (y + height - 4.0)).abs() <= 1.0, "{key}");
                end = bx + bw;
            }
            assert!((x + width - end - 4.0).abs() <= 1.0);
            for key in ["desktop-open", "desktop-close"] {
                let button = item(key);
                assert_eq!(button.rect[2..], [28.0, 28.0]);
                assert_ne!(button.fill, rune::Color::TRANSPARENT);
            }
        })
        .unwrap();
    }
}

#[test]
fn an_open_quick_chat_keeps_its_draft_and_repaints_with_the_workbench() {
    let mut rt = setup();
    let face = first(&rt);
    choose_action(&mut rt, &face, "desktop-chat");
    let editor = popup(&rt, &face);
    rt.state.composer = rune::TextEdit::new("draft");
    for (mode, system_dark, dark) in [
        ("light", true, false),
        ("dark", false, true),
        ("system", true, true),
        ("system", false, false),
    ] {
        for (texture, colour) in [("flow", "sakura"), ("solid", "ocean"), ("clay", "#864caa")] {
            rt.state.theme_mode = mode.into();
            rt.state.glass_mode = texture.into();
            rt.state.colour_theme = colour.into();
            sync(&mut rt);
            rt.with_window(&editor, |w| {
                w.set_system_dark(system_dark);
                w.frame(0.0);
                w.settle_all();
                w.frame(0.0);
                let k = theme::with_system_unscaled(&w.state, system_dark);
                assert_eq!(k.dark, dark);
                let paper = theme::sheet(&w.state, &k);
                let (key, expected) = if cfg!(target_os = "macos") && texture == "flow" {
                    let tint = theme::overlay_opacity(w.state.glass_tint / 100.0);
                    ("widget-compact-veil", paper.alpha(tint))
                } else {
                    ("widget-compact", paper)
                };
                let surface = w
                    .elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap();
                assert_eq!(surface.fill, expected);
                assert_eq!(surface.radius, theme::glass_radius(&w.state));
                assert_eq!(w.state.composer.text, "draft");
                assert!(w.find("desktop-input").is_some());
            })
            .unwrap();
        }
    }
}

#[test]
fn hovering_and_clicking_open_quick_chat_without_switching_the_workbench_conversation() {
    let mut rt = setup();
    let face = first(&rt);
    rt.state.selected = Some("art".into());
    rt.state.composer = rune::TextEdit::new("other draft");
    rt.with_window(&face, |w| {
        w.frame(0.0);
        w.pointer_move(40.0, 40.0);
        w.frame(0.18);
    })
    .unwrap();
    sync(&mut rt);
    assert_eq!(rt.shared_window_keys().len(), 1);
    rt.with_window(&face, |w| {
        w.frame(0.45);
    })
    .unwrap();
    sync(&mut rt);
    let hint = popup(&rt, &face);
    assert_eq!(rt.state.selected.as_deref(), Some("art"));
    assert!(rt.state.actions.is_empty());
    rt.with_window(&face, |w| {
        w.pointer_move(-1.0, -1.0);
        w.frame(0.0);
    })
    .unwrap();
    sync(&mut rt);
    rt.with_window(&hint, |w| {
        w.frame(0.0);
        assert!(w.find("desktop-input").is_none());
        assert!(w.find("desktop-hint-open").is_some());
        press(w, "desktop-hint-action");
    })
    .unwrap();
    sync(&mut rt);
    assert_eq!(rt.state.selected.as_deref(), Some("art"));
    assert_eq!(rt.state.composer.text, "other draft");
    let editor = popup(&rt, &face);
    rt.with_window(&editor, |w| {
        w.frame(0.0);
        assert!(w.find("desktop-input").is_some());
        press(w, "desktop-close");
    })
    .unwrap();
    sync(&mut rt);
    // Left-clicking the face directly opens quick chat too, or the pending approval when waiting.
    rt.with_window(&face, |w| press(w, "desktop-face")).unwrap();
    sync(&mut rt);
    let editor = popup(&rt, &face);
    rt.with_window(&editor, |w| {
        w.frame(0.0);
        assert!(w.find("desktop-input").is_some());
    })
    .unwrap();
    assert_eq!(rt.state.selected.as_deref(), Some("art"));
    assert_eq!(rt.state.composer.text, "other draft");
    rt.state.waiting = vec![approval()];
    rt.with_window(&face, |w| press(w, "desktop-face")).unwrap();
    sync(&mut rt);
    assert!(
        rt.state
            .island_dock
            .companions
            .reviewing("pending", "accepted-payload")
    );
}

#[test]
fn quick_chat_sends_from_the_desktop_bot_shows_stop_and_answer_and_rolls_back_on_failure() {
    let mut rt = setup();
    let face = first(&rt);
    rt.state.selected = Some("art".into());
    rt.state.composer = rune::TextEdit::new("keep workbench draft");
    rt.with_window(&face, |w| {
        w.frame(0.0);
        w.drop_text("summarise today", Some((40.0, 40.0)));
        w.frame(0.0);
    })
    .unwrap();
    sync(&mut rt);
    let editor = popup(&rt, &face);
    rt.with_window(&editor, |w| press(w, "desktop-send"))
        .unwrap();
    sync(&mut rt);
    assert_eq!(rt.state.selected.as_deref(), Some("art"));
    assert_eq!(rt.state.composer.text, "keep workbench draft");
    let sent_key = rt
        .state
        .actions
        .iter()
        .find_map(|a| match a {
            Action::Send {
                origin: SendOrigin::Widget,
                bot,
                key,
                sent,
                ..
            } if bot == "home"
                && key.starts_with(companions::REQUEST_PREFIX)
                && sent == "summarise today" =>
            {
                Some(key.clone())
            }
            _ => None,
        })
        .expect("desktop quick chat must send via SendOrigin::Widget");
    rt.state.actions.clear();

    // Simulate a rejection and verify full draft rollback inside the quick chat.
    companions::failed(&mut rt.state, &sent_key, "网络异常");
    sync(&mut rt);
    assert_eq!(
        rt.state.drafts.get("home").map(String::as_str),
        Some("summarise today")
    );
    rt.with_window(&editor, |w| press(w, "desktop-send"))
        .unwrap();
    sync(&mut rt);
    let second_key = rt
        .state
        .actions
        .iter()
        .find_map(|a| match a {
            Action::Send { key, .. } => Some(key.clone()),
            _ => None,
        })
        .unwrap();
    rt.state.actions.clear();

    // Receipt marks the turn active, exposes Stop and reads the complete reply without navigating.
    assert!(companions::accepted(
        &mut rt.state,
        &second_key,
        Some("task-42".into())
    ));
    rt.state
        .thinking
        .push(("task-42".into(), "home".into(), "search:docs".into()));
    sync(&mut rt);
    rt.with_window(&editor, |w| {
        w.frame(0.0);
        assert!(w.find("desktop-working").is_some());
        assert!(w.find("desktop-stop").is_some());
        press(w, "desktop-stop");
    })
    .unwrap();
    assert!(
        rt.state
            .actions
            .iter()
            .any(|a| matches!(a, Action::Stop(t) if t == "task-42"))
    );
    rt.state.actions.clear();
    rt.state.thinking.clear();
    rt.state.bots[1]["working"] = true.into();
    rt.state.bots[1]["unread"] = true.into();
    rt.state.bots[1]["unread_cursor"] = 9.into();
    rt.state.bots[1]["unread_tab"] = "other".into();
    rt.state.bots[1]["unread_preview"] = "另一标签的回复".into();
    sync(&mut rt);
    rt.with_window(&editor, |w| {
        w.frame(0.0);
        assert!(w.find("desktop-working").is_some());
        assert!(w.find("desktop-stop").is_none());
        assert!(w.find("desktop-answer").is_none());
    })
    .unwrap();
    rt.state.bots[1]["unread_tab"] = "".into();
    rt.state.bots[1]["unread_cursor"] = 10.into();
    rt.state.bots[1]["unread_preview"] = "今日已完成三项任务。".into();
    sync(&mut rt);
    let read = rt
        .state
        .actions
        .iter()
        .find_map(|a| match a {
            Action::ReadDesktopReply(read) => Some(read.clone()),
            _ => None,
        })
        .expect("only the delivered tab is read");
    assert_eq!(
        read.path(),
        "/bots/home/chat?before=11&history_only=true&thread="
    );
    assert!(
        read.text(reply_page("other", "task-42", "wrong tab"))
            .is_none()
    );
    assert!(read.text(reply_page("", "task-1", "wrong task")).is_none());
    assert!(read.clone().apply(&mut rt.state, Err(())));
    sync(&mut rt);
    rt.with_window(&editor, |w| {
        // The headless host does not apply the bubble's native resize request.
        w.set_viewport((356., 196.), 1.25);
        w.frame(0.);
        w.settle_all();
        w.frame(0.);
        assert!(w.state.ready);
        press(w, "desktop-read-retry");
    })
    .unwrap();
    assert_eq!(
        rt.state
            .actions
            .iter()
            .filter(|a| matches!(a, Action::ReadDesktopReply(_)))
            .count(),
        2
    );
    assert!(matches!(
        rt.state.actions.last(),
        Some(Action::ReadDesktopReply(_))
    ));
    let reply = read.text(reply_page("", "task-42", "今日已完成三项任务。"));
    assert!(read.apply(&mut rt.state, Ok(reply)));
    sync(&mut rt);
    rt.with_window(&editor, |w| {
        w.frame(0.0);
        assert!(w.find("desktop-answer").is_some());
    })
    .unwrap();
    assert_eq!(rt.state.selected.as_deref(), Some("art"));

    rt.state.bots[1]["unread_cursor"] = 11.into();
    sync(&mut rt);
    assert_eq!(
        rt.state
            .actions
            .iter()
            .filter(|a| matches!(a, Action::ReadDesktopReply(_)))
            .count(),
        2
    );
    // A confirmed successor in the same tab can be stopped, never its predecessor.
    rt.state.selected = Some("home".into());
    rt.state.composer = rune::TextEdit::new("");
    rt.state
        .thinking
        .push(("task-43".into(), "home".into(), "search:docs".into()));
    sync(&mut rt);
    rt.with_window(&editor, |w| press(w, "desktop-stop"))
        .unwrap();
    assert!(
        rt.state
            .actions
            .iter()
            .any(|a| matches!(a, Action::Stop(t) if t == "task-43"))
    );
    assert!(
        !rt.state
            .actions
            .iter()
            .any(|a| matches!(a, Action::Stop(t) if t == "task-42"))
    );
}

fn reply_page(tab: &str, task: &str, text: &str) -> Value {
    json!({
        "team_read": {"tab": tab},
        "entries": [{"id":10, "task_id":task, "event":{"kind":"output",
            "data":{"item":{"type":"agent_message","text":text}}}}]
    })
}

#[test]
fn long_desktop_replies_scroll_in_both_directions_without_moving_the_header_or_input() {
    for elsewhere in [false, true] {
        let mut rt = setup();
        let face = first(&rt);
        if elsewhere {
            rt.state.selected = Some("art".into());
        }
        choose_action(&mut rt, &face, "desktop-chat");
        let editor = popup(&rt, &face);
        rt.with_window(&editor, |w| {
            w.frame(0.);
            w.drop_text("show the list", Some((60., 60.)));
            w.frame(0.);
        })
        .unwrap();
        sync(&mut rt);
        rt.with_window(&editor, |w| press(w, "desktop-send"))
            .unwrap();
        let key = rt
            .state
            .actions
            .iter()
            .find_map(|a| match a {
                Action::Send { key, .. } => Some(key.clone()),
                _ => None,
            })
            .unwrap();
        assert!(companions::accepted(
            &mut rt.state,
            &key,
            Some("answer".into())
        ));
        let long = "这里是完整的回复，支持滚动。\n".repeat(45) + "last line";
        if elsewhere {
            rt.state.bots[1]["unread_tab"] = "".into();
            rt.state.bots[1]["unread_cursor"] = 10.into();
            rt.state.bots[1]["unread_preview"] = long.chars().take(160).collect::<String>().into();
            sync(&mut rt);
            let read = rt
                .state
                .actions
                .iter()
                .find_map(|a| match a {
                    Action::ReadDesktopReply(read) => Some(read.clone()),
                    _ => None,
                })
                .unwrap();
            let reply = read.text(reply_page("", "answer", &long));
            assert!(read.apply(&mut rt.state, Ok(reply)));
        } else {
            rt.state.messages = vec![json!({"task_id":"answer","role":"assistant","text":long})];
        }
        for _ in 0..3 {
            sync(&mut rt);
            rt.with_window(&editor, |w| {
                w.frame(0.);
                w.settle_all();
            })
            .unwrap();
        }
        rt.with_window(&editor, |w| {
            // The headless window host does not apply native resize requests.
            w.set_viewport((356., 384.), 1.25);
            w.frame(0.);
            w.settle_all();
            w.frame(0.);
            let rect = |w: &Runtime<State>, key| w.presented(key).unwrap().0;
            let fixed =
                |w: &Runtime<State>| [rect(w, "desktop-close"), rect(w, "desktop-composer")];
            let frame = fixed(w);
            let [x, y, width, height] = rect(w, "desktop-replies");
            let start = rect(w, "desktop-answer-text");
            assert!(height > 80. && start[3] > 800., "{height} {start:?}");
            assert!(start[1] >= y && start[1] < y + 8.);
            for delta in [-10000., 10000.] {
                w.wheel(x + width / 2., y + height / 2., delta);
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                assert_eq!(frame, fixed(w));
                let body = rect(w, "desktop-answer-text");
                if delta < 0. {
                    assert!(
                        body[1] + body[3] <= y + height + 1.,
                        "{body:?} {y} {height}"
                    );
                } else {
                    assert!((body[1] - start[1]).abs() <= 1.);
                }
            }
        })
        .unwrap();
        assert_eq!(
            rt.state.selected.as_deref(),
            Some(if elsewhere { "art" } else { "home" })
        );
        assert_eq!(
            rt.state
                .actions
                .iter()
                .filter(|a| matches!(a, Action::ReadDesktopReply(_)))
                .count(),
            usize::from(elsewhere)
        );
    }
}

#[test]
fn quick_chat_late_failure_restores_the_closed_draft_only_in_its_original_session() {
    for stale in [false, true] {
        let mut rt = setup();
        let face = first(&rt);
        rt.state
            .queue_reply(7, crate::composition::ReplyFrom::Bot, "original", None);
        let quote = rt.state.selected_references();
        assert!(quote.reply.is_some());
        let file = json!({"id":"first","name":"first.txt"});
        rt.state
            .draft_attachments
            .insert("home".into(), vec![file.clone()]);
        rt.state
            .draft_repositories
            .insert("home".into(), vec!["org/first".into()]);
        rt.with_window(&face, |w| {
            w.frame(0.0);
            w.drop_text("summarise today", Some((40.0, 40.0)));
            w.frame(0.0);
        })
        .unwrap();
        sync(&mut rt);
        let editor = popup(&rt, &face);
        rt.with_window(&editor, |w| press(w, "desktop-send"))
            .unwrap();
        sync(&mut rt);
        let key = rt
            .state
            .actions
            .iter()
            .find_map(|a| match a {
                Action::Send { key, bot, .. } if bot == "home" => Some(key.clone()),
                _ => None,
            })
            .unwrap();
        assert!(rt.state.selected_references().reply.is_none());
        assert!(rt.state.attachments_for("home").is_empty());
        assert!(rt.state.repositories_for("home").is_empty());
        rt.with_window(&editor, |w| press(w, "desktop-close"))
            .unwrap();
        sync(&mut rt);
        assert!(!rt.shared_window_keys().contains(&editor.as_str()));

        if stale {
            rt.state.backend_session = Some(1);
        }
        rt.state.selected = Some("art".into());
        rt.state.composer = rune::TextEdit::new("unrelated");
        rt.state.drafts.insert("home".into(), "new words".into());
        let next = json!({"id":"next","name":"next.txt"});
        rt.state
            .draft_attachments
            .insert("home".into(), vec![next.clone()]);
        rt.state
            .draft_repositories
            .insert("home".into(), vec!["org/next".into()]);
        crate::view::selection_bar::outcome(&mut rt.state, &key, Err("网络异常".into()));
        companions::failed(&mut rt.state, &key, "duplicate");
        assert_eq!(rt.state.composer.text, "unrelated");
        assert!(rt.state.selected_references().reply.is_none());
        if stale {
            assert_eq!(rt.state.drafts["home"], "new words");
            assert_eq!(rt.state.attachments_for("home"), &[next]);
            assert_eq!(rt.state.repositories_for("home"), &["org/next"]);
            assert!(rt.state.references_for("home", None).reply.is_none());
        } else {
            assert_eq!(rt.state.drafts["home"], "summarise today\n\nnew words");
            assert_eq!(rt.state.attachments_for("home"), &[file, next]);
            assert_eq!(
                rt.state.repositories_for("home"),
                &["org/first", "org/next"]
            );
            assert_eq!(rt.state.references_for("home", None), quote);
        }
    }
}

#[test]
fn idle_unfocused_desktop_bot_sleeps_at_zero_hertz_and_repacks_when_a_monitor_disconnects() {
    let mut rt = setup();
    let dual = || {
        vec![
            rune::Display {
                id: None,
                name: None,
                primary: true,
                position: (0, 0),
                size: (1920, 1080),
                scale: 1.0,
            },
            rune::Display {
                id: None,
                name: None,
                primary: false,
                position: (1920, 0),
                size: (1920, 1080),
                scale: 2.0,
            },
        ]
    };
    rt.update(|s, tx| {
        companions::poll_on(s, tx, dual);
    });
    rt.frame(0.0);
    let face = first(&rt);
    // Unfocused, idle and unhovered: polling the face animation requests no wake frames (0 Hz).
    rt.with_window(&face, |w| {
        w.frame(0.0);
        let mut redrew = true;
        w.update(|s, tx| {
            redrew = companions::face::tick(s, 1.0, tx);
        });
        assert!(!redrew);
    })
    .unwrap();

    // Place the face on the secondary 2x monitor, then unplug that monitor: poll_on repacks onto primary 1x.
    rt.update(|s, _| {
        companions::place(s, "home", Some((3800.0, 500.0)), &dual());
    });
    let saved = |rt: &Runtime<State>| {
        serde_json::to_value(&rt.state.island_dock.companions.settings).unwrap()
    };
    assert_eq!(saved(&rt)["places"]["home"]["frame"]["scale"], json!(2.0));
    assert!(
        saved(&rt)["places"]["home"]["frame"]["position"][0]
            .as_i64()
            .unwrap()
            >= 1920
    );
    rt.update(|s, tx| {
        companions::poll_on(s, tx, screens);
    });
    let repacked = saved(&rt);
    assert_eq!(repacked["places"]["home"]["frame"]["scale"], json!(1.25));
    assert!(
        repacked["places"]["home"]["frame"]["position"][0]
            .as_i64()
            .unwrap()
            < 1920
    );

    // Dragging onto an exposed workbench area docks (hides) the Desktop Bot, while occluded areas do not.
    let wb = WindowPlacement {
        position: (200, 100),
        content_position: (200, 100),
        content_size: (800, 600),
        scale: 1.0,
        ..Default::default()
    };
    assert!(companions::dock_to_workbench_at(
        (450.0, 300.0),
        Some(wb),
        |_| true
    ));
    assert!(!companions::dock_to_workbench_at(
        (450.0, 300.0),
        Some(wb),
        |_| false
    ));
    assert!(!companions::dock_to_workbench_at(
        (50.0, 300.0),
        Some(wb),
        |_| true
    ));
}

#[test]
fn switcher_keeps_keyboard_focus_visible_and_escape_returns_to_the_menu() {
    let mut rt = setup();
    let face = first(&rt);
    for i in 1..=9 {
        rt.state
            .bots
            .push(json!({"id":format!("extra-{i}"),"name":format!("Bot {i}")}));
    }
    choose_action(&mut rt, &face, "desktop-switch");
    let picker = popup(&rt, &face);
    rt.with_window(&picker, |w| {
        w.window_focus(true);
        w.frame(0.);
        w.settle_all();
        w.update(|_, tx| tx.focus("desktop-switch-art", true));
        for _ in 0..10 {
            w.frame(0.);
            w.key(rune::KeyEvent::from(rune::Key::Down));
        }
        w.settle_all();
        w.frame(0.);
        let last = w
            .elements()
            .into_iter()
            .find(|e| e.focused && e.focus_visible)
            .and_then(|e| e.key);
        assert_eq!(last.as_deref(), Some("desktop-switch-extra-9"));
        let [_, y, _, h] = w.presented("desktop-switch-extra-9").unwrap().0;
        let [_, top, _, height] = w.presented("desktop-panel").unwrap().0;
        assert!(y >= top && y + h <= top + height, "{y} {h} {top} {height}");
        w.key(rune::KeyEvent::from(rune::Key::Escape));
        w.frame(0.);
    })
    .unwrap();
    sync(&mut rt);
    let menu = popup(&rt, &face);
    rt.with_window(&menu, |w| {
        w.frame(0.);
        assert!(w.find("desktop-switch").is_some());
        w.key(rune::KeyEvent::from(rune::Key::Escape));
        w.frame(0.);
    })
    .unwrap();
    sync(&mut rt);
    assert_eq!(rt.shared_window_keys().len(), 1);
    assert_eq!(rt.state.selected.as_deref(), Some("home"));
}

#[test]
fn menu_goes_back_and_reminders_are_muted_for_one_bot_only() {
    let mut rt = setup();
    let face = first(&rt);
    choose_action(&mut rt, &face, "desktop-switch");
    let picker = popup(&rt, &face);
    rt.with_window(&picker, |w| {
        w.frame(0.0);
        assert!(w.find("desktop-switch-art").is_some());
        assert!(w.find("desktop-switch-room").is_none());
        press(w, "desktop-back");
    })
    .unwrap();
    sync(&mut rt);
    let menu = popup(&rt, &face);
    rt.with_window(&menu, |w| {
        w.frame(0.0);
        assert!(w.find("desktop-capture").is_some());
        press(w, "desktop-announce");
        press(w, "desktop-close");
    })
    .unwrap();
    sync(&mut rt);
    let saved = serde_json::to_value(&rt.state.island_dock.companions.settings).unwrap();
    assert_eq!(saved["quiet"], json!(["home"]));
    rt.state.island_dock.companions.restore(&saved);
    rt.state.bots[1]["unread"] = true.into();
    rt.state.bots[1]["unread_cursor"] = 11.into();
    sync(&mut rt);
    assert_eq!(rt.shared_window_keys().len(), 1);
    choose_action(&mut rt, &face, "desktop-announce");
    let menu = popup(&rt, &face);
    rt.with_window(&menu, |w| press(w, "desktop-close"))
        .unwrap();
    sync(&mut rt);
    assert_eq!(rt.shared_window_keys().len(), 1);
    rt.state.bots[1]["unread_cursor"] = 12.into();
    sync(&mut rt);
    assert_eq!(rt.shared_window_keys().len(), 2);
}

#[test]
fn only_fresh_reader_activity_speaks_and_read_elsewhere_dismisses_it() {
    let mut rt = setup();
    rt.state.selected = Some("art".into());
    rt.state.composer = rune::TextEdit::new("unfinished");
    rt.state.island_dock.companions.set_enabled(false);
    rt.state.bots[1]["unread"] = true.into();
    rt.state.bots[1]["unread_cursor"] = 43.into();
    rt.state.island_dock.companions.set_enabled(true);
    sync(&mut rt);
    let face = first(&rt);
    for (cursor, unread) in [(43, true), (44, false), (43, true)] {
        rt.state.bots[1]["unread_cursor"] = cursor.into();
        rt.state.bots[1]["unread"] = unread.into();
        sync(&mut rt);
        assert_eq!(rt.shared_window_keys().len(), 1);
    }
    rt.state.bots[1]["unread_cursor"] = 45.into();
    sync(&mut rt);
    let hint = popup(&rt, &face);
    rt.with_window(&hint, |w| {
        w.frame(0.0);
        assert!(w.find("desktop-hint-close").is_some());
        assert!(w.find("desktop-input").is_none());
    })
    .unwrap();
    assert_eq!(rt.state.selected.as_deref(), Some("art"));
    assert_eq!(rt.state.composer.text, "unfinished");
    assert!(rt.state.actions.is_empty());
    rt.state.bots[1]["unread"] = false.into();
    sync(&mut rt);
    assert_eq!(rt.shared_window_keys().len(), 1);
    rt.state.waiting = vec![approval()];
    rt.state.bots[1]["pending_actions"] = 1.into();
    sync(&mut rt);
    let hint = popup(&rt, &face);
    rt.with_window(&hint, |w| press(w, "desktop-hint-action"))
        .unwrap();
    sync(&mut rt);
    assert!(
        rt.state
            .island_dock
            .companions
            .reviewing("pending", "accepted-payload")
    );
    assert_eq!(rt.state.selected.as_deref(), Some("art"));
    assert!(rt.state.actions.is_empty());
}

#[test]
fn a_new_reply_does_not_replace_the_editor_or_replay_on_close() {
    let mut rt = setup();
    let face = first(&rt);
    choose_action(&mut rt, &face, "desktop-chat");
    let editor = popup(&rt, &face);
    rt.state.composer = rune::TextEdit::new("a draft");
    rt.state.bots[1]["unread"] = true.into();
    rt.state.bots[1]["unread_cursor"] = 20.into();
    rt.state.bots[1]["unread_failed"] = true.into();
    sync(&mut rt);
    assert_eq!(popup(&rt, &face), editor);
    rt.with_window(&editor, |w| press(w, "desktop-close"))
        .unwrap();
    sync(&mut rt);
    assert_eq!(rt.shared_window_keys().len(), 1);
    assert_eq!(rt.state.composer.text, "a draft");
}

#[test]
fn selecting_a_region_never_navigates_or_sends_before_a_successful_capture() {
    let mut rt = setup();
    let face = first(&rt);
    rt.state.selected = Some("art".into());
    rt.state.composer = rune::TextEdit::new("not sent");
    for exit in ["escape", "secondary", "drag", "account"] {
        rt.update(|s, tx| companions::capture::begin(s, "home", tx, &screens()));
        sync(&mut rt);
        let surface = popup(&rt, &face);
        rt.with_window(&surface, |w| {
            w.frame(0.0);
            w.pointer_move(67.0, 87.0);
            w.frame(0.0);
            assert!(w.find("desktop-region-marker").is_some());
            assert!(w.find("desktop-region-target").is_none());
            match exit {
                "escape" => {
                    w.key(rune::KeyEvent::from(rune::Key::Escape));
                }
                "secondary" => {
                    w.secondary_down(67.0, 87.0);
                    w.secondary_up(67.0, 87.0);
                }
                "drag" => {
                    w.pointer_down(67.0, 87.0);
                    w.pointer_move(405.0, 222.0);
                    w.frame(0.0);
                    assert!(w.find("desktop-region-target").is_some());
                    w.pointer_up(405.0, 222.0);
                }
                _ => {
                    w.state.backend_session = Some(23);
                }
            }
            w.frame(0.0);
        })
        .unwrap();
        sync(&mut rt);
        assert_eq!(rt.shared_window_keys().len(), 1, "{exit}");
        assert_eq!(rt.state.selected.as_deref(), Some("art"));
        assert_eq!(rt.state.composer.text, "not sent");
        assert!(rt.state.pending_uploads().is_empty());
        assert!(rt.state.actions.is_empty());
    }
}

#[test]
fn cancelling_a_selection_restores_the_same_editor() {
    let mut rt = setup();
    let face = first(&rt);
    choose_action(&mut rt, &face, "desktop-chat");
    let editor = popup(&rt, &face);
    rt.state.composer = rune::TextEdit::new("keep this");
    rt.update(|s, tx| companions::capture::begin(s, "home", tx, &screens()));
    sync(&mut rt);
    let surface = rt
        .shared_window_keys()
        .into_iter()
        .find(|k| *k != face && *k != editor)
        .unwrap()
        .to_owned();
    rt.with_window(&surface, |w| {
        w.frame(0.0);
        w.key(rune::KeyEvent::from(rune::Key::Escape));
        w.frame(0.0);
    })
    .unwrap();
    sync(&mut rt);
    assert_eq!(popup(&rt, &face), editor);
    assert_eq!(rt.state.composer.text, "keep this");
    assert!(rt.state.actions.is_empty());
}

fn approval() -> Value {
    json!({"id":"pending","home":"home","bot_id":"home","status":"pending",
           "can_decide":true,"payload_hash":"accepted-payload","connector":"github",
           "request":{"connector":"github","method":"POST","path":"/repos/example/site/issues",
               "body":{"title":"Weekly review"}}})
}

#[test]
fn approval_matches_identity_and_payload_without_navigating() {
    for (button, approved) in [("approve-pending", true), ("reject-pending", false)] {
        let mut rt = setup();
        let face = first(&rt);
        rt.state.selected = Some("art".into());
        rt.state.waiting = vec![approval()];
        sync(&mut rt);
        choose_action(&mut rt, &face, "desktop-review");
        sync(&mut rt);
        let panel = popup(&rt, &face);
        rt.with_window(&panel, |w| press(w, button)).unwrap();
        assert_eq!(rt.state.selected.as_deref(), Some("art"));
        assert!(rt.state.actions.iter().any(|a| matches!(a, Action::Approve { bot, id, payload_hash, allow }
            if bot == "home" && id == "pending" && payload_hash == "accepted-payload" && *allow == approved)));
    }
}

#[test]
fn a_stale_approval_closes_on_revocation_expiry_and_replacement() {
    for (field, value) in [
        ("payload_hash", json!("new")),
        ("status", json!("executed")),
        ("can_decide", json!(false)),
        ("expires_at", json!(1)),
        ("home", json!("art")),
    ] {
        let mut rt = setup();
        let face = first(&rt);
        rt.state.waiting = vec![approval()];
        sync(&mut rt);
        choose_action(&mut rt, &face, "desktop-review");
        sync(&mut rt);
        assert_eq!(rt.shared_window_keys().len(), 2);
        rt.state.waiting[0][field] = value;
        sync(&mut rt);
        assert_eq!(rt.shared_window_keys().len(), 1, "{field}");
        assert!(
            !rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::Approve { .. }))
        );
    }
}

#[test]
fn right_click_hides_only_this_bot_and_keeps_its_identity() {
    let mut rt = setup();
    let face = first(&rt);
    let menu = right_click(&mut rt, &face);
    rt.with_window(&menu, |w| press(w, "desktop-hide")).unwrap();
    sync(&mut rt);
    assert!(rt.shared_window_keys().is_empty());
    assert!(!rt.state.island_dock.companions.enabled());
    assert_eq!(rt.state.bots.len(), 4);
    assert!(rt.state.actions.is_empty());
}

#[test]
fn review_takes_priority_over_an_open_draft_and_preserves_it() {
    let mut rt = setup();
    let face = first(&rt);
    choose_action(&mut rt, &face, "desktop-chat");
    sync(&mut rt);
    rt.with_window(&face, |w| {
        for _ in 0..10 {
            w.frame(0.1);
        }
    })
    .unwrap();
    rt.state.composer = rune::TextEdit::new("still writing");
    rt.state.waiting = vec![approval()];
    sync(&mut rt);
    choose_action(&mut rt, &face, "desktop-review");
    sync(&mut rt);
    let panel = popup(&rt, &face);
    rt.with_window(&panel, |w| press(w, "reject-pending"))
        .unwrap();
    assert_eq!(rt.state.composer.text, "still writing");
    assert!(
        !rt.state
            .actions
            .iter()
            .any(|a| matches!(a, Action::Send { .. }))
    );
}

#[test]
fn a_different_account_or_thread_cannot_receive_input_from_an_open_panel() {
    for changed_session in [false, true] {
        let mut rt = setup();
        let face = first(&rt);
        choose_action(&mut rt, &face, "desktop-chat");
        sync(&mut rt);
        let panel = popup(&rt, &face);
        if changed_session {
            rt.state.backend_session = Some(2);
        } else {
            rt.state.thread = Some("second".into());
        }
        sync(&mut rt);
        assert!(!rt.shared_window_keys().contains(&panel.as_str()));
        assert!(
            !rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::Send { .. }))
        );
    }
}

#[test]
fn widget_drop_preserves_the_source_and_the_other_bots_draft() {
    let mut rt = setup();
    let face = first(&rt);
    rt.state.selected = Some("art".into());
    rt.state.composer = rune::TextEdit::new("unfinished");
    let item = || crate::view::chat_drop::Item::Card {
        island: "item".into(),
        name: "Counter".into(),
        quote: "Shared".into(),
        card: crate::view::source_card::summary("widget", "Counter", "Shared"),
    };
    rt.update(|s, tx| companions::drop_item(s, "home", item(), tx));
    sync(&mut rt);
    assert_eq!(rt.state.selected.as_deref(), Some("art"));
    assert_eq!(rt.state.composer.text, "unfinished");
    let home_scope = rt.state.bot_attachment_scope("home").unwrap();
    assert!(item().included_in(&rt.state, &home_scope));
    assert!(!item().included(&rt.state));
    assert!(
        !rt.state
            .actions
            .iter()
            .any(|a| matches!(a, Action::Send { .. }))
    );
    let ask = popup(&rt, &face);
    rt.with_window(&ask, |w| {
        w.frame(0.0);
        assert!(w.find("desktop-input").is_some());
    })
    .unwrap();
}

#[test]
fn a_single_available_bot_needs_no_switch_menu() {
    let mut rt = setup();
    rt.state.bots.remove(0);
    sync(&mut rt);
    let face = first(&rt);
    let menu = right_click(&mut rt, &face);
    rt.with_window(&menu, |w| {
        w.frame(0.0);
        assert!(w.find("desktop-switch").is_none());
        assert!(w.find("desktop-settings").is_some());
        assert!(w.find("desktop-hide").is_some());
    })
    .unwrap();
}

#[test]
fn a_letter_uses_its_original_mailbox_but_the_faces_own_conversation() {
    use crate::mail_operations::{MailAction, MailRef, MailStatus, Mailbox};
    let mut rt = setup();
    rt.state.selected = Some("art".into());
    rt.state.composer = rune::TextEdit::new("art draft");
    rt.state.mail.session = Some(0);
    rt.state.mail.boxes.insert(
        "work".into(),
        Mailbox {
            status: Some(MailStatus {
                address: Some("inbox@example.invalid".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    let scope = rt.state.mail.folder_scope("work", "INBOX").unwrap();
    let letter = MailRef {
        island: "work".into(),
        folder: "INBOX".into(),
        id: "123".into(),
    };
    let item = crate::view::chat_drop::Item::Letter(letter.clone(), scope);
    assert!(item.available(&rt.state));
    rt.update(|s, tx| companions::drop_item(s, "home", item, tx));
    sync(&mut rt);
    assert_eq!(rt.state.selected.as_deref(), Some("art"));
    assert_eq!(rt.state.composer.text, "art draft");
    assert_eq!(rt.state.mail.current, None);
    let Some(MailAction::ToChat { transfer, .. }) = rt.state.mail.actions.pop_front() else {
        panic!("the original letter must use the normal mail transfer");
    };
    assert_eq!(transfer.reference, letter);
    assert_eq!(transfer.account.as_deref(), Some("inbox@example.invalid"));
    assert_eq!(transfer.target.bot, "home");
    assert_eq!(transfer.target.key, "home");
    assert!(
        !rt.state
            .actions
            .iter()
            .any(|a| matches!(a, Action::Send { .. }))
    );
}
