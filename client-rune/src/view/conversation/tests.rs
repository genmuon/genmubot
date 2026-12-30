use super::*;
use serde_json::json;

#[test]
fn scrolling_long_history_reuses_the_window_and_keeps_the_viewport_filled() {
    history_scroll((1280.0, 800.0));
    history_scroll((390.0, 844.0));
}

fn history_scroll(size: (f32, f32)) {
    use rune::{Env, Runtime};

    let mut s = State::default();
    crate::fixtures::long_chat(&mut s);
    let mut rt = Runtime::new(s, crate::fixtures::window, size, Env::default());
    rt.check_live_only(false);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);

    // Leave the bottom padding and the transition to reading history behind.
    let (x, y) = rt.find("chat-scroll").unwrap();
    let height = rt.presented("chat-scroll").unwrap().0[3];
    let step = height / 12.0;
    for _ in 0..12 {
        rt.wheel(x, y, step);
        rt.frame(1.0 / 120.0);
    }
    assert!(rt.state.chat_away);
    assert!(rt.find("chat-bot-avatar").is_some());
    assert!(rt.find("message-bot-avatar").is_none());
    assert!(rt.find("message-head").is_none());
    assert!(rt.find("message-model").is_none());
    assert!(rt.find("message-owner-avatar").is_some());
    let first = rt.state.chat_anchor.as_ref().unwrap().0.clone();
    let before = rt.stats.commits;
    let refills = rt.stats.remounts;
    let bounded = rt.stats.bounded_remounts;
    let frames = 48;
    let check_coverage = |rt: &Runtime<State>| {
        let covered: f32 = rt
            .elements()
            .iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("message-fixture-"))
            })
            .map(|e| e.visible[3])
            .sum();
        assert!(covered >= height - 2.0, "rows cover {covered} of {height}");
    };
    for _ in 0..frames {
        rt.wheel(x, y, step);
        rt.frame(1.0 / 120.0);
        check_coverage(&rt);
    }
    let commits = rt.stats.commits - before;
    let refills = rt.stats.remounts - refills;
    assert!(refills > 0);
    assert_eq!(rt.stats.bounded_remounts - bounded, refills);
    assert!(commits * 3 < frames, "{commits} commits in {frames} frames");
    let (last, _) = rt.state.chat_anchor.as_ref().unwrap();
    assert_ne!(last, &first);
    assert!(rt.find(last).is_some());
    let last = last.clone();
    for _ in 0..24 {
        rt.wheel(x, y, -step);
        rt.frame(1.0 / 120.0);
        let anchor = &rt.state.chat_anchor.as_ref().unwrap().0;
        assert!(rt.find(anchor).is_some());
    }
    assert_ne!(rt.state.chat_anchor.as_ref().unwrap().0, last);
    for jump in [0.5, 1.25, -0.75, 1.5, -1.5, 0.75, -1.25, -0.5] {
        rt.wheel(x, y, jump * height);
        rt.frame(1.0 / 120.0);
        check_coverage(&rt);
    }
}

#[test]
fn dev_context_path_formats_bot_and_optional_thread() {
    assert_eq!(dev_context_path("bot-1", None), "/bots/bot-1/dev-context");
    assert_eq!(
        dev_context_path("bot-1", Some("")),
        "/bots/bot-1/dev-context"
    );
    assert_eq!(
        dev_context_path("bot-1", Some("t-42")),
        "/bots/bot-1/dev-context?thread=t-42"
    );
    assert_eq!(
        dev_context_path("bot/a", Some(":shared")),
        "/bots/bot%2Fa/dev-context?thread=%3Ashared"
    );
    assert!(crate::model::dev_workbench_read(&dev_context_path(
        "bot-1",
        Some("t-42")
    )));
}

#[test]
fn the_context_is_fetched_for_everyone_and_the_repository_chips_are_a_developer_s() {
    let mut s = State {
        ready: true,
        fixture: false,
        bots: vec![
            json!({"id": "b1", "name": "Dev"}),
            json!({"id": "cat", "name": "Cat", "special": "cat"}),
            json!({"id": "room", "name": "Room", "members": ["b1"]}),
        ],
        selected: Some("b1".into()),
        ..State::default()
    };

    // Everyone fetches it (the context key is everyone's): a single ReadPanel and a Null
    // placeholder.
    assert!(sync_dev_context(&mut s));
    let path = dev_context_path("b1", None);
    assert_eq!(s.panel_cache.get(&path), Some(&Value::Null));
    assert!(
        s.actions
            .iter()
            .any(|action| matches!(action, Action::ReadPanel(p) if p == &path))
    );
    // Second call is a no-op while in-flight.
    assert!(!sync_dev_context(&mut s));
    assert!(!dev_capsule_visible(&s, s.bots.first(), false));

    // Once loaded, capsule is visible on wide layout for normal bots only.
    s.panel_cache.insert(
        path,
        json!({
            "repo": "acme/genmubot",
            "branch": "feat/dev-capsule",
            "worktree": true,
            "pull": {"repo": "acme/genmubot", "number": 42, "following": true},
            "node": {"kind": "local", "id": "local", "name": "本机", "online": true}
        }),
    );
    // The repository chips are a developer's only.
    assert!(!dev_capsule_visible(&s, Some(&s.bots[0]), false));
    s.developer = true;
    assert!(dev_capsule_visible(&s, Some(&s.bots[0]), false));
    assert!(!dev_capsule_visible(&s, Some(&s.bots[0]), true));
    assert!(!dev_capsule_visible(&s, Some(&s.bots[1]), false));
    assert!(!dev_capsule_visible(&s, Some(&s.bots[2]), false));
}

#[test]
fn the_virtual_browser_has_a_key_outside_developer_mode_that_opens_its_tab() {
    use rune::{Env, Runtime};

    let bot = json!({"id": "b1", "name": "Helper"});
    let s = State {
        developer: false,
        ready: true,
        fixture: true,
        backend_session: Some(1),
        bots: vec![bot.clone()],
        selected: Some("b1".into()),
        virtual_browser: Some(json!({
            "active": true,
            "surface_id": "virtual:b1",
            "url": "https://www.github.com/login",
            "title": "Sign in",
            "held": true,
            "can_go_back": false,
            "can_go_forward": false,
        })),
        ..State::default()
    };

    let mut rt = Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            let bot = s.bots.first();
            let mut layout = col()
                .w_full()
                .h_full()
                .child(navigation_header(s, &k, "b1", bot, false, 960.0))
                .children(corner_tools(s, &k, 960.0, 960.0));
            if s.chat_side {
                layout = layout.child(super::chat_side::panel(s, &k, 720.0));
            }
            layout
        },
        (960.0, 720.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    assert!(rt.find("chat-side-tab-browser").is_some());
    assert!(rt.find("chat-virtual-browser-pill").is_none());
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t == "github.com"));
    assert!(texts.iter().any(|t| t == &tr("已接管")));

    // Its key opens chat_side on ChatSideTab::Browser without dev-only tabs.
    let (x, y) = rt.find("chat-side-tab-browser").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0);

    assert!(rt.state.chat_side);
    assert_eq!(rt.state.chat_side_tab, crate::model::ChatSideTab::Browser);
    assert!(super::panels::screen::browser_active(&rt.state));
    assert!(rt.find("chat-side-toggle").is_some());
    assert!(rt.find("chat-side-tab-changes").is_none());
    assert!(rt.find("chat-side-tab-terminal").is_none());
    assert!(rt.find("chat-side-browser-body").is_some());
}

#[test]
fn a_wide_chat_reserves_no_title_row_even_with_a_virtual_browser() {
    let bot = json!({"id": "b1", "name": "Helper"});
    let s = State {
        ready: true,
        fixture: true,
        bots: vec![bot],
        selected: Some("b1".into()),
        ..State::default()
    };
    let header_height = |s: State| {
        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                col().w_full().h_full().child(navigation_header(
                    s,
                    &crate::theme::kit(false),
                    "b1",
                    s.bots.first(),
                    false,
                    960.0,
                ))
            },
            (960.0, 720.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        (rt.presented("chat-header").unwrap().0[3], rt.state)
    };
    let (plain, mut s) = header_height(s);
    assert_eq!(plain, 8.0);

    s.virtual_browser = Some(json!({
        "active": true,
        "surface_id": "virtual:b1",
        "url": "https://example.com",
        "title": "Example",
        "held": false,
    }));
    assert_eq!(header_height(s).0, plain);
}

