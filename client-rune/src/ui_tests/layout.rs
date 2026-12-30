//! UI interaction tests: corners, materials, grids, scrolling, and group conversations.
use super::*;

/// Genmubot UI's corner scale is five steps and the pill (`theme::radius`). A number written
/// into a corner (`radius`, `clip_rounded`, `corners`, `focus_halo`, `theme::focus_ring`), other
/// than none at all or a share of a measured side (`h / 2.0`, `side * 0.2`), is a corner off
/// the scale.
#[test]
fn corners_come_from_the_one_scale() {
    let call = regex::Regex::new(
        r"\.(?:radius|build_with_corner|clip_rounded|focus_halo|corners|clip_corners|(?:corner|focus_ring|hover|group|span)_radius)\s*\(|\b(?:theme::)?focus_ring\(\s*&?k\s*,",
    )
    .unwrap();
    let surface = regex::Regex::new(r"\bcorner\(\s*\w+\s*,\s*\d+\s*\)").unwrap();
    let number = regex::Regex::new(r"\b\d+(?:\.\d*)?").unwrap();
    // Include the short float spelling (10.) and named numeric aliases used for corners.
    let alias = regex::Regex::new(
        r"\bconst\s+(\w+)\s*:\s*f32\s*=\s*(?:[1-9]\d*(?:\.\d*)?|0\.\d*[1-9]\d*)\s*;",
    )
    .unwrap();
    let ident = regex::Regex::new(r"\b[A-Z][A-Z_0-9]*\b").unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![root.clone()];
    let mut found = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            // The refraction tests draw synthetic sample shapes.
            if name.starts_with("liquid") || name == "ui_tests.rs" || name.starts_with("ui_tests/")
            {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if !name.ends_with(".rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let aliases: std::collections::HashSet<_> = alias
                .captures_iter(&text)
                .map(|c| c.get(1).unwrap().as_str())
                .collect();
            for m in call.find_iter(&text) {
                let open = m.start() + text[m.start()..].find('(').unwrap();
                let mut start = open + 1;
                let last_arg = m.as_str().contains("focus_halo")
                    || m.as_str().contains("focus_ring(")
                    || m.as_str().contains("build_with_corner");
                let mut depth = 0;
                let mut close = open;
                for (i, ch) in text[open..].char_indices() {
                    match ch {
                        '(' | '[' | '{' => depth += 1,
                        ',' if depth == 1
                            && last_arg
                            && !text[open + i + 1..].trim_start().starts_with(')') =>
                        {
                            start = open + i + 1
                        }
                        ')' | ']' | '}' => {
                            depth -= 1;
                            if depth == 0 {
                                close = open + i;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                // In [r; 4] and theme::corner(state, id) the count and ID are not radii.
                let arg = text[start..close].trim().trim_end_matches(',');
                let corner = surface.replace_all(arg.split(';').next().unwrap(), "");
                let literal = number.find_iter(&corner).any(|n| {
                    let before = corner[..n.start()].trim_end();
                    n.as_str().parse::<f32>().unwrap() != 0.0 && !before.ends_with(['/', '*'])
                });
                let bare_const = ident.find_iter(&corner).any(|word| {
                    aliases.contains(word.as_str())
                        && (corner == word.as_str() || corner.starts_with('['))
                });
                if literal || bare_const {
                    let line = text[..m.start()].lines().count();
                    found.push(format!("{name}:{line}: {}", m.as_str()));
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "corners off the scale:\n{}",
        found.join("\n")
    );
}

/// Every `theme::surface` call names an id `theme::material` lists, so no surface falls back to
/// a material nobody chose; and glass stays on what floats over the chat.
#[test]
fn every_surface_names_its_material() {
    use crate::theme::{Material, material};
    let call = regex::Regex::new(r"theme::surface\(").unwrap();
    let number = regex::Regex::new(r"\b\d+\b").unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![root.clone()];
    let (mut ids, mut missing) = (Vec::new(), Vec::new());
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let name = path
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if !name.ends_with(".rs") || name == "ui_tests.rs" || name.starts_with("ui_tests/") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for m in call.find_iter(&text) {
                let open = m.end() - 1;
                // The id is the last argument; rustfmt may leave a comma after it.
                let (mut depth, mut close, mut args) = (0, open, vec![open + 1]);
                for (i, ch) in text[open..].char_indices() {
                    match ch {
                        '(' | '[' | '{' => depth += 1,
                        ')' | ']' | '}' => {
                            depth -= 1;
                            if depth == 0 {
                                close = open + i;
                                break;
                            }
                        }
                        ',' if depth == 1 => args.push(open + i + 1),
                        _ => {}
                    }
                }
                let line = text[..m.start()].lines().count();
                let mut last = &text[*args.last().unwrap()..close];
                if last.trim().is_empty() && args.len() > 1 {
                    last = &text[args[args.len() - 2]..args[args.len() - 1] - 1];
                }
                // Dock panes calculate their id from the column and pane index.
                if last.trim() == "glass" {
                    assert_eq!(name, "view/island_dock.rs");
                    assert!(text.contains("let glass = 64 + (32 * index + at) as u32;"));
                    ids.extend(64..=127);
                    continue;
                }
                if !number.is_match(last) {
                    missing.push(format!("{name}:{line}: unrecognized surface id {last}"));
                }
                for n in number.find_iter(last) {
                    let id: u32 = n.as_str().parse().unwrap();
                    ids.push(id);
                    if material(id).is_none() {
                        missing.push(format!("{name}:{line}: surface id {id}"));
                    }
                }
            }
        }
    }
    assert!(ids.len() > 10, "found the surface calls");
    assert!(
        missing.is_empty(),
        "surfaces without a material:\n{}",
        missing.join("\n")
    );
    // The decision itself: fixed panels and reading sheets are solid, floating layers glass.
    for (id, what) in [
        (5, "sheets"),
        (7, "provider confirmation"),
        (13, "stacked confirmation"),
        (15, "update card"),
    ] {
        assert_eq!(material(id), Some(Material::Solid), "{what}");
    }
    for (id, what) in [
        (1, "Bot list"),
        (2, "owner bar"),
        (3, "virtual browser indicator"),
        (4, "composer"),
        (8, "phone tab bar"),
        (18, "chat side panel"),
        (19, "back to latest key"),
        (199, "bookmark add key"),
        (200, "bookmark"),
        (264, "65th bookmark"),
        (9, "hover card"),
        (10, "menu"),
        (12, "submenu"),
        (64, "widget pane"),
        (127, "last widget pane"),
    ] {
        assert!(
            matches!(material(id), Some(Material::Frosted(..))),
            "{what}"
        );
    }
}

#[test]
fn a_widget_button_keeps_its_new_count() {
    let mut rt = widget_runtime(
        json!({"id":"w","name":"计数","version":"v1"}),
        "widget({ view: ({ kept }) => button(`加一 ${kept?.n ?? 0}`, () => keep({ n: (kept?.n ?? 0) + 1 })) })",
    );
    assert!(rt.shows("加一 0"));
    rt.tap_key("widget-button-r");
    assert!(rt.shows("加一 1"));
    assert_eq!(
        rt.state.widgets.jobs,
        vec![widget::Job::Keep {
            island: "w".into(),
            run: widget::run_scope(&rt.state, "w").unwrap(),
            value: json!({"n": 1}),
        }]
    );
}

#[test]
fn a_failed_source_reaches_the_widget_as_its_error() {
    let mut rt = widget_runtime(
        json!({"id":"w","name":"PR","version":"v1"}),
        "widget({ sources: { prs: { connector: \"github\", get: \"/user\" } }, view: ({ errors }) => text(errors.prs ?? \"正常\") })",
    );
    assert!(rt.shows("正常"));
    rt.upd(|s| {
        let run = widget::run_scope(s, "w").unwrap();
        widget::finish(
            s,
            widget::Job::Source {
                island: "w".into(),
                run,
                name: "prs".into(),
            },
            Err("rate limited".into()),
        )
    });
    assert!(rt.shows("rate limited"));
}

#[test]
fn an_unapproved_widget_fetches_nothing_until_the_owner_allows_it() {
    let mut rt = widget_runtime(
        json!({"id":"w","name":"天气","version":"v2",
            "approval":{"needed":true,"granted":false,"asks":["读取你的 GitHub"]}}),
        "widget({ sources: { me: { connector: \"github\", get: \"/user\" } }, view: () => text(\"天气\") })",
    );
    let fetches = |s: &mut State| {
        widget::poll(s, std::time::Instant::now(), true);
        std::mem::take(&mut s.widgets.jobs)
    };
    assert!(rt.has("widget-approval") && rt.shows("读取你的 GitHub"));
    assert!(fetches(&mut rt.state).is_empty());
    rt.tap_key("widget-approve");
    assert_eq!(
        std::mem::take(&mut rt.state.widgets.jobs),
        vec![widget::Job::Approve {
            island: "w".into(),
            run: widget::run_scope(&rt.state, "w").unwrap(),
            version: "v2".into(),
        }]
    );
    rt.upd(|s| {
        let run = widget::run_scope(s, "w").unwrap();
        widget::finish(
            s,
            widget::Job::Approve {
                island: "w".into(),
                run,
                version: "v2".into(),
            },
            Ok(json!({})),
        )
    });
    assert!(rt.no("widget-approval"));
    assert_eq!(
        fetches(&mut rt.state),
        vec![widget::Job::Source {
            island: "w".into(),
            run: widget::run_scope(&rt.state, "w").unwrap(),
            name: "me".into(),
        }]
    );
}

#[test]
fn a_widget_request_waits_for_the_owner_and_its_reply_reaches_done() {
    let mut rt = widget_runtime(
        json!({"id":"w","name":"议题","version":"v1"}),
        "widget({ view: ({ kept }) => button(`开议题 ${kept?.n ?? \"\"}`, () => request({ connector: \"github\", method: \"post\", path: \"/repos/o/r/issues\", body: { title: \"x\" }, done: (reply) => keep({ n: reply.number }) })) })",
    );
    rt.tap_key("widget-button-r");
    assert!(rt.has("widget-request"));
    // In words, with what it carries: no method, no path as written in code.
    assert_shows(
        &rt,
        &["github\u{2003}提交", "repos › o › r › issues", "标题"],
    );
    assert!(!rt.shows("POST"));
    assert!(
        rt.state.widgets.jobs.is_empty(),
        "nothing is sent before the owner confirms"
    );
    rt.tap_key("widget-request-confirm");
    let job = rt.state.widgets.jobs.pop().expect("the confirmed request");
    let widget::Job::Request { ref body, .. } = job else {
        panic!("{job:?}");
    };
    assert_eq!(body["connector"], "github");
    assert_eq!(body["method"], "POST");
    assert_eq!(body["body"], json!({"title": "x"}));
    assert!(rt.no("widget-request"));
    rt.upd(|s| widget::finish(s, job, Ok(json!({"reply": {"number": 7}}))));
    assert!(rt.shows("开议题 7"));
    assert_eq!(
        rt.state.widgets.jobs,
        vec![widget::Job::Keep {
            island: "w".into(),
            run: widget::run_scope(&rt.state, "w").unwrap(),
            value: json!({"n": 7}),
        }]
    );
}

#[test]
fn a_top_level_timer_ticks_while_shown_and_makes_up_nothing_after_a_hidden_window() {
    let mut rt = widget_runtime(
        json!({"id":"w","name":"计时","version":"v1"}),
        "let n = 0; every(1000, () => n++); widget({ view: () => text(`已走 ${n} 秒`) })",
    );
    let start = std::time::Instant::now();
    let at = |secs: f32| start + std::time::Duration::from_secs_f32(secs);
    assert!(rt.shows("已走 0 秒"));
    rt.upd(|s| {
        widget::poll(s, at(1.5), true);
    });
    assert!(rt.shows("已走 1 秒"), "ticks without a press first");
    rt.upd(|s| {
        widget::poll(s, at(5.0), false);
        widget::poll(s, at(5.5), true);
    });
    assert!(
        rt.shows("已走 1 秒"),
        "the hidden window's ticks are dropped"
    );
    rt.upd(|s| {
        widget::poll(s, at(6.1), true);
    });
    assert!(rt.shows("已走 2 秒"));
}

#[test]
fn closing_and_reopening_a_widget_starts_its_initial_timer_again() {
    const CODE: &str =
        "let n = 0; every(1000, () => n++); widget({ view: () => text(`已走 ${n} 秒`) })";
    let mut rt = widget_runtime(json!({"id":"w","name":"计时","version":"v1"}), CODE);
    rt.upd(|s| {
        widget::poll(
            s,
            std::time::Instant::now() + std::time::Duration::from_millis(1500),
            true,
        );
    });
    assert!(rt.shows("已走 1 秒"));

    rt.tap_key("island-minimize-w");
    rt.upd(|s| {
        widget::poll(s, std::time::Instant::now(), true);
    });
    assert!(rt.no("island-pane-w") && rt.state.widgets.jobs.is_empty());

    rt.tap_key("island-bookmark-w");
    rt.upd(|s| {
        widget::poll(s, std::time::Instant::now(), true);
        let jobs = std::mem::take(&mut s.widgets.jobs);
        assert_eq!(jobs.len(), 1, "reopening fetches code for a fresh runtime");
        let job = jobs.into_iter().next().unwrap();
        assert!(matches!(job, widget::Job::Code { .. }));
        widget::finish(
            s,
            job,
            Ok(json!({"code": CODE, "version": "v1", "kept": null})),
        );
    });
    assert!(rt.shows("已走 0 秒"), "the old timer's state is gone");
    rt.upd(|s| {
        widget::poll(
            s,
            std::time::Instant::now() + std::time::Duration::from_millis(1500),
            true,
        );
    });
    assert!(
        rt.shows("已走 1 秒"),
        "initial effects apply to the new run"
    );
}

#[test]
fn a_widget_hears_its_tabs_a_rows_tick_and_drags_and_keys_on_a_draw() {
    let mut s = state();
    s.islands = vec![json!({"id":"w","name":"试","version":"v1"})];
    widget::fixture_load(
        &mut s,
        "w",
        r#"let log = [], tab = "a", done = false;
widget({ view: () => card({ title: `${tab} ${done} ${log.join(" ")}` },
  tabs({ value: tab, options: ["a", "b"], change: (v) => { tab = v; } }),
  rows(row({ title: "行" }, check({ label: "行", value: done, change: (v) => { done = v; } }))),
  draw({ width: 100, height: 50, shapes: [], move: (p) => { log.push(p.phase); }, key: (k) => { log.push(k.key); } })) });"#,
        json!({}),
    );
    let mut rt = runtime(s, (1280.0, 860.0));
    rt.clicks(&["widget-tabs-r.0-1", "widget-check-r.1.0.0"]);
    let (x, y) = rt.find("widget-draw-r.2").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_move(x + 12.0, y);
    rt.pointer_up(x + 12.0, y);
    rt.frame(0.0);
    for key in [Key::Left, Key::Text(" ".into()), Key::Text("A".into())] {
        rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
    }
    rt.frame(0.0);
    assert!(
        rt.shows("b true down move up left space a"),
        "{:?}",
        rt.elements()
            .iter()
            .filter_map(|e| e.text.clone())
            .filter(|t| t.contains("true") || t.contains("false"))
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_click_on_a_row_with_no_press_of_its_own_presses_its_card() {
    let mut rt = widget_runtime(
        json!({"id":"w","name":"卡","version":"v1"}),
        r#"let n = 0;
widget({ view: () => card({ title: `按了${n}`, press: () => { n += 1; } }, rows(row({ title: "行" }))) })"#,
    );
    rt.tap_key("widget-row-r.0.0");
    assert!(rt.shows("按了1"));
}

#[test]
fn a_card_that_opens_answers_the_space_key_as_it_does_a_click() {
    let mut rt = widget_runtime(
        json!({"id":"w","name":"卡","version":"v1"}),
        r#"let n = 0;
widget({ view: () => card({ title: `按了${n}`, press: () => { n += 1; } }, text("字")) })"#,
    );
    rt.update(|_, tx| tx.focus("widget-card-r", true));
    rt.frame(0.0);
    key_press(&mut rt, Key::Text(" ".into()));
    assert!(rt.shows("按了1"));
    rt.tap_key("widget-card-r");
    assert!(rt.shows("按了2"));
}

#[test]
fn a_slider_hands_its_widget_the_figure_it_stands_at() {
    let mut rt = widget_runtime(
        json!({"id":"w","name":"滑","version":"v1"}),
        r#"let v = [0, 0, 5000];
widget({ view: () => card({ title: `得到 ${v.join(" ")}` },
  slider({ value: v[0], max: 1, step: 0.1, change: (n) => { v[0] = n; } }),
  slider({ value: v[1], max: 0.001, step: 0.00001, change: (n) => { v[1] = n; } }),
  slider({ value: v[2], max: 9000, step: 0.1, change: (n) => { v[2] = n; } })) })"#,
    );
    for n in 0..3 {
        rt.update(move |_, tx| tx.focus(format!("widget-slider-r.{n}"), true));
        rt.frame(0.0);
        for _ in 0..3 {
            key_press(&mut rt, Key::Right);
        }
    }
    let shown: Vec<_> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        shown.contains(&"得到 0.3 0.00003 5000.3".to_owned()),
        "{shown:?}"
    );
}

#[test]
fn assistant_reply_cards_and_their_rows_cannot_be_dragged_like_widgets() {
    let mut s = state();
    s.messages[0]["text"] = json!(concat!(
        "```genmubot-card\n",
        r#"{"t":"card","p":{"title":"Reply chart"},"c":[{"t":"rows","c":[{"t":"row","p":{"title":"Chart row","value":"42"}}]}]}"#,
        "\n```"
    ));
    let mut rt = runtime(s, (1280.0, 860.0));
    for label in ["Reply chart", "Chart row"] {
        let [left, top, width, height] = rt
            .elements()
            .into_iter()
            .find(|element| element.text.as_deref() == Some(label))
            .unwrap_or_else(|| panic!("missing {label}"))
            .rect;
        let (x, y) = (left + width / 2.0, top + height / 2.0);
        rt.pointer_down(x, y);
        rt.pointer_move(x + 24.0, y);
        rt.frame(0.0);
        assert!(rt.state.card_carried.is_none(), "dragging {label}");
        rt.pointer_up(x + 24.0, y);
        rt.frame(0.0);
    }
}

#[test]
fn a_reply_card_that_cannot_be_drawn_shows_code_to_developers_and_a_note_to_everyone_else() {
    let note = crate::theme::tr("卡片没能显示");
    let card = r#"{"t":"card","p":{"title":"Reply chart"},"c":[{"t":"rows","c":[{"t":"row","p":{"title":"Chart row","value":"42"}}]}]}"#;
    for source in [card, r#"{"type":"card","props":{}}"#, "not json"] {
        for developer in [false, true] {
            for streaming in [false, true] {
                let mut s = state();
                s.developer = developer;
                s.messages[0]["text"] = json!(format!("```genmubot-card\n{source}\n```"));
                s.messages[0]["streaming"] = json!(streaming);
                let rt = runtime(s, (1280.0, 860.0));
                let case = format!("{source} developer={developer} streaming={streaming}");
                let (drawn, code, noted) = (
                    rt.shows("Reply chart"),
                    rt.shows("genmubot-card") || rt.shows(source),
                    rt.shows(&note),
                );
                let expected = if source == card {
                    (true, false, false)
                } else if streaming {
                    (false, false, false)
                } else {
                    (false, developer, !developer)
                };
                assert_eq!((drawn, code, noted), expected, "{case}");
            }
        }
    }
}

#[test]
fn a_grids_short_last_row_keeps_step_and_a_legend_value_goes_under_its_name() {
    let rt = widget_runtime(
        json!({"id":"w","name":"格","version":"v1"}),
        r#"widget({ view: () => card({ title: "格" },
  grid({ min: 100 }, ...[1, 2, 3].map((n) => stack(text(`第${n}`)))),
  columns(draw({ width: 100, height: 100, shapes: [] }), pairs([["餐饮", "$32,100.00", "accent"]]))) })"#,
    );
    let all = rt.elements();
    let (first, second, third) = (
        el_key_rect(&all, "widget-stack-r.0.0"),
        el_key_rect(&all, "widget-stack-r.0.1"),
        el_key_rect(&all, "widget-stack-r.0.2"),
    );
    // Two to a row here: the third sits alone under the first, no wider than it.
    assert_eq!((first[1], third[0]), (second[1], first[0]));
    assert!(
        third[1] > first[1] && (third[2] - first[2]).abs() < 0.5,
        "{first:?} {third:?}"
    );
    // Beside a drawing there is no room for both on a line: neither covers the other.
    let (name, value) = (el_text_rect(&all, "餐饮"), el_text_rect(&all, "$32,100.00"));
    assert!(
        value[1] >= name[1] + name[3] || value[0] >= name[0] + name[2],
        "{name:?} {value:?}"
    );
}

#[test]
fn a_widget_card_is_named_on_top_and_its_figures_and_rows_line_up() {
    let rt = widget_runtime(
        json!({"id":"w","name":"格","version":"v1"}),
        r#"widget({ view: () => card({ source: "未来五天" },
  grid({ min: 56 }, ...["19°", "21°", "16°", "15°", "18°"].map((t, n) => stat({ label: `第${n}`, value: t }))),
  grid({ min: 56 }, stat({ label: "收入", value: "$132,1" }), stat({ label: "支出", value: "$84,21" }), stat({ label: "结余", value: "$47,89" }), stat({ label: "预算", value: "$120,0" })),
  rows(row({ title: "英伟达", meta: "NVDA", value: "142.62" }, text("+2.31%")),
    row({ title: "丰田", meta: "7203", value: "2,714.00" }, text("+1.1%"))),
  slider({ value: 40, change: () => {} })) })"#,
    );
    let all = rt.elements();
    let card = el_key_rect(&all, "widget-card-r");
    let right = card[0] + card[2] - 12.0;
    let day = |n: usize| el_key_rect(&all, &format!("widget-stat-r.0.{n}"));
    // What the card is about stands over it, not at its foot.
    assert!(el_text_rect(&all, "未来五天")[1] < day(0)[1]);
    // Five short figures are one even line, each in one piece.
    for n in 1..5 {
        assert_eq!((day(n)[1], day(n)[3]), (day(0)[1], day(0)[3]));
    }
    // Four longer ones are two lines of two: no line of three with one left over.
    let sum = |n: usize| el_key_rect(&all, &format!("widget-stat-r.1.{n}"));
    assert_eq!((sum(1)[1], sum(2)[0]), (sum(0)[1], sum(0)[0]));
    assert_eq!((sum(3)[1], sum(3)[0]), (sum(2)[1], sum(1)[0]));
    assert!(sum(2)[1] > sum(0)[1]);
    // One column for the codes and one for the prices, whatever each row holds.
    let end = |words: &str| {
        let at = el_text_rect(&all, words);
        at[0] + at[2]
    };
    for (a, b) in [
        ("NVDA", "7203"),
        ("142.62", "2,714.00"),
        ("+2.31%", "+1.1%"),
    ] {
        assert!(
            (end(a) - end(b)).abs() < 1.0,
            "{a} {} {b} {}",
            end(a),
            end(b)
        );
    }
    // Nothing runs over the card's side.
    let track = el_key_rect(&all, "widget-slider-r.3");
    assert!(track[0] + track[2] <= right + 0.5, "{track:?} {card:?}");
}

