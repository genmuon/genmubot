//! Words people read in cards, forms and dialogs can be selected; the keys around them still press.
use super::*;

fn at(rt: &Runtime<State>, words: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(words) && e.visible[3] > 1.0)
        .unwrap_or_else(|| panic!("missing {words}"))
        .rect
}

/// Drags the mouse from the start of `from` to the end of `to`.
fn drag(rt: &mut Runtime<State>, from: &str, to: &str) {
    let ([x, y, _, h], [ex, ey, ew, eh]) = (at(rt, from), at(rt, to));
    let (start, end) = ((x + 0.5, y + h / 2.0), (ex + ew + 2.0, ey + eh / 2.0));
    rt.pointer_move(start.0, start.1);
    rt.pointer_down(start.0, start.1);
    for step in 1..=4 {
        let part = step as f32 / 4.0;
        rt.pointer_move(
            start.0 + (end.0 - start.0) * part,
            start.1 + (end.1 - start.1) * part,
        );
        rt.frame(0.0);
    }
    rt.pointer_up(end.0, end.1);
    rt.frame(0.0);
}

fn scene(build: impl Fn(&mut State)) -> Runtime<State> {
    let mut s = State::default();
    build(&mut s);
    let mut rt = Runtime::new(s, fixtures::window, (1180.0, 1600.0), Env::new(false, 1.0));
    rt.frame(0.0);
    settle_rt(&mut rt);
    rt
}

/// The words under `root` that no selection reaches, leaving out keys, fields and marks.
fn stuck(rt: &mut Runtime<State>, root: &str) -> Vec<String> {
    let all = rt.elements();
    let up = |i: usize| std::iter::successors(Some(i), |&i| all[i].parent);
    let read: Vec<(String, String)> = (0..all.len())
        .filter(|&i| {
            let e = &all[i];
            e.role == "text"
                && e.visible[2] > 1.0
                && e.visible[3] > 1.0
                && up(i).any(|i| all[i].key.as_deref() == Some(root))
                // The window is dragged by its title.
                && !up(i).any(|i| all[i].key.as_deref() == Some("settings-page-header"))
                // So is a widget's card.
                && !e.parent.is_some_and(|i| {
                    all[i].key.as_deref().is_some_and(|k| k.starts_with("widget-card-"))
                })
                && !up(i).any(|i| {
                    matches!(
                        all[i].role,
                        "button" | "link" | "tab" | "switch" | "combobox" | "textbox" | "img"
                    )
                })
        })
        .filter_map(|i| Some((all[i].path.clone(), all[i].text.clone()?)))
        // A list's own marks are left out of what is copied.
        .filter(|(_, words)| words.chars().any(char::is_alphanumeric))
        .filter(|(_, words)| {
            !words
                .trim_end_matches('.')
                .chars()
                .all(|c| c.is_ascii_digit())
        })
        .collect();
    assert!(!read.is_empty(), "nothing to read under {root}");
    read.into_iter()
        .filter(|(path, words)| {
            let (path, end) = (path.clone(), words.len());
            rt.update(move |_, tx| tx.select_text(path, 0..end));
            rt.frame(0.0);
            rt.selected_text().is_none_or(|picked| picked.is_empty())
        })
        .map(|(path, words)| format!("{words} at {path}"))
        .collect()
}

#[test]
fn every_word_people_read_in_cards_forms_and_dialogs_selects() {
    type Scene = (&'static str, &'static str, fn(&mut State));
    let scenes: [Scene; 9] = [
        ("messages", "reply form", fixtures::reply_form),
        ("messages", "questions", fixtures::questions),
        ("messages", "terminal", fixtures::terminal_handoff),
        ("content-body", "widgets", fixtures::widget_gallery),
        ("settings-modal", "billing", fixtures::billing),
        ("settings-modal", "pull request", fixtures::pull_card),
        ("settings-modal", "usage", fixtures::usage),
        ("release-notes", "release notes", fixtures::release_notes),
        ("chat-side-body", "sidebar", |s| {
            fixtures::chat_gallery(s);
            s.chat_side = true;
            s.developer = true;
        }),
    ];
    for (root, name, build) in scenes {
        let mut rt = scene(build);
        assert_eq!(stuck(&mut rt, root), Vec::<String>::new(), "{name}");
    }
}

