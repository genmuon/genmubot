use super::*;
use serde_json::json;

/// Shared non-`State` host for `selection_bar` tests so they reuse a single `Runtime<TestHost>`
/// monomorphization instead of stamping out five separate `Runtime<S>` copies.
#[derive(Default)]
struct TestHost {
    look: State,
    boxes: Vec<[f32; 4]>,
    bot: String,
    answer: Answer,
    asking: bool,
    edit: TextEdit,
    notice: Option<String>,
    actions: Vec<Do>,
    pressed: Vec<String>,
}

/// Where `layer` puts the bar for words in `boxes`, in a 600 by 400 window.
pub(super) fn placed(boxes: &[[f32; 4]]) -> Option<[f32; 4]> {
    fn view(h: &TestHost, _: &mut rune::Cx<TestHost>) -> El {
        let k = crate::theme::with_system(&h.look, false);
        let bar = layer(&h.look, &k, [600.0, 400.0], &h.boxes);
        rune::el().w_full().h_full().children(bar)
    }
    let host = TestHost {
        look: State {
            selection_bar: defaults(),
            selection: Some("words".into()),
            ..Default::default()
        },
        boxes: boxes.to_vec(),
        ..Default::default()
    };
    let mut rt = rune::Runtime::new(host, view, (600.0, 400.0), rune::Env::new(false, 1.0));
    rt.frame(0.0);
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("selection-bar"))
        .map(|e| e.rect)
}

#[test]
fn the_bar_sits_above_the_words_under_them_near_the_top_and_goes_when_they_leave() {
    // Two lines: the bar is over the box around both, its left at theirs.
    let bar = placed(&[[120.0, 200.0, 200.0, 18.0], [100.0, 218.0, 80.0, 18.0]]).unwrap();
    assert_eq!([bar[0], bar[1] + bar[3]], [100.0, 194.0]);
    // No room above: under the words.
    let bar = placed(&[[120.0, 20.0, 40.0, 18.0]]).unwrap();
    assert_eq!(bar[1], 44.0);
    // From near the top to past the bottom: kept in the window.
    let bar = placed(&[[120.0, 20.0, 200.0, 18.0], [100.0, 38.0, 200.0, 500.0]]).unwrap();
    assert_eq!(bar[1] + bar[3], 392.0);
    // Near the right edge: kept in the window.
    let bar = placed(&[[580.0, 200.0, 10.0, 18.0]]).unwrap();
    assert!(bar[0] + bar[2] <= 600.0, "{bar:?}");
    // Scrolled out of the window, or no longer drawn: no bar.
    assert!(placed(&[[120.0, -60.0, 40.0, 18.0]]).is_none());
    assert!(placed(&[[120.0, 460.0, 40.0, 18.0]]).is_none());
    assert!(placed(&[]).is_none());
}

#[test]
fn old_picks_keep_only_their_first_ask() {
    let picks = ["translate", "bot:b", "ask", "bot:c", "copy"].map(String::from);
    assert_eq!(one_ask(picks.to_vec()), ["translate", "bot:b", "copy"]);
}

#[test]
fn copy_preserves_selection() {
    fn view(s: &State, _: &mut rune::Cx<State>) -> El {
        let k = crate::theme::with_system(s, false);
        col()
            .child(
                col().key("messages").selection_group(true).child(
                    text(s.status.clone())
                        .key("sample")
                        .selectable(true)
                        .h(28.0),
                ),
            )
            .children(
                s.selection
                    .as_deref()
                    .and_then(|words| bar(s, &k, words, None, vec![])),
            )
            .on_selection_change(|s: &mut State, change, _| heard(s, change))
    }
    let words = format!("  {}  ", "季度目标".repeat(3000));
    let s = State {
        status: words.clone(),
        selection_bar: vec!["copy".into()],
        ..Default::default()
    };
    let clipboard = rune::clipboard::memory();
    let mut rt = rune::Runtime::new(s, view, (420.0, 160.0), rune::Env::new(false, 1.0));
    rt.use_clipboard(&clipboard);
    rt.frame(0.0);
    let sample = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("sample"))
        .unwrap();
    let end = words.len();
    rt.update(move |_, tx| tx.select_text(sample.path, 0..end));
    rt.frame(0.0);
    rt.frame(0.0);
    assert_eq!(rt.selected_text().as_deref(), Some(words.as_str()));
    assert_eq!(rt.state.selection.as_deref().map(str::len), Some(end));
    let (x, y) = rt.find("selection-copy").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert_eq!(
        clipboard.text().as_deref().map(String::as_str),
        Some(words.as_str())
    );
}