#[test]
fn a_widget_keeps_its_columns_edges_and_control_heights() {
    let rt = widget_runtime(
        json!({"id":"w","name":"格","version":"v1"}),
        r#"widget({ view: () => [card({ title: "日程" },
  rows(row({ title: "周会", value: "10:00" }), row({ title: "对账", value: "13:30" }, badge("下一个", "iris")))),
  card({ title: "待办" }, check({ label: "续费域名", value: false, change: () => {} }),
    columns(input({ value: "", placeholder: "加一件事", change: () => {} }), button("添加", () => {}))),
  card({ title: "占比" }, columns(spacer(), draw({ width: 100, height: 100, shapes: [{ label: [50, 50, "60%"], size: 16 }] }), spacer())),
  card({ title: "明天" }, empty("没有安排"))] })"#,
    );
    let all = rt.elements();
    let end = |words: &str| {
        let at = el_text_rect(&all, words);
        at[0] + at[2]
    };
    // One row with a badge does not push its time out of the column.
    assert!((end("10:00") - end("13:30")).abs() < 1.0);
    // It does where that would cut another row's title.
    let long = widget_runtime(
        json!({"id":"w","name":"格","version":"v1"}),
        r#"widget({ view: () => card({ title: "日程" }, rows(
  row({ title: "和供应商一起核对上个季度的账", value: "10:00" }), row({ title: "对账", value: "13:30" }, badge("下一个", "iris")))) })"#,
    );
    let full = el_text_rect(&long.elements(), "10:00");
    assert!(full[0] > el_text_rect(&long.elements(), "13:30")[0] + 20.0);
    // Nor does it squeeze a title between its place and what is said about it, and whatever a
    // list holds starts where the card's name does.
    let said = widget_runtime(
        json!({"id":"w","name":"格","version":"v1"}),
        r#"widget({ view: () => [card({ title: "账" }, rows(
  row({ title: "核对上季度的渠道账单", meta: "2h", value: "3" }), row({ title: "对账", value: "4" }, badge("新")))),
  card({ title: "空" }, rows(empty("没有任务"))),
  card({ title: "混" }, rows(row({ title: "甲" }), text("乙")))] })"#,
    );
    let said = said.elements();
    let title = "核对上季度的渠道账单";
    let whole = rune::text::measure(
        title,
        &[],
        crate::theme::font(&crate::theme::kit(false), 13.0, 500.0),
        None,
    )
    .0;
    assert!(el_text_rect(&said, title)[2] + 0.5 >= whole);
    let left = |words: &str| el_text_rect(&said, words)[0];
    assert_eq!(left("没有任务"), left("空"));
    assert_eq!((left("甲"), left("乙")), (left("混"), left("混")));
    // A field and the button beside it are one height.
    let height = |key: &str| el_key_rect(&all, key)[3];
    assert_eq!(height("widget-input-r.1.1.0"), 32.0);
    // An empty part starts where the words above it do.
    assert_eq!(
        el_text_rect(&all, "没有安排")[0],
        el_text_rect(&all, "明天")[0]
    );
    // A drawing's words sit where its shapes do.
    let (chart, label) = (
        el_key_rect(&all, "widget-draw-r.2.0.1"),
        el_text_rect(&all, "60%"),
    );
    let middle = |at: [f32; 4]| at[0] + at[2] * 0.5;
    assert!(
        (middle(chart) - middle(label)).abs() < 2.0,
        "{chart:?} {label:?}"
    );
}

#[test]
fn awkward_words_in_a_widget_stay_inside_their_card_and_off_their_neighbours() {
    let rt = widget_runtime(
        json!({"id":"w","name":"格","version":"v1"}),
        r#"widget({ view: () => card({ source: "账" },
  rows(row({ title: "Review contract", value: "Waiting for legal" }), row({ title: "Pay the invoice", value: "Today" }),
    text("Updated every morning from the bank")),
  columns(ring({ value: 1, max: 2 }), pairs([["クレジットカード", "¥32,100", "accent"]])),
  columns(stat({ label: "余额", value: "$4,820.50", press: () => {} }), text("旁边")),
  grid({ min: 40 }, ...Array.from({ length: 13 }, (_, n) => stat({ label: `h${n}`, value: "9°" }))),
  grid({ min: 40 }, stat({ label: "本月", value: "$120,00", press: () => {} }), stat({ label: "范围", value: "Day", press: () => {} }), stat({ label: "全部", value: "All", press: () => {} }))) })"#,
    );
    let all = rt.elements();
    let card = el_key_rect(&all, "widget-card-r");
    let right = card[0] + card[2] - 12.0;
    // One long value, or a line of words in the list, takes nothing from another row's title.
    let (name, value) = (
        el_text_rect(&all, "Pay the invoice"),
        el_text_rect(&all, "Today"),
    );
    assert!(name[3] < 24.0 && name[2] > 80.0, "{name:?}");
    assert!(value[0] >= name[0] + name[2] && value[0] + value[2] <= right + 1.0);
    // A long name in a narrow column folds inside it.
    let legend = el_text_rect(&all, "クレジットカード");
    assert!(legend[0] + legend[2] <= right + 1.0, "{legend:?} {card:?}");
    // A figure stays inside the key it is on.
    let (key, figure) = (
        el_key_rect(&all, "widget-stat-r.2.0"),
        el_text_rect(&all, "$4,820.50"),
    );
    assert!(
        figure[0] + figure[2] <= key[0] + key[2],
        "{key:?} {figure:?}"
    );
    // Thirteen short figures take the few lines they fit on.
    let hour = |n: usize| el_key_rect(&all, &format!("widget-stat-r.3.{n}"));
    let mut lines: Vec<i32> = (0..13).map(|n| hour(n)[1] as i32).collect();
    lines.dedup();
    assert!(lines.len() <= 3, "{lines:?}");
    // The last of three keys fills its line instead of leaving a place open.
    let tile = |n: usize| el_key_rect(&all, &format!("widget-stat-r.4.{n}"));
    assert_eq!(tile(0)[1], tile(1)[1]);
    assert!(tile(2)[1] > tile(0)[1] && (tile(2)[0] + tile(2)[2] - right).abs() < 1.0);
}

#[test]
fn a_figure_keeps_the_focus_when_fewer_fit_on_a_line() {
    let mut rt = widget_runtime(
        json!({"id":"w","name":"格","version":"v1"}),
        r#"let long = false;
widget({ view: () => card({ title: long ? "长" : "短" },
  grid({ min: 40 }, stat({ label: "本月", value: long ? "$128,400.00" : "$128", press: () => {} }),
    stat({ label: "范围", value: "Day", press: () => { long = !long; } }))) })"#,
    );
    rt.update(|_, tx| tx.focus("widget-stat-r.0.1", true));
    rt.frame(0.0);
    let at = |rt: &rune::Runtime<State>, n: usize| {
        el_key_rect(&rt.elements(), &format!("widget-stat-r.0.{n}"))[1]
    };
    assert_eq!(at(&rt, 0), at(&rt, 1));
    key_press(&mut rt, Key::Text(" ".into()));
    settle_rt(&mut rt);
    assert!(rt.shows("长") && at(&rt, 1) > at(&rt, 0));
    // The same figure is pressed again, not its neighbour.
    key_press(&mut rt, Key::Text(" ".into()));
    settle_rt(&mut rt);
    assert!(rt.shows("短"));
}

#[test]
fn a_grid_beside_another_part_counts_its_own_half_of_the_pane() {
    let rt = widget_runtime(
        json!({"id":"w","name":"格","version":"v1"}),
        r#"widget({ view: () => card({ title: "格" },
  columns(grid({ min: 100 }, stack(text("甲")), stack(text("乙"))),
    text("旁边"))) })"#,
    );
    let all = rt.elements();
    let (first, second) = (
        el_key_rect(&all, "widget-stack-r.0.0.0"),
        el_key_rect(&all, "widget-stack-r.0.0.1"),
    );
    // Half a pane holds one 100pt cell, not the two the whole pane would: the second goes
    // under the first instead of both being squeezed.
    assert_eq!(second[0], first[0]);
    assert!(second[1] > first[1], "{first:?} {second:?}");
}

#[test]
fn a_widget_lays_pictures_beside_and_above_its_words() {
    const DOT: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAgAAAAECAIAAAA8r+mnAAAASUlEQVR4nA3JMQEAQQgDwYhBDAZwsO2JwQYCEIOZ/E87EgqU6KFGiw4ZSVRQST2qqaWOMvXHBJPMY5pZ5hgzfzhw4ocbLz5s/AEVYyxVWjjuHwAAAABJRU5ErkJggg==";
    let rt = widget_runtime(
        json!({"id":"w","name":"图","version":"v1"}),
        &r#"const P = "$DOT";
widget({ view: () => card({ cover: P, title: "头条" },
  rows(row({ image: P, round: true, title: "田中" })),
  columns(image(P, { size: "medium", alt: "左图" }), text("右文")),
  grid({ min: 100 }, image(P, { ratio: "square", caption: "甲" }), image(P, { ratio: "square", caption: "乙" }))) })"#
            .replace("$DOT", DOT),
    );
    let all = rt.elements();
    let card = el_key_rect(&all, "widget-card-r");
    let pictures: Vec<[f32; 4]> = all
        .iter()
        .filter(|e| e.role == "img" && e.rect[1] >= card[1] - 1.0 && e.rect[0] >= card[0] - 1.0)
        .map(|e| e.rect)
        .filter(|at| at[1] + at[3] <= card[1] + card[3] + 1.0)
        .collect();
    let [cover, face, left, first, second] = pictures[..] else {
        panic!("{pictures:?}")
    };
    // The cover runs edge to edge across the card's top, 16 to 9, with the title under it.
    assert!((cover[0] - card[0]).abs() < 1.0 && (cover[2] - card[2]).abs() < 1.0);
    assert!((cover[1] - card[1]).abs() < 1.0, "{cover:?} {card:?}");
    assert!((cover[2] / cover[3] - 16.0 / 9.0).abs() < 0.02, "{cover:?}");
    assert!(el_text_rect(&all, "头条")[1] >= cover[1] + cover[3]);
    // A row's thumbnail is a 40pt square before its title.
    assert_eq!(face[2..], [40.0, 40.0]);
    assert!(el_text_rect(&all, "田中")[0] >= face[0] + face[2]);
    // A medium picture keeps its 96pt and the words take the rest beside it.
    assert_eq!(left[2..], [96.0, 96.0]);
    let words = el_text_rect(&all, "右文");
    assert!(words[0] >= left[0] + left[2] && words[1] < left[1] + left[3]);
    // Two squares side by side, each with its caption under it.
    assert_eq!(first[1], second[1]);
    assert!((first[2] - first[3]).abs() < 0.5 && (first[2] - second[2]).abs() < 0.5);
    assert!(
        el_text_rect(&all, "甲")[1] >= first[1] + first[3]
            && el_text_rect(&all, "乙")[0] >= second[0]
    );
}

#[test]
fn a_multiline_input_takes_a_new_line_and_several_lines_share_a_chart() {
    let mut rt = widget_runtime(
        json!({"id":"w","name":"便签","version":"v1"}),
        r#"let note = "", saved = 0;
widget({ view: () => stack(
  input({ kind: "multiline", value: note, placeholder: "写点什么",
    change: (v) => { note = v; }, submit: (v) => { saved = v.split("\n").length; } }),
  text(`共 ${note.split("\n").length} 行`),
  text(`已保存 ${saved} 行`),
  line([[1, 2, 3], [2, 1]], ["一", "三"])) })"#,
    );
    rt.tap_key("widget-input-r.0");
    for key in [Key::Text("a".into()), Key::Enter, Key::Text("b".into())] {
        key_press(&mut rt, key);
    }
    assert!(rt.shows("共 2 行"));
    // Cmd+Return hands the text to the widget instead of adding a third line.
    key_mods(
        &mut rt,
        Key::Enter,
        Mods {
            cmd: true,
            ..Mods::default()
        },
    );
    assert!(rt.shows("共 2 行") && rt.shows("已保存 2 行"));
    // The shorter line still names its missing observation.
    let said = format!("1, 2, 3; 2, 1, {}", crate::theme::tr("未知"));
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.label.as_deref() == Some(said.as_str()))
    );
}

#[test]
fn a_data_image_decodes_locally_without_a_network_job() {
    let mut s = state();
    s.images = Some(rune::ImageCache::new(std::sync::Arc::new(|| {})));
    s.islands = vec![json!({"id":"w","name":"本地图片","version":"v1"})];
    widget::fixture_load(
        &mut s,
        "w",
        r#"widget({view: () => image("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAgAAAAECAIAAAA8r+mnAAAASUlEQVR4nA3JMQEAQQgDwYhBDAZwsO2JwQYCEIOZ/E87EgqU6KFGiw4ZSVRQST2qqaWOMvXHBJPMY5pZ5hgzfzhw4ocbLz5s/AEVYyxVWjjuHwAAAABJRU5ErkJggg==")})"#,
        json!({}),
    );
    let mut rt = runtime(s, (1280.0, 860.0));
    {
        let artwork = rt.state.artwork.borrow();
        let widget_images: Vec<_> = artwork
            .iter()
            .filter(|(key, _)| key.starts_with("widget-image:"))
            .collect();
        assert_eq!(widget_images.len(), 1);
        let image = widget_images[0].1;
        image.wait().unwrap();
        assert_eq!(image.size(), Some([8, 4]));
    }
    widget::poll(&mut rt.state, std::time::Instant::now(), true);
    assert!(rt.state.widgets.jobs.is_empty());
}