#[test]
fn dev_context_meter_formats_tokens_thresholds_and_dispatches_handoff() {
    assert_eq!(format_context_tokens(950), "950");
    assert_eq!(format_context_tokens(1_200), "1.2k");
    assert_eq!(format_context_tokens(2_000), "2k");
    assert_eq!(format_context_tokens(128_400), "128k");
    assert_eq!(format_context_tokens(200_000), "200k");

    let normal = DevContextMeter::parse(&json!({
        "used_tokens": 128_400,
        "max_tokens": 200_000,
        "pct": 64,
        "turns": 18,
        "continuation": true
    }))
    .unwrap();
    assert_eq!(normal.label(), "128k\u{2003}200k\u{2003}64%");
    assert_eq!(normal.tone(), ContextTone::Normal);

    let warn = DevContextMeter::parse(&json!({
        "used_tokens": 160_000,
        "max_tokens": 200_000,
        "pct": 80,
        "turns": 22
    }))
    .unwrap();
    assert_eq!(warn.tone(), ContextTone::Warning);

    let danger = DevContextMeter::parse(&json!({
        "used_tokens": 184_000,
        "max_tokens": 200_000,
        "pct": 92,
        "turns": 30
    }))
    .unwrap();
    assert_eq!(danger.tone(), ContextTone::Danger);

    let turns_only = DevContextMeter::parse(&json!({
        "used_tokens": 0,
        "max_tokens": null,
        "turns": 8
    }))
    .unwrap();
    assert_eq!(turns_only.label(), "8 轮");
    assert_eq!(turns_only.tone(), ContextTone::Normal);

    assert!(DevContextMeter::parse(&json!({"used_tokens": 0, "turns": 0})).is_none());

    // The conversation's total; a negative or missing amount is none, and an older server sends
    // no total at all.
    let spend = |spend: Value| {
        let meter = DevContextMeter::parse(&json!({"turns": 1, "spend": spend})).unwrap();
        (meter.spend_tokens, meter.api_usd, meter.api_unpriced)
    };
    assert_eq!(
        spend(json!({"tokens": 1234, "api_usd": 0.5, "api_unpriced": 99})),
        (1234, 0.5, 99)
    );
    assert_eq!(spend(json!({"tokens": 1234, "api_usd": -1.0})).1, 0.0);
    assert_eq!(spend(json!({"tokens": 1234, "api_usd": null})).1, 0.0);
    assert_eq!(
        (normal.spend_tokens, normal.api_usd, normal.api_unpriced),
        (0, 0.0, 0)
    );

    // The key opens its tab, whose button dispatches Action::HandoffThread.
    let mut s = State {
        developer: true,
        ready: true,
        backend_session: Some(7),
        bots: vec![json!({"id": "b1", "name": "Dev"})],
        selected: Some("b1".into()),
        thread: Some("t-long".into()),
        ..State::default()
    };
    let path = dev_context_path("b1", Some("t-long"));
    s.panel_cache.insert(
        path,
        json!({
            "context": {
                "used_tokens": 170_000,
                "max_tokens": 200_000,
                "pct": 85,
                "turns": 24
            }
        }),
    );
    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            let side = s
                .chat_side
                .then(|| super::super::chat_side::panel(s, &k, 600.0));
            col()
                .children(corner_tools(s, &k, 1000.0, 1000.0))
                .children(side)
        },
        (720.0, 720.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let (cx, cy) = rt.find(CONTEXT_MENU).expect("context key should render");
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.0);
    assert!(rt.state.chat_side);
    assert_eq!(rt.state.chat_side_tab, crate::model::ChatSideTab::Context);
    rt.settle_all();
    rt.frame(0.0);
    let (hx, hy) = rt
        .find("chat-side-context-handoff")
        .expect("handoff button should render");
    rt.pointer_down(hx, hy);
    rt.pointer_up(hx, hy);
    rt.frame(0.0);
    assert!(rt.state.handoff_in_flight.is_some());
    assert!(rt.state.actions.iter().any(|action| match action {
        Action::Scoped { action, .. } => matches!(
            action.as_ref(),
            Action::HandoffThread { bot, source_thread, .. }
                if bot == "b1" && source_thread.as_deref() == Some("t-long")
        ),
        Action::HandoffThread {
            bot, source_thread, ..
        } => bot == "b1" && source_thread.as_deref() == Some("t-long"),
        _ => false,
    }));
}

#[test]
fn cat_starters_show_with_greeting_only_send_on_click_and_hide_after_user_message() {
    use rune::{Env, Runtime};

    let mut s = State {
        ready: true,
        backend_session: Some(1),
        bots: vec![json!({"id": "cat", "name": "小猫", "special": "cat"})],
        selected: Some("cat".into()),
        messages: vec![json!({"id": 1, "role": "assistant", "text": "喵……新来的？"})],
        ..State::default()
    };
    s.attachment_ready.insert(s.draft_key());
    let mut rt = Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            composer(s, &k, false, 960.0, 720.0, 260.0)
        },
        (960.0, 320.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    assert!(rt.find("cat-starters").is_some());
    for i in 0..4 {
        assert!(rt.find(&format!("cat-starter-{i}")).is_some());
    }
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    // OSS local-only replaces phone-relay prompt with custom model guidance.
    assert!(texts.iter().any(|t| t == &tr("怎么接入自定义模型")));

    // Clicking a starter sends it immediately when the composer is empty.
    let (x, y) = rt.find("cat-starter-0").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(rt.state.actions.iter().any(|action| match action {
        Action::Scoped { action, .. } => matches!(
            action.as_ref(),
            Action::Send { sent, .. } if sent == &tr("教我做个实用挂件")
        ),
        Action::Send { sent, .. } => sent == &tr("教我做个实用挂件"),
        _ => false,
    }));

    // Once a user message exists, starter chips disappear.
    rt.update(|s, _| {
        s.messages
            .push(json!({"id": 2, "role": "user", "text": "教我做个实用挂件"}));
    });
    rt.frame(0.0);
    assert!(rt.find("cat-starters").is_none());

    // Team mode swaps the 3rd chip to team collaboration.
    let team_s = State {
        ready: true,
        boot: json!({"team": {"company": "acm12345678", "admin": false}}),
        bots: vec![json!({"id": "cat", "name": "小猫", "special": "cat"})],
        selected: Some("cat".into()),
        messages: vec![json!({"id": 1, "role": "assistant", "text": "喵"})],
        ..State::default()
    };
    let mut team_rt = Runtime::new(
        team_s,
        |s, _| {
            let k = crate::theme::kit(false);
            composer(s, &k, false, 960.0, 720.0, 260.0)
        },
        (960.0, 320.0),
        Env::new(false, 1.0),
    );
    team_rt.frame(0.0);
    assert!(team_rt.find("cat-starters").is_some());
    let team_texts: Vec<String> = team_rt
        .elements()
        .into_iter()
        .filter_map(|e| e.text)
        .collect();
    assert!(team_texts.iter().any(|t| t == &tr("团队版怎么协作")));

    // A separate starter must never send or clear files staged for a draft.
    let mut staged = State {
        ready: true,
        backend_session: Some(1),
        bots: vec![json!({"id": "cat", "name": "小猫", "special": "cat"})],
        selected: Some("cat".into()),
        messages: vec![json!({"id": 1, "role": "assistant", "text": "喵"})],
        ..State::default()
    };
    let draft_key = staged.draft_key();
    staged.attachment_ready.insert(draft_key.clone());
    staged
        .draft_attachments
        .insert(draft_key, vec![json!({"id": "att-1", "name": "doc.txt"})]);
    let mut staged_rt = Runtime::new(
        staged,
        |s, _| {
            let k = crate::theme::kit(false);
            composer(s, &k, false, 960.0, 720.0, 260.0)
        },
        (960.0, 320.0),
        Env::new(false, 1.0),
    );
    staged_rt.frame(0.0);
    let (sx, sy) = staged_rt.find("cat-starter-0").unwrap();
    staged_rt.pointer_down(sx, sy);
    staged_rt.pointer_up(sx, sy);
    staged_rt.frame(0.0);
    assert!(staged_rt.state.composer.text.is_empty());
    assert_eq!(staged_rt.state.selected_attachments()[0]["id"], "att-1");
    assert!(staged_rt.state.actions.iter().any(
        |action| matches!(action, Action::Send {sent, attachment_ids, ..}
            if sent == &tr("教我做个实用挂件") && attachment_ids.is_empty())
    ));
    assert!(staged_rt.find("cat-starter-0-progress").is_some());
}