#[test]
fn oversized_cjk_selection_and_search_truncate_cleanly_on_a_char_boundary() {
    let mut s = State {
        backend_session: Some(1),
        bots: vec![json!({"id": "b", "name": "Bot"})],
        ..Default::default()
    };
    let huge = format!("  {}  ", "季度目标".repeat(3000));
    assert!(huge.len() > MAX_SELECTION_BYTES);
    assert_eq!(clip(huge.trim(), MAX_SELECTION_BYTES).len(), 31_998);

    quote(&mut s, "b", &huge, Some("计划.md".into()), None);
    let quoted = s
        .selected_references()
        .reply
        .expect("selection is quoted")
        .text;
    assert_eq!(quoted.len(), 31_998);
    assert!(quoted.len() <= MAX_SELECTION_BYTES);
    assert!(quoted.ends_with("季度"));

    run(&mut s, &mut rune::Tx::default(), "search", &huge, None);
    let opened = s.actions.iter().find_map(|action| match action {
        Action::OpenUrl(url) => Some(url.as_str()),
        Action::Scoped { action, .. } => match action.as_ref() {
            Action::OpenUrl(url) => Some(url.as_str()),
            _ => None,
        },
        _ => None,
    });
    let parsed = url::Url::parse(opened.expect("search opens a URL")).unwrap();
    let query = parsed
        .query_pairs()
        .find(|(k, _)| k == "q")
        .map(|(_, v)| v.into_owned())
        .unwrap();
    assert_eq!(query.len(), 1_998);
    assert!(query.len() <= MAX_SEARCH_BYTES);
    assert!(query.ends_with("季度"));
}

#[test]
fn asking_from_another_app_refuses_vault_commands_without_queuing_them() {
    let mut s = State {
        backend_session: Some(1),
        ready: true,
        composer: rune::TextEdit::new("原有草稿"),
        ..Default::default()
    };
    let command = "存入保险箱 密码：synthetic-only";
    let id = next_aside_id();
    let notice = tr("此对话无法存入保险箱");
    assert_eq!(
        ask_aside(&mut s, id, "b", "词", command, true),
        Err(notice.clone())
    );
    assert_eq!(
        ask_aside(&mut s, id, "b", command, "解释一下", true),
        Err(notice)
    );
    assert!(s.actions.is_empty() && s.aside.is_none());
    assert_eq!(s.composer.text, "原有草稿");
}

#[test]
fn asking_from_another_app_sends_beside_the_draft_and_reads_back_the_reply() {
    let mut s = State {
        backend_session: Some(1),
        bots: vec![json!({"id": "b", "name": "Bot"})],
        selected: Some("b".into()),
        composer: rune::TextEdit::new("没写完的草稿"),
        busy: true,
        ..Default::default()
    };
    let id = next_aside_id();
    // While another change is on its way the controller would drop it: the window is told.
    assert!(ask_aside(&mut s, id, "b", " 相場 ", "翻译成中文", true).is_err());
    assert!(s.actions.is_empty() && s.aside.is_none());

    // Onboarding or disabled local runners refuse cleanly; legacy sleeping_bots does not.
    (s.busy, s.ready) = (false, true);
    s.onboarding = crate::onboarding::Onboarding::desktop();
    assert!(ask_aside(&mut s, id, "b", " 相場 ", "翻译成中文", true).is_err());
    s.onboarding = crate::onboarding::Onboarding::default();
    s.boot = json!({"runners": [{"id": "codex", "enabled": false}]});
    assert!(ask_aside(&mut s, id, "b", " 相場 ", "翻译成中文", true).is_err());
    s.boot = Value::Null;

    // Pre-existing messages quoting the same words must not flash before the new turn lands.
    let quoting = |task: &str| json!({"role":"user","text":"翻译成中文","task_id":task,"reply":{"from":"selection","text":"相場"}});
    s.messages = vec![
        json!({"role":"assistant","text":"更早的回复"}),
        quoting("old"),
        json!({"role":"assistant","text":"旧的一次"}),
    ];

    ask_aside(&mut s, id, "b", " 相場 ", "翻译成中文", true).unwrap();
    // A second queued Action::Send while the first is still pending is refused cleanly.
    assert!(ask_aside(&mut s, id, "b", " 相場 ", "再问一句", false).is_err());
    assert!(
        answer(&s).unwrap().rows.is_empty(),
        "stale earlier replies for the same words do not flash before the new turn arrives"
    );

    // The backend's answer waits for the window: only its own session's send key matches.
    outcome(&mut s, "island:x", Err("别的".into()));
    outcome(
        &mut s,
        &format!("selection:{}:b", id + 99),
        Err("旧卡".into()),
    );
    assert_eq!(s.aside.as_ref().unwrap().outcome, None);
    outcome(&mut s, &format!("selection:{id}:b"), Err("发不出去".into()));
    assert_eq!(
        s.aside.as_ref().unwrap().outcome,
        Some(Err("发不出去".into()))
    );
    assert_eq!(s.composer.text, "没写完的草稿", "the draft is left alone");
    let sent = s.actions.iter().find_map(|action| match action {
        Action::Send {
            origin, snapshot, ..
        } => Some((origin, snapshot.payload())),
        _ => None,
    });
    let (origin, payload) = sent.expect("asked at once");
    assert!(matches!(origin, crate::model::SendOrigin::Widget));
    assert_eq!(payload["reply"]["text"], "相場");
    assert_eq!(payload["reply"]["from"], "selection");

    // Retry succeeds, and a SessionReset while pending fails cleanly without sticking.
    s.actions.clear();
    ask_aside(&mut s, id, "b", " 相場 ", "翻译成中文", true).unwrap();
    fail_pending(&mut s, "后台重启");
    assert_eq!(
        s.aside.as_ref().unwrap().outcome,
        Some(Err("后台重启".into()))
    );
    s.actions.clear();
    ask_aside(&mut s, id, "b", " 相場 ", "翻译成中文", true).unwrap();
    let key = format!("selection:{id}:b");
    outcome_with_task(&mut s, &key, Ok(()), Some("new".into()));

    s.messages.push(quoting("new"));
    s.messages
        .push(json!({"role":"assistant","text":"行情","streaming":true}));
    s.running = true;
    let answer = answer(&s).expect("its chat is open");
    assert_eq!(
        answer.rows,
        vec![
            (true, "翻译成中文".to_owned(), false),
            (false, "行情".to_owned(), true)
        ],
        "from the new turn on"
    );
    assert!(answer.replying);
    s.selected = Some("other".into());
    assert!(
        super::answer(&s).is_none(),
        "another chat says nothing of it"
    );
}