#[test]
fn a_picture_that_will_not_decode_says_so_where_it_would_show() {
    let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
    let open = |bytes: Vec<u8>| {
        let image = cache.load(bytes);
        let _ = image.wait();
        let mut s = state();
        super::space::scenes::fixture_card(
            &mut s,
            json!({"path":"mine/a.png","name":"a.png","kind":"image"}),
        );
        s.space.image = Some(("mine/a.png".into(), Ok(image)));
        runtime(s, (1280.0, 860.0))
    };
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(8, 4, image::Rgba([200, 60, 60, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let good = open(png.into_inner());
    let rect = good.presented("space-image").unwrap().0;
    assert!(rect[2] > 200.0 && rect[3] > 200.0, "{rect:?}");
    let bad = open(b"\x89PNG\r\n\x1a\nnot a picture".to_vec());
    assert!(bad.presented("space-image").is_none());
    assert!(bad.shows("读不了这张图片"));
}

#[test]
fn ultrafast_draws_a_second_bolt_by_its_tier_id() {
    // Codex names its tiers Fast and Ultrafast, but a bot keeps the id: `priority`, `ultrafast`.
    for (speed, extra_bolt) in [("priority", false), ("ultrafast", true)] {
        let mut s = state();
        s.bots[0]["provider"] = json!("codex");
        s.bots[0]["model"] = json!("gpt-5.5");
        s.bots[0]["speed"] = speed.into();
        s.put(
            "/providers",
            json!({"providers":[{
                "id":"codex","name":"Codex","installed":true,"enabled":true,
                "models":[{"id":"gpt-5.5","name":"GPT-5.5","speeds":[
                    {"id":"priority","name":"Fast"},{"id":"ultrafast","name":"Ultrafast"}
                ]}]
            }]}),
        );
        let rt = runtime(s, (1280.0, 860.0));
        assert!(rt.has("composer-speed-bolt-0"));
        assert_eq!(rt.has("composer-speed-bolt-1"), extra_bolt);
        assert!(rt.no("composer-speed-bolt-2"));
    }
}

#[test]
fn the_bot_menu_shrinks_to_its_delete_question() {
    // The confirm card: Cancel left of the action on one line, 20pt above the foot of a menu that
    // stands as tall as the question (the widget's own is held by `an_open_widget_deletes_…`).
    let mut s = state();
    super::bot_menu::open(&mut s, "beta");
    s.bot_menu.deleting = true;
    let mut rt = runtime(s, (1280.0, 860.0));
    let card = rect(&rt, "workbench-menu");
    let cancel = rect(&rt, "bot-delete-cancel");
    let accept = rect(&rt, "bot-delete-confirm");
    assert_eq!(cancel[1], accept[1], "the two keys share a line");
    assert!(cancel[0] + cancel[2] < accept[0], "取消 comes first");
    let foot = card[1] + card[3] - (accept[1] + accept[3]);
    assert!(
        (foot - 20.0).abs() < 0.5,
        "the keys sit {foot} above the foot"
    );
    rt.tap_key("bot-delete-cancel");
    assert!(!rt.state.bot_menu.deleting);
}

#[test]
fn a_sheet_moves_where_it_is_dragged_and_its_keys_still_press() {
    let mut rt = open_rt((1280.0, 860.0), |s| s.panel = Some("usage".into()));
    let sheet = |rt: &Runtime<State>| rect(rt, "settings-modal");
    let at = sheet(&rt);
    // A press on the sheet's own corner, where nothing of its own takes it, drags the sheet.
    let (x, y) = (at[0] + 6.0, at[1] + 6.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 60.0, y + 30.0);
    rt.pointer_move(x + 120.0, y + 60.0);
    rt.pointer_up(x + 120.0, y + 60.0);
    rt.frame(0.0);
    let moved = sheet(&rt);
    assert!(
        (moved[0] - at[0] - 120.0).abs() < 0.5 && (moved[1] - at[1] - 60.0).abs() < 0.5,
        "{at:?} moved to {moved:?}"
    );
    // It stays where it was put, and never leaves the window by its top.
    rt.pointer_down(moved[0] + 6.0, moved[1] + 6.0);
    rt.pointer_move(moved[0] + 6.0, -400.0);
    rt.pointer_up(moved[0] + 6.0, -400.0);
    rt.frame(0.0);
    assert_eq!(sheet(&rt)[1], 0.0);
    // A key on the sheet is pressed, not dragged: the close key closes it.
    rt.tap_key("panel-close");
    assert!(rt.state.panel.is_none());
}

#[test]
fn the_settings_pages_move_as_one_window() {
    let mut rt = open_rt((1280.0, 860.0), |s| s.panel = Some("settings".into()));
    let sheet = |rt: &Runtime<State>| rect(rt, "settings-modal");
    let at = sheet(&rt);
    let (x, y) = (at[0] + 6.0, at[1] + 6.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 60.0, y + 30.0);
    rt.pointer_move(x + 120.0, y + 60.0);
    rt.pointer_up(x + 120.0, y + 60.0);
    rt.frame(0.0);
    let moved = sheet(&rt);
    // Another page of settings opens where the window was put, not back in the middle.
    for page in ["appearance", "providers", "account", "about"] {
        rt.state.panel = Some(page.into());
        settle_rt(&mut rt);
        assert_eq!(sheet(&rt)[..2], moved[..2], "{page}");
    }
}

#[test]
fn the_model_menu_hangs_from_the_chip_after_switching_bots() {
    // Both Bots show the same chip in the same place, so the chip is not drawn anew on the switch.
    let mut rt = runtime(state(), (1330.0, 890.0));
    rt.state.selected = Some("beta".into());
    settle_rt(&mut rt);
    let chip = rect(&rt, "composer-model");
    rt.tap_key("composer-model");
    let key = super::panels::model_anchor(&rt.state);
    assert_eq!(key.and_then(|key| rt.state.motion.anchor(&key)), Some(chip));
}

/// The error toast reads across, as wide as its words up to its limit: in the centred column
/// above the composer it must not shrink to one character a line.
#[test]
fn the_error_toast_reads_across() {
    for message in [
        "请先登录 GenmuID",
        "界面偏好没有保存：连不上 Genmubot，请检查网络。",
    ] {
        let rt = open_rt((1280.0, 860.0), |s| s.error = Some(message.into()));
        let [_, _, width, height] = rect(&rt, "error-toast");
        assert!(width > 140.0, "{message}: toast is {width} wide");
        assert!(height < 48.0, "{message}: toast is {height} tall");
    }
    let rt = open_rt((1280.0, 860.0), |s| {
        s.error = Some("连不上 Genmubot，请检查网络。".repeat(12))
    });
    let [_, _, width, _] = rect(&rt, "error-toast");
    assert!(
        (400.0..=520.0).contains(&width),
        "a long toast is {width} wide"
    );
    // A long line with spaces (English) wraps inside it too, and the X stays in the toast.
    for message in [
        "Accessibility permission is required. Allow Genmubot Computer Use in System Settings."
            .to_owned(),
        "连不上 Genmubot，请检查网络。".repeat(12),
    ] {
        let rt = open_rt((1280.0, 860.0), |s| s.error = Some(message.clone()));
        let toast = rect(&rt, "error-toast");
        let close = rect(&rt, "error-toast-close");
        assert!(
            close[0] >= toast[0] && close[0] + close[2] <= toast[0] + toast[2] + 0.5,
            "{message}: the X at {close:?} is outside the toast {toast:?}"
        );
    }
}

#[test]
fn phone_link_error_clears_the_controls() {
    for target in ["composer", "tab-bar"] {
        let mut rt = open_rt((320.0, 800.0), |s| {
            if target == "tab-bar" {
                s.selected = None;
            }
            open_link(
                s,
                "genmubot-company:team/11111111-2222-4333-8444-555555555555/invoice/11",
            );
        });
        let [x, y, w, h] = rect(&rt, COMPANY_LINK_NOTICE);
        assert!(x >= 0.0 && x + w <= 320.5 && y > 400.0);
        assert!(y + h <= rect(&rt, target)[1], "{target}");
        rt.tap_key("company-link-notice-close");
        assert!(rt.no(COMPANY_LINK_NOTICE) && rt.has(target));
    }
}

/// A phone that cannot start says what went wrong: no update frees its storage.
#[test]
fn a_failed_start_does_not_ask_for_an_update() {
    let rt = open_rt((390.0, 844.0), |s| {
        s.fatal = Some("No space left on device (os error 28)".into());
    });
    assert!(rt.has_text("出错了") && rt.shows("No space left on device"));
    let page = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("window"));
    assert_eq!(page.unwrap().label.as_deref(), Some("出错了"));
}

/// What pops up above the composer stays over it: never past its sides, at any window width.
#[test]
fn toasts_stay_as_wide_as_the_composer_at_most() {
    let mut wrong = Vec::new();
    for (width, side) in [
        (1600.0, false),
        (1280.0, false),
        (1280.0, true),
        (980.0, false),
        (390.0, false),
    ] {
        for message in [
            "连不上 Genmubot，请检查网络。".repeat(12),
            "发送失败".to_owned(),
        ] {
            let rt = open_rt((width, 860.0), |s| {
                s.chat_side = side;
                s.error = Some(message.clone());
                s.notice = Some(message.clone());
            });
            let mut offline = open_rt((width, 860.0), |s| {
                s.chat_side = side;
                s.chat_read_error = Some(message.clone());
                s.update_notice = Some(crate::model::UpdateNotice::Ready("9.9.9".into()));
            });
            offline.frame(0.0);
            for (rt, key) in [
                (&rt, "error-toast"),
                (&rt, "notice-toast"),
                (&offline, "chat-read-error"),
                (&offline, "desktop-update-notice"),
            ] {
                let [x, _, w, _] = rect(rt, "composer");
                let [left, _, wide, _] = rect(rt, key);
                let inside = left >= x - 0.5 && left + wide <= x + w + 0.5;
                let centred = ((left + wide / 2.0) - (x + w / 2.0)).abs() < 1.0;
                if !inside || !centred {
                    wrong.push(format!(
                        "{width} {side} {key}: {left}+{wide}, composer {x}+{w}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A long file name is cut short inside its chip: the size and the cross stay in the chip.
#[test]
fn a_long_attachment_name_stays_inside_its_chip() {
    let mut s = state();
    s.draft_attachments.insert(
        "alpha".into(),
        vec![json!({"id":"file-1","filename":"【D-U-N-S(R) Number検索サービス】D-U-N-S(R) Numberを通知いたします［管理番号：U261.md","size_bytes":3789})],
    );
    let rt = runtime(s, (1280.0, 860.0));
    let rect = |key: &str| rt.presented(key).unwrap().0;
    let [x, _, width, _] = rect("attachment-file-1");
    assert!(width <= 300.0, "chip is {width} wide");
    let [cross, _, cross_w, _] = rect("attachment-remove-file-1");
    assert!(
        cross >= x && cross + cross_w <= x + width + 0.5,
        "the cross is outside the chip"
    );
    let [open, _, open_w, _] = rect("attachment-open-file-1");
    assert!(open + open_w <= cross, "the name runs under the cross");
}

#[test]
fn a_long_inbox_scrolls_inside_the_mail_widget() {
    let mut s = state();
    fixtures::mail_inbox(&mut s);
    let b = s.mail.boxes.get_mut("fixture-mail").unwrap();
    let key = b.key();
    let page = b.pages.get_mut(&key).unwrap();
    let first = page.list[0].clone();
    page.list = (0..40)
        .map(|i| crate::mail_operations::Summary {
            id: format!("m{i}"),
            ..first.clone()
        })
        .collect();
    let mut rt = runtime(s, (1280.0, 860.0));
    let before = rect(&rt, "mail-message-m30");
    let top = rect(&rt, "mail-message-m0");
    rt.wheel(top[0] + 40.0, top[1] + 40.0, -600.0);
    rt.frame(0.0);
    let after = rect(&rt, "mail-message-m30");
    assert!(after[1] < before[1] - 100.0, "{before:?} -> {after:?}");
}

#[test]
fn switching_away_mid_conversion_keeps_the_unconfirmed_japanese_text() {
    let mut rt = runtime(state(), (1180.0, 800.0));
    rt.tap_key("composer-input/scroll/input");
    rt.ime(Ime::Commit("これは".into()));
    rt.ime(Ime::Preedit("日本語訳".into(), Some((12, 12)), Vec::new()));
    rt.frame(0.0);
    rt.finish_composition();
    rt.frame(0.0);
    assert_eq!(rt.state.composer.text, "これは日本語訳");
    assert!(rt.state.composer.preedit().is_none() && rt.state.actions.is_empty());
}

#[test]
fn in_a_team_bot_others_messages_carry_their_names_and_only_admins_reach_its_settings() {
    // Keep each phase's runtimes in a separate stack frame in debug builds.
    let s = check_team_chat_authors_and_stop_controls();
    let s = check_team_member_menus(s);
    check_team_admin_menus(s);
}

fn check_team_chat_authors_and_stop_controls() -> State {
    let rt = open_rt((1180.0, 860.0), fixtures::team_shared_chat);
    let texts: Vec<String> = all_texts(&rt);
    assert_eq!(
        texts.iter().filter(|t| *t == "田中").count(),
        1,
        "{texts:?}"
    );
    assert!(!texts.iter().any(|t| t == "佐藤"), "{texts:?}");
    // Nor the model under the input box, nor a new Bot.
    assert!(rt.no("composer-model"));
    let mut s = rt.state;
    s.running = true;
    for (task, stops) in [("t1", false), ("t2", true)] {
        s.thinking = vec![(task.into(), "fixture-main".into(), String::new())];
        let rt = runtime(s, (1180.0, 860.0));
        assert_eq!(rt.has("stop"), stops, "{task}");
        s = rt.state;
    }
    s.bots[0]["team"]["role"] = json!("admin");
    s.thinking = vec![("t1".into(), "fixture-main".into(), String::new())];
    let rt = runtime(s, (1180.0, 860.0));
    assert!(rt.has("stop"));
    rt.state
}

fn check_team_member_menus(mut s: State) -> State {
    s.bots[0]["team"]["role"] = json!("member");
    s.running = false;
    s.thinking.clear();
    // A saved chat is closed only by its managers; a new unsent one by anyone.
    s.thread = Some("fixture-thread".into());
    let mut rt = runtime(s, (1180.0, 860.0));
    if rt.has(conversation::MORE_MENU) {
        rt.tap_key(conversation::MORE_MENU);
        assert!(rt.no("thread-close") && rt.no("bot-settings"));
        rt.upd(|s| s.panel = None);
    }
    let mut s = rt.state;
    s.thread = Some("unsent".into());
    let mut rt = runtime(s, (1180.0, 860.0));
    rt.tap_key(conversation::MORE_MENU);
    assert!(rt.has("thread-close"));
    let mut s = rt.state;
    s.panel = None;
    s.thread = None;
    super::bot_details::open(&mut s, "fixture-main", 1180.0);
    assert!(s.bot_details.bot.is_none());
    assert_ne!(s.panel.as_deref(), Some("bot-settings"));
    super::bot_menu::open(&mut s, "fixture-main");
    assert_eq!(s.panel.as_deref(), Some("bot-menu"));
    let rt = runtime(s, (1180.0, 860.0));
    assert!(rt.has("bot-menu-pin") && rt.has("bot-menu-unread") && rt.has("bot-menu-hide"));
    assert!(rt.no("bot-menu-rename") && rt.no("bot-menu-delete"));
    let mut s = rt.state;
    s.panel = None;
    s
}

fn check_team_admin_menus(mut s: State) {
    s.bots[0]["team"]["role"] = json!("admin");
    assert!(!s.chat_only());
    super::bot_menu::open(&mut s, "fixture-main");
    assert_eq!(s.panel.as_deref(), Some("bot-menu"));
    // A message out of the chat keeps its author.
    let row = crate::presentation::dialogue(&[json!(
        {"kind":"user_message","id":"m1","task_id":"t","content":"你好","author":{"user":"tanaka","name":"田中"}}
    )]);
    assert_eq!(row[0]["author"], json!({"user":"tanaka","name":"田中"}));
    s.panel = None;
    let rt = runtime(s, (1180.0, 860.0));
    assert!(rt.has("composer-model"));
    let mut s = rt.state;
    s.thread = Some("fixture-thread".into());
    let mut rt = runtime(s, (1180.0, 860.0));
    rt.tap_key(conversation::MORE_MENU);
    assert!(rt.has("thread-close"));
}

#[test]
fn reading_further_up_offers_a_key_back_to_the_newest_message() {
    let mut s = state();
    s.messages = (0..60)
        .map(|i| json!({"id":format!("m{i}"),"entry":i + 1,"role":"assistant","text":format!("第 {i} 条")}))
        .collect();
    let mut rt = runtime(s, (1120.0, 780.0));
    assert!(rt.no("chat-latest"));
    let page = rect(&rt, "chat-scroll");
    let header = rect(&rt, "chat-header");
    assert!(page[1] >= header[1] + header[3] - 0.5);
    rt.wheel(page[0] + 40.0, page[1] + 4.0, 100_000.0);
    rt.frame(0.0);
    rt.frame(0.0);
    assert!(rt.state.chat_away);
    let (x, y) = rt.find("chat-latest").expect("missing chat-latest");
    tap(&mut rt, x, y);
    for _ in 0..120 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!rt.state.chat_away);
    assert!(rt.no("chat-latest"));
}

#[test]
fn zooming_a_long_chat_keeps_the_reading_row_and_draft() {
    let mut s = state();
    s.messages = (1..=60).map(|i| json!({"id":i,"role":"assistant","text":format!("Reply {i}. {}", "A wrapped reply. ".repeat(20))})).collect();
    s.composer = TextEdit::new("Unsent");
    let mut rt = runtime(s, (1280., 820.));
    rt.on_key = Some(window_key);
    rt.tap_key("composer-input");
    rt.state.composer.set_selection(2, 4);
    rt.update(|_, tx| tx.scroll_key_to("message-35", -8.));
    for _ in 0..6 {
        rt.frame(0.);
    }
    let y = rect(&rt, "message-35")[1] - rect(&rt, "chat-scroll")[1];
    for (k, expected) in (105..=130)
        .step_by(5)
        .map(|size| ('+', size))
        .chain((80..130).step_by(5).rev().map(|size| ('-', size)))
        .chain([('0', 100)])
    {
        key_mods(
            &mut rt,
            Key::Command(k),
            Mods {
                cmd: true,
                ..Default::default()
            },
        );
        for _ in 0..4 {
            rt.frame(0.);
        }
        assert_eq!(rt.state.ui_size, expected as f32);
        assert!(rt.state.chat_away);
        let next = rect(&rt, "message-35")[1] - rect(&rt, "chat-scroll")[1];
        assert!(
            (y - next).abs() < 16.,
            "{}% zoom: {y} -> {next}",
            rt.state.ui_size
        );
    }
    assert_eq!(rt.state.composer.range(), (2, 4));
    assert_eq!(rt.state.composer.text, "Unsent");
}

#[test]
fn long_reply_contents_jump_to_prose_headings_and_skip_code() {
    let mut s = state();
    let body = format!(
        "# First ($)\n\n{}\n\n```txt\n# Literal\n```\n\n## Second\n\n{}",
        "Example text. ".repeat(250),
        "More text. ".repeat(250)
    );
    s.messages = vec![json!({"id":101, "role":"assistant", "text":body})];
    let mut rt = runtime(s, (1120.0, 780.0));
    let page = rect(&rt, "chat-scroll");
    rt.wheel(page[0] + 40.0, page[1] + 4.0, 100_000.0);
    rt.frame(0.0);
    rt.frame(0.0);
    assert!(rt.state.chat_away);
    assert!(rt.no("jump-section-message-101-0"));
    // A forced settle resets the wheel position. Tap the actual visible controls.
    let (x, y) = rt.find("outline-alpha-message-101").unwrap();
    assert!((page[1]..page[1] + page[3]).contains(&y));
    tap(&mut rt, x, y);
    let (x, y) = rt.find("jump-section-message-101-1").unwrap();
    assert!((page[1]..page[1] + page[3]).contains(&y));
    assert!(rt.no("jump-section-message-101-2"));
    // Once in the contents and once over its section.
    let first = |e: &rune::ElementInfo| e.text.as_deref() == Some("First ($)");
    assert_eq!(rt.elements().iter().filter(|e| first(e)).count(), 2);
    tap(&mut rt, x, y);
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    let target = rect(&rt, "section-message-101-1");
    assert!(
        (target[1] - rect(&rt, "chat-scroll")[1] - 8.0).abs() < 1.0,
        "target={target:?}, viewport={:?}",
        rect(&rt, "chat-scroll")
    );
}

#[test]
fn switching_bots_restores_a_reading_anchor_after_new_messages() {
    let mut s = state();
    s.messages = (1..=60)
        .map(|i| json!({"id": i, "role":"assistant", "text": format!("Reply {i}")}))
        .collect();
    let mut messages = s.messages.clone();
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.update(|_, tx| tx.scroll_key_to("message-15", -8.0));
    for _ in 0..5 {
        rt.frame(0.0);
    }
    let y = rect(&rt, "message-15")[1];
    assert!(rt.state.chat_away);
    assert!(rt.no("chat-new-below"));
    rt.upd(|s| s.select_bot("beta".into()));
    assert!(!rt.state.chat_away);
    // A streamed reply can gain entries without gaining a row.
    messages.last_mut().unwrap()["entry_ids"] = json!([60, 61]);
    rt.upd(move |s| {
        s.select_bot("alpha".into());
        s.replace_messages(messages);
    });
    for _ in 0..5 {
        rt.frame(0.0);
    }
    assert!(rt.state.chat_away);
    assert!((rect(&rt, "message-15")[1] - y).abs() < 1.0);
    assert!(rt.has("chat-new-below"));
    rt.upd(|s| s.select_bot("beta".into()));
    assert_eq!(rt.state.last_read_entries["alpha"], 60);
    assert!(rt.no("chat-new-below"));
}

#[test]
fn an_approval_sits_in_the_replies_column() {
    let mut s = state();
    s.messages = vec![
        json!({"id": 7, "entry": 7, "role": "assistant", "text": "好", "created_at": "2026-11-06T12:00:00Z"}),
        json!({"id":"approval-entry","role":"approval","text":"修改文件","action":{"id":"approve-1","payload_hash":"h","status":"pending","request":{"method":"POST","path":"/files","body":{"name":"example.txt"}}}}),
    ];
    let all = runtime(s, (1120.0, 780.0)).elements();
    let rect = |key: &str| {
        all.iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap()
            .rect
    };
    assert_eq!(rect("action-approve-1")[0], rect("message-bubble")[0]);
}

#[test]
fn a_long_line_of_code_scrolls_in_its_block_and_leaves_the_bubble_in_the_column() {
    let mut s = state();
    s.messages = vec![json!({
        "id": 7, "entry": 7, "role": "assistant",
        "text": format!("看这条命令：\n\n```bash\n{}\n```", "pomo log --today ".repeat(30)),
        "created_at": "2026-11-06T12:00:00Z"
    })];
    let all = runtime(s, (1120.0, 780.0)).elements();
    let rect = |key: &str| {
        all.iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap()
            .rect
    };
    let (code, column) = (rect("code-1"), rect("messages"));
    assert!(
        code[0] + code[2] <= column[0] + column[2],
        "{code:?} {column:?}"
    );
}

/// Words with nowhere to break are not cut at the bubble's edge: the table scrolls to its last
/// letters and copies as one table, and the wheel and a finger over it still scroll the chat.
#[test]
fn a_table_wider_than_its_bubble_scrolls_in_it_and_leaves_the_chat_its_own_scrolling() {
    use rune::TouchPhase::{Ended, Moved, Started};
    let [first, last] = ["a", "z"].map(|letter| letter.repeat(90));
    for role in ["assistant", "user"] {
        let mut s = state();
        s.messages = (1..=30)
            .map(|id| json!({"id": id, "entry": id, "role": role, "text": "Short."}))
            .collect();
        s.messages[29]["text"] = json!(format!("| {first} | {last} |\n|:--|:--|\n| 1 | 2 |"));
        let mut rt = runtime(s, (1120.0, 780.0));
        let cell = |rt: &Runtime<State>, said: &str| {
            rt.elements()
                .into_iter()
                .find(|e| e.text.as_deref() == Some(said))
                .unwrap()
                .rect
        };
        let bubble = rt
            .elements()
            .iter()
            .rfind(|e| e.key.as_deref() == Some("message-bubble"))
            .unwrap()
            .rect;
        let end = bubble[0] + bubble[2];
        let (x, y) = (bubble[0] + 40.0, cell(&rt, &first)[1] + 8.0);
        let far = cell(&rt, &last);
        assert!(far[0] + far[2] > end, "{role}: {far:?} in {bubble:?}");
        rt.wheel_xy(x, y, -5000.0, 0.0);
        rt.frame(0.0);
        let near = cell(&rt, &last);
        assert!(near[0] + near[2] <= end, "{role}: {near:?} in {bubble:?}");
        assert_eq!(near[2], far[2], "{role}");

        // From behind the heading to the end of the last row.
        let last_row = cell(&rt, "2");
        let ends = [near, last_row].map(|r| (r[0] + r[2] - 1.0, r[1] + 8.0));
        rt.pointer_down(ends[0].0, ends[0].1);
        rt.pointer_move(ends[1].0, ends[1].1);
        rt.pointer_up(ends[1].0, ends[1].1);
        assert_eq!(rt.selected_text().as_deref(), Some("1\t2"), "{role}");

        let at = |rt: &Runtime<State>| {
            let (_, chat) = rt.scroll_offset_f64("chat-scroll").unwrap();
            (cell(rt, &last)[0], chat)
        };
        let before = at(&rt);
        rt.wheel(x, y, 10.0);
        rt.frame(0.0);
        let wheeled = at(&rt);
        assert!(wheeled.0 == before.0 && wheeled.1 < before.1, "{role}");
        let mut pan = |id: u64, [dx, dy]: [f32; 2]| {
            let (x, y) = (x, cell(&rt, &last)[1] + 8.0);
            let start = id as f64;
            rt.touch(id, Started, x, y, start);
            for step in [0.5, 1.0] {
                rt.touch(id, Moved, x + dx * step, y + dy * step, start + 0.1);
                rt.frame(0.0);
            }
            let moved = at(&rt);
            rt.touch(id, Ended, x + dx, y + dy, start + 0.5);
            rt.frame(0.0);
            moved
        };
        let across = pan(1, [2.0, 40.0]);
        assert!(across.0 == before.0 && across.1 < wheeled.1, "{role}");
        let along = pan(2, [40.0, 2.0]);
        assert!(along.0 > before.0 && along.1 == across.1, "{role}");
    }
}

#[test]
fn switching_thinking_tools_keeps_the_last_message_and_status_in_place() {
    for (width, font_size) in [
        (1180.0, 14.0),
        (480.0, 14.0),
        (390.0, 14.0),
        (320.0, 14.0),
        (320.0, 21.0),
    ] {
        let mut s = state();
        s.font_size = font_size;
        s.bots[0]["name"] = json!("Design Bot");
        s.bots[0]["provider"] = json!("claude");
        s.bots[0]["model"] = json!("opus");
        s.thinking = vec![("t1".into(), "alpha".into(), String::new())];
        // Fill the viewport so resizing the last row would move the reply above it.
        s.messages = (1..=25)
            .map(|i| json!({"id":i, "entry":i, "role":"assistant", "text":format!("Reply {i}.")}))
            .collect();
        s.messages[24]["task_id"] = json!("t1");
        s.messages[24]["streaming"] = json!(true);
        let mut rt = runtime(s, (width, 800.0));
        let anchors = |rt: &Runtime<State>| {
            let [_, y, _, h] = rect(rt, "message-working");
            let [x, top, ..] = rect(rt, "shimmer");
            [
                rect(rt, "message-25")[1],
                y,
                h,
                rect(rt, "thinking-model-t1")[1],
                x,
                top,
            ]
        };
        let before = anchors(&rt);
        let speaker = rect(&rt, "thinking-speaker-t1");
        assert!(rt.has("thinking-dots"));
        for step in ["command:0", "read:1", "github:2", ""] {
            rt.upd(|s| s.thinking[0].2 = step.into());
            assert!(rt.has(if step.is_empty() {
                "thinking-dots"
            } else {
                "working-call"
            }));
            for frame in 0..=12 {
                assert_eq!(
                    anchors(&rt),
                    before,
                    "width {width}, font {font_size}, step {step}, frame {frame}"
                );
                rt.frame(1.0 / 60.0);
            }
        }
        rt.upd(|s| s.bots[0]["company_model"] = json!({"available":false}));
        settle_rt(&mut rt);
        assert!(rt.no("thinking-model-t1"));
        assert_eq!(rect(&rt, "message-25")[1], before[0]);
        assert_eq!(rect(&rt, "shimmer")[0], before[4]);
        rt.upd(|s| {
            s.messages[24]["run"] =
                json!({"provider":"claude","vendor":"deepseek","model":"deepseek-v4.1-flash"});
        });
        settle_rt(&mut rt);
        assert_eq!(anchors(&rt), before, "run model at {width}/{font_size}");
        assert_eq!(rect(&rt, "thinking-speaker-t1"), speaker);
        rt.upd(|s| {
            s.thinking[0].2 = "web:3".into();
            s.virtual_browser = Some(json!({"active":true,"surface_id":"virtual:alpha"}));
        });
        settle_rt(&mut rt);
        assert_eq!(anchors(&rt), before, "browser at {width}/{font_size}");
        rt.tap_key("working-open-browser-t1");
        if width < 760.0 {
            assert_eq!(rt.panel(), Some(panels::screen::PAGE));
        } else {
            assert_eq!(rt.state.chat_side_tab, crate::model::ChatSideTab::Browser);
        }
    }
}

#[test]
fn thinking_stays_outside_the_answer_while_streaming() {
    for (size, streaming) in [
        ((1120.0, 780.0), false),
        ((1120.0, 780.0), true),
        ((375.0, 812.0), true),
    ] {
        let mut s = state();
        s.thinking = vec![("t1".into(), "fixture-main".into(), String::new())];
        s.messages = vec![json!({
            "id": 7, "entry": 7, "role": "assistant", "text": "写到一半", "task_id": "t1",
            "streaming": streaming, "created_at": "2026-11-06T12:00:00Z"
        })];
        let rt = runtime(s, size);
        assert!(rt.has("shimmer"));
        assert!(!has_key_in(&rt, "message-working", "message-bubble/"));
        assert_eq!(
            rt.elements()
                .iter()
                .filter(|e| e.key.as_deref() == Some("message-working"))
                .count(),
            1
        );
        rt.hidden(&["message-head", "message-model", "message-bot-avatar"]);
        for key in [
            "thinking-avatar",
            "thinking-speaker-t1",
            "thinking-model-t1",
            "shimmer",
        ] {
            assert!(has_key_in(&rt, key, "thinking-t1/"), "{key}");
            let [x, _, width, _] = rect(&rt, key);
            assert!(
                x >= 0.0 && width > 0.0 && x + width <= size.0,
                "{key}: {x} + {width}"
            );
        }
    }
}

#[test]
fn queued_optimistic_send_stays_below_active_thinking_and_above_idle_pending_send() {
    // When idle: optimistic user message renders above the pending-send thinking indicator.
    let (connected_idle, _rx1, _ev1) = crate::controller::tests::connected();
    let mut idle = state();
    idle.bridge = connected_idle.bridge;
    idle.backend_session = Some(0);
    idle.settled = true;
    idle.messages.clear();
    idle.composer = rune::TextEdit::new("First prompt");
    idle.queue_send();
    let rt_idle = runtime(idle, (1180.0, 800.0));
    let optimistic_y = rt_idle.find("pending-send-status").expect("pending send").1;
    let pending_thinking_y = rt_idle
        .find("thinking-pending-send")
        .expect("pending thinking")
        .1;
    assert!(
        optimistic_y < pending_thinking_y,
        "idle optimistic message ({optimistic_y}) should sit above pending-send thinking ({pending_thinking_y})"
    );

    // When a previous turn is actively thinking: keep the live thinking row right beneath
    // the active turn and place the newly queued user message AFTER it.
    let (connected_busy, _rx2, _ev2) = crate::controller::tests::connected();
    let mut busy = state();
    busy.bridge = connected_busy.bridge;
    busy.backend_session = Some(0);
    busy.settled = true;
    busy.thinking = vec![("t1".into(), "fixture-main".into(), String::new())];
    busy.messages = vec![json!({
        "id": 1, "entry": 1, "role": "user", "text": "Turn 1", "task_id": "t1",
        "created_at": "2026-11-06T12:00:00Z"
    })];
    busy.composer = rune::TextEdit::new("Follow-up prompt");
    busy.queue_send();
    let rt_busy = runtime(busy, (1180.0, 800.0));
    let active_thinking_y = rt_busy.find("thinking-t1").expect("active thinking").1;
    let queued_y = rt_busy.find("pending-send-status").expect("queued send").1;
    assert!(
        active_thinking_y < queued_y,
        "active thinking ({active_thinking_y}) should stay above queued optimistic send ({queued_y})"
    );
}

#[test]
fn a_message_keeps_the_owners_line_breaks_and_carries_its_time() {
    let mut s = state();
    let at = "2026-11-19T03:05:00Z";
    s.messages = vec![
        json!({"id":"a","entry":1,"role":"user","text":"第一行\n第二行","created_at":at}),
        json!({"id":"b","entry":2,"role":"assistant","text":"上半句\n下半句","created_at":at}),
    ];
    let rt = runtime(s, (1120.0, 780.0));
    // The owner broke the line; the Bot's Markdown joins a soft break as Markdown does.
    assert_shows(&rt, &["第一行\n第二行", "上半句 下半句"]);
    let local = chrono::DateTime::parse_from_rfc3339(at)
        .unwrap()
        .with_timezone(&chrono::Local)
        .format("%H:%M")
        .to_string();
    let times = rt
        .elements()
        .into_iter()
        .filter(|e| e.key.as_deref() == Some("message-time"))
        .map(|e| e.text.unwrap_or_default())
        .collect::<Vec<_>>();
    assert_eq!(times, [local.clone(), local]);
}

#[test]
fn mail_folders_follow_the_button_or_become_a_sheet_when_the_dock_is_hidden() {
    let mut rt = open_rt((1280., 860.), fixtures::mail_folders);
    for width in [1280., 420., 1360.] {
        rt.set_viewport((width, 860.), 1.);
        settle_rt(&mut rt);
        let [mx, my, mw, mh] = rect(&rt, "workbench-menu");
        if width == 420. {
            assert!(
                (my + mh - 852.).abs() < 1.,
                "hidden dock: {mx} {my} {mw} {mh}"
            );
        } else {
            let [x, y, w, h] = rect(&rt, "mail-folders-more-fixture-mail");
            assert!((my - y - h - 6.).abs() < 1. && mx < x + w && mx + mw > x);
        }
    }
}

#[test]
fn bot_context_menu_uses_the_click_and_its_submenu_follows_the_visible_row() {
    for zoom in [100., 130.] {
        let mut rt = open_rt((1430., 850.), |s| s.ui_size = zoom);
        let (x, y) = rt.find("bot-alpha").unwrap();
        right_tap(&mut rt, x, y);
        settle_rt(&mut rt);
        let [mx, my, ..] = rect(&rt, "workbench-menu");
        assert!(
            (mx - x).abs() < 2. && (my - y).abs() < 2.,
            "{mx} {my} vs {x} {y}"
        );
        rt.tap_key("bot-menu-move");
        settle_rt(&mut rt);
        let [x, y, w, ..] = rect(&rt, "bot-menu-move");
        let [sx, sy, ..] = rect(&rt, "workbench-submenu");
        assert!(
            (sx - x - w).abs() < 12. && (sy - y).abs() < 2.,
            "zoom {zoom}: submenu {sx} {sy} vs row {x} {y} {w}"
        );
        assert!(rt.has("bot-group-create"));
    }
}

#[test]
fn dropdowns_follow_the_live_control_without_a_cached_rectangle() {
    for zoom in [100., 130.] {
        for button in ["new-bot", "settings-entry", "composer-plus"] {
            let mut rt = open_rt((1450., 960.), |s| s.ui_size = zoom);
            let anchor = if button == "composer-plus" {
                "composer"
            } else {
                button
            };
            let (x, y) = rt.find(button).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            // A different window last painted this key, then the cached layout was evicted.
            rt.state
                .motion
                .record_anchor(anchor, [730., 415., 30., 30.]);
            for frame in 0..3 {
                if frame == 1 {
                    rt.update(|s, _| s.motion = Default::default());
                }
                if frame == 2 {
                    rt.set_viewport((1330., 820.), 1.);
                }
                rt.frame(0.);
                settle_rt(&mut rt);
                let [x, y, w, h] = rect(&rt, anchor);
                let [mx, my, mw, mh] = rect(&rt, "workbench-menu");
                if button == "settings-entry" {
                    let gap = mx - x - w;
                    assert!(
                        (gap - 6. * zoom / 100.).abs() < 1.
                            && (my - y).abs() < 1.
                            && mw > 0.
                            && mh > 0.,
                        "avatar menu {mx} {my} vs {x} {y} {w} at {zoom}"
                    );
                    continue;
                }
                let gap = (my - y - h).abs().min((y - my - mh).abs());
                assert!(
                    mx < x + w && mx + mw > x && gap <= 12. && mw > 0. && mh > 0.,
                    "{button} frame {frame} zoom {zoom}: {mx} {my} {mw} {mh} vs {x} {y} {w} {h}"
                );
            }
            key_press(&mut rt, Key::Escape);
            assert!(rt.state.panel.is_none());
        }
    }
}

#[test]
fn the_reaction_key_s_menu_hangs_from_the_key() {
    let mut s = state();
    s.messages = vec![json!({
        "id": 7, "entry": 7, "role": "assistant", "text": "这是回复",
        "created_at": "2026-11-06T12:00:00Z"
    })];
    // A right-click somewhere else, earlier: its point is not where this menu goes.
    s.menu_at = Some([40.0, 700.0]);
    let mut rt = runtime(s, (1120.0, 780.0));
    hover(&mut rt, "message-bubble");
    rt.tap_key("message-tools-7");
    rt.frame(0.0);
    let key = rect(&rt, "message-tools-7");
    let menu = rect(&rt, "workbench-menu");
    assert_eq!(rt.state.menu_at, None);
    // Starting at the key's left edge, 6pt under it (or over it where there is no room below).
    assert!((menu[0] - key[0]).abs() < 1.0, "{menu:?} {key:?}");
    let under = (menu[1] - (key[1] + key[3] + 6.0)).abs() < 1.0;
    let over = (menu[1] + menu[3] + 6.0 - key[1]).abs() < 1.0;
    assert!(under || over, "{menu:?} {key:?}");
}

#[test]
fn a_one_word_message_s_tools_are_all_in_reach() {
    let mut s = state();
    s.messages = vec![json!({
        "id": 7, "entry": 7, "role": "user", "text": "好",
        "created_at": "2026-11-06T12:00:00Z"
    })];
    let mut rt = runtime(s, (1120.0, 780.0));
    // The bar is wider than the bubble; the hover group is as wide as the bar.
    for key in ["message-reply-7", "message-tools-7"] {
        let at = rt.find(key).unwrap();
        rt.pointer_move(at.0, at.1);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        let group = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("message-hover"))
            .unwrap();
        assert_eq!(group.hover, 1.0, "{key}");
    }
}

#[test]
fn a_widget_request_redacts_its_preview_but_sends_the_original() {
    let request = json!({
        "connector":"github",
        "method":"POST",
        "path":"/repos/example/project/issues",
        "query":{
            "label":"planning",
            "token":"synthetic-query-token",
            "callback":"https://example.invalid/preview?token=synthetic-url-token&view=summary"
        },
        "body":{
            "title":"Weekly planning",
            "settings":{"label":"Team agenda","api_key":"synthetic-body-key"},
            "note":"Credential reference: synthetic-body-key"
        }
    });
    let code =
        format!("widget({{ view: () => button('Create agenda', () => request({request})) }})");
    let mut rt = widget_runtime(json!({"id":"w","name":"Planning","version":"v1"}), &code);
    rt.tap_key("widget-button-r");
    assert!(rt.has("widget-request"));
    for words in [
        "Weekly planning",
        "Team agenda",
        "planning",
        "Credential reference: [redacted]",
        "https://example.invalid/preview?token=[redacted]&view=summary",
    ] {
        assert!(rt.shows(words), "ordinary request details remain visible");
    }
    for credential in [
        "synthetic-query-token",
        "synthetic-url-token",
        "synthetic-body-key",
    ] {
        assert!(
            !rt.shows(credential),
            "credential text stays out of the card"
        );
    }
    assert!(rt.state.widgets.jobs.is_empty());

    rt.tap_key("widget-request-confirm");
    let Some(widget::Job::Request { body, .. }) = rt.state.widgets.jobs.pop() else {
        panic!("expected the owner's confirmed request");
    };
    assert!(
        body == request,
        "confirmation sends the complete original request"
    );
    assert!(rt.no("widget-request"));
}

#[test]
fn a_long_conversation_list_fits_a_resized_right_panel_and_scrolls_to_its_last_item() {
    let mut rt = open_rt((1440.0, 720.0), |s| {
        s.chat_side_width = 520.0;
        s.threads = (0..80)
            .map(|i| json!({"id":format!("saved{i}"),"title":format!("本周计划 {i}")}))
            .collect();
    });
    rt.clicks(&["chat-side-toggle", conversation::THREAD_MENU]);
    let [x, y, w, h] = rect(&rt, "workbench-menu");
    let field = rect(&rt, conversation::THREAD_MENU);
    assert_eq!((x, w), (field[0], field[2]));
    assert!(h <= 240.0 && y + h <= 712.0, "menu at {y} height {h}");
    rt.wheel(x + 60.0, y + 45.0, -4000.0);
    rt.frame(0.0);
    settle_rt(&mut rt);
    rt.tap_key("thread-actions-saved79");
    assert!(rt.has("thread-actions-back"));
    rt.tap_key("thread-actions-back");
    rt.wheel(x + 60.0, y + 45.0, -4000.0);
    rt.frame(0.0);
    settle_rt(&mut rt);
    rt.tap_key("thread-saved79");
    assert_eq!(rt.state.thread.as_deref(), Some("saved79"));
    assert!(rt.has("chat-side") && rt.no("workbench-menu"));
}

#[test]
fn conversation_menu_respects_the_current_look_and_returns_to_the_same_thread() {
    use rune::render::{KIND_BACKDROP_BLUR, KIND_EFFECT};
    for size in [(320.0, 640.0), (1180.0, 800.0)] {
        let mut s = state();
        s.threads = vec![json!({"id":"saved","title":"本周计划"})];
        s.colour_theme = "#ff0055".into();
        let mut rt = runtime(s, size);
        rt.tap_key("chat-side-toggle");
        if size.0 > 320.0 {
            rt.tap_key(conversation::THREAD_MENU);
        }
        rt.clear();
        let menu = |rt: &Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("workbench-menu"))
                .unwrap()
        };
        if size.0 > 320.0 {
            let trigger = rect(&rt, conversation::THREAD_MENU);
            assert_eq!(trigger[3], 36.0);
            assert_eq!(menu(&rt).rect[2], trigger[2]);
            assert_eq!(menu(&rt).rect[0], trigger[0]);
        } else {
            assert_eq!(rect(&rt, "thread-saved")[3], menu::SHEET_ROW);
        }
        for (mode, theme) in [
            ("solid", "ocean"),
            ("solid", "graphite"),
            ("clay", "graphite"),
            ("flow", "graphite"),
        ] {
            rt.upd(|s| {
                s.glass_mode = mode.into();
                s.colour_theme = theme.into();
            });
            settle_rt(&mut rt);
            let check = |rt: &Runtime<State>| {
                let surface = menu(rt);
                let samples_backdrop = rt
                    .instances
                    .iter()
                    .any(|i| i.params[1] == KIND_EFFECT || i.params[1] == KIND_BACKDROP_BLUR);
                assert_eq!(samples_backdrop, mode == "flow", "{mode} {size:?}");
                if mode != "flow" {
                    let k = crate::theme::with_system(&rt.state, false);
                    assert_eq!(surface.fill, crate::theme::sheet(&rt.state, &k));
                    assert_eq!(surface.fill.a, 1.0);
                }
            };
            check(&rt);
            assert!(rt.no("thread-close-saved") && rt.no("thread-pin-saved"));
            rt.tap_key("thread-actions-saved");
            check(&rt);
            assert!(rt.has("thread-close-saved") && rt.has("thread-pin-saved"));
            rt.tap_key("thread-actions-back");
            assert!(rt.has("thread-main") && rt.has("thread-saved"));
            assert!(rt.state.thread.is_none() && rt.state.actions.is_empty());
        }
        rt.tap_key("thread-actions-saved");
        key_press(&mut rt, Key::Escape);
        settle_rt(&mut rt);
        assert!(rt.has("thread-main") && rt.state.thread_tools.is_none());
        rt.tap_key("thread-saved");
        assert_eq!(rt.state.thread.as_deref(), Some("saved"));
        assert!(rt.no("workbench-menu"));
    }
}

#[test]
fn the_systems_contrast_and_transparency_settings_replace_the_glass_while_they_are_on() {
    use crate::view::bot_details::background;
    use rune::render::KIND_EFFECT;
    for size in [(390.0, 844.0), (1180.0, 800.0)] {
        let mut s = state();
        s.colour_theme = "#ff0055".into();
        s.backend_session = Some(7);
        s.bots[0]["background"] = json!("0123456789abcdef");
        let read = background::next_read(&mut s).unwrap();
        let picture = rune::Pixels::new();
        picture.set(1, 1, vec![0, 0, 0, 255]);
        assert!(background::receive(&mut s, read, Ok(picture)));
        let mut rt = runtime(s, size);
        let lenses = |rt: &Runtime<State>| {
            rt.instances
                .iter()
                .filter(|i| i.params[1] == KIND_EFFECT)
                .count()
        };
        let behind = |rt: &Runtime<State>| {
            ["aurora-0", "aurora-1", "bot-chat-background"].map(|key| rt.has(key))
        };
        assert!(lenses(&rt) > 0);
        assert_eq!(behind(&rt), [true; 3]);
        let glass = format!("{:?}", rt.instances);
        let settings: [fn(&mut Runtime<State>, bool); 2] = [
            |rt, on| rt.set_system_increased_contrast(on),
            |rt, on| rt.set_system_reduced_transparency(on),
        ];
        for (i, set) in settings.into_iter().enumerate() {
            set(&mut rt, true);
            settle_rt(&mut rt);
            assert_eq!(lenses(&rt), 0, "{i} {size:?}");
            assert_eq!(behind(&rt), [false; 3], "{i} {size:?}");
            assert_eq!(rt.state.glass_mode, "flow", "the chosen look stays");
            set(&mut rt, false);
            settle_rt(&mut rt);
            assert_eq!(format!("{:?}", rt.instances), glass, "{i} {size:?}");
        }
    }
}

/// A light face is half see-through, and here other words pass under it.
#[test]
fn reduced_transparency_closes_a_table_header_and_a_carried_letter() {
    let mut s = State::default();
    fixtures::space_card_table(&mut s, false);
    s.mail.drag_chip = Some(([300.0, 200.0], "报价".into()));
    let mut rt = runtime(s, (1180.0, 800.0));
    for on in [false, true, false] {
        rt.set_system_reduced_transparency(on);
        settle_rt(&mut rt);
        for key in ["grid-head", "mail-drag-chip"] {
            let elements = rt.elements();
            let face = elements.iter().find(|e| e.key.as_deref() == Some(key));
            assert_eq!(face.unwrap().fill.a == 1.0, on, "{key}");
        }
    }
}

/// The accent may be any colour: indigo on the dark panel is 1.65:1.
#[test]
fn increased_contrast_leaves_no_control_ruled_in_the_accent_itself() {
    type Scene = fn(&mut State);
    let scenes: [(&str, Scene); 8] = [
        ("a table's chosen cell", |s| {
            fixtures::space_card_table(s, false);
            s.grid.at = Some(("r3".into(), "f3".into()));
        }),
        ("a sheet's chosen cell", crate::view::space::sheet::scene),
        ("a chosen avatar", fixtures::setup_bot_look),
        ("a letter being written", |s| {
            fixtures::mail_compose(s);
            s.mail.compose_mut().unwrap().text.focused = true;
        }),
        ("the line above new messages", |s| {
            s.unread_divider_after = Some(1);
            s.messages = vec![
                json!({"id":1,"entry":1,"role":"user","text":"Before"}),
                json!({"id":2,"entry":2,"role":"assistant","text":"New"}),
            ];
        }),
        ("a request that waits", |s| {
            s.messages = vec![json!({"id":1,"entry":1,"role":"approval","text":"",
                "action":{"id":"ask","connector":"github","payload_hash":"ask",
                    "status":"pending","request":{"method":"POST","path":"/x","body":{}}}})];
        }),
        ("the Bots of a team", |s| {
            s.boot["team"] = json!({"company":"gen12345678","user":"suzuki"});
            s.bots[1]["team"] = json!({"role":"member"});
        }),
        ("a workbench handed over", |s| {
            s.boot["team"] = json!({"company":"gen12345678","user":"suzuki","guest":true});
        }),
    ];
    for (name, scene) in scenes {
        let mut s = state();
        scene(&mut s);
        s.theme_mode = "dark".into();
        s.colour_theme = "indigo".into();
        let mut rt = runtime(s, (1180.0, 800.0));
        let k = crate::theme::for_state(&rt.state);
        let accent = k.c.bg_accent.premul_srgb(1.0);
        for on in [false, true] {
            rt.set_system_increased_contrast(on);
            settle_rt(&mut rt);
            // The corner lights are faint rings in the accent, and not controls.
            let ruled = rt.instances.iter().any(|i| {
                let alpha = i.border[3];
                alpha > 0.3 && (0..3).all(|c| (i.border[c] - accent[c] * alpha).abs() < 0.001)
            });
            assert_eq!(ruled, !on, "{name}");
        }
    }
}

/// A bar of 2 or 3pt is a line too, and in the accent itself it is as faint.
#[test]
fn increased_contrast_leaves_no_bar_in_the_accent_itself() {
    type Scene = (&'static str, fn(&mut State), fn(&mut Runtime<State>));
    // Where the bar stands, and how it comes on screen.
    let scenes: [Scene; 4] = [
        (
            "/composer-reply/",
            |s| s.messages = vec![json!({"id":7,"entry":7,"role":"assistant","text":"Plan"})],
            |rt| {
                hover(rt, "message-bubble");
                rt.tap_key("message-reply-7");
            },
        ),
        // Beside a block under the pointer.
        ("/page-text/", |s| fixtures::space_page(s, false), |_| {}),
        (
            "/page-toc-",
            |s| fixtures::space_page(s, false),
            |rt| rt.tap_key("page-toc-1"),
        ),
        (
            "/chat-scroll",
            |s| {
                let steps = json!({"t":"steps","p":{"items":["One","Two","Three"],"current":1}});
                let card = json!({"t":"card","p":{"title":"Plan"},"c":[steps]});
                let text = format!("```genmubot-card\n{card}\n```");
                s.messages = vec![json!({"id":7,"entry":7,"role":"assistant","text":text})];
            },
            |_| {},
        ),
    ];
    for (place, scene, act) in scenes {
        let mut s = state();
        scene(&mut s);
        s.theme_mode = "dark".into();
        s.colour_theme = "indigo".into();
        let mut rt = runtime(s, (1900.0, 1000.0));
        act(&mut rt);
        for on in [false, true] {
            rt.set_system_increased_contrast(on);
            settle_rt(&mut rt);
            let k = crate::theme::for_state(&rt.state);
            let accent = k.c.bg_accent;
            let elements = rt.elements();
            if place == "/composer-reply/" {
                // A reply is marked by a neutral separator even at normal contrast.
                let bar = elements
                    .iter()
                    .find(|e| e.path.contains(place) && e.rect[2..] == [2.0, 32.0])
                    .expect("the reply preview has a vertical rule");
                let line = if on {
                    k.c.border_base
                } else {
                    crate::theme::separator(&k)
                };
                assert_eq!(bar.fill, line, "{place}");
                assert_ne!(bar.fill.alpha(1.0), accent, "{place}");
                continue;
            }
            let faint = elements.iter().any(|e| {
                e.path.contains(place)
                    && e.rect[2].min(e.rect[3]) <= 3.0
                    && e.fill.a > 0.3
                    && e.fill.alpha(1.0) == accent
            });
            assert_eq!(faint, !on, "{place}");
        }
    }
}

/// Both mix their own faint ink, which the palette cannot reach.
#[test]
fn increased_contrast_draws_empty_stars_and_the_scroll_thumb_in_full() {
    let mut s = State::default();
    fixtures::mail_inbox(&mut s);
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.set_system_increased_contrast(true);
    settle_rt(&mut rt);
    let line = crate::theme::for_state(&rt.state).c.border_base;
    let elements = rt.elements();
    let part = |found: fn(&rune::ElementInfo) -> bool| elements.iter().find(|e| found(e)).unwrap();
    let star = part(|e| e.path.contains("/mail-star-0/") && e.text_color.is_some());
    assert_eq!(star.text_color, Some(line));
    assert_eq!(
        part(|e| e.path.ends_with("/scroll-bar/thumb-slot/thumb")).fill,
        line
    );
}

/// The line at rest is half see-through ink, which the palette cannot reach either.
#[test]
fn increased_contrast_draws_the_working_line_in_full_and_a_screen_reader_hears_it_once() {
    let mut s = state();
    s.thinking = vec![("t1".into(), "alpha".into(), String::new())];
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.set_system_increased_contrast(true);
    settle_rt(&mut rt);
    let colors = crate::theme::for_state(&rt.state).c;
    let elements = rt.elements();
    let line = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("message-working"))
        .unwrap()
        .label
        .as_deref();
    assert!(line.is_some());
    let mut saw_status = false;
    for e in elements
        .iter()
        .filter(|e| e.path.contains("/message-working/") && e.text.is_some())
    {
        let color = match e.key.as_deref() {
            Some("thinking-speaker-t1") => colors.text_base,
            Some("thinking-model-t1") => colors.text_muted,
            _ => {
                assert_eq!(e.text.as_deref(), line);
                saw_status = true;
                colors.text_muted
            }
        };
        assert_eq!((e.text_color, e.opacity), (Some(color), 1.0));
    }
    assert!(saw_status);
    let heard = rt.accessibility_tree().nodes;
    let heard = heard
        .iter()
        .filter(|(_, node)| node.label() == line || node.value() == line);
    assert_eq!(heard.count(), 1);
}

#[test]
fn a_long_conversation_name_stays_inside_the_heading_and_picker() {
    let title = "公司资料挂载验收：请实际执行只读挂载并汇报结果";
    for size in [(320.0, 640.0), (1180.0, 800.0)] {
        let mut s = state();
        s.threads = vec![json!({"id":"long","title":title})];
        s.thread = Some("long".into());
        let mut rt = runtime(s, size);
        let inside = |name: [f32; 4], region: [f32; 4]| {
            assert!(
                name[0] >= region[0] && name[0] + name[2] <= region[0] + region[2],
                "{size:?}: {name:?} {region:?}"
            );
        };
        if size.0 > 320.0 {
            rt.tap_key("chat-side-toggle");
            inside(
                rect(&rt, "chat-heading"),
                rect(&rt, conversation::THREAD_MENU),
            );
            rt.tap_key(conversation::THREAD_MENU);
        } else {
            inside(rect(&rt, "chat-heading"), rect(&rt, "chat-navigation"));
            rt.tap_key("chat-side-toggle");
        }
        let all = rt.elements();
        let tab = all
            .iter()
            .find(|e| e.key.as_deref() == Some("thread-long"))
            .unwrap()
            .rect;
        let menu_name = all
            .iter()
            .rfind(|e| e.text.as_deref() == Some(title) && e.rect[1] >= tab[1])
            .unwrap()
            .rect;
        inside(menu_name, tab);
        rt.tap_key("thread-main");
        assert_eq!(rt.state.thread, None);
        assert!(rt.shows("主对话") && rt.state.panel.is_none());
        rt.tap_key(conversation::MORE_MENU);
        assert!(rt.has("bot-settings") && rt.no("thread-close"));
        rt.tap_key("thread-new");
        assert!(has_action(&rt, |a| matches!(a, Action::NewThread)));
    }
}

#[test]
fn a_group_conversation_heading_keeps_members_and_name_in_its_menu() {
    let mut s = state();
    s.selected = Some("room".into());
    s.bots.push(json!({
        "id":"room","name":"发布小组","provider":"room","members":["alpha","beta"],"room_mode":"commander","coordination":{"commander":"alpha","phase":"idle"}
    }));
    let mut rt = runtime(s, (375.0, 812.0));
    let header = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("chat-heading"))
        .unwrap();
    assert_eq!(header.text.as_deref(), Some("发布小组"));
    assert!(rt.no(conversation::THREAD_MENU) && rt.no("chat-side-toggle"));
    assert!(rt.state.panel.is_none());
    rt.tap_key(conversation::MORE_MENU);
    assert!(rt.no("thread-new"));
    rt.tap_key("bot-settings");
    assert_eq!(rt.panel(), Some("room"));
    assert!(rt.has("room-name"));
}

#[test]
fn no_scene_cuts_the_ring_of_a_field() {
    let spec = crate::app_spec::workbench(|_, _, _| false);
    // Four windows at once.
    std::thread::scope(|threads| {
        for scenes in spec.scenes.chunks(spec.scenes.len().div_ceil(4)) {
            threads.spawn(move || {
                for (_, build) in scenes {
                    for size in [(1280.0, 860.0), (420.0, 820.0)] {
                        let mut s = State::default();
                        build(&mut s);
                        runtime(s, size);
                    }
                }
            });
        }
    });
}

#[test]
fn the_usage_sheet_widens_in_one_column_and_back() {
    let width = |rt: &Runtime<State>| rect(rt, "usage-report")[2];
    let mut rt = open_rt((1280.0, 820.0), fixtures::usage);
    // Widened until narrowed.
    assert!(rt.state.usage.wide);
    rt.tap_key("usage-wide");
    assert!(!rt.state.usage.wide);
    let narrow = width(&rt);
    rt.tap_key("usage-wide");
    assert!(rt.state.usage.wide);
    assert!(width(&rt) > narrow + 300.0, "{narrow} → {}", width(&rt));
    let bots = rect(&rt, "usage-bots");
    let overview = rect(&rt, "usage-overview");
    assert!(bots[1] > overview[1] + overview[3], "{bots:?} {overview:?}");
    assert!((bots[2] - overview[2]).abs() < 0.5, "{bots:?} {overview:?}");
    rt.tap_key("usage-wide");
    assert!(!rt.state.usage.wide);
    assert!((width(&rt) - narrow).abs() < 0.5);
    // A window with no room past the narrow sheet has no key to widen it.
    let rt = open_rt((600.0, 820.0), fixtures::usage);
    assert!(rt.no("usage-wide"));
}

#[test]
fn usage_pages_share_the_title_and_the_filters_stay_on_one_row() {
    let rt = open_rt((1280.0, 820.0), fixtures::usage);
    let header = rect(&rt, "settings-page-header");
    let tabs = rect(&rt, "usage-pages");
    let wide = rect(&rt, "usage-wide");
    // At the right end of the title row, just before the widen and close keys.
    assert!(
        tabs[1] >= header[1] && tabs[1] + tabs[3] <= header[1] + header[3],
        "{tabs:?} {header:?}"
    );
    assert!(
        tabs[0] + tabs[2] <= wide[0] && wide[0] - (tabs[0] + tabs[2]) < 8.0,
        "{tabs:?} {wide:?}"
    );
    // The filters keep the row under the title.
    assert!(rect(&rt, "usage-ranges")[1] >= header[1] + header[3]);

    for width in [242.0, 320.0, 390.0, 480.0] {
        let mut rt = open_rt((width, 844.0), fixtures::usage);
        let header = rect(&rt, "settings-page-header");
        let tabs = rect(&rt, "usage-pages");
        assert!(tabs[1] >= header[1] && tabs[1] + tabs[3] <= header[1] + header[3]);
        assert!(tabs[0] + tabs[2] <= rect(&rt, "panel-close")[0]);
        let dates = rect(&rt, "usage-ranges");
        let all = rect(&rt, "usage-range-0");
        let unit = rect(&rt, "usage-unit");
        let export = rect(&rt, "usage-export-csv");
        assert!(dates[1] >= header[1] + header[3]);
        assert!(all[0] + all[2] <= dates[0] + dates[2] + 0.5);
        assert!(dates[0] + dates[2] <= unit[0] && unit[0] + unit[2] <= export[0]);
        assert!(export[0] + export[2] <= width);
        for key in [unit, export] {
            assert_eq!((dates[1], dates[3]), (key[1], key[3]));
        }
        if width <= 390.0 {
            assert!(rt.no("usage-unit-cost"));
            rt.tap_key("usage-unit");
            assert!(matches!(
                rt.state.usage.unit,
                crate::model::UsageUnit::Tokens
            ));
            assert_eq!(rect(&rt, "usage-unit"), unit);
            assert_eq!(rect(&rt, "usage-export-csv"), export);
            rt.tap_key("usage-unit");
            assert!(matches!(rt.state.usage.unit, crate::model::UsageUnit::Cost));
        }
        rt.tap_key("usage-page-storage");
        assert!(rt.no("usage-toolbar"));
        rt.tap_key("usage-page-usage");
        assert!(rt.has("usage-toolbar"));
    }
}

#[test]
fn quota_windows_are_rows_of_one_card_and_storage_is_a_page_of_its_own() {
    use crate::model::USAGE_STORAGE;
    let mut rt = open_rt((1280.0, 820.0), fixtures::usage);
    // Each window a row of one list, one under another, as wide as it; a group of several names
    // each window.
    let list = rect(&rt, "usage-limit-list");
    let rows = [
        "usage-limit-codex-0",
        "usage-limit-codex-1",
        "usage-limit-claude-0",
    ]
    .map(|key| rect(&rt, key));
    for pair in rows.windows(2) {
        assert!(pair[1][1] >= pair[0][1] + pair[0][3], "{rows:?}");
    }
    assert!(
        rows.iter()
            .all(|r| (r[2] - rows[0][2]).abs() < 0.5 && r[2] <= list[2])
    );
    assert!(rt.shows("Codex\u{2003}每周") && rt.shows("剩 18%") && rt.has("usage-ranges"));

    rt.update(|s, _| {
        s.panel_cache.remove(USAGE_STORAGE);
    });
    rt.tap_key("usage-page-storage");
    assert!(rt.state.usage.storage);
    assert!(rt.read(USAGE_STORAGE) && rt.no("usage-ranges") && rt.no("usage-limit-list"));
    assert!(rt.has("usage-storage-loading"));
    rt.clear();
    rt.clicks(&["usage-page-usage", "usage-page-storage"]);
    assert!(!rt.read(USAGE_STORAGE) && rt.has("usage-storage-loading"));
    // A scan that failed says so, in place of the spinner, and reads again on its key.
    rt.upd(|s| {
        s.usage.storage_pending = false;
        s.usage.storage_error = Some("请求超时".into());
    });
    assert!(rt.no("usage-storage-loading") && rt.shows("请求超时"));
    rt.clear();
    rt.tap_key("usage-storage-error-retry");
    assert!(rt.state.usage.storage_error.is_none() && rt.has("usage-storage-loading"));
    assert!(rt.read(USAGE_STORAGE));
    rt.upd(|s| {
        s.usage.storage_pending = false;
        fixtures::usage_storage(s);
    });
    assert!(rt.no("usage-storage-loading") && rt.shows("12.7 GB") && rt.shows("磁盘还剩 25.0 GB"));
    for kind in ["bots", "space", "chats", "usage", "backups", "other"] {
        assert!(rt.has(&format!("usage-storage-{kind}")), "{kind}");
    }
    assert!(rt.shows("6.3 GB") && rt.shows("数据备份"));
    // Each kind its share of the bar.
    let bar = rect(&rt, "usage-storage-bar");
    assert!(bar[2] > 400.0, "{bar:?}");
    rt.tap_key("usage-page-usage");
    assert!(!rt.state.usage.storage && rt.has("usage-limit-list"));

    let mut s = state();
    fixtures::usage(&mut s);
    s.boot["team"] = json!({"user": "member"});
    s.usage.storage = true;
    let rt = runtime(s, (1280.0, 820.0));
    assert!(rt.no("usage-page-storage") && rt.no("usage-storage"));
    assert!(rt.has("usage-limit-list"));
}

#[test]
fn quota_rows_put_the_bar_under_their_name_on_a_phone() {
    let rt = open_rt((390.0, 844.0), fixtures::usage);
    let row = rect(&rt, "usage-limit-codex-0");
    // Name, reset and figure over a bar the row's width: taller than one line.
    assert!(row[3] > 50.0, "{row:?}");
}

#[test]
fn about_lists_every_version_and_nothing_offers_an_update_check() {
    // Updates download by themselves; a downloaded one asks to restart in the window.
    let mut rt = open_rt((1120.0, 780.0), |s| s.panel = Some("about".into()));
    rt.hidden(&["about-update", "about-history"]);
    assert!(rt.has("about-history-list"));
    assert!(!rt.shows("SIL OFL 1.1") && !rt.shows("Solar Icons, CC BY 4.0"));
    rt.update(|s, _| s.panel = None);
    rt.tap_key("settings-entry");
    assert!(rt.no("owner-menu-update"));

    let mut s = state();
    s.selected = None;
    s.panel = Some("settings".into());
    let rt = runtime(s, (390.0, 780.0));
    assert!(rt.has("settings-usage") && rt.no("settings-update"));
}

#[test]
fn about_shows_the_newest_version_and_folds_the_ones_before_it() {
    let shown = |rt: &Runtime<State>| {
        rt.elements()
            .iter()
            .filter(|e| {
                e.role == "heading"
                    && e.text.as_deref().is_some_and(|t| {
                        t.split('.').count() == 3
                            && t.split('.')
                                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                    })
            })
            .count()
    };
    let older = "about-history-older";
    let has_older = crate::view::release_history().len() > 1;
    for (height, expect_scroll) in [(780.0, false), (220.0, true)] {
        let mut rt = open_rt((1120.0, height), |s| s.panel = Some("about".into()));
        assert_eq!(shown(&rt), 1);

        if !has_older {
            assert!(
                rt.no(older),
                "single release omits older-versions disclosure"
            );
            continue;
        }

        // Wrapped release notes can put the disclosure below the scroll viewport.
        let [x, y, w, h] = rect(&rt, "settings-page-scroll");
        if expect_scroll {
            let (_, button_y) = rt.find(older).unwrap();
            assert!(button_y >= y + h, "short window should require scrolling");
        }
        // The disclosure is the final row. Bring all of it into view even when
        // different font metrics leave its center just inside the scroll clip.
        rt.wheel(x + w / 2.0, y + h / 2.0, -4000.0);
        settle_rt(&mut rt);
        let [_, top, _, height] = rect(&rt, older);
        assert!(
            top >= y && top + height <= y + h,
            "disclosure is outside the viewport"
        );

        rt.tap_key(older);
        assert!(shown(&rt) > 1);
        rt.tap_key(older);
        assert_eq!(shown(&rt), 1);
    }
}

#[test]
fn the_chat_side_lists_files_by_name_only_where_there_is_no_space_page() {
    let mut s = state();
    s.messages = vec![json!({"id": "m1", "role": "user", "text": "",
        "attachments": [{"id": "f1", "filename": "立绘.png", "size_bytes": 1200}]})];
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.tap_key("chat-side-toggle");
    assert!(rt.has("chat-side-file-f1") && rt.has("bot-side-settings") && rt.no("bot-tab-library"));
    rt.tap_key("chat-side-files");
    assert!(rt.no("chat-side-file-f1"));
    rt.tap_key("chat-side-files");
    assert!(rt.has("chat-side-file-f1"));
    rt.tap_key("bot-side-settings");
    assert!(rt.has("bot-tab-library") && rt.has("chat-side-file-f1"));
    rt.tap_key("bot-details-close");
    rt.upd(|s| s.bots[0]["special"] = json!("cat"));
    rt.hidden(&["bot-side-settings", "bot-tab-library"]);
    assert!(rt.has("chat-side-file-f1"));
    rt.upd(|s| {
        s.bots[0]["special"] = Value::Null;
        s.bots[0]["members"] = json!(["beta"]);
    });
    assert!(rt.has("chat-side-file-f1") && rt.shows("立绘.png"));
}

#[test]
fn the_chat_side_opens_a_shell_in_the_bot_s_folder_and_the_remote_screen_is_its_own_again() {
    let mut rt = open_rt((1180.0, 800.0), |s| s.backend_session = Some(1));
    rt.tap_key("chat-side-toggle");
    // A shell takes knowing one: it is in developer mode.
    assert!(rt.no("chat-side-tab-terminal"));
    rt.upd(|s| s.developer = true);
    rt.tap_key("chat-side-tab-terminal");
    assert_eq!(rt.state.panel, None);
    assert_eq!(rt.state.chat_side_tab, crate::model::ChatSideTab::Terminal);
    assert!(panels::screen::terminal_active(&rt.state));
    assert!(panels::screen::for_bot(&rt.state));
    assert!(rt.shows("终端"));
    // From the owner menu it is the computers' page, not the bot's shell.
    rt.upd(panels::screen::show);
    assert!(!panels::screen::for_bot(&rt.state));
    // A special Bot, or a group, has no folder of its own to open.
    rt.upd(|s| {
        s.panel = None;
        s.bots[0]["special"] = json!("cat");
    });
    assert!(rt.no("chat-side-tab-terminal"));
}

#[test]
fn the_chat_side_is_pulled_wider_and_shorter_like_a_widget_and_its_tabs_keep_their_size() {
    let mut rt = open_rt((1440.0, 900.0), |s| {
        s.developer = true;
        s.backend_session = Some(1);
    });
    rt.tap_key("chat-side-toggle");
    rt.shown(&[
        "chat-side-resize",
        "chat-side-resize-bottom",
        "chat-side-resize-corner",
    ]);
    let tabs = |rt: &Runtime<State>| {
        [
            "chat-side-toggle",
            "chat-side-tab-changes",
            "chat-side-tab-terminal",
        ]
        .map(|key| {
            let [_, _, w, h] = rect(rt, key);
            [w, h]
        })
    };
    let before = tabs(&rt);
    let [_, top, w, h] = rect(&rt, "chat-side");
    assert_eq!(w, 280.0);
    let header = |rt: &Runtime<State>| {
        assert!(rt.no("chat-side-close"));
        let keys = [
            "chat-side-toggle",
            "chat-side-tab-changes",
            "chat-side-tab-terminal",
            "chat-more",
        ]
        .map(|key| rect(rt, key));
        let [left, _, width, _] = rect(rt, "chat-side");
        let [x, y, w, h] = rect(rt, "chat-tools");
        assert_eq!(h, 32.0);
        assert_eq!(left + width, x + w, "the keys end where the panel does");
        let [gear, _, size, _] = rect(rt, "bot-side-settings");
        let [card, _, card_w, _] = rect(rt, "bot-side-home");
        assert_eq!(card + card_w - (gear + size), 6.0, "gear inside its card");
        for pair in keys.windows(2) {
            assert_eq!(pair[1][0] - (pair[0][0] + pair[0][2]), 2.0);
        }
        for [tx, ty, tw, th] in keys {
            assert!(tx > x && tx + tw < x + w);
            assert_eq!([ty - y, tw, th], [2.0, 28.0, 28.0]);
        }
    };
    header(&rt);
    let tab = |rt: &Runtime<State>, key: &str| {
        let e = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap();
        (
            e.role,
            e.expanded,
            e.label.unwrap_or_default(),
            e.help.unwrap_or_default(),
        )
    };
    assert_eq!(
        tab(&rt, "chat-side-toggle"),
        ("button", Some(true), tr("概览"), String::new())
    );
    assert_eq!(
        tab(&rt, "chat-side-tab-changes"),
        ("button", Some(false), tr("代码"), tr("代码"))
    );
    assert_eq!(
        tab(&rt, "chat-side-tab-terminal"),
        ("button", Some(false), tr("终端"), tr("终端"))
    );
    rt.tap_key("chat-side-tab-changes");
    assert_eq!(
        tab(&rt, "chat-side-tab-changes"),
        ("button", Some(true), tr("代码"), String::new())
    );
    assert_eq!(
        rect(&rt, "chat-side")[2],
        w,
        "code keeps the overview width"
    );
    rt.tap_key("chat-side-toggle");
    let drag = |rt: &mut Runtime<State>, grip: &str, dx: f32, dy: f32| {
        let (x, y) = rt.find(grip).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_move(x + dx, y + dy);
        rt.frame(0.0);
        rt.pointer_up(x + dx, y + dy);
        settle_rt(rt);
    };
    // The left edge out by 120: wider, and the tabs as they were.
    drag(&mut rt, "chat-side-resize", -120.0, 0.0);
    assert_eq!(rt.state.chat_side_width, 400.0);
    assert_eq!(rect(&rt, "chat-side")[2], 400.0);
    assert_eq!(rt.state.chat_side_height, 0.0, "the width alone was pulled");
    assert_eq!(tabs(&rt), before);
    // The bottom edge down past the window: as tall as the window leaves it, 10pt off its foot.
    drag(&mut rt, "chat-side-resize-bottom", 0.0, 2000.0);
    let room = 900.0 - top - 10.0;
    assert_eq!(rt.state.chat_side_height, room);
    assert_eq!(rect(&rt, "chat-side")[3], room);
    // Then the corner up and in, both ways at once, stopping at the least it can be.
    drag(&mut rt, "chat-side-resize-corner", 60.0, -2000.0);
    assert_eq!(rt.state.chat_side_width, 340.0);
    assert_eq!(rt.state.chat_side_height, 240.0);
    assert_eq!(rect(&rt, "chat-side")[2..], [340.0, 240.0]);
    assert_eq!(tabs(&rt), before);
    header(&rt);
    // The arrow keys move the focused edge; Shift by 40.
    let (x, y) = rt.find("chat-side-resize-bottom").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle_rt(&mut rt);
    key_mods(
        &mut rt,
        Key::Down,
        Mods {
            shift: true,
            ..Default::default()
        },
    );
    assert_eq!(rt.state.chat_side_height, 280.0);
    // Closed and opened again, each tier keeps its own size: compact 340pt, wide 460pt (or dragged).
    rt.tap_key("chat-side-toggle");
    rt.tap_key("chat-side-toggle");
    assert_eq!(rect(&rt, "chat-side")[2..], [340.0, 280.0]);
    rt.tap_key("chat-side-tab-terminal");
    assert_eq!(rect(&rt, "chat-side")[2..], [460.0, 280.0]);
    drag(&mut rt, "chat-side-resize", -60.0, 0.0);
    assert_eq!(rt.state.chat_side_wide_width, 520.0);
    assert_eq!(rt.state.chat_side_width, 340.0);
    assert_eq!(rect(&rt, "chat-side")[2..], [520.0, 280.0]);
    rt.tap_key("chat-side-tab-changes");
    assert_eq!(rect(&rt, "chat-side")[2..], [340.0, 280.0]);
    rt.tap_key("chat-side-toggle");
    assert_eq!(rect(&rt, "chat-side")[2..], [340.0, 280.0]);
    rt.tap_key("chat-side-tab-terminal");
    assert_eq!(tabs(&rt), before);
    // Pressed twice, the bottom edge gives the height back to the tab: the shell's whole room.
    let (x, y) = rt.find("chat-side-resize-bottom").unwrap();
    for _ in 0..2 {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
    }
    settle_rt(&mut rt);
    assert_eq!(rt.state.chat_side_height, 0.0);
    assert_eq!(rect(&rt, "chat-side")[3], room);
    assert!(h < room, "the overview was as tall as it holds");
}

/// Where the pull takes the panel from beside the chat to over it, and back, its edge stays in
/// hand: under the pointer, and in focus for the arrow keys.
#[test]
fn the_chat_side_s_edge_is_pulled_across_the_docking_limit_without_letting_go() {
    let mut rt = open_rt((1180.0, 800.0), |_| {});
    rt.tap_key("chat-side-toggle");
    let measured = |rt: &Runtime<State>| {
        let (chat, side) = (rect(rt, "chat-scroll"), rect(rt, "chat-side"));
        (side[2], chat[0] + chat[2] <= side[0])
    };
    assert_eq!(measured(&rt), (280.0, true));
    let (x, y) = rt.find("chat-side-resize").unwrap();
    rt.pointer_down(x, y);
    for (width, docked) in [(580.0, false), (300.0, true), (580.0, false)] {
        rt.pointer_move(x + 280.0 - width, y);
        rt.frame(0.0);
        assert_eq!(measured(&rt), (width, docked));
    }
    rt.pointer_up(x - 300.0, y);
    settle_rt(&mut rt);
    assert_eq!(rt.state.chat_side_width, 580.0);
    for (width, docked) in [(540.0, false), (500.0, true), (460.0, true)] {
        key_mods(
            &mut rt,
            Key::Right,
            Mods {
                shift: true,
                ..Default::default()
            },
        );
        settle_rt(&mut rt);
        assert_eq!(measured(&rt), (width, docked));
    }
}

#[test]
fn cancelling_a_chat_side_corner_drag_preserves_auto_sizing() {
    let mut rt = open_rt((1440.0, 900.0), |s| {
        s.developer = true;
        s.backend_session = Some(1);
    });
    rt.tap_key("chat-side-toggle");
    let baseline_overview = rect(&rt, "chat-side");
    rt.tap_key("chat-side-tab-terminal");
    let baseline_terminal = rect(&rt, "chat-side");
    rt.tap_key("chat-side-toggle");
    rt.tap_key("chat-side-resize-bottom");
    assert_eq!(rt.state.chat_side_width, 0.0);
    assert_eq!(rt.state.chat_side_height, 0.0);

    // Pull the bottom-left corner in auto mode, then cancel with Escape.
    let (x, y) = rt.find("chat-side-resize-corner").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_move(x - 80.0, y + 120.0);
    rt.frame(0.0);
    assert!(rt.state.chat_side_width > 0.0);
    assert!(rt.state.chat_side_height > 0.0);
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    settle_rt(&mut rt);

    assert_eq!(rt.state.chat_side_width, 0.0);
    assert_eq!(rt.state.chat_side_height, 0.0);
    assert!(rt.state.chat_side_drag.is_none());
    assert_eq!(rect(&rt, "chat-side"), baseline_overview);
    rt.tap_key("chat-side-tab-terminal");
    assert_eq!(rect(&rt, "chat-side"), baseline_terminal);
}

fn answer_key(rt: &Runtime<State>, prefix: &str) -> String {
    rt.elements()
        .iter()
        .find_map(|e| {
            e.key
                .as_ref()
                .filter(|k| k.starts_with(prefix))
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| {
            panic!(
                "missing {prefix}: {:?}",
                rt.elements()
                    .iter()
                    .filter_map(|e| e.key.as_deref())
                    .filter(|k| k.starts_with("widget-") || k.starts_with("answer-"))
                    .collect::<Vec<_>>()
            )
        })
}

#[test]
fn reply_card_stream_keeps_controls_local_and_restores_after_restart() {
    let mut s = state();
    let start =
        "```genmubot-card\n[{\"t\":\"check\",\"p\":{\"key\":\"done\",\"label\":\"Verified\"}},";
    s.messages[0]["text"] = json!(start);
    s.messages[0]["streaming"] = json!(true);
    let mut rt = runtime(s, (1280., 860.));
    assert!(rt.shows("Verified"));
    let check = answer_key(&rt, "widget-check-");
    rt.tap_key(&check);
    let end = r#"{"t":"text","p":{"value":"Ready","when":{"field":"done","eq":true}}},{"t":"filter","p":{"key":"range","items":["Daily","Monthly"]}},{"t":"stat","p":{"label":"Cost","value":{"field":"budget","mul":30,"suffix":" USD"},"when":{"field":"range","eq":"Monthly"}}},{"t":"slider","p":{"key":"budget","max":100,"value":7,"label":"Budget"}},{"t":"button","p":{"action":"reset"}}]"#;
    let shown = format!("{start}{end}\n```");
    rt.update(|s, _| {
        s.messages[0]["text"] = json!(shown);
        s.messages[0]["streaming"] = json!(false);
    });
    rt.frame(0.016);
    assert_eq!(answer_key(&rt, "widget-check-"), check);
    assert!(rt.shows("Ready"));
    assert!(!rt.shows("210 USD"));
    let filter = answer_key(&rt, "widget-filter-");
    rt.tap_key(&format!("{filter}-1"));
    assert!(rt.shows("210 USD"));
    let prefs = rt.state.replies.saved();
    let mut s = state();
    s.messages[0]["text"] = json!(shown);
    s.replies = crate::view::widget::Replies::restore(&prefs);
    let mut rt = runtime(s, (390., 840.));
    assert!(rt.shows("Ready") && rt.shows("210 USD"));
    rt.update(|s, _| s.thread = Some("another".into()));
    rt.frame(0.016);
    assert!(!rt.shows("Ready") && !rt.shows("210 USD"));
    rt.update(|s, _| s.thread = None);
    rt.frame(0.016);
    let reset = answer_key(&rt, "widget-button-");
    rt.tap_key(&reset);
    assert!(!rt.shows("Ready") && !rt.shows("210 USD"));
    assert!(rt.state.actions.is_empty());
    assert!(!rt.state.widgets.has_live());
}

#[test]
fn reply_card_handle_pins_once_and_a_drag_tears_off_only_the_explicit_handle() {
    let mut s = state();
    s.messages[0]["text"] = json!(
        "```genmubot-card\n{\"t\":\"card\",\"p\":{\"title\":\"Review\"},\"c\":[\"Checklist\"]}\n```"
    );
    let mut rt = runtime(s, (1440., 900.));
    let handle = answer_key(&rt, "answer-pin-");
    let id = handle.strip_prefix("answer-pin-").unwrap();
    rt.tap_key(&handle);
    assert_eq!(rt.state.replies.pins.len(), 1);
    assert!(crate::view::island_dock::is_shown(&rt.state, id));
    rt.tap_key(&handle);
    assert_eq!(rt.state.replies.pins.len(), 1);
    assert!(rt.state.islands.is_empty());
    assert!(rt.state.actions.is_empty());
    assert!(!rt.state.widgets.has_live());
    let saved = rt.state.replies.saved();
    let mut next = state();
    next.replies = crate::view::widget::Replies::restore(&saved);
    next.bots_loaded = true;
    crate::view::island_dock::sync(&mut next);
    assert_eq!(next.replies.pins.len(), 1);
    next.bots.clear();
    crate::view::island_dock::sync(&mut next);
    assert!(next.replies.pins.is_empty());
    let mut s = state();
    s.messages = rt.state.messages.clone();
    let mut rt = runtime(s, (1440., 900.));
    let (x, y) = rt.find(&handle).unwrap();
    rt.pointer_down(x, y);
    rt.pointer_move(1450., y);
    rt.frame(0.016);
    rt.pointer_up(1450., y);
    rt.frame(0.016);
    assert_eq!(rt.state.replies.pins.len(), 1);
    assert!(crate::view::island_dock::detached(&rt.state, id));
    assert!(rt.state.replies.preview.is_none());
}

#[test]
fn reply_card_open_on_a_phone_reveals_the_pin_and_keeps_the_composer_draft() {
    let mut s = state();
    s.messages[0]["text"] = json!(
        "```genmubot-card\n{\"t\":\"card\",\"p\":{\"title\":\"Review\"},\"c\":[\"Checklist\"]}\n```"
    );
    s.composer = TextEdit::new("Unsent");
    let draft = s.draft_key();
    let mut rt = runtime(s, (390., 844.));
    let handle = answer_key(&rt, "answer-pin-");
    let id = handle.strip_prefix("answer-pin-").unwrap();
    rt.tap_key(&handle);
    assert!(rt.state.selected.is_none());
    assert!(crate::view::island_dock::is_shown(&rt.state, id));
    assert!(rt.shows("Checklist"));
    assert_eq!(rt.state.drafts[&draft], "Unsent");
    assert_eq!(rt.state.replies.pins.len(), 1);
}

#[test]
fn reply_card_slider_updates_the_drawing_and_form_without_a_request() {
    let mut s = state();
    let card = json!({"t":"card","p":{"title":"Estimate"},"c":[
        {"t":"slider","p":{"key":"days","label":"Days","min":0,"max":10,"step":1,"value":1}},
        {"t":"input","p":{"key":"rate","kind":"number","placeholder":"Rate"}},
        {"t":"stat","p":{"label":"Estimate","value":{"field":"days","mul":"rate","suffix":" USD"}}},
        {"t":"draw","p":{"label":"Time","width":100,"height":12,"shapes":[{"rect":[0,0,{"field":"days","mul":10},8],"fill":"accent"}]}},
        {"t":"details","p":{"key":"review","label":"Changes"},"c":[{"t":"diff","p":{"patch":"@@ -1,1 +1,1 @@\n-old\n+updated"}}]}
    ]});
    s.messages[0]["text"] = json!(format!("```genmubot-card\n{card}\n```"));
    let mut rt = runtime(s, (1024., 800.));
    let input = answer_key(&rt, "widget-input-");
    rt.tap_key(&input);
    key_press(&mut rt, Key::Text("20".into()));
    assert!(rt.shows("20 USD"));
    let slider = answer_key(&rt, "widget-slider-");
    let key = format!("{}-control", slider.trim_end_matches("-control"));
    let [x, y, w, h] = rect(&rt, &key);
    tap(&mut rt, x + w * 0.5, y + h * 0.5);
    assert!(rt.shows("100 USD"));
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.label.as_deref() == Some("Time"))
    );
    assert!(!rt.shows("updated"));
    let detail = answer_key(&rt, "widget-details-");
    rt.tap_key(&detail);
    assert!(rt.shows("updated"));
    assert!(rt.state.actions.is_empty());
    assert!(!rt.state.widgets.has_live());
}

/// Where the first element showing exactly `words` is drawn.
fn words_rect(rt: &Runtime<State>, words: &str) -> [f32; 4] {
    rt.elements()
        .iter()
        .find(|e| e.text.as_deref() == Some(words))
        .unwrap_or_else(|| panic!("missing {words}"))
        .rect
}

#[test]
fn reply_card_choices_reflow_without_losing_the_draft_or_selection() {
    let mut s = state();
    let card = json!({"t":"card","p":{"title":"Meeting"},"c":[
        {"t":"filter","p":{"key":"venue","label":"Location","items":["In person","Video conference","Hybrid meeting"]}},
        {"t":"text","p":{"value":"Link required","when":{"field":"venue","eq":"Video conference"}}},
        {"t":"input","p":{"key":"draft","kind":"multiline","label":"Message"}},
        {"t":"toggle","p":{"key":"attach","label":"IncludeThePreviousDiscussionAndTheRevisedAgenda"}},
        {"t":"columns","c":[{"t":"button","p":{"action":"copy"}},{"t":"button","p":{"action":"widget","widget":"example"}}]}
    ]});
    s.messages[0]["text"] = json!(format!("```genmubot-card\n{card}\n```"));
    let mut rt = runtime(s, (1280., 960.));
    let filter = answer_key(&rt, "widget-filter-");
    let key = format!("{filter}-1");
    let role = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(&key))
            .unwrap()
            .role
            .to_string()
    };
    assert_eq!(role(&rt), "tab");
    rt.tap_key(&key);
    assert!(rt.shows("Link required"));
    rt.tap_key(&answer_key(&rt, "widget-input-"));
    key_press(&mut rt, Key::Text("Bring the prototype".into()));
    for width in [320., 390., 760., 790., 1180., 1920., 320.] {
        rt.set_viewport((width, 960.), 1.);
        settle_rt(&mut rt);
        if width == 320. {
            assert_eq!(role(&rt), "radio");
        }
        assert!(
            rt.shows("Link required") && rt.shows("Bring the prototype"),
            "{width}"
        );
        let card = rect(&rt, &answer_key(&rt, "widget-card-reply-"));
        let mut actions = Vec::new();
        for element in rt.elements() {
            if !element.path.contains("/widget-card-reply-") {
                continue;
            }
            if element
                .key
                .as_deref()
                .is_some_and(|k| k.starts_with("widget-button-"))
            {
                actions.push(element.rect);
            }
            if element.text.is_some() || element.key.as_deref() == Some("control") {
                let [x, _, w, _] = element.rect;
                assert!(
                    x >= card[0] - 0.5 && x + w <= card[0] + card[2] + 0.5,
                    "{width} {:?}: {:?} outside {card:?}",
                    element.text,
                    element.rect
                );
            }
        }
        assert!(actions.len() >= 2);
        if width >= 1180. {
            assert!(
                actions
                    .windows(2)
                    .all(|p| (p[0][1] - p[1][1]).abs() < 0.5 && p[1][0] - p[0][0] - p[0][2] >= 7.5)
            );
        }
        rings(&rt);
    }
    rt.tap_key(&format!("{filter}-0"));
    assert!(!rt.shows("Link required") && rt.shows("Bring the prototype"));
    assert!(rt.state.actions.is_empty());
}

#[test]
fn reply_row_keeps_notes_dates_and_totals_separate() {
    let mut s = state();
    let row = json!({"t":"row","p":{"title":"Delivery","icon":"check","tag":"Waiting for the dispatch team",
        "meta":"Confirmation required by next Friday","value":"18,900 USD",
        "notes":[["Review complete","muted"],["Check again in April","accent"]]}});
    let card = json!({"t":"card","p":{"title":"This week"},"c":[row]});
    s.messages[0]["text"] = json!(format!("```genmubot-card\n{card}\n```"));
    let mut rt = runtime(s, (390., 960.));
    for width in [390., 320., 1180.] {
        rt.set_viewport((width, 960.), 1.);
        settle_rt(&mut rt);
        let entries: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| e.path.contains("/reply-table-") && e.text.is_some())
            .collect();
        assert_eq!(entries.len(), 4);
        for (i, first) in entries.iter().enumerate() {
            let [x, y, w, h] = first.rect;
            assert!(!first.text_cut);
            for second in &entries[i + 1..] {
                let [l, t, sw, sh] = second.rect;
                assert!(
                    x + w <= l + 0.5 || l + sw <= x + 0.5 || y + h <= t + 0.5 || t + sh <= y + 0.5,
                    "{width}: {:?} {:?} overlaps {:?} {:?}",
                    first.text,
                    first.rect,
                    second.text,
                    second.rect
                );
            }
        }
    }
}