mod conversation_properties {
    use super::*;
    use proptest::prelude::*;
    use rune::{Env, Runtime};

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn offline_primary_server_never_duplicates_error_toast_beside_offline_bar(
            offline_ready in any::<bool>(),
            status_msg in "[a-zA-Z0-9_ -]{0,40}",
            poll_errors in prop::collection::vec("[a-zA-Z0-9_ .-]{1,40}", 1..=5),
            toast_error in "[a-zA-Z0-9_ .-]{1,40}",
            chat_err_present in any::<bool>(),
        ) {
            let is_offline = !offline_ready || chat_err_present;
            let mut s = State {
                ready: offline_ready,
                status: status_msg.clone(),
                backend_session: Some(1),
                bots: vec![json!({"id": "alpha", "name": "Alpha", "provider": "codex"})],
                selected: Some("alpha".into()),
                error: Some(toast_error.clone()),
                ..State::default()
            };

            // Simulate a sequence of failed polls while offline: the offline bar stays
            // unified with retry and never spawns a duplicate error-toast beside it.
            if is_offline {
                for err in &poll_errors {
                    if chat_err_present {
                        s.chat_read_error = Some(err.clone());
                    } else {
                        s.status = err.clone();
                    }
                    prop_assert!(offline_trouble(&s).is_some());
                }
            } else {
                prop_assert!(offline_trouble(&s).is_none());
            }

            let mut rt = Runtime::new(
                s,
                |s, _| {
                    let k = crate::theme::for_state(s);
                    chat(s, &k, false, 960.0, 720.0, 260.0)
                },
                (960.0, 720.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);

            if is_offline {
                prop_assert!(rt.find("chat-read-error").is_some());
                prop_assert!(rt.find("reconnect").is_some());
                prop_assert!(
                    rt.find("error-toast").is_none(),
                    "duplicate error-toast rendered while offline bar is shown"
                );
                // Reconnecting restores the preserved toast error without the offline bar.
                rt.update(|s, _| {
                    s.ready = true;
                    s.chat_read_error = None;
                });
                rt.frame(0.0);
                prop_assert!(rt.find("chat-read-error").is_none());
                prop_assert!(rt.find("error-toast").is_some());
                prop_assert_eq!(rt.state.error.as_deref(), Some(toast_error.as_str()));
            } else {
                prop_assert!(rt.find("chat-read-error").is_none());
                prop_assert!(rt.find("error-toast").is_some());
            }
        }

        #[test]
        fn composer_minimum_height_never_clips_text_and_grows_monotonically_to_cap(
            font_size in 12.0f32..=22.0,
            ui_size in 85.0f32..=140.0,
            window_h in 420.0f32..=1000.0,
            width in 480.0f32..=1200.0,
            saved_h in prop::option::of(0.0f32..=50.0),
            lines_a in 1usize..=10,
            lines_b in 1usize..=10,
        ) {
            let (lo_lines, hi_lines) = if lines_a <= lines_b {
                (lines_a, lines_b)
            } else {
                (lines_b, lines_a)
            };
            let make_text = |n: usize| {
                (0..n)
                    .map(|i| format!("第 {i} 行内容"))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let make_state = |draft: String| State {
                ready: true,
                backend_session: Some(1),
                bots: vec![json!({"id": "alpha", "name": "Alpha", "provider": "codex"})],
                selected: Some("alpha".into()),
                font_size,
                ui_size,
                composer_height: saved_h,
                composer: rune::TextEdit::new(draft),
                ..State::default()
            };

            let s_lo = make_state(make_text(lo_lines));
            let k = crate::theme::for_state(&s_lo);
            let line_height = line(&k, 22.5);
            let (lowest, highest, tallest) = composer_height_bounds(line_height, window_h);

            // Algebraic bounds guarantee: even a tiny saved height never clips a single line.
            prop_assert!(lowest >= COMPOSER_MIN);
            // Adding the padding and taking it off again rounds by a few ulps.
            prop_assert!(lowest - COMPOSER_PADDING >= line_height - 0.001);
            prop_assert!(highest >= lowest);
            prop_assert!(tallest >= lowest - COMPOSER_PADDING);
            if let Some(h) = saved_h {
                prop_assert!(h.clamp(lowest, highest) - COMPOSER_PADDING >= line_height - 0.001);
            }

            // Real Rune layout check at lo_lines and hi_lines.
            thread_local! {
                static COMPOSER_VP: std::cell::Cell<(f32, f32)> = const { std::cell::Cell::new((960.0, 720.0)) };
            }
            fn composer_scene(s: &State, _: &mut rune::Cx<State>) -> El {
                let (w, h) = COMPOSER_VP.with(std::cell::Cell::get);
                let k = crate::theme::for_state(s);
                composer(s, &k, false, w, h, 260.0)
            }
            let measure = |s: State| {
                COMPOSER_VP.with(|vp| vp.set((width, window_h)));
                let mut rt = Runtime::new(s, composer_scene, (width, window_h), Env::new(false, 1.0));
                rt.frame(0.0);
                let els = rt.elements();
                let scroll = els
                    .iter()
                    .find(|el| el.path.ends_with("/composer-input/scroll"))
                    .expect("composer scroll");
                let editor = els
                    .iter()
                    .find(|el| el.path.ends_with("/composer-input/scroll/input"))
                    .expect("composer editor");
                (scroll.rect[3], editor.rect[3], editor.visible[3])
            };

            // Single line must never be clipped, even with a tiny saved height.
            // Rune snaps the scroll clip rect to integer pixels at scale=1 (up to 0.5pt),
            // and Parley quantizes text line height to 1/64pt (~0.016pt).
            // One glyph stays on one visual line even at maximum font size.
            // The numbered samples below can soft-wrap in a narrow composer.
            let (one_scroll_h, one_text_h, one_vis_h) = measure(make_state("字".to_owned()));
            prop_assert!(
                one_scroll_h >= one_text_h
                    && one_scroll_h >= line_height
                    && one_vis_h + 0.5 >= one_text_h
                    && one_vis_h + 0.55 >= line_height,
                "single line clipped: scroll={one_scroll_h}, visible={one_vis_h}, text={one_text_h}, line_height={line_height} (font_size={font_size}, ui_size={ui_size}, saved_h={saved_h:?})"
            );

            let (_, _, vis_lo) = measure(s_lo);
            let (_, _, vis_hi) = measure(make_state(make_text(hi_lines)));
            prop_assert!(
                vis_lo + 0.55 >= line_height && vis_hi + 0.55 >= line_height,
                "composer clipped below one line: vis_lo={vis_lo}, vis_hi={vis_hi}, line_height={line_height}"
            );
            prop_assert!(
                vis_hi + 0.5 >= vis_lo,
                "composer visible height decreased as lines grew: lo={lo_lines} ({vis_lo}) > hi={hi_lines} ({vis_hi})"
            );
            let min_cap = saved_h.map_or(line_height, |h| h.clamp(lowest, highest) - COMPOSER_PADDING);
            prop_assert!(
                vis_hi <= tallest.max(min_cap) + 1.0,
                "composer visible height exceeded cap: vis_hi={vis_hi} > cap={}",
                tallest.max(min_cap)
            );
        }
    }
}

fn render_empty_chat(s: State) -> rune::Runtime<State> {
    use rune::{Env, Runtime};

    let mut rt = Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            chat(s, &k, false, 960.0, 720.0, 260.0).w_full().h_full()
        },
        (960.0, 720.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    rt
}

fn starter_help(rt: &rune::Runtime<State>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .and_then(|element| element.help)
}

#[test]
fn unconfigured_bot_starter_opens_providers() {
    let mut fresh = unconfigured_main_bot();
    fresh.messages.clear();
    let mut rt = render_empty_chat(fresh);
    let (x, y) = rt.find("starter-open-providers").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert_eq!(rt.state.edits["providers-open"].text, "codex");
}

#[test]
fn empty_bot_chat_starters_send_immediately_and_show_the_desktop_shortcut() {
    // A starter is a complete, independent request.
    let mut bot_rt = render_empty_chat(State {
        ready: true,
        backend_session: Some(1),
        bots: vec![json!({"id": "b1", "name": "小助手"})],
        selected: Some("b1".into()),
        ..State::default()
    });
    assert!(bot_rt.find("chat-empty-starters").is_some());
    for i in 0..4 {
        assert!(bot_rt.find(&format!("empty-starter-{i}")).is_some());
    }
    assert_eq!(starter_help(&bot_rt, "empty-starter-0"), None);
    let (x, y) = bot_rt.find("empty-starter-0").unwrap();
    bot_rt.pointer_down(x, y);
    bot_rt.pointer_up(x, y);
    bot_rt.frame(0.0);
    assert!(bot_rt.state.composer.text.is_empty());
    assert!(
        bot_rt
            .state
            .actions
            .iter()
            .any(|a| matches!(a, Action::Send { sent, .. } if sent == &tr("梳理今天的待办和日程")))
    );
}

#[test]
fn legacy_room_history_does_not_offer_sending_or_starters() {
    let room_rt = render_empty_chat(State {
        ready: true,
        backend_session: Some(1),
        bots: vec![json!({"id": "r1", "name": "项目群", "members": ["b1", "b2"]})],
        selected: Some("r1".into()),
        ..State::default()
    });
    assert!(room_rt.find("chat-scroll").is_some());
    assert!(room_rt.find("empty-starter-0").is_none());
    assert!(room_rt.find("input").is_none());
    assert!(room_rt.find("room-upgrade").is_some());
}

#[test]
fn cat_hides_generic_empty_chat_starters() {
    // Cat hides generic empty-chat starters.
    let cat_rt = render_empty_chat(State {
        ready: true,
        bots: vec![json!({"id": "cat", "name": "小猫", "special": "cat"})],
        selected: Some("cat".into()),
        ..State::default()
    });
    assert!(cat_rt.find("chat-empty-starters").is_none());
}

#[test]
fn archived_chat_hides_starters() {
    // Archived read-only tab hides starters.
    let archived_rt = render_empty_chat(State {
        ready: true,
        bots: vec![json!({"id": "b1", "name": "小助手"})],
        selected: Some("b1".into()),
        thread: Some("arch-1".into()),
        threads: vec![json!({"id": "arch-1", "archived": true, "title": "旧主对话"})],
        ..State::default()
    });
    assert!(archived_rt.find("chat-empty-starters").is_none());
}

#[test]
fn narrow_chat_shows_starters() {
    use rune::{Env, Runtime};

    let mut narrow_rt = Runtime::new(
        State {
            ready: true,
            bots: vec![json!({"id": "b1", "name": "小助手"})],
            selected: Some("b1".into()),
            ..State::default()
        },
        |s, _| {
            let k = crate::theme::kit(false);
            chat(s, &k, true, 390.0, 720.0, 0.0).w_full().h_full()
        },
        (390.0, 720.0),
        Env::new(false, 1.0),
    );
    narrow_rt.frame(0.0);
    assert!(narrow_rt.find("chat-empty-starters").is_some());
}

fn unconfigured_main_bot() -> State {
    State {
        ready: true,
        backend_session: Some(1),
        bots: vec![json!({"id": "main", "name": "Genmubot", "main": true, "provider": "codex"})],
        selected: Some("main".into()),
        boot: json!({"providers": [{"id": "codex", "installed": false, "signed_in": false}]}),
        messages: vec![json!({"id": 1, "role": "assistant", "text": "你好！我是你的主 Bot"})],
        ..State::default()
    }
}

#[test]
#[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
fn localization_tests_model_link_fits_beside_or_above_the_starters() {
    use genmubot_client_core::i18n::{LANGUAGES, set_language};
    for (language, _) in LANGUAGES {
        set_language(language);
        for width in [320.0, 960.0] {
            let mut rt = rune::Runtime::new(
                unconfigured_main_bot(),
                |s, _| {
                    col().child(
                        main_bot_starters(s, &crate::theme::kit(true), s.bots.first()).unwrap(),
                    )
                },
                (width, 280.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            let nodes = rt.elements();
            let rect = |key: &str| {
                nodes
                    .iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap()
                    .rect
            };
            let [x, y, w, h] = rect("starter-open-providers");
            let [sx, sy, _, sh] = rect("main-bot-starter-0");
            assert!(
                x >= 0.0 && x + w <= width && h == 24.0 && w > 20.0,
                "{language}: {x} {w} {h}"
            );
            assert!(
                sy >= y + h || sx >= x + w + 7.5 && (y + h / 2.0 - sy - sh / 2.0).abs() < 0.5,
                "{language}: {x} {y} {w} {h} vs {sx} {sy} {sh}"
            );
        }
    }
    set_language("zh");
}

#[test]
#[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
fn localization_tests_a_lost_chat_gives_its_reason_in_the_chosen_language() {
    use genmubot_client_core::i18n::set_language;
    set_language("en");
    let trouble = offline_trouble(&State {
        chat_read_error: Some("无法确认主对话，正在重新读取。".into()),
        ..State::default()
    });
    set_language("zh");
    assert_eq!(
        trouble.as_deref(),
        Some(
            "Conversation disconnected, reconnecting. Couldn't confirm the main conversation. Reloading."
        )
    );
}

#[test]
fn main_bot_greeting_shows_starters_and_model_cta_until_first_user_message() {
    use rune::{Env, Runtime};

    let mut rt = Runtime::new(
        unconfigured_main_bot(),
        |s, _| {
            let k = crate::theme::kit(false);
            composer(s, &k, false, 960.0, 720.0, 260.0)
        },
        (960.0, 320.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    assert!(rt.find("starter-open-providers").is_some());
    assert!(rt.find("main-bot-starters").is_some());
    let (x, y) = rt.find("main-bot-starter-0").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(rt.state.composer.text.is_empty());
    assert!(
        rt.state
            .actions
            .iter()
            .any(|a| matches!(a, Action::Send { sent, .. } if sent == &tr("梳理今天的待办和日程")))
    );

    rt.update(|s, _| {
        s.messages
            .push(json!({"id": 2, "role": "user", "text": "帮我看看待办"}));
    });
    rt.frame(0.0);
    assert!(rt.find("main-bot-starters").is_none());
    assert!(rt.find("starter-open-providers").is_none());
}

fn open_thread_tools(rt: &mut rune::Runtime<State>, id: &str) {
    let (x, y) = rt
        .find(&format!("thread-actions-{id}"))
        .expect("thread actions");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("thread-actions-back").is_some());
}

#[test]
fn thread_menu_renders_pending_approvals_pin_inline_rename_and_pin_toggle() {
    use rune::{Env, Key, KeyEvent, Mods, Runtime};

    fn unwrap_action(action: &Action) -> &Action {
        match action {
            Action::Scoped { action, .. } => action.as_ref(),
            other => other,
        }
    }
    let s = State {
        ready: true,
        backend_session: Some(3),
        bots: vec![json!({"id": "b1", "name": "助手"})],
        selected: Some("b1".into()),
        thread: None,
        main_pending_approvals: 1,
        threads: vec![
            json!({"id": "t1", "title": "调研", "custom_title": true, "pinned": true, "pending_approvals": 2}),
            json!({"id": "t2", "title": "发布", "custom_title": false, "pinned": false, "pending_approvals": 0}),
        ],
        ..State::default()
    };
    let mut rt = Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            let menu = thread_menu(s, &k, false).map(|m| m.build(&k));
            col()
                .w_full()
                .gap(8.0)
                .children(thread_picker(s, &k, &s.bots[0]))
                .children(menu)
        },
        (480.0, 400.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    // Header button shows pending approvals from non-active threads (t1 has 2; active main's 1 is excluded).
    assert!(rt.find("thread-picker-badge").is_some());
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t == "待批 2"));
    assert!(texts.iter().any(|t| t == "待批 1"));
    assert!(rt.find("thread-pending-main").is_some());
    assert!(rt.find("thread-pending-t1").is_some());
    // The list reserves room for names. Only the pin status and one actions key are shown.
    assert!(rt.find("thread-actions-t1").is_some());
    assert!(rt.find("thread-pin-t1").is_none());
    assert!(rt.find("thread-rename-t1").is_none());
    assert!(rt.find("thread-pinned-t1").is_some());
    assert!(rt.find("thread-pinned-t2").is_none());
    rt.update(|s, _| s.busy = true);
    rt.frame(0.0);
    assert!(rt.find("thread-pin-t1").is_none());
    assert!(rt.find("thread-pinned-t1").is_some());
    rt.update(|s, _| s.busy = false);
    rt.frame(0.0);

    // Pin toggle on t2 dispatches UpdateThreadMeta with pinned: Some(true).
    open_thread_tools(&mut rt, "t2");
    let (px, py) = rt.find("thread-pin-t2").expect("pin button on t2");
    rt.pointer_down(px, py);
    rt.pointer_up(px, py);
    rt.frame(0.0);
    assert!(rt.state.actions.iter().any(|a| matches!(
        unwrap_action(a),
        Action::UpdateThreadMeta { bot, thread, title: None, pinned: Some(true) }
            if bot == "b1" && thread == "t2"
    )));

    // Pin toggle on pinned t1 dispatches pinned: Some(false).
    rt.state.actions.clear();
    open_thread_tools(&mut rt, "t1");
    let (ux, uy) = rt.find("thread-pin-t1").expect("unpin button on t1");
    rt.pointer_down(ux, uy);
    rt.pointer_up(ux, uy);
    rt.frame(0.0);
    assert!(rt.state.actions.iter().any(|a| matches!(
        unwrap_action(a),
        Action::UpdateThreadMeta { bot, thread, title: None, pinned: Some(false) }
            if bot == "b1" && thread == "t1"
    )));

    // Rename button opens inline TextInput; Escape cancels it.
    rt.state.actions.clear();
    open_thread_tools(&mut rt, "t2");
    let (rx, ry) = rt.find("thread-rename-t2").expect("rename button on t2");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("thread-rename-input").is_some());
    assert_eq!(
        rt.state
            .thread_tools
            .as_ref()
            .map(|tools| tools.id.as_str()),
        Some("t2")
    );
    let (ix, iy) = rt
        .find("thread-rename-input/value/input")
        .expect("rename text input");
    rt.pointer_down(ix, iy);
    rt.pointer_up(ix, iy);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    assert!(
        rt.state.thread_tools.is_none(),
        "expected Escape to cancel rename; input_focused={:?}",
        rt.state
            .thread_tools
            .as_ref()
            .and_then(|t| t.rename.as_ref())
            .map(|e| e.focused),
    );
    assert!(rt.find("thread-rename-input").is_none());

    // Opening rename again, typing a new title, and pressing Enter dispatches UpdateThreadMeta.
    open_thread_tools(&mut rt, "t2");
    let (rx, ry) = rt.find("thread-rename-t2").unwrap();
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let (ix, iy) = rt
        .find("thread-rename-input/value/input")
        .expect("rename text input");
    rt.pointer_down(ix, iy);
    rt.pointer_up(ix, iy);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    rt.update(|s, _| {
        if let Some(edit) = s
            .thread_tools
            .as_mut()
            .and_then(|tools| tools.rename.as_mut())
        {
            edit.text = "  新名称  ".into();
        }
    });
    rt.frame(0.0);
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    });
    rt.frame(0.0);
    assert!(rt.state.thread_tools.is_none());
    assert!(rt.state.actions.iter().any(|a| matches!(
        unwrap_action(a),
        Action::UpdateThreadMeta {
            bot,
            thread,
            title: Some(Some(title)),
            pinned: None,
        } if bot == "b1" && thread == "t2" && title == "新名称"
    )));
}