#[test]
fn popup_window_in_non_state_runtime_handles_markdown_links_code_copy_and_notice_without_panicking()
{
    fn popup_view(p: &TestHost, _: &mut rune::Cx<TestHost>) -> El {
        let k = crate::theme::with_system(&p.look, false);
        let w = Window {
            bot: "b",
            words: "selected text",
            quick_ask: false,
            answer: &p.answer,
            sent: true,
            asking: false,
            edit: &p.edit,
            size: [392.0, 312.0],
            notice: p.notice.as_deref(),
        };
        window(
            &p.look,
            &k,
            w,
            |p: &mut TestHost| &mut p.edit,
            |p: &mut TestHost, what| p.actions.push(what),
        )
    }

    fn click_at(rt: &mut rune::Runtime<TestHost>, x: f32, y: f32) {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    let look = State {
        bots: vec![json!({"id": "b", "name": "Bot"})],
        ..Default::default()
    };
    let reply = "[docs](https://example.com/guide)\n\n```rust\nfn hi() {}\n```";
    let state = TestHost {
        look,
        answer: Answer {
            rows: vec![
                (true, "解释一下".into(), false),
                (false, reply.into(), false),
            ],
            replying: false,
        },
        edit: TextEdit::default(),
        notice: Some("发不出去".into()),
        ..Default::default()
    };
    let clipboard = rune::clipboard::memory();
    let mut rt = rune::Runtime::new(
        state,
        popup_view,
        (420.0, 360.0),
        rune::Env::new(false, 1.0),
    );
    rt.use_clipboard(&clipboard);
    rt.frame(0.0);

    for words in ["selected text", "解释一下"] {
        let path = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some(words))
            .unwrap()
            .path;
        rt.update(move |_, tx| tx.select_text(path, 0..words.len()));
        rt.frame(0.0);
        assert_eq!(rt.selected_text().as_deref(), Some(words));
    }
    rt.update(|_, tx| tx.clear_text_selection());
    rt.frame(0.0);

    // 1. Click the Markdown link: must route through Do::OpenUrl without panicking.
    let link = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref().is_some_and(|t| t.contains("docs")))
        .expect("rendered markdown link");
    click_at(
        &mut rt,
        link.rect[0] + link.rect[2].min(24.0) * 0.5,
        link.rect[1] + link.rect[3] * 0.5,
    );
    assert!(
        rt.state
            .actions
            .contains(&Do::OpenUrl("https://example.com/guide".into())),
        "link click routed to Do::OpenUrl: {:?}",
        rt.state.actions
    );

    // 2. Click the fenced code block Copy button: must copy to clipboard & route Do::Copy.
    let (cx, cy) = rt.find("code-copy-1").expect("code block copy button");
    click_at(&mut rt, cx, cy);
    assert_eq!(
        clipboard.text().as_deref().map(String::as_str),
        Some("fn hi() {}")
    );
    assert!(rt.state.actions.contains(&Do::Copy("fn hi() {}".into())));

    // 3. Click Ask-Cat on the error notice: must route through Do::AskCat without panicking.
    let (nx, ny) = rt
        .find("notice-ask-cat")
        .expect("error notice ask-cat button");
    click_at(&mut rt, nx, ny);
    assert!(
        rt.state
            .actions
            .iter()
            .any(|a| matches!(a, Do::AskCat(q) if q.contains("发不出去"))),
        "notice click routed to Do::AskCat: {:?}",
        rt.state.actions
    );

    // 4. Press Escape on the popup root: routes Do::Close.
    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    assert!(rt.state.actions.contains(&Do::Close));

    // 5. Follow-up `asking: true` renders Working immediately even after an assistant reply,
    //    and the selection bar itself renders Bot avatars safely inside a non-State runtime.
    let mut bar_rt = rune::Runtime::new(
        TestHost {
            look: State {
                bots: vec![json!({"id": "b", "name": "Bot"})],
                selection_bar: defaults(),
                ..Default::default()
            },
            answer: Answer {
                rows: vec![(false, "上一轮回复".into(), false)],
                replying: false,
            },
            ..Default::default()
        },
        |h: &TestHost, _| {
            let k = crate::theme::with_system(&h.look, false);
            let items = buttons_in::<TestHost>(&h.look, &k)
                .into_iter()
                .map(|(id, e)| e.on_press(move |h: &mut TestHost| h.pressed.push(id.clone())))
                .collect();
            let mut root = col();
            if let Some(bar) = frame(&h.look, &k, items) {
                root = root.child(bar);
            }
            root.child(window(
                &h.look,
                &k,
                Window {
                    bot: "b",
                    words: "相場",
                    quick_ask: false,
                    answer: &h.answer,
                    sent: true,
                    asking: true,
                    edit: &h.edit,
                    size: [392.0, 312.0],
                    notice: None,
                },
                |h: &mut TestHost| &mut h.edit,
                |_: &mut TestHost, _| {},
            ))
        },
        (420.0, 420.0),
        rune::Env::new(false, 1.0),
    );
    bar_rt.frame(0.0);
    let (ax, ay) = bar_rt.find("selection-ask").expect("ask bot button");
    bar_rt.pointer_down(ax, ay);
    bar_rt.pointer_up(ax, ay);
    bar_rt.frame(0.0);
    assert_eq!(bar_rt.state.pressed, ["ask"]);
    assert!(
        bar_rt
            .elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(tr("正在处理").as_str())),
        "follow-up asking shows 正在处理 immediately"
    );
}