#[test]
fn reply_card_icon_stays_with_its_text_in_a_narrow_column() {
    for (kind, caption) in [
        ("columns", "All checks passed"),
        (
            "spread",
            "All checks passed. You can now view or download the report for the entire period.",
        ),
    ] {
        let mut s = state();
        let parts = json!({"t":kind,"c":[{"t":"icon","p":{"name":"check"}},
        {"t":"text","p":{"value":caption}}]});
        s.messages[0]["text"] = json!(format!("```genmubot-card\n{parts}\n```"));
        let rt = runtime(s, (320., 640.));
        let icon = rect(&rt, &answer_key(&rt, "widget-icon-"));
        let label = words_rect(&rt, caption);
        assert!(
            label[0] > icon[0] && label[1] < icon[1] + icon[3],
            "{icon:?} {label:?}"
        );
        let [x, _, w, _] = rect(&rt, &answer_key(&rt, &format!("widget-{kind}-")));
        assert!(label[0] + label[2] <= x + w + 0.5);
    }
}

#[test]
fn reply_card_long_labels_and_sources_remain_readable() {
    let title = "Projected monthly spend across all channels";
    let source =
        "Based on completed orders in the previous reporting period at the settlement rate.";
    let label = "Total after tax";
    let value = "12,345,678,901.00 USD";
    let card = json!({"t":"card","p":{"title":title,"source":source},"c":[
        {"t":"slider","p":{"key":"rate","label":"Rate","value":20}},
        {"t":"stat","p":{"label":label,"value":value}},
        {"t":"button","p":{"action":"reset"}}
    ]});
    for width in [320., 390., 1280.] {
        let mut s = state();
        s.messages[0]["text"] = json!(format!("```genmubot-card\n{card}\n```"));
        let rt = runtime(s, (width, 1000.));
        let elements = rt.elements();
        for text in [title, source, label, value] {
            let e = elements
                .iter()
                .find(|e| e.text.as_deref() == Some(text))
                .unwrap();
            assert!(!e.text_cut, "{width} {text}");
        }
        let name = words_rect(&rt, label);
        let amount = words_rect(&rt, value);
        assert!(name[3] <= 24., "{name:?}");
        if width == 320. {
            assert!(amount[1] >= name[1] + name[3] - 0.5);
        } else if width == 1280. {
            assert!((amount[1] - name[1]).abs() < 0.5);
        }
    }
}