#[test]
fn more_menu_exposes_markdown_export_actions() {
    use rune::{Env, Runtime};

    fn unwrap_action(action: &Action) -> &Action {
        match action {
            Action::Scoped { action, .. } => action.as_ref(),
            other => other,
        }
    }
    let s = State {
        ready: true,
        backend_session: Some(4),
        bots: vec![json!({"id": "b1", "name": "助手"})],
        selected: Some("b1".into()),
        thread: Some("t1".into()),
        messages: vec![json!({"id": 1, "role": "assistant", "text": "你好"})],
        ..State::default()
    };
    let mut rt = Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            col().children(more_menu(s, 1000.0, false).map(|m| m.build(&k)))
        },
        (360.0, 320.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t == &tr("复制整段对话")));
    assert!(texts.iter().any(|t| t == &tr("存到资料空间")));

    let (cx, cy) = rt.find("chat-export-copy").expect("copy export item");
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.0);
    assert!(rt.state.actions.iter().any(|a| matches!(
        unwrap_action(a),
        Action::ExportThreadCopy { bot, thread }
            if bot == "b1" && thread.as_deref() == Some("t1")
    )));

    rt.state.actions.clear();
    let (sx, sy) = rt.find("chat-export-space").expect("space export item");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.0);
    assert!(rt.state.actions.iter().any(|a| matches!(
        unwrap_action(a),
        Action::ExportThreadToSpace { bot, thread }
            if bot == "b1" && thread.as_deref() == Some("t1")
    )));

    // Empty conversations hide export options.
    rt.update(|s, _| s.messages.clear());
    rt.frame(0.0);
    assert!(rt.find("chat-export-copy").is_none());
    assert!(rt.find("chat-export-space").is_none());

    // Team Bots hide space export while keeping Markdown copy, and non-admin members with
    // only exportable messages still get a non-empty more_menu.
    let team_member = State {
        ready: true,
        backend_session: Some(4),
        bots: vec![json!({"id": "tb1", "name": "团队助手", "team": {"role": "member"}})],
        selected: Some("tb1".into()),
        messages: vec![json!({"id": 1, "role": "assistant", "text": "你好"})],
        ..State::default()
    };
    assert!(team_member.chat_only());
    let mut team_rt = Runtime::new(
        team_member,
        |s, _| {
            let k = crate::theme::kit(false);
            col().children(more_menu(s, 1000.0, false).map(|m| m.build(&k)))
        },
        (360.0, 320.0),
        Env::new(false, 1.0),
    );
    team_rt.frame(0.0);
    assert!(team_rt.find("chat-export-copy").is_some());
    assert!(team_rt.find("chat-export-space").is_none());
}

