use super::*;
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde_json::json;

/// A page as `POST /api/space/live/join` gives it.
pub(crate) fn replica(text: &str) -> Replica {
    let doc = collab::load(Kind::Page, text).unwrap();
    Replica::join(&json!({
        "generation": "g", "kind": "page", "writable": true, "seq": 0, "peers": [],
        "state": B64.encode(collab::state(&doc)),
    }))
    .unwrap()
}

/// Someone else makes the page say `new`.
fn others(r: &Replica, new: &str) {
    let other = collab::doc();
    collab::apply(&other, &collab::state(&r.doc)).unwrap();
    collab::apply(&r.doc, &collab::set(&other, Kind::Page, new).unwrap()).unwrap();
}

fn opened(r: &mut Replica) -> Editor {
    let mut ed = Editor::default();
    sync(&mut ed, r);
    ed
}

#[test]
fn the_caret_stays_beside_its_words_when_someone_types_before_it() {
    let mut r = replica("一\n二三\n");
    let mut ed = opened(&mut r);
    let at = "一\n二".len();
    ed.edit.set_selection(at, at + "三".len());
    assert!(sync(&mut ed, &mut r).caret.is_some());
    others(&r, "零一\n甲二三\n");
    let out = sync(&mut ed, &mut r);
    assert!(out.redraw && !out.dirty);
    assert_eq!(ed.edit.text, "零一\n甲二三\n");
    let at = "零一\n甲二".len();
    assert_eq!((ed.edit.anchor, ed.edit.focus), (at, at + "三".len()));
    assert_eq!(&ed.edit.text[ed.edit.anchor..ed.edit.focus], "三");
}

#[test]
fn typing_while_someone_else_types_keeps_both_and_the_caret_after_what_was_typed() {
    let mut r = replica("早上好\n晚安\n");
    let mut ed = opened(&mut r);
    others(&r, "早上好\n晚安\n再见\n");
    let at = "早上好".len();
    ed.edit.set_caret(at);
    ed.edit.insert("！");
    let out = sync(&mut ed, &mut r);
    assert!(out.dirty && out.caret.is_some());
    assert_eq!(r.text(), "早上好！\n晚安\n再见\n");
    assert_eq!(ed.edit.text, r.text());
    assert_eq!(ed.edit.focus, "早上好！".len());
}

#[test]
fn undo_takes_back_what_was_typed_here_and_not_the_others_words() {
    let mut r = replica("一\n");
    let mut ed = opened(&mut r);
    ed.edit.set_caret("一".len());
    ed.edit.insert("二");
    sync(&mut ed, &mut r);
    others(&r, "一二\n三\n");
    sync(&mut ed, &mut r);
    assert!(ed.undo(&r.doc).undo());
    sync(&mut ed, &mut r);
    assert_eq!(ed.edit.text, "一\n三\n");
}

#[test]
fn a_read_only_page_puts_back_what_was_typed() {
    let mut r = replica("一\n");
    r.writable = false;
    let mut ed = opened(&mut r);
    ed.edit.insert("二");
    let out = sync(&mut ed, &mut r);
    assert!(!out.dirty);
    assert_eq!(ed.edit.text, "一\n");
}

#[test]
fn what_was_typed_goes_in_alone_when_others_typed_in_two_places() {
    let mut r = replica("a\nb\nc\n");
    let mut ed = opened(&mut r);
    others(&r, "X\na\nb\nc\nY\n");
    ed.edit.set_caret("a\nb".len());
    ed.edit.insert("!");
    assert!(sync(&mut ed, &mut r).dirty);
    assert_eq!(r.text(), "X\na\nb!\nc\nY\n");
    assert_eq!(ed.edit.focus, "X\na\nb!".len());
}

#[test]
fn a_caret_moved_since_it_was_posted_stays_where_it_was_moved() {
    let mut r = replica("一\n二\n");
    let mut ed = opened(&mut r);
    ed.edit.set_caret("一".len());
    sync(&mut ed, &mut r);
    // Moved by hand, then someone types above before the next sync.
    ed.edit.set_caret("一\n二".len());
    others(&r, "零\n一\n二\n");
    let out = sync(&mut ed, &mut r);
    let at = "零\n一\n二".len();
    assert_eq!((ed.edit.anchor, ed.edit.focus), (at, at));
    assert!(out.caret.is_some());
}

#[test]
fn what_was_typed_before_a_rejoin_goes_where_it_was_typed() {
    let mut r = replica("a\nb\nc\n");
    let mut ed = opened(&mut r);
    ed.edit.set_caret("a\nb".len());
    ed.edit.insert("!");
    // The server opened the file again, someone else's line already in it.
    r.doc = collab::load(Kind::Page, "a\nb\nc\nY\n").unwrap();
    assert!(sync(&mut ed, &mut r).dirty);
    assert_eq!(r.text(), "a\nb!\nc\nY\n");
    assert_eq!(ed.edit.text, r.text());
    assert_eq!(ed.edit.focus, "a\nb!".len());
    // ⌘Z takes back what was typed, not the rejoined document's line.
    assert!(ed.undo(&r.doc).undo());
    sync(&mut ed, &mut r);
    assert_eq!(ed.edit.text, "a\nb\nc\nY\n");
    assert!(ed.undo(&r.doc).redo());
    sync(&mut ed, &mut r);
    // A change after it maps by the new history.
    others(&r, "0\na\nb!\nc\nY\n");
    sync(&mut ed, &mut r);
    assert_eq!(ed.edit.focus, "0\na\nb!".len());
}