#[test]
fn reply_card_summaries_start_every_cell_at_the_left_of_its_column() {
    let card = json!({"t":"card","p":{"title":"Overview"},"c":[
        {"t":"pairs","p":{"items":[["Count",2],["Range","Two weeks"]]}},
        {"t":"grid","c":[
            {"t":"stat","p":{"label":"Current","value":"240"}},
            {"t":"stat","p":{"label":"Target","value":"300"}}]}
    ]});
    for width in [320., 1280.] {
        let mut s = state();
        s.messages[0]["text"] = json!(format!("```genmubot-card\n{card}\n```"));
        let rt = runtime(s, (width, 950.));
        let [x, _, w, _] = rect(&rt, &answer_key(&rt, "widget-card-reply-"));
        let [name, content] = ["名称", "内容"].map(|n| words_rect(&rt, n));
        assert!((name[0] - x - 14.).abs() < 0.5, "{name:?} {x}");
        let mut last = name[1];
        for (label, value) in [("Count", "2"), ("Range", "Two weeks")] {
            let a = words_rect(&rt, label);
            let b = words_rect(&rt, value);
            assert!((a[0] - name[0]).abs() < 0.5, "{label} {a:?}");
            assert!((b[0] - content[0]).abs() < 0.5, "{value} {b:?}");
            assert!(b[0] + b[2] <= x + w - 13.5, "{value} {b:?}");
            assert!(a[1] >= last + 31.5, "{label} {a:?}");
            assert!((a[1] + a[3] * 0.5 - b[1] - b[3] * 0.5).abs() < 0.5);
            last = a[1];
        }
        for word in ["Current", "240", "Target", "300"] {
            assert!(words_rect(&rt, word)[1] > last, "{word}");
        }
    }
}