#[test]
fn thread_rename_trailing_events_after_dismissal_do_not_panic() {
    use rune::{Env, Ime, Runtime};

    let s = State {
        ready: true,
        backend_session: Some(3),
        bots: vec![json!({"id": "b1", "name": "助手"})],
        selected: Some("b1".into()),
        threads: vec![json!({"id": "t2", "title": "发布", "custom_title": false, "pinned": false})],
        ..State::default()
    };
    let mut rt = Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            col()
                .w_full()
                .children(thread_menu(s, &k, false).map(|m| m.build(&k)))
        },
        (480.0, 320.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    open_thread_tools(&mut rt, "t2");
    let (rx, ry) = rt.find("thread-rename-t2").expect("rename button on t2");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let (ix, iy) = rt
        .find("thread-rename-input/value/input")
        .expect("rename text input");
    rt.pointer_down(ix, iy);
    rt.pointer_up(ix, iy);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);

    // Dismiss the editor without rebuilding the tree yet, then deliver trailing IME & blur.
    rt.state.thread_tools = None;
    rt.ime(Ime::Commit("trailing".into()));
    rt.pointer_down(0.0, 0.0);
    rt.pointer_up(0.0, 0.0);
    rt.frame(0.0);
    assert!(rt.state.thread_tools.is_none());
    assert!(rt.find("thread-rename-input").is_none());
}

#[test]
fn team_bot_admin_cannot_edit_meta_on_private_member_threads_and_unnamed_private_counts_pending() {
    use rune::{Env, Runtime};

    let admin_state = State {
        ready: true,
        backend_session: Some(3),
        bots: vec![json!({"id": "tb1", "name": "团队助手", "team": {"role": "admin"}})],
        selected: Some("tb1".into()),
        threads: vec![
            json!({"id": "u-tanaka-tb1", "title": "私密问题", "owner": "田中", "pinned": false}),
            json!({"id": "t-team", "title": "团队任务", "pinned": false}),
        ],
        ..State::default()
    };
    let mut rt = Runtime::new(
        admin_state,
        |s, _| {
            let k = crate::theme::kit(false);
            col()
                .w_full()
                .children(thread_menu(s, &k, false).map(|m| m.build(&k)))
        },
        (480.0, 320.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("thread-pin-u-tanaka-tb1").is_none());
    assert!(rt.find("thread-rename-u-tanaka-tb1").is_none());
    assert!(rt.find("thread-actions-u-tanaka-tb1").is_none());
    open_thread_tools(&mut rt, "t-team");
    assert!(rt.find("thread-pin-t-team").is_some());
    assert!(rt.find("thread-rename-t-team").is_some());

    // Member viewing unnamed default private thread (`own` omitted from `s.threads`) still
    // counts pending approval/question cards shown in `s.messages`.
    let member_state = State {
        ready: true,
        backend_session: Some(3),
        bots: vec![json!({"id": "tb1", "name": "团队助手", "team": {"role": "member"}})],
        selected: Some("tb1".into()),
        thread: None,
        private_thread: Some("u-tanaka-tb1".into()),
        messages: vec![
            json!({"role": "approval", "action": {"status": "pending"}}),
            json!({"role": "question", "action": {"status": "pending"}}),
            json!({"role": "approval", "action": {"status": "executed"}}),
        ],
        ..State::default()
    };
    assert_eq!(
        choice_pending_approvals(&member_state, member_state.bots.first(), 1, None, None),
        2
    );
}

#[test]
fn narrow_header_actions() {
    let s = State {
        ready: true,
        bots: vec![json!({"id":"b1","name":"助手"})],
        selected: Some("b1".into()),
        ..State::default()
    };
    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            navigation_header(
                s,
                &crate::theme::kit(false),
                "b1",
                s.bots.first(),
                true,
                390.0,
            )
        },
        (390.0, 200.0),
        rune::Env::default(),
    );
    rt.frame(0.0);
    assert_eq!(
        starter_help(&rt, "chat-bot-avatar"),
        Some(format!("助手, {}", tr("Bot 设置")))
    );
    for (ready, busy) in [(true, false), (false, false), (true, true)] {
        rt.update(|s, _| {
            s.bots[0]["members"] = json!(["a", "b"]);
            s.ready = ready;
            s.busy = busy;
        });
        rt.frame(0.0);
        let heading = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("chat-heading-btn"))
            .unwrap();
        assert_eq!(heading.disabled, !ready || busy);
    }
}