#[test]
fn a_shift_by_text_puts_a_place_inside_a_change_at_its_edge() {
    assert_eq!(shift("abcd", "aXYd", 2, false), 1);
    assert_eq!(shift("abcd", "aXYd", 2, true), 3);
    assert_eq!(shift("abcd", "aXYZd", 3, false), 4);
}

#[test]
fn return_in_a_list_starts_the_next_item_and_an_empty_one_ends_the_list() {
    let after = |text: &str| continued(text, text.len());
    assert_eq!(after("- 苹果"), Some((8, 8, "\n- ".into())));
    assert_eq!(after("  * 苹果"), Some((10, 10, "\n  * ".into())));
    assert_eq!(after("9. 九"), Some((6, 6, "\n10. ".into())));
    assert_eq!(after("1) 一"), Some((6, 6, "\n2) ".into())));
    assert_eq!(after("- [x] 做完了"), Some((15, 15, "\n- [ ] ".into())));
    // An empty item: its start goes, and nothing else.
    assert_eq!(after("- 苹果\n- "), Some((9, 11, String::new())));
    assert_eq!(after("- [ ] "), Some((0, 6, String::new())));
    // Not a list, or the caret still in the item's start: a plain line break.
    assert_eq!(after("普通的一行"), None);
    assert_eq!(after("-不是列表"), None);
    assert_eq!(after("2026. 年"), Some((9, 9, "\n2027. ".into())));
    assert_eq!(continued("- 苹果", 1), None);
}

#[test]
fn images_standing_alone_on_a_line_are_cut_out_of_the_words() {
    let text = "开头\n![门店](门店.jpg)\n中间\n```\n![不算](代码.png)\n```\n![](<粘贴 2.png>)\n![外面](../a.png)\n";
    assert_eq!(
        blocks(text),
        vec![
            Ok("开头".into()),
            Err("门店.jpg".into()),
            Ok("中间\n```\n![不算](代码.png)\n```".into()),
            Err("粘贴 2.png".into()),
            Ok("![外面](../a.png)".into()),
        ]
    );
    // Only the fence that opened the code closes it.
    let nested = "````\n```\n![](例.png)\n````\n~~~\n```\n![](例.png)\n~~~\n";
    assert_eq!(blocks(nested), vec![Ok(nested.trim_end().into())]);
}

#[test]
fn an_at_before_the_caret_is_a_name_being_typed() {
    assert_eq!(
        notes::typing("请 @小", "请 @小".len()),
        Some(("请 ".len(), "小"))
    );
    assert_eq!(notes::typing("@", 1), Some((0, "")));
    assert_eq!(notes::typing("@小森 你好", "@小森 你好".len()), None);
    assert_eq!(notes::typing("没有", 6), None);
    let told = notes::told("mine/周报.md", "第一行\n第二行", "@Genmubot 看看");
    assert!(
        told.contains("「周报.md」")
            && told.contains("> 第一行\n> 第二行")
            && told.ends_with("@Genmubot 看看"),
        "{told}"
    );
}

#[test]
fn return_in_code_and_links_defined_elsewhere_on_the_page() {
    // Inside a closed fence still counts as code up to the caret; after it does not.
    let block = "```\nlet a = 1;\n```";
    assert!(in_code(&block[.."```\nlet a".len()]));
    assert!(!in_code(block));
    assert_eq!(
        references("[说明][r]\n\n[r]: https://example.com\n```\n[x]: 不算\n```\n"),
        "[r]: https://example.com\n"
    );
}

#[test]
fn a_list_stays_one_block_across_its_blank_lines() {
    let text = "1. 一\n\n1. 二\n\n   接着二\n\n段落";
    let words: Vec<_> = spans(text).into_iter().map(|(a, b)| &text[a..b]).collect();
    assert_eq!(words, ["1. 一\n\n1. 二\n\n   接着二", "段落"]);
    let text = "段落\n\n  缩进的不算列表";
    assert_eq!(spans(text).len(), 2);
}

#[test]
fn enter_mirrors_first_and_clamps_stale_or_non_utf8_spans() {
    let mut r = replica("甲\n\n乙");
    let mut ed = opened(&mut r);
    enter(&mut ed, (0, "甲".len()));
    ed.block.insert("一");
    // Switching blocks before poll keeps what was typed in the previous block.
    enter(&mut ed, ("甲\n\n".len(), "甲\n\n乙".len()));
    assert_eq!(ed.edit.text, "甲一\n\n乙");

    // Non-UTF-8 boundaries, out-of-bounds, reversed ranges, and empty text must not panic.
    ed.edit.replace_text("你好");
    ed.block.focused = false;
    for stale in [(1, 5), (100, 200), (5, 2)] {
        enter(&mut ed, stale);
        assert_eq!(ed.span, (0, "你好".len()));
        assert_eq!(ed.block.text, "你好");
    }
    ed.edit.replace_text(String::new());
    ed.block.focused = false;
    enter(&mut ed, (4, 8));
    assert_eq!(ed.span, (0, 0));
    assert_eq!(ed.block.text, "");
}