#[test]
fn quick_ask_submits_without_selected_text_and_reads_streaming_and_followup_replies() {
    let mut s = State {
        backend_session: Some(1),
        ready: true,
        bots: vec![
            json!({"id": "alpha", "name": "Alpha", "used": 2}),
            json!({"id": "beta", "name": "Beta", "used": 9}),
        ],
        selection_bar: vec!["bot:alpha".into()],
        selected: Some("beta".into()),
        composer: rune::TextEdit::new("主窗口草稿"),
        messages: vec![
            json!({"role": "user", "text": "如何写单测", "task_id": "old"}),
            json!({"role": "assistant", "text": "旧回复"}),
        ],
        ..Default::default()
    };
    assert_eq!(
        quick_ask_default_bot(&s),
        Some(("alpha".into(), "Alpha".into()))
    );
    s.selection_bar.clear();
    assert_eq!(
        quick_ask_default_bot(&s),
        Some(("beta".into(), "Beta".into()))
    );

    let id = next_aside_id();
    // Empty selected text must never attach a selection reply quote, even if `quote` is true.
    ask_aside(&mut s, id, "beta", "", "如何写单测", true).unwrap();
    assert_eq!(s.composer.text, "主窗口草稿");
    let payload = s
        .actions
        .iter()
        .find_map(|action| match action {
            Action::Send {
                origin: crate::model::SendOrigin::Widget,
                bot,
                snapshot,
                ..
            } => Some((bot.clone(), snapshot.payload())),
            _ => None,
        })
        .expect("quick-ask queued Action::Send");
    assert_eq!(payload.0, "beta");
    assert!(
        payload.1["reply"].is_null(),
        "quick-ask sends without a selection quote: {:?}",
        payload.1
    );
    // An earlier identical message must not flash.
    assert!(answer(&s).unwrap().rows.is_empty());

    let key = format!("selection:{id}:beta");
    outcome_with_task(&mut s, &key, Ok(()), Some("first".into()));
    s.messages
        .push(json!({"role": "user", "text": "如何写单测", "task_id": "first"}));
    s.messages
        .push(json!({"role": "assistant", "text": "用 #[test]", "streaming": true}));
    s.running = true;
    let streamed = answer(&s).expect("streaming reply visible");
    assert_eq!(
        streamed.rows,
        vec![
            (true, "如何写单测".into(), false),
            (false, "用 #[test]".into(), true),
        ]
    );
    assert!(streamed.replying);

    // A follow-up keeps the first ask anchored so both turns stay visible.
    s.actions.clear();
    ask_aside(&mut s, id, "beta", "", "给个例子", false).unwrap();
    outcome_with_task(&mut s, &key, Ok(()), Some("second".into()));
    s.messages
        .push(json!({"role": "user", "text": "给个例子", "task_id": "second"}));
    s.messages
        .push(json!({"role": "assistant", "text": "fn demo() {}", "streaming": false}));
    s.running = false;
    let final_answer = answer(&s).expect("follow-up reply visible");
    assert_eq!(
        final_answer.rows,
        vec![
            (true, "如何写单测".into(), false),
            (false, "用 #[test]".into(), true),
            (true, "给个例子".into(), false),
            (false, "fn demo() {}".into(), false),
        ]
    );
    assert!(!final_answer.replying);
}