#[test]
fn dragging_across_an_answer_selects_it_and_a_click_still_picks_it() {
    let mut rt = scene(fixtures::questions);
    drag(&mut rt, "篮球", "篮球");
    assert_eq!(rt.selected_text().as_deref(), Some("篮球"));
    assert!(rt.state.actions.is_empty(), "a drag is not a pick");
    click(&mut rt, "question-option-q-pick-0-1");
    assert!(
        matches!(rt.state.actions.last(), Some(Action::Answer { answer, .. }) if answer == "篮球")
    );
}

#[test]
fn a_card_in_a_reply_copies_a_name_with_its_value() {
    let mut s = state();
    s.messages[0]["text"] = json!(concat!(
        "```genmubot-card\n",
        r#"{"t":"card","p":{"title":"订单"},"c":[{"t":"pairs","p":{"items":[["编号","A-1024"],["金额","$80"]]}}]}"#,
        "\n```"
    ));
    let mut rt = runtime(s, (1280.0, 860.0));
    drag(&mut rt, "编号", "$80");
    assert_eq!(
        rt.selected_text().as_deref(),
        Some("编号\tA-1024\n金额\t$80")
    );
}

#[test]
fn words_in_a_widget_select_and_its_bare_part_still_carries_the_card() {
    let mut rt = widget_runtime(
        json!({"id":"w","name":"卡","version":"v1"}),
        r#"let n = 0;
widget({ view: () => stack(
  card({ title: "库存" }, rows(row({ title: "苹果", value: "42" }))),
  rows(row({ title: `打开了${n}`, press: () => { n += 1; } })),
) })"#,
    );
    drag(&mut rt, "苹果", "苹果");
    assert_eq!(rt.selected_text().as_deref(), Some("苹果"));
    assert!(rt.state.card_carried.is_none());

    // Between the row's name and its value nothing is written.
    let ([x, y, w, h], [right, ..]) = (at(&rt, "苹果"), at(&rt, "42"));
    let (x, y) = ((x + w + right) / 2.0, y + h / 2.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 24.0, y);
    rt.frame(0.0);
    assert!(rt.state.card_carried.is_some());
    rt.pointer_up(x, y);
    rt.frame(0.0);

    let [x, y, _, h] = at(&rt, "打开了0");
    rt.pointer_down(x + 4.0, y + h / 2.0);
    rt.pointer_up(x + 4.0, y + h / 2.0);
    rt.frame(0.0);
    settle_rt(&mut rt);
    assert!(rt.shows("打开了1"), "a click on its words opens a row");
}

#[test]
fn a_settings_label_selects_while_its_title_moves_the_window() {
    let mut rt = scene(fixtures::usage);
    let moved = rt.state.panel_moves.clone();
    drag(&mut rt, "订阅折算", "订阅折算");
    assert_eq!(rt.selected_text().as_deref(), Some("订阅折算"));
    assert_eq!(rt.state.panel_moves, moved);

    let [x, y, w, h] = at(&rt, "用量");
    for from in [x + 4.0, x + w - 4.0] {
        let moved = rt.state.panel_moves.clone();
        rt.pointer_down(from, y + h / 2.0);
        rt.pointer_move(from + 30.0, y + h / 2.0 + 20.0);
        rt.pointer_up(from + 30.0, y + h / 2.0 + 20.0);
        rt.frame(0.0);
        assert_ne!(
            rt.state.panel_moves, moved,
            "dragging the title from {from}"
        );
    }
}

fn reply(words: &str) -> Runtime<State> {
    let mut s = state();
    s.messages[0]["text"] = json!(words);
    runtime(s, (1280.0, 860.0))
}