#[test]
fn ime_preedit_prevents_stepping_across_or_joining_blocks() {
    let path = "mine/周报.md";
    let mut s = State::default();
    scene(&mut s, path, "甲\n\n乙", &[]);
    let ed = s.pages.get_mut(path).unwrap();
    let second = ("甲\n\n".len(), "甲\n\n乙".len());
    enter(ed, second);
    ed.block.set_caret(0);
    ed.block
        .ime(&rune::Ime::Preedit("ni".into(), None, Vec::new()));

    assert!(!across(&mut s, path, &rune::Key::Backspace, false));
    assert_eq!(s.pages[path].edit.text, "甲\n\n乙");
    assert_eq!(s.pages[path].span, second);

    assert!(!across(&mut s, path, &rune::Key::Up, false));
    assert!(s.pages[path].nudge.is_none());

    // Even a queued nudge must not step across blocks while IME preedit is active.
    s.pages.get_mut(path).unwrap().nudge = Some((true, 0));
    assert!(!poll(&mut s));
    assert_eq!(s.pages[path].block.text, "乙");
    assert!(s.pages[path].nudge.is_none());
}

#[test]
fn a_word_being_composed_and_what_was_typed_before_it_stay_in_their_block() {
    let path = "mine/周报.md";
    let theirs = "zero\n\none\n\ntwo";
    let preedit = |word: &str| rune::Ime::Preedit(word.into(), None, Vec::new());
    // The server that comes back went on with the page, or started and read it again.
    for restarted in [false, true] {
        let mut s = State::default();
        scene(&mut s, path, "one\n\ntwo", &[]);
        enter(s.pages.get_mut(path).unwrap(), (5, 8));
        let key = |s: &mut State, event: rune::Ime| {
            s.pages.get_mut(path).unwrap().block.ime(&event);
            poll(s);
        };
        // The link of the next session takes the page over, and is not here yet.
        let shared = s.documents[path].shared.clone();
        let mut replica = shared.lock().unwrap().replica.take().unwrap();
        key(&mut s, rune::Ime::Commit("你".into()));
        key(&mut s, preedit("hao"));
        if restarted {
            replica.doc = collab::load(Kind::Page, theirs).unwrap();
        } else {
            others(&replica, theirs);
        }
        shared.lock().unwrap().replica = Some(replica);
        poll(&mut s);
        poll(&mut s);
        assert!(s.pages[path].block.preedit().is_some());
        key(&mut s, rune::Ime::Commit("好".into()));
        let ed = &s.pages[path];
        assert_eq!(ed.edit.text, format!("{theirs}你好"), "{restarted}");
        assert_eq!(ed.block.text, "two你好");
        let shared = s.documents[path].shared.lock().unwrap();
        assert_eq!(shared.replica.as_ref().unwrap().text(), ed.edit.text);
    }
}

#[test]
fn memory_scope_and_capacity_detect_near_limit_for_memory_shared_and_persona() {
    let mem = memory_scope("bots/b1/memory").expect("bot memory scope");
    assert_eq!(mem.scope, "bot:b1:MEMORY.md");
    assert_eq!(mem.bot.as_deref(), Some("b1"));
    assert!(!mem.shared && !mem.persona);

    let shared = memory_scope("shared").expect("shared memory scope");
    assert_eq!(shared.scope, "shared");
    assert!(shared.bot.is_none() && shared.shared && !shared.persona);

    let persona = memory_scope("bots/b1/persona").expect("bot persona scope");
    assert_eq!(persona.scope, "bot:b1:AGENTS.md");
    assert!(persona.persona);

    assert!(memory_scope("mine/notes.md").is_none());
    assert!(memory_scope("bots/b1/skills/deploy.md").is_none());

    let under = memory_capacity(&mem, &"a".repeat(MEMORY_WARN_BYTES - 1));
    assert!(!under.near_limit && !under.over_prompt_limit);
    assert_eq!(under.display_limit, MEMORY_PROMPT_LIMIT);

    let near = memory_capacity(&mem, &"a".repeat(MEMORY_WARN_BYTES));
    assert!(near.near_limit && !near.over_prompt_limit);

    let over = memory_capacity(&shared, &"a".repeat(MEMORY_PROMPT_LIMIT + 1));
    assert!(over.near_limit && over.over_prompt_limit);

    let persona_cap = memory_capacity(&persona, &"a".repeat(MEMORY_PROMPT_LIMIT + 100));
    assert!(!persona_cap.near_limit && !persona_cap.over_prompt_limit);
    assert_eq!(persona_cap.display_limit, MEMORY_MAX_BYTES);
}