#[test]
fn reply_card_missing_and_single_samples_do_not_leave_empty_plots() {
    for values in [vec![], vec![28]] {
        let mut s = state();
        let chart = json!({"values":values,"labels":["Wednesday"]});
        let card = json!({"t":"card","p":{"title":"Report"},"c":[
            {"t":"line","p":chart},{"t":"bars","p":chart}
        ]});
        s.messages[0]["text"] = json!(format!("```genmubot-card\n{card}\n```"));
        let rt = runtime(s, (320., 980.));
        for prefix in ["widget-line-", "widget-bars-"] {
            let chart = rect(&rt, &answer_key(&rt, prefix));
            assert!(chart[3] <= 40.5, "{chart:?}");
            if !values.is_empty() {
                assert!(
                    rt.elements()
                        .iter()
                        .any(|e| e.path.contains(prefix) && e.text.as_deref() == Some("28"))
                );
            }
        }
    }
}

#[test]
fn reply_card_zero_bars_are_observations_not_missing_data() {
    let mut s = state();
    let card = json!({"t":"bars","p":{"values":[0,0,0],"labels":["A","B","C"]}});
    s.messages[0]["text"] = json!(format!("```genmubot-card\n{card}\n```"));
    let rt = runtime(s, (320., 800.));
    let zeros = rt
        .elements()
        .into_iter()
        .filter(|e| e.path.contains("widget-bars-") && e.text.as_deref() == Some("0"))
        .count();
    assert_eq!(zeros, 3);
}