#[test]
fn navigation_header_syncs_bookmarks_when_side_panel_is_closed_and_on_narrow() {
    use rune::{Env, Runtime};

    fn unwrap_action(action: &Action) -> &Action {
        match action {
            Action::Scoped { action, .. } => action.as_ref(),
            other => other,
        }
    }
    for narrow in [false, true] {
        let s = State {
            ready: true,
            backend_session: Some(5),
            bots: vec![json!({"id": "b1", "name": "助手"})],
            selected: Some("b1".into()),
            chat_side: false,
            ..State::default()
        };
        let view: fn(&State, &mut rune::Cx<State>) -> El = if narrow {
            |s, _| {
                let k = crate::theme::kit(false);
                let bot = s.bots.first();
                navigation_header(s, &k, "b1", bot, true, 390.0)
            }
        } else {
            |s, _| {
                let k = crate::theme::kit(false);
                let bot = s.bots.first();
                navigation_header(s, &k, "b1", bot, false, 390.0)
            }
        };
        let mut rt = Runtime::new(s, view, (390.0, 200.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(0.0);
        assert!(
            rt.state.actions.iter().any(|a| matches!(
                unwrap_action(a),
                Action::ReadPanel(path) if path == "/bots/b1/bookmarks"
            )),
            "expected bookmarks sync for narrow={narrow}"
        );
    }
}

#[test]
fn window_key_global_shortcuts_cover_search_new_thread_cycle_and_bot_switch() {
    use rune::{Key, KeyEvent, Mods, Tx};

    let cmd = |c: char| KeyEvent {
        key: Key::Command(c),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    };
    let mut tx = Tx::default();

    // 1. Cmd+K opens search even when sidebar is minimized, and toggles closed when open.
    let mut s = State {
        ready: true,
        backend_session: Some(1),
        bots: vec![
            json!({"id": "hidden-bot", "name": "Hidden", "hidden": true}),
            json!({"id": "deleted-bot", "name": "Deleted", "deleted": true}),
            json!({"id": "normal-bot", "name": "Normal"}),
            json!({"id": "main-bot", "name": "Main", "main": true}),
            json!({"id": "pinned-bot", "name": "Pinned", "pinned": true}),
            json!({"id": "cat", "name": "Cat", "special": "cat"}),
            json!({"id": "room", "name": "Room", "members": ["main-bot"]}),
        ],
        selected: Some("main-bot".into()),
        threads: vec![
            json!({"id": "t-1", "title": "First"}),
            json!({"id": "t-2", "title": "Second"}),
        ],
        ..State::default()
    };
    super::super::island_dock::minimize(&mut s, super::super::island_dock::BOT);

    // Shifted Cmd+K should not toggle search.
    assert!(!super::super::window_key(
        &mut s,
        &KeyEvent {
            key: Key::Command('k'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        },
        &mut tx,
    ));
    assert_eq!(s.panel.as_deref(), None);

    // Cmd+K opens unified search.
    assert!(super::super::window_key(&mut s, &cmd('k'), &mut tx));
    assert_eq!(s.panel.as_deref(), Some("search"));
    // Cmd+K again toggles search closed.
    assert!(super::super::window_key(&mut s, &cmd('k'), &mut tx));
    assert_eq!(s.panel.as_deref(), None);

    // Platform-gated Key::Text modifier: macOS requires Cmd (!Ctrl), non-macOS requires Ctrl (!Cmd).
    #[cfg(target_os = "macos")]
    {
        assert!(!super::super::window_key(
            &mut s,
            &KeyEvent {
                key: Key::Text("k".into()),
                mods: Mods {
                    ctrl: true,
                    ..Mods::default()
                },
            },
            &mut tx,
        ));
        assert_eq!(s.panel.as_deref(), None);
        assert!(super::super::window_key(
            &mut s,
            &KeyEvent {
                key: Key::Text("k".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
            &mut tx,
        ));
    }
    #[cfg(not(target_os = "macos"))]
    {
        assert!(!super::super::window_key(
            &mut s,
            &KeyEvent {
                key: Key::Text("k".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
            &mut tx,
        ));
        assert_eq!(s.panel.as_deref(), None);
        assert!(super::super::window_key(
            &mut s,
            &KeyEvent {
                key: Key::Text("k".into()),
                mods: Mods {
                    ctrl: true,
                    ..Mods::default()
                },
            },
            &mut tx,
        ));
    }
    assert_eq!(s.panel.as_deref(), Some("search"));
    assert!(super::super::window_key(&mut s, &cmd('k'), &mut tx));
    assert_eq!(s.panel.as_deref(), None);

    // Cmd+K must NOT close non-search panels (Remote Screen, new-bot, providers, vault).
    for protected_panel in [
        super::super::panels::screen::PAGE,
        "new-bot",
        "providers",
        "vault",
    ] {
        s.panel = Some(protected_panel.into());
        assert!(!super::super::window_key(&mut s, &cmd('k'), &mut tx));
        assert_eq!(s.panel.as_deref(), Some(protected_panel));
    }
    s.panel = None;

    // Active IME preedit in any editor immediately blocks all global shortcuts.
    s.composer
        .ime(&rune::Ime::Preedit("ni".into(), Some((0, 2)), Vec::new()));
    assert!(!super::super::window_key(&mut s, &cmd('k'), &mut tx));
    assert!(!super::super::window_key(&mut s, &cmd('n'), &mut tx));
    assert!(!super::super::window_key(&mut s, &cmd('1'), &mut tx));
    s.composer.cancel_composition();

    let mut draft_edit = rune::TextEdit::new("");
    draft_edit.ime(&rune::Ime::Preedit("hao".into(), Some((0, 3)), Vec::new()));
    s.edits.insert("draft-field".into(), draft_edit);
    assert!(!super::super::window_key(&mut s, &cmd('k'), &mut tx));
    s.edits.clear();

    let mut page_editor = super::super::space::page::Editor::default();
    page_editor
        .block
        .ime(&rune::Ime::Preedit("wen".into(), Some((0, 3)), Vec::new()));
    s.pages.insert("mine/doc.md".into(), page_editor);
    assert!(!super::super::window_key(&mut s, &cmd(']'), &mut tx));
    s.pages.clear();

    // Overlays (stage card, release notes, context menu, pick_kind) block n/[ / ] / 1..9.
    s.stage.open = Some(super::super::stage::COMPANY);
    assert!(!super::super::window_key(&mut s, &cmd('n'), &mut tx));
    assert!(!super::super::window_key(&mut s, &cmd(']'), &mut tx));
    assert!(!super::super::window_key(&mut s, &cmd('1'), &mut tx));
    s.stage.open = None;

    s.release_notes = Some(("0.7.18".into(), vec![]));
    assert!(!super::super::window_key(&mut s, &cmd('n'), &mut tx));
    assert!(!super::super::window_key(&mut s, &cmd('1'), &mut tx));
    s.release_notes = None;

    s.context_menu = Some(super::super::context_menu::Target::Link(
        "https://example.com".into(),
        None,
    ));
    assert!(!super::super::window_key(&mut s, &cmd('n'), &mut tx));
    assert!(!super::super::window_key(&mut s, &cmd('k'), &mut tx));
    s.context_menu = None;

    s.pick_kind = Some(Box::new(|_, _| {}));
    assert!(!super::super::window_key(&mut s, &cmd(']'), &mut tx));
    assert!(!super::super::window_key(&mut s, &cmd('k'), &mut tx));
    s.pick_kind = None;

    // 2. Cmd+N starts a new thread on a normal active bot when no modal panel is open.
    assert!(super::super::window_key(&mut s, &cmd('n'), &mut tx));
    assert!(s.actions.iter().any(|action| match action {
        Action::Scoped { action, .. } => matches!(action.as_ref(), Action::NewThread),
        Action::NewThread => true,
        _ => false,
    }));
    s.actions.clear();

    // Cmd+N does not fire when panel is open, on a room, on a special bot, or when !ready.
    s.panel = Some("settings".into());
    assert!(!super::super::window_key(&mut s, &cmd('n'), &mut tx));
    s.panel = None;

    s.selected = Some("room".into());
    assert!(!super::super::window_key(&mut s, &cmd('n'), &mut tx));

    s.selected = Some("cat".into());
    assert!(!super::super::window_key(&mut s, &cmd('n'), &mut tx));

    s.selected = Some("main-bot".into());
    s.ready = false;
    assert!(!super::super::window_key(&mut s, &cmd('n'), &mut tx));
    s.ready = true;
    assert!(s.actions.is_empty());

    // 3. Cmd+[ / Cmd+] cycles threads with wrap-around when panel is None.
    assert_eq!(s.thread, None);
    assert!(super::super::window_key(&mut s, &cmd(']'), &mut tx));
    assert_eq!(s.thread.as_deref(), Some("t-1"));
    assert!(super::super::window_key(&mut s, &cmd(']'), &mut tx));
    assert_eq!(s.thread.as_deref(), Some("t-2"));
    assert!(super::super::window_key(&mut s, &cmd(']'), &mut tx));
    assert_eq!(s.thread, None);
    assert!(super::super::window_key(&mut s, &cmd('['), &mut tx));
    assert_eq!(s.thread.as_deref(), Some("t-2"));

    // Blocked while a modal panel is open.
    s.panel = Some("settings".into());
    assert!(!super::super::window_key(&mut s, &cmd(']'), &mut tx));
    assert_eq!(s.thread.as_deref(), Some("t-2"));
    s.panel = None;

    // 4. Cmd+1..9 switches bots in sidebar order: pinned first, then main, then normal,
    //    skipping hidden and deleted bots and the global Help conversation.
    assert_eq!(
        crate::view::sidebar::ordered_visible_bot_ids(&s),
        vec!["pinned-bot", "main-bot", "normal-bot", "room"]
    );
    assert!(super::super::window_key(&mut s, &cmd('1'), &mut tx));
    assert_eq!(s.selected.as_deref(), Some("pinned-bot"));
    assert!(super::super::window_key(&mut s, &cmd('3'), &mut tx));
    assert_eq!(s.selected.as_deref(), Some("normal-bot"));
    assert!(!super::super::window_key(&mut s, &cmd('9'), &mut tx));
}

#[test]
fn only_a_pointer_on_a_computer_hands_the_keyboard_to_the_next_chat() {
    use super::composer::by_pointer;
    use rune::{Env, Key, KeyEvent, Mods, Runtime, Tx};

    let mut rt = Runtime::new(
        State::default(),
        |_, _| {
            row().key("row").size(40.0, 40.0).focusable(true).on_press(
                |s: &mut State, tx: &mut Tx| {
                    let (computer, phone) = (by_pointer(tx, false), by_pointer(tx, true));
                    s.status = format!("computer {computer}, phone {phone}");
                },
            )
        },
        (40.0, 40.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let (x, y) = rt.find("row").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert_eq!(rt.state.status, "computer true, phone false");
    rt.key(KeyEvent {
        key: Key::Text(" ".into()),
        mods: Mods::default(),
    });
    rt.frame(0.0);
    assert_eq!(rt.state.status, "computer false, phone false");

    let mut s = State::default();
    s.composer.focused = true;
    assert!(typing(&s, false) && !typing(&s, true));
}

#[test]
fn pending_queue_and_follow_up_stay_visible_only_in_the_sending_thread() {
    use crate::model::{PendingSend, QueuedMessage, SendOrigin};
    use rune::{Env, Runtime};

    let mut s = State {
        backend_session: Some(1),
        selected: Some("b1".into()),
        queued_messages: Some(
            (0..3)
                .map(|i| QueuedMessage {
                    task: format!("q-{i}"),
                    text: "earlier".into(),
                    has_attachments: false,
                    follow_up: None,
                    receiving: false,
                    held: false,
                })
                .collect(),
        ),
        ..State::default()
    };
    let mut snapshot = s
        .composition
        .capture(s.composition_scope().unwrap(), "raw", &[])
        .unwrap();
    snapshot.display_content = Some("visible".into());
    s.pending_send = Some(PendingSend {
        origin: SendOrigin::FollowUpComposer("running".into()),
        operation: None,
        key: s.draft_key(),
        sent: "raw".into(),
        attachment_ids: vec![],
        attachments: vec![],
        repositories: vec![],
        snapshot,
        saved_editing_turn: None,
        created_at: String::new(),
    });
    let mut rt = Runtime::new(
        s,
        |s, _| {
            col()
                .w_full()
                .children(queued_messages(s, &crate::theme::kit(false), true))
        },
        (390.0, 400.0),
        Env::default(),
    );
    let check = |rt: &mut Runtime<State>, label: &str| {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        // The row's words, and what it waits for where its keys would begin.
        for expected in [label, tr("正在发送").as_str()] {
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some(expected) && e.visible[3] > 0.0)
            );
        }
        assert!(rt.find("queue-edit-pending-send").is_none());
        assert!(rt.find("queue-cancel-pending-send").is_none());
    };
    check(&mut rt, "visible");
    rt.update(|s, _| {
        s.queued_messages = Some(vec![]);
        let p = s.pending_send.as_mut().unwrap();
        p.origin = SendOrigin::QueuedComposer;
        p.snapshot.display_content = None;
        p.snapshot.original_text.clear();
        p.attachments.push(json!({"filename":"spec.pdf"}));
    });
    check(&mut rt, "spec.pdf");
    rt.update(|s, _| s.thread = Some("another".into()));
    rt.frame(0.0);
    assert!(rt.find("composer-queue-list").is_none());
}

#[test]
fn composer_queue_button_alt_enter_inline_editor_keys_attachments_and_promote() {
    use crate::model::{QueuedMessage, SendOrigin};
    use rune::{Env, Key, KeyEvent, Mods, Runtime, TextEdit};

    let mut s = State {
        ready: true,
        running: true,
        backend_session: Some(1),
        bots: vec![json!({"id": "b1", "name": "Dev"})],
        selected: Some("b1".into()),
        supplement_task: Some("running".into()),
        follow_up: Some(true),
        composer: TextEdit::new("正在写的草稿"),
        messages: vec![
            json!({
                "id": 10,
                "role": "user",
                "task_id": "q-files",
                "text": "",
                "attachments": [
                    {"id": "f1", "filename": "design.pdf"},
                    {"id": "f2", "filename": "notes.md"}
                ]
            }),
            json!({
                "id": 11,
                "role": "user",
                "task_id": "q-count",
                "text": "",
                "attachments": [{"id": "f3"}, {"id": "f4"}]
            }),
        ],
        queued_messages: Some(vec![
            QueuedMessage {
                receiving: false,
                task: "q-text".into(),
                text: "稍后执行这条".into(),
                follow_up: None,
                has_attachments: false,
                held: false,
            },
            QueuedMessage {
                receiving: false,
                task: "q-files".into(),
                text: String::new(),
                follow_up: None,
                has_attachments: true,
                held: false,
            },
            QueuedMessage {
                receiving: false,
                task: "q-count".into(),
                text: String::new(),
                follow_up: None,
                has_attachments: true,
                held: false,
            },
        ]),
        ..State::default()
    };
    s.attachment_ready.insert(s.draft_key());

    let mut rt = Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            composer(s, &k, false, 960.0, 720.0, 260.0)
        },
        (960.0, 480.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    assert!(rt.find("composer-queue-send").is_some());
    let send_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("send"))
        .expect("send button should render");
    assert_eq!(send_el.label.as_deref(), Some(tr("补充当前任务").as_str()));

    // Attachment filenames and fallback count render on queued rows.
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t == "design.pdf, notes.md"));
    assert!(
        texts
            .iter()
            .any(|t| t == &genmubot_client_core::i18n::t("附件 ({0})", &["2"]))
    );

    let (qx, qy) = rt.find("composer-queue-send").unwrap();
    rt.pointer_down(qx, qy);
    rt.pointer_up(qx, qy);
    rt.frame(0.0);
    assert_eq!(rt.state.panel.as_deref(), Some(SEND_MENU));
    assert!(rt.state.actions.is_empty());
    super::super::panels::close(&mut rt.state);
    rt.frame(0.0);

    // Alt+Enter in composer also queues immediately when running.
    let (ix, iy) = rt.find("input").unwrap();
    rt.pointer_down(ix, iy);
    rt.pointer_up(ix, iy);
    rt.frame(0.0);
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods {
            alt: true,
            ..Mods::default()
        },
    });
    rt.frame(0.0);
    assert!(matches!(
        rt.state.actions.pop(),
        Some(Action::Send {
            origin: SendOrigin::QueuedComposer,
            ..
        })
    ));

    // Inline queue editor supports Escape to cancel and Enter / Cmd+Enter to save.
    let (ex, ey) = rt.find("queue-edit-q-text").unwrap();
    rt.pointer_down(ex, ey);
    rt.pointer_up(ex, ey);
    rt.frame(0.0);
    assert!(rt.state.queue_editor.is_some());
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    assert!(rt.state.queue_editor.is_none());

    let (ex, ey) = rt.find("queue-edit-q-text").unwrap();
    rt.pointer_down(ex, ey);
    rt.pointer_up(ex, ey);
    rt.frame(0.0);
    rt.update(|s, _| {
        s.queue_editor.as_mut().unwrap().text = TextEdit::new("改好的排队消息");
        s.queue_editor.as_mut().unwrap().text.focused = true;
    });
    rt.frame(0.0);
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(0.0);
    assert!(matches!(
        rt.state.actions.pop(),
        Some(Action::Scoped { action, .. })
            if matches!(action.as_ref(), Action::EditQueued { task, content, .. } if task == "q-text" && content == "改好的排队消息")
    ));

    // In "mod" send_key mode, plain Enter inserts a newline instead of saving; Cmd+Enter saves.
    rt.update(|s, _| {
        s.send_key = "mod".into();
        s.queue_editor.as_mut().unwrap().text = TextEdit::new("mod 模式修改");
        s.queue_editor.as_mut().unwrap().text.focused = true;
    });
    rt.frame(0.0);
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(0.0);
    assert!(rt.state.actions.is_empty());
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    });
    rt.frame(0.0);
    assert!(matches!(
        rt.state.actions.pop(),
        Some(Action::Scoped { action, .. })
            if matches!(action.as_ref(), Action::EditQueued { task, content, .. } if task == "q-text" && content == "mod 模式修改")
    ));
    rt.update(|s, _| {
        s.send_key = "enter".into();
        s.queue_editor = None;
    });
    rt.frame(0.0);

    assert!(rt.find("queue-promote-q-text").is_some());
    assert!(rt.find("queue-promote-q-files").is_some());
    let (px, py) = rt.find("queue-promote-q-text").unwrap();
    rt.pointer_down(px, py);
    rt.pointer_up(px, py);
    // Rapid double-click before controller::poll sets s.busy must NOT enqueue a duplicate promote.
    rt.pointer_down(px, py);
    rt.pointer_up(px, py);
    rt.frame(0.0);
    assert_eq!(rt.state.actions.len(), 1);
    assert!(matches!(
        rt.state.actions.pop(),
        Some(Action::Scoped { action, .. })
            if matches!(
                action.as_ref(),
                Action::PromoteQueued { task, expected, .. }
                    if task == "q-text" && expected == "稍后执行这条"
            )
    ));
    // Composer draft and s.edits stay completely untouched.
    assert_eq!(rt.state.composer.text, "正在写的草稿");
    assert!(rt.state.edits.is_empty());

    // Calling promote while busy is a no-op.
    rt.state.busy = true;
    promote_queued_message(&mut rt.state, "q-text", "稍后执行这条");
    assert!(rt.state.actions.is_empty());
    rt.state.busy = false;
}