#[test]
fn memory_page_shows_capacity_warning_compaction_and_inline_history_drawer() {
    use rune::{Env, Runtime};

    fn unwrap(action: &Action) -> &Action {
        match action {
            Action::Scoped { action, .. } => action.as_ref(),
            other => other,
        }
    }

    const PATH: &str = "bots/b1/memory";
    let mut s = State {
        ready: true,
        backend_session: Some(1),
        bots_loaded: true,
        bots: vec![json!({"id": "b1", "name": "小助", "main": true})],
        ..State::default()
    };
    let big_memory = "重要事实记录\n".repeat(400);
    assert!(big_memory.len() >= MEMORY_WARN_BYTES);
    scene(&mut s, PATH, &big_memory, &[]);
    s.space.live = Some(PATH.into());

    let mut rt = Runtime::new(
        s,
        |s, _| super::super::card(s, &crate::theme::kit(false)),
        (720.0, 640.0),
        Env::new(false, 1.0),
    );
    rt.set_system_reduced_motion(true);
    rt.frame(0.0);

    assert!(rt.find("memory-capacity-meter").is_some());
    assert!(rt.find("memory-capacity-warning").is_some());
    assert!(
        rt.find("memory-compact").is_none(),
        "warning banner already shows the compact action when near the limit"
    );
    assert!(rt.find("memory-compact-banner").is_some());
    assert!(rt.find("memory-history-drawer").is_none());

    fn click(rt: &mut Runtime<State>, key: &str) {
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    // Toggle inline history drawer open -> dispatches ReadPanel for /memory/history?scope=...
    click(&mut rt, "memory-history-toggle");

    let expected_history = memory_history_path("bot:b1:MEMORY.md");
    assert!(rt.state.actions.iter().any(|action| {
        matches!(unwrap(action), Action::ReadPanel(p) if p == &expected_history)
    }));
    assert!(rt.find("memory-history-drawer").is_some());

    // Populate snapshots in panel_cache -> renders snapshot list & restore action.
    rt.update(|s, _| {
        s.actions.clear();
        s.panel_cache.insert(
            expected_history.clone(),
            json!({
                "scope": "bot:b1:MEMORY.md",
                "bytes": big_memory.len(),
                "prompt_limit": 8192,
                "limit": 65536,
                "near_limit": true,
                "snapshots": [
                    {
                        "id": 11,
                        "source": "owner",
                        "created_at": "2026-12-07T10:00:00Z",
                        "bytes": 1200,
                        "preview": "第一版记忆内容",
                        "text": "第一版记忆内容"
                    },
                    {
                        "id": 12,
                        "source": "bot",
                        "created_at": "2026-12-07T11:00:00Z",
                        "bytes": 2400,
                        "preview": "Bot 自动补充的记忆",
                        "text": "Bot 自动补充的记忆"
                    },
                    {
                        "id": 13,
                        "source": "before_restore",
                        "created_at": "2026-12-07T12:00:00Z",
                        "bytes": 3200,
                        "preview": "恢复前自动备份",
                        "text": "恢复前自动备份"
                    }
                ]
            }),
        );
    });
    rt.settle_all();
    rt.frame(0.0);

    assert!(rt.find("memory-snapshot-11").is_some());
    assert!(rt.find("memory-snapshot-12").is_some());
    assert!(rt.find("memory-snapshot-13").is_some());

    click(&mut rt, "memory-restore-11");

    let reply_path = rt
        .state
        .actions
        .iter()
        .find_map(|action| match unwrap(action) {
            Action::Team {
                path,
                change: TeamChange::Post(body),
                reply: TeamReply::Inline(reply),
            } if path == "/memory/restore"
                && body["scope"] == "bot:b1:MEMORY.md"
                && body["snapshot_id"] == 11 =>
            {
                Some(reply.clone())
            }
            _ => None,
        });
    let reply_path = reply_path.expect("restore should POST /memory/restore");

    // Restore completion refreshes both the opened page and history.
    rt.update(|s, _| {
        s.actions.clear();
        assert!(memory_restore_answered(
            s,
            &reply_path,
            &Ok(json!({"ok": true, "text": "第一版记忆内容"})),
        ));
    });
    assert!(
        rt.state
            .actions
            .iter()
            .any(|action| { matches!(unwrap(action), Action::OpenDocument(p) if p == PATH) })
    );
    assert!(rt.state.actions.iter().any(|action| {
        matches!(unwrap(action), Action::ReadPanel(p) if p == &expected_history)
    }));

    // Both memory actions run in place, even with an unrelated draft open.
    rt.update(|s, _| {
        scene(s, PATH, &big_memory, &[]);
        s.space.begin(s.backend_session);
        s.space.live = Some(PATH.into());
        s.actions.clear();
        s.composer = TextEdit::new("未发的消息");
    });
    click(&mut rt, "memory-compact-banner");
    assert_eq!(rt.state.composer.text, "未发的消息");
    assert_eq!(rt.state.panel.as_deref(), Some(super::super::CARD));
    assert_eq!(rt.state.selected, None);
    assert!(
        rt.state
            .actions
            .iter()
            .any(|a| matches!(unwrap(a), Action::Space(_)))
    );
}

#[test]
fn a_persona_past_8_kb_warns_that_some_engines_read_only_the_start() {
    use rune::{Env, Runtime};

    const PATH: &str = "bots/b1/persona";
    let warning = tr("人格超过 8 KB，有的引擎只读得到前 8 KB，重要的写在前面。");
    // The guide trims the persona before it cuts it at 8 KB, so a trailing newline is not cut.
    for (persona, warns) in [
        ("a".repeat(MEMORY_PROMPT_LIMIT - 1), false),
        ("a".repeat(MEMORY_PROMPT_LIMIT), false),
        ("a".repeat(MEMORY_PROMPT_LIMIT) + "\n", false),
        ("a".repeat(MEMORY_PROMPT_LIMIT + 1), true),
        ("a".repeat(MEMORY_MAX_BYTES * 3 / 4), true),
    ] {
        let mut s = State {
            ready: true,
            backend_session: Some(1),
            bots_loaded: true,
            bots: vec![json!({"id": "b1", "name": "小助", "main": true})],
            ..State::default()
        };
        scene(&mut s, PATH, &persona, &[]);
        s.space.live = Some(PATH.into());
        let mut rt = Runtime::new(
            s,
            |s, _| view(s, &crate::theme::kit(false), PATH),
            (720.0, 640.0),
            Env::new(false, 1.0),
        );
        rt.set_system_reduced_motion(true);
        rt.frame(0.0);
        let case = persona.len();
        let shows = |words: &str| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(words))
        };
        assert_eq!(
            rt.find("memory-capacity-warning").is_some(),
            warns,
            "{case}"
        );
        assert_eq!(shows(&warning), warns, "{case}");
        // Memory compaction is for memory, not for a persona.
        assert!(rt.find("memory-compact-banner").is_none(), "{case}");
        assert!(rt.find("memory-compact").is_none(), "{case}");
        let kb = format!("{:.1}", persona.len() as f64 / 1024.0);
        assert!(shows(&format!("{kb} KB\u{2003}64 KB")), "{case}");
    }
}