#[test]
fn reply_card_uneven_lines_keep_single_points_and_exact_hover_values() {
    let card = json!({"t":"line","p":{
        "values":[[0.0001,0.0002,0.0003],[-0.0004],[0.0006,0.0005]],
        "labels":["A","B","C"]
    }});
    let mut s = state();
    s.messages[0]["text"] = json!(format!("```genmubot-card\n{card}\n```"));
    let mut rt = runtime(s, (320., 800.));
    let key = answer_key(&rt, "widget-line-");
    let [x, y, w, _] = rect(&rt, &key);
    let dot = rect(&rt, &format!("{key}-sample-1"));
    // The plot starts beside the figures of its axis.
    assert!(dot[0] > x + 8.0 && dot[2] == dot[3] && dot[2] > 0.);
    let (x, w) = (dot[0], x + w - dot[0]);
    let unknown = crate::theme::tr("未知");
    for (frac, values) in [
        (0.1, "A: 0.0001, -0.0004, 0.0006".to_owned()),
        (0.7, format!("B: 0.0002, {unknown}, 0.0005")),
        (0.9, format!("C: 0.0003, {unknown}, {unknown}")),
    ] {
        rt.pointer_move(x + frac * w, y + 20.);
        settle_rt(&mut rt);
        assert_eq!(
            rt.help_tooltip().map(|(text, _)| text),
            Some(values.as_str())
        );
    }
}

#[test]
fn reply_card_dense_axes_keep_their_endpoints_and_every_bar() {
    for n in [1, 2, 12, 64] {
        let labels: Vec<_> = (1..=n).map(|i| format!("Week {i}")).collect();
        let chart = json!({"values":(1..=n).collect::<Vec<_>>(),"labels":labels});
        let card = json!({"t":"card","p":{"title":"Report"},"c":[
            {"t":"bars","p":chart},{"t":"line","p":chart},
            {"t":"steps","p":{"items":["Start","Confirm the final release date","Publish"],"current":1}}
        ]});
        let mut s = state();
        s.messages[0]["text"] = json!(format!("```genmubot-card\n{card}\n```"));
        let mut rt = runtime(s, (320., 980.));
        for width in [320., 390., 760., 1280.] {
            rt.set_viewport((width, 980.), 1.);
            settle_rt(&mut rt);
            let elements = rt.elements();
            let bars: Vec<_> = elements
                .iter()
                .filter(|el| {
                    el.key
                        .as_deref()
                        .is_some_and(|k| k.contains("-bar-") && k.starts_with("widget-bars-"))
                })
                .collect();
            assert_eq!(bars.len(), n);
            assert!(bars.iter().all(|b| b.rect[2] >= 1.));
            for prefix in ["widget-bars-", "widget-line-"] {
                let chart = rect(&rt, &answer_key(&rt, prefix));
                assert!(elements.iter().any(|e| {
                    e.path.contains(prefix)
                        && e.role == "img"
                        && e.label
                            .as_deref()
                            .is_some_and(|s| s.contains(&format!("Week {n}: {n}")))
                }));
                let ticks: Vec<_> = elements
                    .iter()
                    .filter(|el| {
                        el.path.contains(prefix)
                            && el.text.as_deref().is_some_and(|t| t.starts_with("Week "))
                    })
                    .collect();
                assert_eq!(ticks.first().unwrap().text.as_ref(), labels.first());
                assert_eq!(ticks.last().unwrap().text.as_ref(), labels.last());
                assert!(ticks.iter().all(|t| t.rect[0] >= chart[0] - 0.5
                    && t.rect[0] + t.rect[2] <= chart[0] + chart[2] + 0.5));
                assert!(
                    ticks
                        .windows(2)
                        .all(|p| p[0].rect[0] + p[0].rect[2] + 3.5 <= p[1].rect[0])
                );
            }
            if width == 320. {
                assert!(words_rect(&rt, "Start")[1] < words_rect(&rt, "Publish")[1]);
            }
        }
    }
}

#[test]
fn reply_card_reads_top_down_as_one_form() {
    let card = r#"{"t":"card","p":{"title":"Plan","source":"Price list"},"c":[
        {"t":"input","p":{"key":"days","kind":"number","label":"Days","value":"1,200"}},
        {"t":"slider","p":{"key":"rate","min":0,"max":0.3,"step":0.05,"value":0.1}},
        {"t":"stat","p":{"label":"Total","value":{"field":"days","mul":42000}}},
        {"t":"check","p":{"key":"tax","label":"With tax"}},
        {"t":"text","p":{"value":"Tax included","when":{"field":"tax"}}},
        {"t":"pairs","p":{"items":[["CPU",16]]}},
        {"t":"button","p":{"action":"copy"}}
    ]}"#;
    for (w, h) in [(390., 900.), (1280., 900.)] {
        let mut s = state();
        s.messages[0]["text"] = json!(format!("Short.\n```genmubot-card\n{card}\n```"));
        let mut rt = runtime(s, (w, h));
        // A typed 1,200 is a number, and a computed total reads like one.
        assert!(rt.shows("50,400,000") && rt.shows("16"), "screen {w}");
        // Visible labels share the settings row's center even for a prefilled field.
        let field = rect(&rt, &answer_key(&rt, "widget-input-"));
        let label = words_rect(&rt, "Days");
        let center = |r: [f32; 4]| r[1] + r[3] * 0.5;
        assert!(
            (center(label) - center(field)).abs() < 0.5 && field[3] >= 32.,
            "{label:?} {field:?}"
        );
        // A slider without a caption still says what it is set to.
        assert!(rt.shows("0.1"));
        // Title first, source last.
        let (title, source) = (words_rect(&rt, "Plan"), words_rect(&rt, "Price list"));
        let card = rect(&rt, &answer_key(&rt, "widget-card-reply-"));
        assert!(title[1] < field[1] && source[1] > field[1]);
        assert!(source[1] + source[3] <= card[1] + card[3] + 0.5);
        // The title is the key that keeps the card; restore stands at the other end.
        // The remaining action is copy.
        let reset = answer_key(&rt, "answer-reset-");
        let restore = rect(&rt, &reset);
        let pin = rect(&rt, &answer_key(&rt, "answer-pin-"));
        assert!((center(title) - center(restore)).abs() < 0.5);
        assert!((center(pin) - center(restore)).abs() < 0.5);
        assert!(pin[0] <= title[0] && title[0] + title[2] <= pin[0] + pin[2]);
        assert!(restore[0] - pin[0] - pin[2] >= 7.5);
        let copy = rect(&rt, &answer_key(&rt, "widget-button-"));
        assert!(copy[1] > field[1] && copy[1] < source[1]);
        // Never wider than the screen.
        assert!(card[0] + card[2] <= w + 0.5, "{card:?}");
        // A tick that shows another part is an option, not a finished task.
        let check = answer_key(&rt, "widget-check-");
        rt.tap_key(&check);
        assert!(rt.shows("Tax included"));
        rt.tap_key(&reset);
        assert!(!rt.shows("Tax included"));
    }
    // As wide as the bubble's words, whatever the sentence above it.
    let width = |sentence: &str| {
        let mut s = state();
        s.messages[0]["text"] = json!(format!("{sentence}\n```genmubot-card\n{card}\n```"));
        let rt = runtime(s, (1280., 900.));
        let card = rect(&rt, &answer_key(&rt, "widget-card-reply-"))[2];
        (card, rt.state.widgets.reply_room.get())
    };
    let long = "A sentence that runs well past the width of the card under it. ".repeat(4);
    for sentence in ["Short.", &long] {
        let (card, words) = width(sentence);
        assert!(words > 600. && (card - words).abs() < 0.5, "{card} {words}");
    }
}

#[test]
fn reply_card_ticked_option_is_not_struck_out_like_a_finished_item() {
    let card = r#"[{"t":"check","p":{"key":"tax","label":"With tax","value":true}},
        {"t":"text","p":{"value":"Tax included","when":{"field":"tax"}}},
        {"t":"check","p":{"key":"sent","label":"Sent","value":true}}]"#;
    let mut s = state();
    s.messages[0]["text"] = json!(format!("```genmubot-card\n{card}\n```"));
    let rt = runtime(s, (900., 700.));
    let ink = |words: &str| {
        let [x, y, w, h] = words_rect(&rt, words);
        rt.instances
            .iter()
            .filter(|instance| {
                let [left, top, width, height] = instance.rect;
                instance.params[1] == rune::render::KIND_GLYPH
                    && (x..x + w).contains(&(left + width * 0.5))
                    && (y..y + h).contains(&(top + height * 0.5))
            })
            .max_by(|a, b| a.fill[3].total_cmp(&b.fill[3]))
            .unwrap_or_else(|| panic!("missing glyph for {words}"))
            .fill
    };
    // The option that is on reads like the text it shows; the finished item is muted.
    assert_eq!(ink("With tax"), ink("Tax included"));
    assert_ne!(ink("With tax"), ink("Sent"));
}

#[test]
fn reply_card_buttons_share_one_row_and_copy_does_not_move_the_primary() {
    let copy = json!({"t":"button","p":{"action":"copy"}});
    let pull = json!({"t":"button","p":{"action":"github","repo":"example/app","number":1}});
    let mail = json!({"t":"button","p":{"action":"mail","mailbox":"example","address":"person@example.com","folder":"Inbox","id":"14"}});
    for (first, dev) in [(&copy, true), (&pull, false), (&pull, true)] {
        let card = json!({"t":"card","p":{"title":"Actions"},"c":[
            {"t":"columns","c":[first,{"t":"spacer"},mail]}
        ]});
        let mut s = state();
        s.developer = dev;
        s.messages[0]["text"] = json!(format!("```genmubot-card\n{card}\n```"));
        let mut rt = runtime(s, (320., 820.));
        let elements = rt.elements();
        let buttons: Vec<_> = elements
            .iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("widget-button-"))
            })
            .collect();
        assert_eq!(buttons.len(), if dev { 2 } else { 1 });
        assert_eq!(buttons.iter().filter(|b| b.fill.a == 1.).count(), 1);
        if first == &copy {
            let [a, b, w, _] = buttons[0].rect;
            let [x, y, ..] = buttons[1].rect;
            assert!((b - y).abs() < 0.5 && x >= a + w + 7.5);
            rt.tap_key(buttons[0].key.as_deref().unwrap());
            settle_rt(&mut rt);
            assert_eq!(
                rect(&rt, buttons[1].key.as_deref().unwrap()),
                buttons[1].rect
            );
        }
    }
}

#[test]
fn reply_card_inline_switch_has_a_full_hit_target_and_the_hidden_action_costs_no_space() {
    let mut s = state();
    s.developer = false;
    let card = json!({"t":"rows","c":[
        {"t":"row","p":{"title":"Publish"},"c":[
            {"t":"button","p":{"action":"github","repo":"o/r","number":1}}]},
        {"t":"row","p":{"title":"Notify"},"c":[
            {"t":"toggle","p":{"key":"notice","label":"Notify"}}]}
    ]});
    s.messages[0]["text"] = json!(format!("```genmubot-card\n{card}\n```"));
    let rt = runtime(s, (320., 800.));
    assert_eq!(rect(&rt, &answer_key(&rt, "widget-row-"))[3], 32.);
    assert!(rect(&rt, &answer_key(&rt, "widget-toggle-"))[3] >= 32.);
}