#[test]
fn quick_ask_popup_ui_supports_bot_switching_multiline_shift_enter_send_and_escape() {
    fn quick_ask_view(h: &TestHost, _: &mut rune::Cx<TestHost>) -> El {
        let k = crate::theme::with_system(&h.look, false);
        window(
            &h.look,
            &k,
            Window {
                bot: &h.bot,
                words: "",
                quick_ask: true,
                answer: &h.answer,
                sent: false,
                asking: h.asking,
                edit: &h.edit,
                size: [432.0, 332.0],
                notice: None,
            },
            |h: &mut TestHost| &mut h.edit,
            |h: &mut TestHost, what| {
                if let Do::SelectBot(ref id) = what {
                    h.bot = id.clone();
                }
                h.actions.push(what);
            },
        )
    }

    let mut edit = TextEdit::new("第一行");
    edit.focused = true;
    let len = edit.text.len();
    edit.set_selection(len, len);
    let host = TestHost {
        look: State {
            bots: vec![
                json!({"id": "alpha", "name": "Alpha"}),
                json!({"id": "beta", "name": "Beta"}),
                json!({"id": "room-1", "name": "Group", "provider": "room"}),
            ],
            ..Default::default()
        },
        bot: "alpha".into(),
        edit,
        ..Default::default()
    };
    let mut rt = rune::Runtime::new(
        host,
        quick_ask_view,
        (460.0, 360.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);

    // Bot selector row shows askable Bots and excludes rooms.
    assert!(rt.find("quick-ask-bots").is_some());
    assert!(rt.find("quick-ask-bot-alpha").is_some());
    assert!(rt.find("quick-ask-bot-beta").is_some());
    assert!(rt.find("quick-ask-bot-room-1").is_none());

    // Clicking Beta selects it.
    let (bx, by) = rt.find("quick-ask-bot-beta").unwrap();
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    rt.frame(0.0);
    assert_eq!(rt.state.bot, "beta");
    assert!(rt.state.actions.contains(&Do::SelectBot("beta".into())));

    // Focus input, Shift+Enter inserts newline without sending, plain Enter sends.
    let (ix, iy) = rt.find("aside-question").unwrap();
    rt.pointer_down(ix, iy);
    rt.pointer_up(ix, iy);
    rt.frame(0.0);
    rt.key(rune::KeyEvent {
        key: rune::Key::Enter,
        mods: rune::Mods {
            shift: true,
            ..Default::default()
        },
    });
    rt.frame(0.0);
    assert!(
        rt.state.edit.text.contains('\n'),
        "{:?}",
        rt.state.edit.text
    );
    assert!(!rt.state.actions.contains(&Do::Send));

    rt.key(rune::KeyEvent {
        key: rune::Key::Enter,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    assert!(rt.state.actions.contains(&Do::Send));

    rt.update(|h, _| {
        h.asking = true;
        h.actions.clear();
    });
    rt.frame(0.0);
    rt.key(rune::KeyEvent {
        key: rune::Key::Enter,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    assert!(!rt.state.actions.contains(&Do::Send), "send is disabled");

    // Open-in-main-window and Escape close controls work.
    let (ox, oy) = rt.find("aside-open").unwrap();
    rt.pointer_down(ox, oy);
    rt.pointer_up(ox, oy);
    rt.frame(0.0);
    assert!(rt.state.actions.contains(&Do::Open));

    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    assert!(rt.state.actions.contains(&Do::Close));
}

#[test]
fn quick_ask_escape_during_ime_preedit_keeps_popup_open_and_preserves_draft() {
    fn ime_view(h: &TestHost, _: &mut rune::Cx<TestHost>) -> El {
        let k = crate::theme::with_system(&h.look, false);
        window(
            &h.look,
            &k,
            Window {
                bot: "alpha",
                words: "",
                quick_ask: true,
                answer: &h.answer,
                sent: false,
                asking: false,
                edit: &h.edit,
                size: [432.0, 332.0],
                notice: None,
            },
            |h: &mut TestHost| &mut h.edit,
            |h: &mut TestHost, what| h.actions.push(what),
        )
    }

    let mut edit = TextEdit::new("保留草稿");
    edit.focused = true;
    let host = TestHost {
        look: State {
            bots: vec![json!({"id": "alpha", "name": "Alpha"})],
            ..Default::default()
        },
        edit,
        ..Default::default()
    };
    let mut rt = rune::Runtime::new(host, ime_view, (460.0, 360.0), rune::Env::new(false, 1.0));
    rt.frame(0.0);

    // Focus input so both `on_input_key` and `body.on_key` see Escape while preedit is set.
    let (ix, iy) = rt.find("aside-question").unwrap();
    rt.pointer_down(ix, iy);
    rt.pointer_up(ix, iy);
    rt.frame(0.0);
    rt.update(|s, _| {
        s.edit.ime(&rune::Ime::Preedit(
            "nihao".into(),
            Some((0, 5)),
            Vec::new(),
        ));
    });
    rt.frame(0.0);

    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    assert!(
        !rt.state.actions.contains(&Do::Close),
        "Escape during IME preedit must not close Quick-Ask: {:?}",
        rt.state.actions
    );
    assert_eq!(rt.state.edit.text, "保留草稿");

    // Clear part-1 preedit before clicking outside the field (clicking away confirms an open
    // composition under Rune's AppKit/Chrome click-away IME rules).
    rt.update(|s, _| {
        s.edit.cancel_composition();
    });
    rt.frame(0.0);

    // Outer `body.on_key` must also ignore Escape while preedit is active (focus a non-input
    // control inside `body` so `on_key` receives Escape without routing through `on_input_key`).
    let (bx, by) = rt.find("quick-ask-bot-alpha").unwrap();
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    rt.frame(0.0);
    // Set preedit directly on state (without a commit clearing unfocused preedit) so
    // `body.on_key`'s defensive guard is exercised directly.
    rt.state.edit.ime(&rune::Ime::Preedit(
        "nihao".into(),
        Some((0, 5)),
        Vec::new(),
    ));
    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    assert!(!rt.state.actions.contains(&Do::Close));
    assert_eq!(rt.state.edit.text, "保留草稿");

    // Once preedit clears, Escape closes Quick-Ask normally.
    rt.update(|s, _| {
        s.edit.cancel_composition();
    });
    rt.frame(0.0);
    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    assert!(rt.state.actions.contains(&Do::Close));
}

#[test]
fn quick_ask_switching_bots_never_flashes_stale_historical_reply_for_same_prompt() {
    let mut s = State {
        backend_session: Some(1),
        ready: true,
        bots: vec![
            json!({"id": "alpha", "name": "Alpha"}),
            json!({"id": "beta", "name": "Beta"}),
        ],
        selected: Some("alpha".into()),
        messages: vec![json!({"role": "user", "text": "alpha msg", "task_id": "t-a1"})],
        ..Default::default()
    };

    let id = next_aside_id();
    ask_aside(&mut s, id, "beta", "", "你好", false).unwrap();

    // Backend accepts the send with a new task id and switches the main chat to `beta`,
    // whose loaded history already contains an older greeting Q&A before the new turn appears.
    outcome_with_task(
        &mut s,
        &format!("selection:{id}:beta"),
        Ok(()),
        Some("t-new-1".into()),
    );
    s.selected = Some("beta".into());
    s.messages = vec![
        json!({"role": "user", "text": "你好", "task_id": "t-old-1"}),
        json!({"role": "assistant", "text": "旧的历史回复", "task_id": "t-old-1"}),
    ];
    let before_new_turn = answer(&s).expect("beta chat is open");
    assert!(
        before_new_turn.rows.is_empty(),
        "historical '你好' reply must never flash before the new turn arrives: {:?}",
        before_new_turn.rows
    );

    // Once the new turn lands, only the new turn's rows appear.
    s.messages
        .push(json!({"role": "user", "text": "你好", "task_id": "t-new-1"}));
    s.messages.push(json!({
        "role": "assistant",
        "text": "新的回复",
        "streaming": true,
        "task_id": "t-new-1",
    }));
    s.running = true;
    let active = answer(&s).expect("new turn visible");
    assert_eq!(
        active.rows,
        vec![
            (true, "你好".into(), false),
            (false, "新的回复".into(), true),
        ]
    );

    s.actions.clear();
    ask_aside(&mut s, id, "beta", "", "你好", false).unwrap();
    outcome_with_task(
        &mut s,
        &format!("selection:{id}:beta"),
        Ok(()),
        Some("t-new-2".into()),
    );
    s.messages
        .push(json!({"role": "user", "text": "你好", "task_id": "t-new-2"}));
    s.messages.push(json!({
        "role": "assistant",
        "text": "第二次回复",
        "streaming": false,
        "task_id": "t-new-2",
    }));
    s.running = false;
    let both_turns = answer(&s).expect("both turns stay visible");
    assert_eq!(
        both_turns.rows,
        vec![
            (true, "你好".into(), false),
            (false, "新的回复".into(), true),
            (true, "你好".into(), false),
            (false, "第二次回复".into(), false),
        ]
    );
}

mod scope_tests {
    use super::*;

    #[test]
    fn two_letters_or_characters_are_worth_a_bar() {
        for (words, worth) in [
            ("ab", true),
            ("翻译", true),
            ("字", false),
            ("a", false),
            ("— …", false),
            ("a, b", true),
        ] {
            assert_eq!(super::worth(words), worth, "{words}");
        }
    }

    #[test]
    fn other_apps_follow_the_list_or_the_held_key() {
        let mut rules = Rules {
            hold: false,
            skipped: vec![
                ("com.apple.Terminal".into(), "Terminal".into()),
                ("com.jetbrains.".into(), "JetBrains".into()),
                ("code.exe".into(), "Visual Studio Code".into()),
            ],
        };
        for (id, allowed) in [
            ("com.apple.Terminal", false),
            ("com.jetbrains.pycharm", false),
            ("Code.exe", false),
            ("com.apple.Safari", true),
            ("winword.exe", true),
        ] {
            assert_eq!(rules.allow(id, false), allowed, "{id}");
        }
        // Held: anywhere, as asked for; not held, nowhere.
        rules.hold = true;
        assert!(rules.allow("com.apple.Terminal", true));
        assert!(!rules.allow("com.apple.Safari", false));
    }

    /// Property tests over random lists, apps and key presses.
    mod properties {
        use super::{Rules, past_keys, worth};
        use proptest::prelude::*;

        fn id() -> impl Strategy<Value = String> {
            prop_oneof![
                "(com|dev|net)\\.[a-zA-Z]{1,6}\\.[a-zA-Z]{1,6}",
                "(com|dev)\\.[a-z]{1,4}\\.",
                "[a-zA-Z0-9]{1,8}\\.exe",
                "\\PC{0,10}",
            ]
        }

        fn rules() -> impl Strategy<Value = Rules> {
            (
                any::<bool>(),
                prop::collection::vec((id(), "[A-Za-z ]{0,8}"), 0..6),
            )
                .prop_map(|(hold, skipped)| Rules { hold, skipped })
        }

        #[derive(Debug, Clone, Copy)]
        enum Event {
            /// ⌘A.
            SelectAll,
            /// The pointer moved or pressed.
            Pointer,
            /// A selection change heard, by the window or a sheet over it.
            Heard(Option<&'static str>),
        }

        /// Hearing a change twice (the window and a sheet both do) is hearing it once; ⌘A's
        /// words never open the bar until the pointer moves; anything else heard opens it.
        /// Exhaustive: `past_keys` only compares words, so two words stand for all; its state is
        /// one of 2 × 3, each reached within two events, so every sequence of up to six covers
        /// every state with every event.
        #[test]
        fn hearing_twice_is_hearing_once_and_select_all_never_opens_the_bar() {
            const EVENTS: [Event; 5] = [
                Event::SelectAll,
                Event::Pointer,
                Event::Heard(None),
                Event::Heard(Some("ab")),
                Event::Heard(Some("翻译")),
            ];
            let mut checked = 0;
            for length in 0..=6u32 {
                for n in 0..EVENTS.len().pow(length) {
                    let events =
                        (0..length).map(|i| EVENTS[n / EVENTS.len().pow(i) % EVENTS.len()]);
                    let mut keys = (false, None);
                    // The words ⌘A selected, while no pointer has moved since.
                    let mut select_all: Option<Option<&str>> = None;
                    for event in events {
                        match event {
                            Event::SelectAll => {
                                keys.0 = true;
                                select_all = None;
                            }
                            Event::Pointer => {
                                keys = (false, None);
                                select_all = None;
                            }
                            Event::Heard(words) => {
                                if keys.0 {
                                    select_all = Some(words);
                                }
                                let once = past_keys(&mut keys, words);
                                let after_once = keys.clone();
                                assert_eq!(once, past_keys(&mut keys, words));
                                assert_eq!(keys, after_once);
                                let from_select_all = select_all == Some(words);
                                assert_eq!(once.is_some(), words.is_some() && !from_select_all);
                                if !from_select_all {
                                    select_all = None;
                                }
                                checked += 1;
                            }
                        }
                    }
                }
            }
            assert!(checked > 10_000, "{checked}");
        }

        proptest! {
            #[test]
            fn held_mode_is_the_key_alone(rules in rules(), id in id(), held in any::<bool>()) {
                let rules = Rules { hold: true, ..rules };
                prop_assert_eq!(rules.allow(&id, held), held);
            }

            /// The leave-out button always takes effect for that app, and lets no other app in.
            #[test]
            fn leaving_an_app_out_only_ever_closes(
                rules in rules(),
                app in id(),
                other in id(),
                held in any::<bool>(),
            ) {
                let rules = Rules { hold: false, ..rules };
                let mut after = rules.clone();
                after.leave_out((app.clone(), "App".into()));
                if !app.is_empty() {
                    prop_assert!(!after.allow(&app, held));
                }
                prop_assert!(!after.allow(&other, held) || rules.allow(&other, held));
                // Pressed again: the list does not grow.
                let mut again = after.clone();
                again.leave_out((app, "App".into()));
                prop_assert_eq!(again.skipped.len(), after.skipped.len());
            }

            /// The list ignores ASCII case, as Windows file names and the default list need.
            #[test]
            fn case_never_matters(rules in rules(), id in id(), held in any::<bool>()) {
                prop_assert_eq!(rules.allow(&id, held), rules.allow(&id.to_ascii_uppercase(), held));
                prop_assert_eq!(rules.allow(&id, held), rules.allow(&id.to_ascii_lowercase(), held));
            }

            /// Saved and read back (selection-rules.json), the rules decide the same.
            #[test]
            fn saved_rules_decide_the_same(rules in rules(), id in id(), held in any::<bool>()) {
                let back: Rules = serde_json::from_str(&serde_json::to_string(&rules).unwrap()).unwrap();
                prop_assert_eq!(back.allow(&id, held), rules.allow(&id, held));
            }

            /// Never a bar for fewer than two letters or characters.
            #[test]
            fn one_character_is_never_worth_a_bar(c in any::<char>(), marks in "[ ,.…—!?]{0,6}") {
                let words = format!("{marks}{c}{marks}");
                prop_assert!(!worth(&words));
            }

            /// Selection bar placement is permutation-invariant over line boxes, returns
            /// `None` whenever the union box has zero overlap with the viewport (including grazing
            /// edges `y1 == 0`, `x1 == 0`, `y0 == view[1]`, `x0 == view[0]`), and stays clamped
            /// inside the viewport vertically.
            #[test]
            fn selection_bar_layer_geometry_is_permutation_invariant_and_hides_zero_overlap(
                x in -100.0f32..700.0,
                y in -100.0f32..500.0,
                w in 1.0f32..250.0,
                h in 1.0f32..80.0,
                dx in -50.0f32..50.0,
                dy in 0.0f32..40.0,
            ) {
                let b1 = [x, y, w, h];
                let b2 = [x + dx, y + dy, w, h];
                let forward = crate::view::selection_bar::tests::placed(&[b1, b2]);
                let reversed = crate::view::selection_bar::tests::placed(&[b2, b1]);
                prop_assert_eq!(forward, reversed);

                let x0 = b1[0].min(b2[0]);
                let y0 = b1[1].min(b2[1]);
                let x1 = (b1[0] + b1[2]).max(b2[0] + b2[2]);
                let y1 = (b1[1] + b1[3]).max(b2[1] + b2[3]);
                let offscreen = y1 <= 0.0 || y0 >= 400.0 || x1 <= 0.0 || x0 >= 600.0;
                prop_assert_eq!(forward.is_none(), offscreen);
                if let Some(bar) = forward {
                    prop_assert!(bar[1] >= 8.0 - 0.01);
                    prop_assert!(bar[1] + bar[3] <= 400.0 - 8.0 + 0.01);
                }
            }
        }
    }
}