#[test]
fn compact_waits_for_the_saved_live_page_without_overwriting_a_new_edit() {
    use super::super::{Op, Reply, receive};
    use rune::{Env, Runtime};
    let mut s = State {
        ready: true,
        backend_session: Some(9),
        bots_loaded: true,
        bots: vec![json!({"id":"first","main":true}), json!({"id":"other"})],
        selected: Some("other".into()),
        composer: TextEdit::new("unfinished"),
        ..State::default()
    };
    let path = "shared";
    s.space.begin(s.backend_session);
    scene(&mut s, path, "abc abc", &[]);
    s.space.live = Some(path.into());
    let mut rt = Runtime::new(
        s,
        |s, _| super::super::card(s, &crate::theme::kit(false)),
        (390.0, 500.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let (x, y) = rt.find("memory-compact").unwrap();
    let (_, meter_y) = rt.find("memory-capacity-meter").unwrap();
    assert!(
        y - meter_y >= 24.0,
        "the narrow toolbar must clear the capacity label"
    );
    let history_pos = rt.find("memory-history-toggle").unwrap();
    let copy_pos = rt.find("page-copy").unwrap();
    assert!(
        [x, history_pos.0, copy_pos.0]
            .into_iter()
            .all(|center| (16.0..374.0).contains(&center))
    );
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(compacting(&rt.state, path));
    assert_eq!(rt.find("memory-compact"), Some((x, y)));
    assert_eq!(rt.find("memory-history-toggle"), Some(history_pos));
    assert_eq!(rt.find("page-copy"), Some(copy_pos));
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.label.as_deref() == Some(&tr("正在处理")))
    );
    let s = &mut rt.state;
    compact_memory(s, path);
    assert_eq!(s.space.pending.len(), 1);
    let request = s.space.pending[0].clone();
    assert!(matches!(&request.op, Op::CompactMemory { path, bot, base }
            if path == "shared" && bot == "first" && &**base == "abc abc"));
    assert!(!s.actions.iter().any(|a| matches!(a, Action::Send { .. })));
    let history = memory_history_path("shared");
    s.panel_cache.insert(history.clone(), json!({}));
    let reply = || Ok(Reply::Json(json!({"ok":true,"changed":true})));
    assert!(receive(s, request.clone(), reply()));
    assert!(!s.panel_cache.contains_key(&history));
    assert!(compacting(s, path));
    assert_eq!(s.pages[path].edit.text, "abc abc");
    others(
        s.documents[path]
            .shared
            .lock()
            .unwrap()
            .replica
            .as_ref()
            .unwrap(),
        "abc",
    );
    poll(s);
    assert!(!compacting(s, path));
    assert_eq!(s.pages[path].edit.text, "abc");
    assert!(!receive(s, request, reply()));
    // The live update may also arrive before the HTTP response.
    compact_memory(s, path);
    let request = s.space.pending[0].clone();
    others(
        s.documents[path]
            .shared
            .lock()
            .unwrap()
            .replica
            .as_ref()
            .unwrap(),
        "newer",
    );
    poll(s);
    assert!(receive(s, request, reply()));
    assert!(!compacting(s, path));
    assert_eq!(s.pages[path].edit.text, "newer");
    // A failed live connection replaces the pending indicator with a retryable error.
    compact_memory(s, path);
    let request = s.space.pending[0].clone();
    assert!(receive(s, request, reply()));
    assert!(compacting(s, path));
    s.documents[path].shared.lock().unwrap().error = Some("offline".into());
    assert!(poll(s));
    assert!(!compacting(s, path));
    compact_memory(s, path);
    assert!(s.space.pending.is_empty());
    s.documents[path].shared.lock().unwrap().error = None;
    compact_memory(s, path);
    let request = s.space.pending[0].clone();
    assert!(receive(s, request, Err("retry".into())));
    assert!(!compacting(s, path));
    assert_eq!(s.space.error.as_deref(), Some("retry"));
    assert_eq!(s.pages[path].edit.text, "newer");
    assert_eq!(s.selected.as_deref(), Some("other"));
    assert_eq!(s.composer.text, "unfinished");
    compact_memory(s, path);
    assert!(s.space.error.is_none());
    let request = s.space.pending[0].clone();
    s.space.begin(Some(10));
    assert!(!receive(s, request, reply()));
    assert!(!compacting(s, path));
}