#[test]
fn reply_card_button_for_developers_takes_no_place_in_normal_mode() {
    let slider = r#"{"t":"slider","p":{"key":"n","min":0,"max":10}}"#;
    let pull = r#"{"t":"button","p":{"action":"github","repo":"genmuon/genmubot","number":1}}"#;
    let buttons = |card: String, developer: bool| -> Vec<[f32; 4]> {
        let mut s = state();
        s.developer = developer;
        s.messages[0]["text"] = json!(format!("```genmubot-card\n{card}\n```"));
        let rt = runtime(s, (900., 700.));
        rt.elements()
            .iter()
            .filter(|e| {
                e.key
                    .as_ref()
                    .is_some_and(|k| k.starts_with("widget-button-"))
            })
            .map(|e| e.rect)
            .collect()
    };
    let alone = buttons(format!("[{slider}]"), false);
    let hidden = buttons(format!("[{slider},{pull}]"), false);
    assert_eq!(alone.len(), 1);
    assert_eq!(hidden, alone);
    assert_eq!(buttons(format!("[{slider},{pull}]"), true).len(), 2);
    // The container of a hidden action must not split the settings list.
    for container in ["columns", "grid", "spread", "stack"] {
        let grouped = format!(
            r#"[{slider},{{"t":"{container}","c":[{pull}]}},{{"t":"text","p":{{"value":"End"}}}}]"#
        );
        let base = format!(r#"[{slider},{{"t":"text","p":{{"value":"End"}}}}]"#);
        assert_eq!(buttons(grouped, false), buttons(base, false), "{container}");
    }
    // Beside another button in a row of its own, it leaves no gap either.
    let copy = r#"{"t":"button","p":{"action":"copy"}}"#;
    let row = |parts: String| format!(r#"[{{"t":"columns","c":[{parts}]}}]"#);
    assert_eq!(
        buttons(row(format!("{pull},{copy}")), false),
        buttons(row(copy.into()), false)
    );
}

#[test]
fn reply_card_restores_the_first_parts_pin_and_edits_without_reusing_ambiguous_slots() {
    use genmubot_client_core::preferences::reply_card_id;
    let mut s = state();
    let source = r#"[{"t":"check","p":{"key":"done","label":"Verify"}},{"t":"text","p":{"value":"Selected","when":{"field":"done"}}}]"#;
    let first = format!("```genmubot-card\n{source}\n```");
    let second = first.replace("Selected", "Wrong card");
    s.messages[0] = json!({"id":"reply:task:0","role":"assistant","text":format!("{first}\n\n{second}"),
        "parts":[{"id":1,"text":first},{"id":2,"text":second}]});
    let old = |index| {
        reply_card_id(
            &s.draft_key(),
            &format!("message-reply:task:0-part-{index}"),
            0,
        )
    };
    let id = old(0);
    s.replies = crate::view::widget::Replies::restore(&json!({
        "edits":[[id,{"done":true}],[old(1),{"done":true}]],
        "pins":[{"kind":"reply","id":id,"chat_id":"alpha","bot_id":"alpha","source":source}]
    }));
    let mut rt = runtime(s, (1440., 900.));
    assert!(rt.shows("Selected"));
    assert!(!rt.shows("Wrong card"));
    rt.tap_key(&format!("answer-pin-{id}"));
    assert_eq!(rt.state.replies.pins.len(), 1);
    assert!(crate::view::island_dock::is_shown(&rt.state, &id));
}

#[test]
fn reply_card_keeps_its_values_when_earlier_narration_is_not_loaded() {
    let card = "```genmubot-card\n[{\"t\":\"check\",\"p\":{\"key\":\"done\",\"label\":\"Verify\"}},{\"t\":\"text\",\"p\":{\"value\":\"Selected\",\"when\":{\"field\":\"done\"}}}]\n```";
    let mut s = state();
    s.messages[0] = json!({"id":"reply:task:0","role":"assistant","text":format!("Preparing a genmubot-card.\n\n{card}"),
        "parts":[{"id":1,"text":"Preparing a genmubot-card."},{"id":2,"text":card}]});
    let mut rt = runtime(s, (1280., 860.));
    let check = answer_key(&rt, "widget-check-");
    rt.tap_key(&check);
    assert!(rt.shows("Selected"));
    // After a restart only the part with the card is loaded: it is still the same card.
    rt.update(|s, _| {
        let m = &mut s.messages[0];
        m["parts"] = json!([{"id":2,"text":card}]);
        m["text"] = json!(card);
    });
    rt.frame(0.016);
    assert_eq!(answer_key(&rt, "widget-check-"), check);
    assert!(rt.shows("Selected"));
}

#[test]
fn reply_card_pin_keeps_its_place_for_the_device_that_holds_it() {
    use crate::view::{island_dock, widget::Replies};
    let mut s = state();
    let bot = s.selected.clone().unwrap();
    let pin = |bot: &str| json!({"pins":[{"kind":"reply","id":"reply-a","name":"A","source":"[\"Words\"]","chat_id":bot,"bot_id":bot}]});
    let placed = |s: &State| {
        let mut ids = s.island_dock.layout.columns.iter().flatten();
        ids.any(|id| id == "reply-a")
    };
    s.bots_loaded = true;
    s.replies = Replies::restore(&pin(&bot));
    island_dock::show(&mut s, "reply-a");
    assert!(placed(&s) && island_dock::is_shown(&s, "reply-a"));
    // Pinned on another device: this one has no such card. The place stays, nothing is drawn.
    s.replies = Replies::default();
    island_dock::sync(&mut s);
    assert!(placed(&s) && !island_dock::is_shown(&s, "reply-a"));
    // Lost with its Bot, the place goes too.
    s.replies = Replies::restore(&pin("gone"));
    island_dock::sync(&mut s);
    assert!(!placed(&s) && s.replies.saved()["pins"] == json!([]));
    // A place that draws nothing here is not in the way once this device arranges panes.
    s.island_dock.layout.columns.push(vec!["reply-b".into()]);
    island_dock::sync(&mut s);
    s.replies = Replies::restore(&pin(&bot));
    island_dock::show(&mut s, "reply-a");
    let mut ids = s.island_dock.layout.columns.iter().flatten();
    assert!(!ids.any(|id| id == "reply-b") && island_dock::is_shown(&s, "reply-a"));
}

#[test]
fn reply_card_pinned_says_in_its_pane_why_a_button_could_not_open() {
    let card = r#"{"t":"card","p":{"title":"Mail"},"c":[{"t":"button","p":{"action":"mail","mailbox":"m1","address":"a@example.com","folder":"INBOX","id":"42"}}]}"#;
    let mut s = state();
    let bot = s.selected.clone().unwrap();
    s.replies = crate::view::widget::Replies::restore(&json!({"pins":[
        {"kind":"reply","id":"reply-mail","name":"Mail","source":card,"chat_id":bot,"bot_id":bot}
    ]}));
    crate::view::island_dock::show(&mut s, "reply-mail");
    let mut rt = runtime(s, (1440., 700.));
    assert!(rt.find("pane-status").is_none());
    let button = answer_key(&rt, "widget-button-");
    rt.tap_key(&button);
    assert!(rt.find("pane-status").is_some() && rt.state.error.is_none());
}

#[test]
fn reply_card_pinned_opens_its_list_and_keeps_the_choice() {
    let card = r#"[{"t":"select","p":{"key":"tier","value":"basic","options":["basic","pro"]}}]"#;
    let mut s = state();
    let bot = s.selected.clone().unwrap();
    s.replies = crate::view::widget::Replies::restore(&json!({"pins":[
        {"kind":"reply","id":"reply-tier","name":"Tier","source":card,"chat_id":bot,"bot_id":bot}
    ]}));
    crate::view::island_dock::show(&mut s, "reply-tier");
    let mut rt = runtime(s, (1440., 700.));
    let list = answer_key(&rt, "widget-select:reply-tier");
    rt.clicks(&[&list, "option1"]);
    let edits = &rt.state.replies.saved()["edits"];
    assert_eq!(edits, &json!([["reply-tier", {"tier": "pro"}]]));
}

#[test]
fn reply_card_cut_short_keeps_its_parts_and_says_so() {
    let start = "```genmubot-card\n{\"t\":\"card\",\"p\":{\"title\":\"Costs\"},\"c\":[{\"t\":\"stat\",\"p\":{\"label\":\"Rent\",\"value\":\"900\"}},{\"t\":\"stat\",\"p\":{\"label\":\"Fo";
    let note = crate::view::tr("卡片没有写完，只显示已收到的部分");
    let mut s = state();
    s.messages[0]["text"] = json!(start);
    s.messages[0]["streaming"] = json!(true);
    let mut rt = runtime(s, (900., 700.));
    assert!(rt.shows("Rent") && rt.shows("900") && !rt.shows(&note));
    // Stopped here: what was on screen stays, with a line saying it is not all.
    rt.update(|s, _| s.messages[0]["streaming"] = json!(false));
    rt.frame(0.016);
    assert!(rt.shows("Rent") && rt.shows("900") && rt.shows(&note));
    // A card that cannot be read at all never fails silently behind its title.
    rt.update(|s, _| {
        s.messages[0]["text"] =
            json!("```genmubot-card\n{\"t\":\"table\",\"p\":{\"title\":\"Budget\"}}\n```")
    });
    rt.frame(0.016);
    assert!(rt.shows("Budget") && rt.shows(&crate::view::tr("卡片没能显示")));
}

#[test]
fn reply_card_unpin_keeps_long_names_in_a_compact_confirmation() {
    let name = "Quarterly advertising performance dashboard ".repeat(8);
    for width in [1180., 390.] {
        let mut s = state();
        let bot = s.selected.clone().unwrap();
        s.replies = crate::view::widget::Replies::restore(&json!({"pins":[
            {"kind":"reply","id":"reply-total","name":name,"source":"[\"Budget\"]","chat_id":bot,"bot_id":bot}
        ]}));
        let mut rt = runtime(s, (width, 780.));
        rt.upd(|s| crate::view::island_dock::show(s, "reply-total"));
        rt.clicks(&["island-more-reply-total", "island-delete"]);
        settle_rt(&mut rt);
        let sheet = rect(&rt, "island-popup");
        assert!(sheet[3] <= 180., "{sheet:?}");
        let target = rect(&rt, "island-unpin-target");
        let accept = rect(&rt, "island-delete-confirm");
        assert!(target[1] + target[3] <= accept[1]);
        assert!(accept[1] + accept[3] <= sheet[1] + sheet[3]);
        assert!(rt.shows(&name));
        rt.tap_key("island-popup-close");
        settle_rt(&mut rt);
        assert!(rt.has("island-more-reply-total"));
        let messages = rt.state.messages.clone();
        rt.clicks(&[
            "island-more-reply-total",
            "island-delete",
            "island-delete-confirm",
        ]);
        settle_rt(&mut rt);
        assert!(rt.no("island-more-reply-total"));
        assert_eq!(rt.state.messages, messages);
    }
}

#[test]
fn reply_card_pane_shares_the_heading_but_keeps_its_source_and_subheadings() {
    let card = json!({"t":"card","p":{"title":"Budget","source":"Signed orders","hero":"120 USD"},
        "c":[{"t":"card","p":{"title":"Region"},"c":[{"t":"stat","p":{"label":"Tokyo","value":"102"}}]}]});
    for name in ["Budget", "My projection"] {
        let mut s = state();
        let bot = s.selected.clone().unwrap();
        s.replies = crate::view::widget::Replies::restore(&json!({"pins":[
            {"kind":"reply","id":"reply-total","name":name,"source":card.to_string(),"chat_id":bot,"bot_id":bot}
        ]}));
        crate::view::island_dock::show(&mut s, "reply-total");
        let rt = runtime(s, (1440., 760.));
        let all = rt.elements();
        for word in [
            name,
            "Budget",
            "Region",
            "Signed orders",
            "120 USD",
            "Tokyo",
        ] {
            let count = all
                .iter()
                .filter(|e| {
                    e.path.contains("island-pane-reply-total") && e.text.as_deref() == Some(word)
                })
                .count();
            assert_eq!(count, 1, "{name}: {word}");
        }
    }
}

#[test]
fn reply_card_pinned_taller_than_its_pane_scrolls() {
    let rows: Vec<Value> = (0..60)
        .map(|i| json!({"t":"stat","p":{"label":format!("Line {i}"),"value":"1"}}))
        .collect();
    let card = json!({"t":"card","p":{"title":"Long"},"c":rows}).to_string();
    let mut s = state();
    let bot = s.selected.clone().unwrap();
    let id = "reply-long";
    s.replies = crate::view::widget::Replies::restore(&json!({"pins":[
        {"kind":"reply","id":id,"name":"Long","source":card,"chat_id":bot,"bot_id":bot}
    ]}));
    crate::view::island_dock::show(&mut s, id);
    let rt = runtime(s, (1440., 700.));
    assert!(rt.shows("Line 0"));
    // The pane ends inside the window, and what does not fit is reached by scrolling.
    let pane = rect(&rt, &format!("pane-scroll-{id}"));
    assert!(pane[3] > 100. && pane[1] + pane[3] <= 700.5, "{pane:?}");
    let last = words_rect(&rt, "Line 59");
    assert!(last[1] > pane[1] + pane[3], "{last:?} {pane:?}");
}

#[test]
fn reply_card_tracks_fit_the_bubble_with_and_without_an_open_dock() {
    for (w, h) in [
        (320., 700.),
        (390., 840.),
        (790., 760.),
        (1180., 800.),
        (1600., 900.),
    ] {
        let mut s = State::default();
        fixtures::reply_cards(&mut s);
        let mut rt = runtime(s, (w, h));
        let [x, _, width, _] = rect(&rt, &answer_key(&rt, "widget-card-reply-"));
        let group = rect(&rt, &answer_key(&rt, "reply-fields-"));
        assert_eq!((group[0], group[2]), (x, width));
        let week = words_rect(&rt, "3,500 USD");
        let month = words_rect(&rt, "15,000 USD");
        // Side by side as two big figures, or one under the other in a column.
        let glance = (month[1] - week[1]).abs() < 0.5;
        assert!(
            glance || (month[0] - week[0]).abs() < 0.5,
            "{week:?} {month:?}"
        );
        for (label, value) in [("7 天", week), ("30 天", month)] {
            let [left, top, _, height] = words_rect(&rt, label);
            assert!(value[0] + value[2] <= x + width - 13.5, "{w}: {value:?}");
            if glance {
                assert!((left - value[0]).abs() < 0.5 && top + height <= value[1] + 0.5);
            } else {
                assert!((left - x - 14.).abs() < 0.5);
                assert!((top + height / 2. - value[1] - value[3] / 2.).abs() < 0.5);
            }
        }
        let slider = answer_key(&rt, "widget-slider-");
        let key = format!("{}-control", slider.trim_end_matches("-control"));
        let [start, y, track, height] = rect(&rt, &key);
        assert!(
            start >= x + 9.5 && start + track <= x + width - 9.5 && x + width <= w + 0.5,
            "screen {w}, card {x}+{width}, slider {start}+{track}"
        );
        let label = words_rect(&rt, "每日增额（美元）");
        // At intermediate widths the choice depends on the device's font metrics.
        let inline = (label[1] + label[3] / 2. - y - height / 2.).abs() < 0.5;
        if inline {
            assert!(w > 390. && track >= 120. && start >= label[0] + label[2] + 7.5);
        } else {
            assert!(w < 1180. && y > label[1] && (track - width + 20.).abs() < 0.5);
        }
        tap(&mut rt, start + track - 1., y + height / 2.);
        assert!(
            rt.shows("7,000 USD") && rt.shows("30,000 USD"),
            "screen {w}"
        );
        let after = rect(&rt, &key);
        assert_eq!(after[2], track);
        let moved = rect(&rt, &answer_key(&rt, "reply-fields-"));
        assert!(((after[1] - moved[1]) - (y - group[1])).abs() < 0.5);
        rt.tap_key(&answer_key(&rt, "answer-reset-"));
        assert!(rt.shows("3,500 USD") && rt.shows("15,000 USD"));
    }
}

#[test]
fn reply_card_controls_follow_the_task_not_transient_stream_ids_or_neighboring_answers() {
    let mut s = state();
    let text = "```genmubot-card\n[{\"t\":\"check\",\"p\":{\"key\":\"done\",\"label\":\"Verify\"}},{\"t\":\"text\",\"p\":{\"value\":\"Selected\",\"when\":{\"field\":\"done\",\"eq\":true}}}]\n```";
    s.messages[0] = json!({"id":"reply:task:0","role":"assistant","text":text,"streaming":true,"parts":[{"id":"live","text":text,"streaming":true}]});
    let mut rt = runtime(s, (1280., 860.));
    let check = answer_key(&rt, "widget-check-");
    rt.tap_key(&check);
    assert!(rt.shows("Selected"));
    rt.update(|s, _| {
        let m = &mut s.messages[0];
        m["streaming"] = json!(false);
        m["parts"] = json!([{"id":41,"text":text},{"id":42,"text":text}]);
        m["text"] = json!(format!("{text}\n\n{text}"));
    });
    rt.frame(0.016);
    let controls = rt
        .elements()
        .iter()
        .filter_map(|e| e.key.as_deref().filter(|k| k.starts_with("widget-check-")))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    assert_eq!(controls.len(), 2, "{controls:?}");
    assert_eq!(controls[0], check);
    assert_ne!(controls[0], controls[1]);
    assert_eq!(
        rt.elements()
            .iter()
            .filter(|e| e.text.as_deref() == Some("Selected"))
            .count(),
        1
    );
    rt.tap_key(&controls[1]);
    assert_eq!(
        rt.elements()
            .iter()
            .filter(|e| e.text.as_deref() == Some("Selected"))
            .count(),
        2
    );
    rt.update(|s, _| {
        let mut next = s.messages[0].clone();
        next["id"] = json!("reply:task:1");
        s.replace_messages(vec![next]);
    });
    rt.frame(0.016);
    rt.frame(0.4); // Let the outgoing bubble's exit transition finish.
    assert!(!rt.shows("Selected"));
}

/// A table wider than its bubble has a bar along its foot, inside a frame that stays where it
/// is: pulling the bar brings the last column in.
#[test]
fn a_table_wider_than_its_bubble_has_a_bar_to_pull_it_by() {
    let [first, last] = ["a", "z"].map(|letter| letter.repeat(90));
    let mut s = state();
    s.messages = vec![json!({
        "id": 1, "entry": 1, "role": "assistant",
        "text": format!("| {first} | {last} |\n|:--|:--|\n| 1 | 2 |"),
    })];
    let mut rt = runtime(s, (1120.0, 780.0));
    let under = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && e.path.contains("wide-table"))
            .map(|e| e.rect)
    };
    let cell = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some(last.as_str()))
            .unwrap()
            .rect
    };
    let frame = under(&rt, "wide-table").unwrap();
    let (thumb, far) = (under(&rt, "thumb").unwrap(), cell(&rt));
    assert!(
        thumb[2] >= 24.0 && thumb[2] < frame[2],
        "{thumb:?} {frame:?}"
    );
    assert!(thumb[1] + thumb[3] <= frame[1] + frame[3], "{thumb:?}");
    assert!(far[0] + far[2] > frame[0] + frame[2], "{far:?} {frame:?}");
    let (x, y) = (thumb[0] + thumb[2] / 2.0, thumb[1] + thumb[3] / 2.0);
    let frames = |rt: &mut Runtime<State>| {
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    };
    rt.pointer_move(x, y);
    frames(&mut rt);
    rt.pointer_down(x, y);
    frames(&mut rt);
    rt.pointer_move(x + frame[2], y);
    frames(&mut rt);
    rt.pointer_up(x + frame[2], y);
    frames(&mut rt);
    let near = cell(&rt);
    assert!(near[0] + near[2] <= frame[0] + frame[2] + 0.5, "{near:?}");
    assert_eq!(under(&rt, "wide-table").unwrap(), frame);
}

/// A wide table inside a list is pulled by itself: the list's own words wrap in the bubble.
#[test]
fn a_wide_table_in_a_list_leaves_the_lists_words_in_the_bubble() {
    let [first, last] = ["a", "z"].map(|letter| letter.repeat(90));
    let words = "The words of the item wrap as any other line of the reply does. ".repeat(6);
    let mut s = state();
    s.messages = vec![json!({
        "id": 1, "entry": 1, "role": "assistant",
        "text": format!("- {words}\n\n  | {first} | {last} |\n  |:--|:--|\n  | 1 | 2 |\n"),
    })];
    let rt = runtime(s, (720.0, 780.0));
    let line = rt
        .elements()
        .into_iter()
        .find(|e| {
            e.text
                .as_deref()
                .is_some_and(|text| text.starts_with("The words of the item"))
        })
        .unwrap();
    assert!(
        line.rect[0] + line.rect[2] <= 720.0 && !line.path.contains("wide-table"),
        "{:?} {}",
        line.rect,
        line.path
    );
}

#[test]
fn starting_a_checklist_item_keeps_the_next_item_in_place() {
    let mut s = state();
    s.chat_side = true;
    s.developer = true;
    s.running = true;
    s.font_size = 21.;
    s.thinking = vec![("t1".into(), "alpha".into(), String::new())];
    s.messages = vec![
        json!({"id":1, "role":"assistant","task_id":"t1","streaming":true,
            "steps":[["检查供应商的登录状态和当前设备的权限","pending",0,[]],["整理结果","pending",0,[]]],
            "run_steps":[{"kind":"read","text":"guide.md","status":"running"}]
        }),
    ];
    let mut rt = runtime(s, (1180., 800.));
    let next = rect(&rt, "checklist-0-t1-item-1");
    rt.upd(|s| s.messages[0]["steps"][0][1] = json!("in_progress"));
    settle_rt(&mut rt);
    assert_eq!(rect(&rt, "checklist-0-t1-item-1"), next);
}

#[test]
#[ignore = "changes the process language; run localization_tests serially"]
fn localization_tests_async_controls_keep_their_neighbours_in_place() {
    use genmubot_client_core::i18n::{LANGUAGES, set_language};
    for &(lang, _) in &LANGUAGES {
        set_language(lang);
        let mut s = state();
        s.language = lang.into();
        fixtures::mail_inbox(&mut s);
        s.panel = None;
        let mut rt = runtime(s, (1180., 800.));
        let select = rect(&rt, "mail-select");
        let [left, _, width, _] = rect(&rt, "mail-toolbar-row");
        assert!(select[0] + select[2] <= left + width + 0.5, "{lang}");
        for tab in [
            "mail-filter-Unread",
            "mail-filter-Read",
            "mail-filter-Starred",
        ] {
            hover(&mut rt, tab);
            assert_eq!(rect(&rt, "mail-select"), select, "{lang} {tab}");
        }
    }
    for lang in ["zh", "en", "pl"] {
        set_language(lang);
        let mut s = state();
        s.language = lang.into();
        s.font_size = 21.;
        s.panel = Some("settings".into());
        s.ed("settings-mobile-reading", "on");
        s.settings_pending = true;
        let mut rt = runtime(s, (390., 800.));
        let advanced = rect(&rt, "general-advanced-toggle");
        rt.upd(|s| s.settings_pending = false);
        settle_rt(&mut rt);
        assert!(rt.has("general-machine-retry"));
        assert_eq!(
            rect(&rt, "general-advanced-toggle"),
            advanced,
            "settings {lang}"
        );

        let mut s = state();
        s.language = lang.into();
        s.font_size = 21.;
        s.chat_side = true;
        s.developer = true;
        s.running = true;
        s.thinking = vec![("t1".into(), "alpha".into(), String::new())];
        s.toggle_edit_flag("plan-t1");
        s.toggle_edit_flag("run-step-open-t1-a1-0");
        s.messages = vec![
            json!({"id":1,"role":"assistant","task_id":"t1","streaming":true,
                "run_steps":[{"id":"a1","kind":"read","text":"guide.md","status":"done"},{"id":"a2","kind":"read","text":"summary.md","status":"running"}]
            }),
        ];
        let path = "/bots/alpha/turns/t1/steps";
        s.put(path, Value::Null);
        let mut rt = runtime(s, (1180., 800.));
        let second = rect(&rt, "run-steps-t1-1");
        for result in [None, Some(json!({"error":"timeout"}))] {
            rt.upd(|s| {
                if let Some(v) = result {
                    s.put(path, v)
                } else {
                    s.panel_cache.remove(path);
                }
            });
            settle_rt(&mut rt);
            assert_eq!(rect(&rt, "run-steps-t1-1"), second, "steps {lang}");
            let [x, _, w, _] = rect(&rt, "run-steps-t1-0-retry");
            assert!(w > 0. && x + w <= second[0] + second[2] + 0.5, "{lang}");
        }
    }
    set_language("zh");
}