#[test]
fn a_list_and_a_diff_copy_without_their_marks_and_line_numbers() {
    let mut rt = reply(
        "1. 看 [文档](https://a.example)\n2. 看 [仓库](https://b.example)\n\n说明\n\n- 甲 [文档](https://a.example)\n- 乙 [仓库](https://b.example)",
    );
    drag(&mut rt, "看 文档", "看 仓库");
    let copied = rt.selected_text().unwrap();
    assert_eq!(copied.matches("2.").count(), 1, "{copied:?}");
    assert!(!copied.contains('\t'), "{copied:?}");

    drag(&mut rt, "甲 文档", "乙 仓库");
    let copied = rt.selected_text().unwrap();
    assert!(!copied.contains(['•', '\t']), "{copied:?}");

    let mut rt = reply("```diff\n@@ -1,2 +1,2 @@\n same\n-old\n+new\n```");
    drag(&mut rt, "-old", "+new");
    assert_eq!(rt.selected_text().as_deref(), Some("-old\n+new"));
}

#[test]
fn select_all_in_a_code_block_takes_its_code_alone() {
    let mut rt = reply("前\n\n```rust\nlet a = 1;\n```\n\n中\n\n```toml\nb = 2\n```");
    double_click_text(&mut rt, "let a = 1;");
    rt.key(KeyEvent {
        key: Key::Command('a'),
        mods: Mods {
            cmd: true,
            ctrl: !cfg!(target_os = "macos"),
            ..Mods::default()
        },
    });
    rt.frame(0.0);
    assert_eq!(rt.selected_text().as_deref(), Some("let a = 1;"));
}

/// Half a second of frames; how far down `key` moved meanwhile.
fn half_a_second(rt: &mut Runtime<State>, key: &str) -> f32 {
    let start = rect(rt, key)[1];
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    rect(rt, key)[1] - start
}

#[test]
fn a_selection_held_past_an_edge_scrolls_the_message_box_and_the_chat_until_it_is_let_go() {
    const BOX: &str = "composer-input/scroll/input";
    const LINES: usize = 60;
    for kind in [rune::PointerKind::Mouse, rune::PointerKind::Pen] {
        let mut s = state();
        s.messages[0]["text"] = json!("一段回复\n\n".repeat(LINES));
        s.composer.replace_text(vec!["一行字"; LINES].join("\n"));
        s.composer.set_caret(0);
        s.composer_edited();
        let mut rt = runtime(s, (1180.0, 800.0));

        let [x, y, _, h] = rect(&rt, "composer-input/scroll");
        let line = rect(&rt, BOX)[3] / LINES as f32;
        let shown = (h / line) as usize;
        assert!(shown < LINES / 2, "the box shows {shown} lines");
        let words = rt
            .elements()
            .into_iter()
            .rfind(|e| e.text.as_deref() == Some("一段回复") && e.visible[3] >= e.rect[3])
            .expect("a paragraph in sight")
            .rect;
        let above = rect(&rt, "chat-scroll")[1] - 20.0;
        // Down out of the box, whose words move up, and up out of the chat, whose words move down.
        for (content, from, to, way) in [
            (BOX, (x + 40.0, y + 10.0), (x + 40.0, y + h + 20.0), -1.0),
            (
                "message-hello",
                (words[0] + 20.0, words[1] + words[3] / 2.0),
                (words[0] + 20.0, above),
                1.0,
            ),
        ] {
            rt.pointer_move_with(from.0, from.1, kind, 1, None);
            rt.pointer_down_with(from.0, from.1, kind, 1, None);
            rt.frame(1.0 / 60.0);
            // One move past the edge, and then the hand rests there.
            rt.pointer_move_with(to.0, to.1, kind, 1, None);
            rt.frame(1.0 / 60.0);
            let held = half_a_second(&mut rt, content) * way;
            assert!(held > 50.0, "{kind:?} {content} moved {held}");
            rt.pointer_up_with(to.0, to.1, kind, 1, None);
            rt.frame(1.0 / 60.0);
            let after = half_a_second(&mut rt, content);
            assert!(after.abs() < 0.5, "{kind:?} {content} went on by {after}");
        }
        // What came into sight is selected too.
        let selected = &rt.state.composer.text[..rt.state.composer.focus];
        assert!(selected.lines().count() > shown + 1, "{kind:?} {selected}");
    }
}