#[test]
fn memory_restore_after_navigating_away_does_not_reopen_zombie_doc_and_reset_clears_restoring() {
    const PATH: &str = "bots/b1/memory";
    let mut s = State {
        ready: true,
        backend_session: Some(1),
        ..State::default()
    };
    scene(&mut s, PATH, "旧内容", &[]);
    s.space.live = Some(PATH.into());
    {
        let ed = s.pages.entry(PATH.into()).or_default();
        ed.history_open = true;
        ed.restoring = Some(11);
    }
    let reply_path = memory_restored_reply(PATH, "bot:b1:MEMORY.md");
    let history_path = memory_history_path("bot:b1:MEMORY.md");
    s.panel_cache
        .insert(history_path.clone(), json!({"snapshots": []}));

    // User navigates away / closes the document while restore is in flight.
    super::super::close(&mut s, PATH);
    s.space.live = Some("mine/other.md".into());
    s.actions.clear();

    assert!(memory_restore_answered(
        &mut s,
        &reply_path,
        &Ok(json!({"ok": true, "text": "恢复后的内容"})),
    ));
    assert!(
        !s.documents.contains_key(PATH) && !s.opening.contains(PATH),
        "restore after navigating away must not reopen a zombie live doc"
    );
    assert!(
        s.actions.is_empty(),
        "restore after navigating away must not dispatch OpenDocument or ReadPanel"
    );
    assert!(
        !s.panel_cache.contains_key(&history_path),
        "stale history cache should be invalidated when drawer is not live"
    );
    assert_eq!(s.pages.get(PATH).and_then(|ed| ed.restoring), None);

    // Pre-dispatch failure clears `restoring` and surfaces the error.
    s.pages.entry(PATH.into()).or_default().restoring = Some(12);
    let restore_action = Action::Team {
        path: "/memory/restore".into(),
        change: TeamChange::Post(json!({"scope": "bot:b1:MEMORY.md", "snapshot_id": 12})),
        reply: TeamReply::Inline(reply_path),
    };
    assert!(
        crate::controller::MutationJob::from_action(Some(&s), 1, restore_action).fail(
            &mut s,
            "后台连接已结束。",
            false,
        )
    );
    assert_eq!(s.pages.get(PATH).and_then(|ed| ed.restoring), None);
    assert_eq!(s.space.error.as_deref(), Some("后台连接已结束。"));

    // Session reset in space::poll clears `restoring`.
    s.backend_session = Some(1);
    let _ = super::super::poll(&mut s, &mut rune::Tx::default());
    s.pages.entry(PATH.into()).or_default().restoring = Some(13);
    s.backend_session = None;
    s.ready = false;
    let _ = super::super::poll(&mut s, &mut rune::Tx::default());
    assert_eq!(s.pages.get(PATH).and_then(|ed| ed.restoring), None);
}

#[test]
fn compaction_bot_strictly_targets_scoped_bot_and_excludes_room_special_and_team_bots() {
    let bot_scope = memory_scope("bots/b2/memory").unwrap();
    let shared_scope = memory_scope("shared").unwrap();

    // Missing target bot must NEVER fall back to main/reader.
    let s = State {
        bots: vec![json!({"id": "main", "name": "主助手", "main": true})],
        selected: Some("main".into()),
        ..State::default()
    };
    assert_eq!(compaction_bot(&s, &bot_scope), None);

    // Room and special (`special`) target bots are excluded.
    for excluded in [
        json!({"id": "b2", "name": "协作", "provider": "room"}),
        json!({"id": "b2", "name": "小猫", "special": "cat"}),
    ] {
        let s = State {
            bots: vec![
                json!({"id": "main", "name": "主助手", "main": true}),
                excluded,
            ],
            selected: Some("main".into()),
            ..State::default()
        };
        assert_eq!(compaction_bot(&s, &bot_scope), None);
    }

    // Shared memory compaction excludes special, room, and team bots.
    let only_excluded_for_shared = State {
        bots: vec![
            json!({"id": "cat", "name": "小猫", "special": "cat", "main": true}),
            json!({"id": "team1", "name": "团队助手", "team": "t1"}),
            json!({"id": "room1", "name": "群", "provider": "room"}),
        ],
        selected: Some("team1".into()),
        ..State::default()
    };
    assert_eq!(
        compaction_bot(&only_excluded_for_shared, &shared_scope),
        None
    );

    // Valid personal bot is chosen for shared memory; valid target bot is chosen for its own memory.
    let valid = State {
        bots: vec![
            json!({"id": "team1", "name": "团队助手", "team": "t1"}),
            json!({"id": "b2", "name": "研发助手"}),
        ],
        ..State::default()
    };
    assert_eq!(compaction_bot(&valid, &bot_scope).as_deref(), Some("b2"));
    assert_eq!(compaction_bot(&valid, &shared_scope).as_deref(), Some("b2"));
}

#[test]
fn read_only_memory_page_hides_restore_and_compaction_controls() {
    use rune::{Env, Runtime};

    const PATH: &str = "bots/b1/memory";
    let mut s = State {
        ready: true,
        backend_session: Some(1),
        bots_loaded: true,
        bots: vec![json!({"id": "b1", "name": "小助", "main": true})],
        ..State::default()
    };
    let big_memory = "重要事实记录\n".repeat(400);
    scene(&mut s, PATH, &big_memory, &[]);
    s.space.live = Some(PATH.into());
    if let Some(link) = s.documents.get(PATH)
        && let Some(replica) = link.shared.lock().unwrap().replica.as_mut()
    {
        replica.writable = false;
    }
    s.pages.entry(PATH.into()).or_default().history_open = true;
    s.panel_cache.insert(
        memory_history_path("bot:b1:MEMORY.md"),
        json!({
            "snapshots": [{
                "id": 21,
                "source": "owner",
                "created_at": "2026-12-07T10:00:00Z",
                "bytes": 1000,
                "preview": "只读快照"
            }]
        }),
    );

    let mut rt = Runtime::new(
        s,
        |s, _| super::super::card(s, &crate::theme::kit(false)),
        (720.0, 640.0),
        Env::new(false, 1.0),
    );
    rt.set_system_reduced_motion(true);
    rt.frame(0.0);

    assert!(rt.find("memory-capacity-warning").is_some());
    assert!(rt.find("memory-compact").is_none());
    assert!(rt.find("memory-compact-banner").is_none());
    assert!(rt.find("memory-history-drawer").is_some());
    assert!(rt.find("memory-snapshot-21").is_some());
    assert!(rt.find("memory-restore-21").is_none());
}