#[test]
fn up_arrow_in_empty_composer_edits_latest_editable_user_message() {
    use rune::{Env, Key, KeyEvent, Runtime, TextEdit};

    let mut s = State {
        ready: true,
        backend_session: Some(1),
        bots: vec![json!({"id": "b1", "name": "Dev"})],
        selected: Some("b1".into()),
        messages: vec![
            json!({"id": 1, "role": "user", "text": "上一条问题", "task_id": "t1", "task_status": "completed"}),
            json!({"id": 2, "role": "assistant", "text": "回答", "task_id": "t1", "task_status": "completed"}),
        ],
        ..State::default()
    };
    s.attachment_ready.insert(s.draft_key());
    let snapshot = crate::composition::SendSnapshot::retry(
        crate::composition::Scope::new(1, "b1", None),
        &json!({"id": 1, "kind": "user_message", "content": "上一条问题"}),
    )
    .unwrap();
    s.retry_sources.insert("t1".into(), snapshot);

    let mut rt = Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            composer(s, &k, false, 960.0, 720.0, 260.0)
        },
        (960.0, 320.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    let (ix, iy) = rt.find("input").unwrap();
    rt.pointer_down(ix, iy);
    rt.pointer_up(ix, iy);
    rt.frame(0.0);

    // Pressing Up in an empty composer starts editing the latest turn.
    rt.key(KeyEvent::from(Key::Up));
    rt.frame(0.0);
    assert!(rt.state.editing_current_turn());
    assert_eq!(rt.state.composer.text, "上一条问题");
    assert!(rt.state.composer.focused);

    // Cancel edit, type text, and verify Up does not hijack a non-empty composer.
    rt.update(|s, _| {
        s.cancel_edit_turn();
        s.composer = TextEdit::new("已有草稿");
        s.composer.focused = true;
    });
    rt.frame(0.0);
    rt.key(KeyEvent::from(Key::Up));
    rt.frame(0.0);
    assert!(!rt.state.editing_current_turn());
    assert_eq!(rt.state.composer.text, "已有草稿");

    // Staged attachments, staged repositories, or chat_loading must block Up-arrow edit mode.
    rt.update(|s, _| {
        s.composer = TextEdit::new("");
        s.composer.focused = true;
        let key = s.draft_key();
        s.draft_attachments
            .insert(key, vec![json!({"id": "att-1", "filename": "a.png"})]);
    });
    rt.frame(0.0);
    rt.key(KeyEvent::from(Key::Up));
    rt.frame(0.0);
    assert!(!rt.state.editing_current_turn());

    rt.update(|s, _| {
        s.draft_attachments.clear();
        let key = s.draft_key();
        s.draft_repositories.insert(key, vec!["org/repo".into()]);
        s.composer.focused = true;
    });
    rt.frame(0.0);
    rt.key(KeyEvent::from(Key::Up));
    rt.frame(0.0);
    assert!(!rt.state.editing_current_turn());

    rt.update(|s, _| {
        s.draft_repositories.clear();
        s.chat_loading = true;
        s.composer.focused = true;
    });
    rt.frame(0.0);
    rt.key(KeyEvent::from(Key::Up));
    rt.frame(0.0);
    assert!(!rt.state.editing_current_turn());
}

#[test]
fn summary_spoken_facts() {
    let mut rt = rune::Runtime::new(
        State::default(),
        |s, _| {
            let m = json!({"task_id":"t","activity":{"elapsed_secs":12},
                "run_steps":[{"kind":"read","status":"done"}]});
            let k = crate::theme::kit(false);
            task_summary_indexed(s, &m, &k, None, Some("Review"), None).unwrap()
        },
        (380.0, 200.0),
        rune::Env::default(),
    );
    rt.frame(0.0);
    let header = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("plan-done-t"))
        .unwrap();
    let count = genmubot_client_core::i18n::t("{0} 步", &["1"]);
    assert_eq!(
        header.label,
        Some(format!("Review, {}, {count}", duration(12)))
    );
}