#[test]
fn memory_page_shows_capacity_bar_copy_button_and_widescreen_toc() {
    use rune::{Env, Runtime};

    const PATH: &str = "bots/b1/memory";
    let md = "# 记忆\n\n## 服务器信息\n\n- 东京节点\n\n## 站点与域名\n\n- warpkl\n\n### 子域名\n\n- pre\n";
    let mut s = State {
        ready: true,
        backend_session: Some(1),
        bots_loaded: true,
        bots: vec![json!({"id": "b1", "name": "小助", "main": true})],
        ..State::default()
    };
    scene(&mut s, PATH, md, &[]);
    s.space.live = Some(PATH.into());

    // Narrow viewport (< 920pt): capacity bar & copy button present, TOC hidden.
    let mut narrow = Runtime::new(
        s,
        |s, _| super::super::card(s, &crate::theme::kit(false)),
        (720.0, 640.0),
        Env::new(false, 1.0),
    );
    narrow.set_system_reduced_motion(true);
    narrow.frame(0.0);
    narrow.frame(0.0);
    assert!(narrow.find("memory-capacity-bar").is_some());
    assert!(narrow.find("page-copy").is_some());
    assert!(narrow.find("page-toc").is_none());

    let mut s2 = State {
        ready: true,
        backend_session: Some(1),
        bots_loaded: true,
        bots: vec![json!({"id": "b1", "name": "小助", "main": true})],
        ..State::default()
    };
    scene(&mut s2, PATH, md, &[]);
    s2.space.live = Some(PATH.into());
    let mut wide = Runtime::new(
        s2,
        |s, _| super::super::card(s, &crate::theme::kit(false)),
        (1080.0, 720.0),
        Env::new(false, 1.0),
    );
    wide.set_system_reduced_motion(true);
    wide.frame(0.0);
    wide.frame(0.0);
    assert!(wide.find("page-toc").is_some());
    let scroll_rect = wide
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("page-scroll"))
        .expect("page-scroll")
        .rect;
    assert!(
        scroll_rect[3] > 200.0,
        "widescreen page-scroll must fill available height, got {scroll_rect:?}"
    );
    assert!(
        wide.find("page-toc-0").is_none(),
        "redundant # 记忆 skipped from TOC"
    );
    assert!(wide.find("page-toc-1").is_some());
    assert!(wide.find("page-toc-3").is_some());
    assert!(wide.find("page-toc-5").is_some());

    // Clicking a TOC item marks it active.
    let (x, y) = wide.find("page-toc-3").unwrap();
    wide.pointer_down(x, y);
    wide.pointer_up(x, y);
    wide.frame(0.0);
    assert_eq!(wide.state.pages[PATH].active_toc, Some(3));

    // Clicking Copy sets the copied marker for this page.
    let (cx, cy) = wide.find("page-copy").unwrap();
    wide.pointer_down(cx, cy);
    wide.pointer_up(cx, cy);
    wide.frame(0.0);
    assert!(wide.state.copied(&format!("page-copy:{PATH}")));
}

#[test]
fn memory_page_groups_h2_sections_into_editable_cards_while_regular_docs_stay_paper() {
    use rune::{Env, Runtime};

    const MEM: &str = "bots/b1/memory";
    let md = "# 记忆\n\n## 东京服务器\n\n- 主机名 demo-1\n\n## 项目与站点\n\n- Example Game\n";
    let mut s = State {
        ready: true,
        backend_session: Some(1),
        bots_loaded: true,
        bots: vec![json!({"id": "b1", "name": "小助", "main": true})],
        ..State::default()
    };
    scene(&mut s, MEM, md, &[]);
    s.space.live = Some(MEM.into());

    let mut rt = Runtime::new(
        s,
        |s, _| view(s, &crate::theme::kit(false), MEM),
        (1080.0, 720.0),
        Env::new(false, 1.0),
    );
    rt.set_system_reduced_motion(true);
    rt.frame(0.0);
    rt.frame(0.0);

    assert!(rt.find("page-block-0").is_none());
    assert!(rt.find("memory-section-card-0").is_some());
    assert!(rt.find("memory-section-card-1").is_some());
    assert!(rt.find("page-block-1").is_some());
    assert!(rt.find("page-block-2").is_some());
    assert!(rt.find("page-toc").is_some());

    // The blocks are in the Tab order: Space on one starts writing, as a press does.
    rt.set_full_keyboard_access(true);
    rt.window_focus(true);
    let key = |key| rune::KeyEvent {
        key,
        mods: rune::Mods::default(),
    };
    for _ in 0..12 {
        rt.key(key(rune::Key::Tab));
        rt.frame(0.0);
        rt.key(key(rune::Key::Text(" ".into())));
        rt.frame(0.0);
        if rt.find("page-field").is_some() {
            break;
        }
    }
    assert!(
        rt.find("page-field").is_some(),
        "no block takes the keyboard"
    );
    rt.state.pages.get_mut(MEM).unwrap().block.focused = false;
    rt.frame(0.0);

    // Clicking a section body block enters inline editing directly without a hover edit button.
    assert!(rt.find("memory-section-edit-0").is_none());
    let (ex, ey) = rt.find("page-block-2").expect("section first body block");
    rt.pointer_down(ex, ey);
    rt.pointer_up(ex, ey);
    rt.frame(0.0);
    assert!(rt.find("page-field").is_some());
    assert_eq!(rt.state.pages[MEM].block.text, "- 主机名 demo-1");

    // Regular markdown documents keep the unified paper canvas (no memory section cards).
    const DOC: &str = "mine/notes.md";
    let mut doc_state = State {
        ready: true,
        backend_session: Some(1),
        ..State::default()
    };
    scene(&mut doc_state, DOC, md, &[]);
    doc_state.space.live = Some(DOC.into());
    let mut doc_rt = Runtime::new(
        doc_state,
        |s, _| view(s, &crate::theme::kit(false), DOC),
        (1080.0, 720.0),
        Env::new(false, 1.0),
    );
    doc_rt.set_system_reduced_motion(true);
    doc_rt.frame(0.0);
    doc_rt.frame(0.0);
    assert!(doc_rt.find("memory-section-card-0").is_none());
    assert!(doc_rt.find("page-block-0").is_some());
    assert!(doc_rt.find("page-toc").is_some());
}

#[test]
fn a_diff_line_shows_a_list_dash_as_a_bullet_and_keeps_task_boxes_and_headings() {
    assert_eq!(bulleted("- 登录页改版上线"), "• 登录页改版上线");
    assert_eq!(bulleted("  * nested"), "  • nested");
    assert_eq!(bulleted("+ plus"), "• plus");
    assert_eq!(bulleted("- [ ] open task"), "- [ ] open task");
    assert_eq!(bulleted("- [x] done task"), "- [x] done task");
    assert_eq!(bulleted("## 标题"), "## 标题");
    assert_eq!(bulleted("**bold** words"), "**bold** words");
    assert_eq!(bulleted("---"), "---");
}

/// Code is one block typed into as written: Return keeps the indent and the file's line ends,
/// and nothing in it is taken for Markdown.
#[test]
fn a_code_file_is_typed_into_as_written() {
    let path = "mine/config.yaml";
    let mut s = State::default();
    scene(&mut s, path, "# a\r\n\r\nlist:\r\n  - one\r\n", &[]);
    let ed = s.pages.get_mut(path).unwrap();
    assert_eq!(ed.block.text, "# a\r\n\r\nlist:\r\n  - one\r\n");
    ed.block.focused = true;
    let at = "# a\r\n\r\nlist:\r\n  - one".len();
    ed.block.set_caret(at);
    newline(&mut s, path);
    s.pages.get_mut(path).unwrap().block.insert("two");
    assert!(across(&mut s, path, &rune::Key::Tab, false));
    let said = "# a\r\n\r\nlist:\r\n  - one\r\n  two  \r\n";
    let now = |s: &State| {
        let shared = s.documents[path].shared.lock().unwrap();
        shared.replica.as_ref().unwrap().text()
    };
    assert_eq!(now(&s), said);
    assert!(!across(&mut s, path, &rune::Key::Up, false));
    undo(&mut s, path, false);
    assert_eq!(
        now(&s),
        "# a\r\n\r\nlist:\r\n  - one\r\n",
        "typed in one go"
    );
    assert_eq!(indent("a\n\tb"), "\t");
    assert_eq!(indent("a\n    b"), "    ");
    assert_eq!(indent("a"), "  ");
}

#[test]
fn page_edit_actions_have_names() {
    use rune::{Env, Runtime, rune_a11y::Action::Click, rune_json::Value as Node};

    fn name(node: &Node, key: &str) -> Option<String> {
        if node["key"] == key && node["role"] == "button" {
            return node["name"].as_str().map(str::to_owned);
        }
        node["children"]
            .as_array()?
            .iter()
            .find_map(|n| name(n, key))
    }

    const PATH: &str = "mine/notes.md";
    let mut s = State::default();
    scene(&mut s, PATH, "## Plans\n\nReview", &[]);
    let mut rt = Runtime::new(
        s,
        |s, _| view(s, &crate::theme::kit(false), PATH),
        (480.0, 800.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    rt.frame(0.0);
    let tree = rt.accessibility_json();
    let edit = tr("编辑");
    assert_eq!(name(&tree, "page-block-0"), Some(format!("{edit}, Plans")));
    assert_eq!(name(&tree, "page-block-1"), Some(format!("{edit}, Review")));
    assert_eq!(name(&tree, "page-end"), Some(tr("继续写")));
    for (key, words) in [("page-block-0", "## Plans"), ("page-end", "Review")] {
        assert!(rt.accessibility_action(key, Click, None));
        rt.frame(0.0);
        let block = &rt.state.pages[PATH].block;
        assert!(block.focused);
        assert_eq!(block.text, words);
        assert_eq!(block.focus, words.len());
    }
}

#[test]
fn a_press_below_the_code_writes_at_its_end() {
    use rune::{Env, Runtime};
    const PATH: &str = "mine/a.json";
    let mut s = State::default();
    scene(&mut s, PATH, "{}\n", &[]);
    let mut rt = Runtime::new(
        s,
        |s, _| view(s, &crate::theme::kit(false), PATH),
        (900.0, 640.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let nodes = rt.accessibility_tree().nodes;
    assert!(nodes.iter().any(|(_, node)| {
        node.author_id() == Some("page-field") && node.label() == Some("a.json")
    }));
    assert!(nodes.iter().all(|(_, node)| {
        node.role() != rune::rune_a11y::Role::Button || node.label().is_some_and(|s| !s.is_empty())
    }));
    let (x, y) = rt.find("page-code").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.1);
    let ed = &rt.state.pages[PATH];
    assert!(ed.block.focused);
    assert_eq!(ed.block.focus, 3);
}