#[test]
fn active_clock_freezes_and_resumes_without_charging_for_approval() {
    let mut run = json!({"started_ms":1000,"waiting_since_ms":2000});
    for now in [2000, 10000, 90000] {
        assert_eq!(active_seconds(&run, now), Some(1));
    }
    run["waiting_since_ms"] = Value::Null;
    run["waited_ms"] = json!(88000);
    assert_eq!(active_seconds(&run, 91000), Some(2));
    assert_eq!(active_seconds(&Value::Null, 91000), None);
}

#[test]
fn elapsed_timer_stays_in_the_sidebar_before_and_during_streaming() {
    use rune::{Env, Runtime, Tx};

    let started_rfc = "2026-12-08T00:00:00Z";
    let started_ms = chrono::DateTime::parse_from_rfc3339(started_rfc)
        .unwrap()
        .timestamp_millis();
    let s = State {
        ready: true,
        running: true,
        bots: vec![json!({"id": "b1", "name": "Dev"})],
        selected: Some("b1".into()),
        thinking: vec![("t-live".into(), "b1".into(), String::new())],
        task_clock_ms: started_ms + 12_000,
        messages: vec![json!({
            "id": 1,
            "role": "user",
            "task_id": "t-live",
            "text": "开始干活",
            "created_at": started_rfc,
        })],
        ..State::default()
    };

    let mut rt = Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            col()
                .child(thinking_rows(s, &k, 720.0))
                .children(super::super::chat_side::activity(s, &k))
        },
        (720.0, 240.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    assert!(rt.find("plan-t-live").is_some());
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    let expected_12s = genmubot_client_core::i18n::t("用时 {0}", &[&duration(12)]);
    assert!(texts.iter().any(|t| t.contains(&expected_12s)));

    // Advancing task_clock_ms updates the elapsed display.
    rt.update(|s, _| s.task_clock_ms = started_ms + 65_000);
    rt.frame(0.0);
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    let expected_65s = genmubot_client_core::i18n::t("用时 {0}", &[&duration(65)]);
    assert!(texts.iter().any(|t| t.contains(&expected_65s)));

    rt.update(|s, _| {
        s.messages.push(json!({"id": 2, "role": "assistant", "task_id": "t-live", "streaming": true, "text": "开始了"}));
    });
    rt.frame(0.);
    assert!(rt.find("thinking-t-live").is_some());
    assert!(rt.find("thinking-elapsed-t-live").is_none());
    assert!(rt.find("plan-t-live").is_some());

    // poll_task_time returns false when not thinking.
    let mut idle = State::default();
    let mut tx = Tx::default();
    assert!(!poll_task_time(&mut idle, &mut tx));
}

#[test]
fn the_chat_and_the_bot_list_line_up() {
    use rune::{Env, Runtime};
    for avatars in [true, false] {
        let mut s = State::default();
        crate::fixtures::chat(&mut s);
        s.avatars_owner = avatars;
        s.boot["owner_avatar"] = json!("");
        let mut rt = Runtime::new(s, crate::view::view, (1440.0, 900.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let all = |key: &str| -> Vec<[f32; 4]> {
            rt.elements()
                .iter()
                .filter(|e| e.key.as_deref() == Some(key))
                .map(|e| e.rect)
                .collect()
        };
        let one = |key: &str| all(key)[0];
        let near = |a: f32, b: f32, what: &str| assert!((a - b).abs() < 0.6, "{what}: {a} and {b}");
        let composer = one("composer");
        let bubbles = all("message-bubble");
        let (said, reply) = (bubbles[0], bubbles[1]);
        near(reply[0], composer[0], "reply and composer, left");
        near(
            said[0] + said[2],
            composer[0] + composer[2],
            "owner and composer, right",
        );
        let day = one("message-day");
        near(
            day[0] + day[2] / 2.0,
            composer[0] + composer[2] / 2.0,
            "date and composer",
        );
        if avatars {
            let face = one("message-owner-avatar");
            near(
                face[1] + face[3] / 2.0,
                said[1] + said[3] / 2.0,
                "avatar and one line",
            );
        }
        let (panel, row) = (one("bot-panel"), one("bot-fixture-work"));
        near(
            row[0] - panel[0],
            panel[0] + panel[2] - row[0] - row[2],
            "list insets",
        );
    }
}

/// The less room there is, the less the toolbar says, down to nothing but its keys. Every key
/// stays, and so does that the team reads the conversation.
#[test]
fn the_toolbar_drops_words_to_fit_and_never_a_key() {
    let mut s = State::default();
    crate::fixtures::chat_dev_corner(&mut s);
    s.backend_session = Some(1);
    let id = s.selected.clone().unwrap();
    let bot = s.bots.iter_mut().find(|bot| bot["id"] == id).unwrap();
    bot["team"] = json!({"role": "admin", "department": ""});
    s.threads = vec![json!({"id": "saved", "title": "本周计划", "pending_approvals": 3})];
    s.virtual_browser = Some(json!({"active": true, "url": "https://example.com", "held": true}));
    let mut rt = rune::Runtime::new(
        s,
        // The test hands the room over in a field nothing here reads.
        |s: &State, _| {
            row().children(corner_tools(
                s,
                &crate::theme::kit(false),
                1000.0,
                s.chat_side_drawn,
            ))
        },
        (1000.0, 60.0),
        rune::Env::new(false, 1.0),
    );
    let words = [
        "dev-capsule-pull",
        "dev-repo-name",
        "chat-side-browser-page",
        "chat-conversation",
    ];
    let mut said = Vec::new();
    for room in (320..=760).step_by(10) {
        rt.update(|s, _| s.chat_side_drawn = room as f32);
        rt.frame(0.0);
        for key in [
            "chat-side-toggle",
            CONTEXT_MENU,
            "chat-side-tab-changes",
            "chat-side-tab-terminal",
            "chat-side-tab-browser",
            MORE_MENU,
        ] {
            assert!(rt.find(key).is_some(), "{key} in {room}");
        }
        let hint = tr("团队可见");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(&hint))
        );
        let [_, _, wide, _] = rt.presented("chat-tools").unwrap().0;
        assert!(wide <= room as f32 + 0.5, "{wide} in {room}");
        let now = words.map(|key| rt.find(key).is_some());
        if said.last() != Some(&now) {
            said.push(now);
        }
    }
    assert_eq!(said.first(), Some(&[false; 4]));
    assert_eq!(said.last(), Some(&[true; 4]));
}

/// A queued row says what it waits for beside its keys, which are a reply row's size, and no
/// line over the list says it again.
#[test]
fn a_queued_row_names_its_state_beside_small_keys() {
    use rune::{Env, Runtime};
    let mut s = State {
        ready: true,
        fixture: true,
        ..State::default()
    };
    crate::fixtures::chat_gallery_page(&mut s, Some("4"));
    let mut rt = Runtime::new(
        s,
        |s, _| {
            col()
                .w_full()
                .children(queued_messages(s, &crate::theme::kit(false), false))
        },
        (720.0, 300.0),
        Env::default(),
    );
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let rect = |key: &str| rt.presented(key).unwrap().0;
    let (state, promote, edit, cancel) = (
        rect("queue-state-t4"),
        rect("queue-promote-t4"),
        rect("queue-edit-t4"),
        rect("queue-cancel-t4"),
    );
    let queued = tr("已排队");
    let said: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| e.text.as_deref() == Some(queued.as_str()))
        .collect();
    assert_eq!(said.len(), 1);
    assert!(state[0] + state[2] <= promote[0] && promote[0] + promote[2] <= edit[0]);
    for key in [promote, edit, cancel] {
        assert_eq!(key[3], 24.0);
    }
    assert_eq!(rect("queued-t4")[3], 30.0);
}

#[test]
fn private_invite_does_not_offer_the_shared_main_or_count_its_cards() {
    let one = json!({"id":"tb1","team":{"role":"member","private":true,"private_only":true}});
    let s = State {
        selected: Some("tb1".into()),
        bots: vec![one.clone()],
        private_thread: Some("u-person-tb1".into()),
        main_pending_approvals: 3,
        ..State::default()
    };
    let choices = conversation_choices(&s, "tb1");
    assert_eq!(choices, vec![(None, None)]);
    assert_eq!(choice_title(&s, 0, None, None), tr("私密对话"));
    assert_eq!(choice_pending_approvals(&s, Some(&one), 0, None, None), 0);
}

#[test]
fn employee_on_shared_main_thread_still_sees_new_thread_and_opens_private_conversation() {
    let bot = json!({"id": "tb1", "team": {"role": "member", "private": true, "department": ""}});
    let s = State {
        ready: true,
        selected: Some("tb1".into()),
        thread: Some(crate::composition::SHARED_CHAT_THREAD.into()),
        private_thread: Some("u-tanaka-tb1".into()),
        bots: vec![bot.clone()],
        ..State::default()
    };
    assert!(s.chat_only());
    assert!(can_start_thread(&s, Some(&bot)));
    assert!(super::thread_menus::more_menu_flags(&s, Some(&bot), false).new_thread);

    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            col()
                .children(super::thread_menus::thread_menu(s, &k, false).map(|m| m.build(&k)))
                .children(super::thread_menus::more_menu(s, 1180.0, false).map(|m| m.build(&k)))
        },
        (400.0, 600.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("thread-menu-new").is_some());
    assert!(rt.find("thread-new").is_some());

    rt.state.new_thread().unwrap();
    let created = rt.state.thread.as_deref().unwrap();
    assert!(
        created.starts_with("u-tanaka-tb1-") && created.len() > "u-tanaka-tb1-".len(),
        "expected private thread prefix, got {created}"
    );
}
