use super::*;
use crate::desktop::speech::tests::{strip_cfg_test_items, strip_rust_comments};
const CARD: f32 = crate::view::panels::usage::SHEET;
use serde_json::json;

fn board() -> Value {
    json!({
        "bars":[{"provider":"claude","left":78},{"provider":"codex","left":5},
                {"provider":"antigravity","left":75}],
        "groups":[
            {"id":"claude","provider":"claude","color":"#D97757","name":"Claude","rows":[
                {"label":"5 小时","left":84},{"label":"每周","left":91}]},
            {"id":"claude:Fable","provider":"claude","color":"#D97757","name":"Claude Fable",
             "rows":[{"label":"每周","left":78},{"label":"每天","left":90}]},
            {"id":"codex","provider":"codex","color":"#10A37F","name":"Codex","rows":[
                {"label":"5 小时","left":5},{"label":"每周","left":140}]},
            {"id":"antigravity:0","provider":"antigravity","color":"#4285F4",
             "name":"Antigravity · Gemini","rows":[
                {"label":"5 小时","left":75},{"label":"每周","left":87}]},
            {"id":"antigravity:1","provider":"antigravity","color":"#4285F4",
             "name":"Antigravity · Claude / GPT","rows":[{"label":"5 小时","left":12}]},
            {"id":"codex:empty","provider":"codex","rows":[]},
            {"provider":"cursor","rows":[{"label":"每周","left":5}]}
        ]
    })
}

#[test]
fn each_window_of_a_limit_is_a_ring_and_a_models_own_limit_one_more() {
    let rings = rings(&board());
    let shown: Vec<_> = rings
        .iter()
        .map(|r| (r.mark.as_str(), r.name.as_deref(), r.left))
        .collect();
    assert_eq!(
        shown,
        [
            ("claude", Some("5 小时"), 84),
            ("claude", Some("每周"), 91),
            // A model's limit follows its CLI's rings, at its lowest window.
            ("claude", Some("Fable"), 78),
            ("codex", Some("5 小时"), 5),
            ("codex", Some("每周"), 100),
            // Antigravity's own share of nothing: its pools' windows, Gemini's under
            // Gemini's mark.
            ("gemini", Some("5 小时"), 75),
            ("gemini", Some("每周"), 87),
            ("antigravity", Some("5 小时"), 12),
        ]
    );
    assert!(rings.iter().skip(5).all(|r| r.provider == "antigravity"));
    assert_eq!(rings[1].tip, "Claude 每周：剩 91%");
    assert_eq!(rings[2].tip, "Claude Fable 每周：剩 78%");
    assert_eq!(rings[5].tip, "Antigravity · Gemini 5 小时：剩 75%");
    assert_eq!(rings[0].color, "#D97757");
    assert!(super::rings(&json!({"empty":"还没读到限额"})).is_empty());
}

#[test]
fn the_strip_uses_the_lowest_enabled_window_of_each_cli() {
    let mut board = board();
    let limits = quota_rows(&board, &[], true);
    let strip = fitted(&limits, 768.0);
    assert_eq!(limits.len(), 9);
    assert_eq!(
        strip
            .iter()
            .map(|r| (r.provider.as_str(), r.left))
            .collect::<Vec<_>>(),
        [("claude", 78), ("codex", 5), ("antigravity", 12)]
    );
    // A model with two windows has one settings switch and two rows in the preview.
    assert_eq!(limits[2].display_label, "Fable\u{2003}每周");
    assert_eq!(limits[3].display_label, "Fable\u{2003}每天");
    assert_eq!(provider_ring_choices(&board, "claude").len(), 3);
    let hidden = [
        "claude:Fable".into(),
        "codex".into(),
        "antigravity:1#300".into(),
    ];
    let shown = quota_rows(&board, &hidden, true);
    assert_eq!(shown.len(), 4);
    let strip = fitted(&shown, 768.0);
    assert_eq!(
        strip
            .iter()
            .map(|r| (r.mark.as_str(), r.left))
            .collect::<Vec<_>>(),
        [("claude", 84), ("antigravity", 75)]
    );
    board["groups"][0]["rows"][0]["left"] = json!(0);
    board["groups"][0]["rows"][1]["left"] = json!(0);
    let strip = fitted(&quota_rows(&board, &[], true), 768.0);
    assert_eq!(strip[0].left, 0);
    assert_eq!(strip[0].key, "claude#300");
}

#[test]
fn a_plan_without_a_five_hour_limit_has_no_five_hour_ring() {
    // The board carries only the windows a plan has (the server drops a pool's bucket that
    // is disabled or has no reset ahead), so a weekly-only plan is one ring.
    let board = json!({"groups":[
        {"id":"antigravity:0","provider":"antigravity","name":"Antigravity · Gemini",
         "rows":[{"label":"每周","left":64}]},
        {"id":"claude","provider":"claude","name":"Claude","rows":[{"label":"每周","left":30}]}
    ]});
    let shown: Vec<_> = rings(&board)
        .iter()
        .map(|r| (r.mark.clone(), r.name.clone().unwrap(), r.left))
        .collect();
    assert_eq!(
        shown,
        [
            ("gemini".to_owned(), "每周".to_owned(), 64),
            ("claude".to_owned(), "每周".to_owned(), 30)
        ]
    );
}

#[test]
fn tray_and_edge_use_the_translated_window_labels_from_the_usage_board() {
    for (hours, weekly) in [("5 hours", "Weekly"), ("5 heures", "Chaque semaine")] {
        let board = json!({
            "bars": [{"provider": "claude", "left": 20, "tip": "Claude 5 小时: 20% left"}],
            "groups": [
                {"id": "claude", "name": "Claude", "rows": [
                    {"label": weekly, "left": 90}, {"label": hours, "left": 20}]},
                {"id": "claude:Fable", "name": "Claude Fable", "rows": [
                    {"label": weekly, "left": 40}]}
            ]
        });
        let rings = rings(&board);
        let names: Vec<_> = rings.iter().filter_map(|r| r.name.as_deref()).collect();
        assert_eq!(names, [weekly, hours, "Fable"]);
        assert!(rings[1].tip.contains(hours), "{}", rings[1].tip);
        assert_eq!(
            account_tip(&board, &board["bars"][0]).as_deref(),
            Some(rings[1].tip.as_str())
        );
        assert!(rings[2].tip.contains(weekly), "{}", rings[2].tip);
    }
}

#[test]
fn long_window_names_fit_the_strip_and_pool_without_changing_their_keys() {
    let board = json!({"groups":[{
        "id":"antigravity:1", "name":"Antigravity · Gemini",
        "rows":[
            {"label":"5 h","minutes":300,"left":86},
            {"label":"Chaque semaine","minutes":10080,"left":8}
        ]
    }]});
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut e = edge(&app, 100.0);
    e.set_rings(quota_rows(&board, &[], true), |_| None);
    let short = crate::theme::tr("7 天");
    assert_eq!(e.rings[0].name.as_deref(), Some(short.as_str()));
    assert_eq!(e.rings[0].key, "antigravity:1#10080");
    assert!(e.rings[0].tip.contains("Chaque semaine"));
    assert_eq!(e.limits[0].display_label, "Gemini\u{2003}5 h");
    assert_eq!(e.limits[1].display_label, format!("Gemini\u{2003}{short}"));
    assert_eq!(rings(&board)[1].name.as_deref(), Some("Chaque semaine"));
}

#[test]
fn a_ring_turned_off_stays_off_in_any_language_and_from_an_older_setting() {
    let board = |hours: &str, week: &str| {
        json!({"groups":[{"id":"claude","provider":"claude","name":"Claude","rows":[
            {"label":hours,"minutes":300,"left":84},{"label":week,"minutes":10_080,"left":91}]}]})
    };
    let left = |board: &Value, hidden: &[String]| -> Vec<u8> {
        visible_rings(board, hidden)
            .iter()
            .map(|r| r.left)
            .collect()
    };
    let hidden = [rings(&board("5 hours", "Weekly"))[1].key.clone()];
    assert_eq!(left(&board("5 小时", "每周"), &hidden), [84]);

    // Settings of older versions name a window by its label, and an older server sends no length.
    let mut old = board("5 小时", "每周");
    for row in old["groups"][0]["rows"].as_array_mut().unwrap() {
        row.as_object_mut().unwrap().remove("minutes");
    }
    let mut state = crate::model::State::default();
    for (saved, shown) in [
        (json!(["claude#每周"]), &[84][..]),
        (json!(["claude#5 小时", "claude#300"]), &[91]),
        (json!(["claude#某个窗口"]), &[84, 91]),
        (json!(["claude"]), &[]),
    ] {
        crate::controller::restore_usage_edge_hidden(&mut state, &saved);
        assert_eq!(state.usage_edge_hidden.len(), 1, "{saved}");
        for board in [&board("5 小时", "每周"), &old] {
            assert_eq!(left(board, &state.usage_edge_hidden), shown, "{saved}");
        }
    }
}

#[test]
fn the_switch_is_kept_on_this_computer() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("usage-edge");
    let (mut saved, mut on) = (None, false);
    remember(&file, &mut saved, &mut on);
    assert!(on, "nothing saved yet: on");
    on = false;
    remember(&file, &mut saved, &mut on);
    let (mut fresh, mut again) = (None, true);
    remember(&file, &mut fresh, &mut again);
    assert!(!again, "a restart reads the off back");
    on = true;
    remember(&file, &mut saved, &mut on);
    let (mut fresh, mut again) = (None, false);
    remember(&file, &mut fresh, &mut again);
    assert!(again, "and the on");
    // What an older version wrote for on: the file, empty.
    std::fs::write(&file, "").unwrap();
    let (mut fresh, mut again) = (None, false);
    remember(&file, &mut fresh, &mut again);
    assert!(again);
}

#[test]
fn the_overlay_grows_one_ring_at_a_time() {
    let rings = rings(&board());
    assert_eq!(
        height(&rings[..2]) - height(&rings[..1]),
        RING + DROP + LINE + GAP + LINE
    );
    // Both ends curve the same way, so the outline reads the same from either end.
    let ends = |seg: &Seg| match *seg {
        Seg::Line(p) | Seg::Curve(_, _, p) => p,
    };
    let points: Vec<[f32; 2]> = outline(WIDTH, 300.0).iter().map(ends).collect();
    assert!(
        points
            .iter()
            .all(|p| points.contains(&[p[0], 300.0 - p[1]]))
    );
}

fn edge(app: &App<State>, at: f32) -> Edge {
    Edge::new(
        app.handle(),
        at,
        PathBuf::new(),
        #[cfg(target_os = "macos")]
        Rc::new(Cell::new(None)),
    )
}

#[test]
fn the_reset_follows_the_limiting_window_and_never_another_pool() {
    let mut limits = board();
    limits["groups"][0]["rows"][0]["reset"] = json!("09:30");
    limits["groups"][1]["rows"][0]["reset"] = json!("Fri");
    limits["groups"][1]["rows"][1]["reset"] = json!("Mon");
    let shown = rings(&limits);
    assert_eq!(shown[0].reset, "09:30");
    assert!(shown[1].reset.is_empty());
    assert_eq!(shown[2].reset, "Fri");
}

#[test]
fn resting_on_the_bar_opens_the_card_without_mounting_the_report() {
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut e = edge(&app, 100.0);
    let visible = visible_rings(&board(), &["claude".into(), "antigravity".into()]);
    e.set_rings(visible, |_| None);
    e.computer = Some("Studio".into());
    let mut rt = rune::Runtime::new(e, view, (LEFT + CARD, 900.0), rune::Env::new(false, 1.0));
    rt.set_system_reduced_motion(true);
    rt.frame(0.0);
    let (x, y) = rt.find("usage-edge").unwrap();
    let poll = |rt: &mut rune::Runtime<Edge>, dt: Duration| {
        rt.frame(dt.as_secs_f64());
        rt.frame(0.0);
        rt.update(|edge, tx| {
            tick(edge, 0.0, tx);
        });
        rt.frame(0.0);
    };
    rt.pointer_move(x, y);
    rt.frame(0.0);
    // Passing over the bar opens nothing.
    poll(&mut rt, DWELL / 2);
    assert_eq!(rt.state.reveal, 0.0);
    assert!(rt.presented("usage-edge-name-codex").is_none());
    assert!(rt.presented("usage-edge-ring-codex#300").is_some());
    poll(&mut rt, DWELL / 2 + Duration::from_millis(5));
    assert_eq!(rt.state.reveal, 1.0);
    // The single Codex ring becomes its tile, with its name beside it, both windows under
    // it and the other computer named over it.
    assert!(rt.presented("usage-edge-ring-codex#300").is_none());
    let (tile, _) = rt.presented("usage-edge-tile-codex").unwrap();
    let (name, _) = rt.presented("usage-edge-name-codex").unwrap();
    let (windows, _) = rt.presented("usage-edge-windows-codex").unwrap();
    assert!(tile[0] + tile[2] <= name[0]);
    assert_eq!((tile[1], tile[3]), (name[1], name[3]));
    assert!(name[1] + name[3] <= windows[1]);
    let (device, _) = rt.presented("usage-peek-device").unwrap();
    assert!(device[1] + device[3] <= name[1]);
    // The slab ends under the last window, the pointer still inside it.
    let [left, top, w, h] = rt.state.geo.slab;
    // As wide as its longest line needs and no wider, every window still on one line.
    let fit = rt.state.fit;
    assert_eq!(w, fit);
    assert!((CARD_MIN..super::CARD).contains(&fit), "{fit}");
    assert_eq!(windows[2], fit - 2.0 * CARD_PAD);
    assert!((windows[1] + windows[3] + CARD_PAD + FILLET - (top + h)).abs() < 0.5);
    assert!(left <= x && x < left + w && top <= y && y < top + h);
    let elements = rt.elements();
    let names: Vec<_> = elements
        .iter()
        .filter_map(|el| el.text.as_deref())
        .collect();
    assert!(names.contains(&"Studio") && names.contains(&"Codex"));
    // Its limits are a table: the columns named once, then a row a window.
    for cell in ["额度", "重置", "剩余", "5 小时", "每周", "5%", "100%"] {
        assert!(names.contains(&cell), "{cell}");
    }
    assert!(!names.contains(&"Claude"));
    assert!(!rt.state.open && rt.presented("usage-edge-page").is_none());
    rt.pointer_move(-10.0, -10.0);
    poll(&mut rt, Duration::ZERO);
    assert_eq!(rt.state.reveal, 0.0);
    assert_eq!(rt.state.geo.size.0, STRIP_WINDOW);
}

#[test]
fn the_card_keeps_every_reset_whole_and_follows_limits_that_change_while_it_is_open() {
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let limits = |name: &str, label: &str, reset: &str| {
        rings(&json!({"groups":[{"id":"antigravity:1","name":name,"rows":[
            {"label":"5 小时","left":75,"reset":"59 分钟后重置"},
            {"label":label,"left":100,"reset":reset},
        ]}]}))
    };
    let mut e = edge(&app, 100.0);
    e.set_rings(
        limits("Antigravity · Gemini", "每周", "59 分钟后重置"),
        |_| None,
    );
    let mut rt = rune::Runtime::new(e, view, (STRIP_WINDOW, 900.0), rune::Env::new(false, 1.0));
    rt.update(|edge, _| {
        (edge.hover, edge.reveal) = (true, 1.0);
        edge.place(|_| None);
    });
    rt.frame(0.0);
    let before = rt.state.geo.slab[2];
    let long = "a model whose name is far too long for any card".repeat(3);
    for (label, reset) in [
        ("每周", "Réinitialisation dans 6 j 23 h"),
        (long.as_str(), "Réinitialisation dans 6 j 23 h"),
    ] {
        rt.update(|edge, tx| {
            let shown = limits("Antigravity · Claude / GPT", label, reset);
            edge.refresh(shown, |_| None, tx);
        });
        rt.frame(0.0);
        // The slab is as wide as the tables on it, at once.
        let slab = rt.state.geo.slab[2];
        assert!(slab > before && slab <= super::CARD, "{slab}");
        let (table, _) = rt.presented("usage-edge-windows-antigravity").unwrap();
        assert_eq!(table[2], slab - 2.0 * CARD_PAD);
        let k = crate::theme::with_system_unscaled(&rt.state.view, false);
        let style = crate::theme::tnum(crate::theme::font(&k, 12.0, 400.0));
        let need = rune::text::measure(reset, &[], style, None).0;
        let elements = rt.elements();
        let cell = elements
            .iter()
            .find(|el| el.text.as_deref() == Some(reset))
            .unwrap();
        assert!(cell.rect[2] >= need - 0.5, "{:?} < {need}", cell.rect);
        assert!(rt.state.columns[1] >= need + 2.0);
    }
}

#[test]
fn the_preview_reserves_each_table_as_the_rings_move_into_place() {
    let rings: Vec<_> = rings(&board()).into_iter().take(5).collect();
    let bar = height(&fitted(&rings, f32::MAX));
    let at = |p: f32| opened(&rings, bar, false, super::CARD, p, 0.0, f32::MAX);
    // At rest it is the bar, and the rings have not left.
    let rest = at(0.0);
    assert_eq!((rest.top, rest.height, rest.width), (0.0, bar, WIDTH));
    assert_eq!(rest.travel, 0.0);
    // First only the slab widens.
    let widening = at(TRAVEL.0);
    assert!(widening.width > WIDTH && widening.width < super::CARD);
    assert_eq!((widening.height, widening.travel), (bar, 0.0));
    // Each provider has its final slot even before any limits are revealed.
    let arriving = at(UNFOLD.0);
    assert_eq!(arriving.listed.len(), 2);
    assert_eq!(arriving.listed[0].rings, 0..3);
    assert_eq!(arriving.listed[1].rings, 3..5);
    assert!(arriving.travel > 0.0 && arriving.travel < 1.0);
    assert!(arriving.listed.iter().all(|cli| cli.open == 0.0));
    let unfolding = at(lerp(UNFOLD.0, UNFOLD.1, 0.5));
    assert!(unfolding.listed[0].open > unfolding.listed[1].open);
    let open = at(1.0);
    for (start, end) in arriving.listed.iter().zip(&open.listed) {
        assert_eq!(start.y, end.y);
    }
    assert!(open.listed.iter().all(|cli| cli.open == 1.0));
    assert_eq!(
        open.listed[1].y - open.listed[0].y,
        HEAD + HEAD_GAP + windows_height(&rings[..3]) + CARD_PAD
    );
    assert_eq!(open.width, super::CARD);
    // Leave a margin for a pointer at the foot of the bar.
    let low = opened(&rings, bar, false, super::CARD, 1.0, bar - 30.0, f32::MAX);
    assert_eq!(low.top, 0.0);
    assert_eq!(low.height, open.height);
    assert!(low.top + low.height > bar);
}

#[test]
fn the_preview_changes_size_without_an_intermediate_squeeze() {
    let rings = rings(&board());
    for count in 1..=rings.len() {
        let shown = &rings[..count];
        let bar = height(&fitted(shown, f32::MAX));
        for captioned in [false, true] {
            for wide in [CARD_MIN, super::CARD] {
                let at = |step| {
                    opened(
                        shown,
                        bar,
                        captioned,
                        wide,
                        step as f32 / 60.0,
                        bar - 1.0,
                        f32::MAX,
                    )
                };
                let end = at(60);
                let mut last = at(0);
                for step in 1..=60 {
                    let now = at(step);
                    assert!((last.width..=wide).contains(&now.width));
                    assert!(
                        (last.height.min(end.height)..=last.height.max(end.height))
                            .contains(&now.height)
                    );
                    assert!(now.top <= bar - 1.0 && now.top + now.height > bar - 1.0);
                    last = now;
                }
            }
        }
    }
}

#[test]
fn most_of_the_previews_width_takes_time_in_both_directions() {
    let rings = rings(&board());
    let bar = height(&fitted(&rings, f32::MAX));
    // Count the visible stroke, excluding the slow ends and the trailing table reveal.
    let stroke = |duration: Duration| {
        (0..duration.as_millis())
            .filter(|ms| {
                let progress = *ms as f32 / duration.as_millis() as f32;
                let card = opened(&rings, bar, false, CARD_MIN, progress, 0.0, f32::MAX);
                (0.1..0.9).contains(&((card.width - WIDTH) / (CARD_MIN - WIDTH)))
            })
            .count()
    };
    assert!((350..=550).contains(&stroke(OPEN)));
    assert!((200..=350).contains(&stroke(CLOSE)));
}

#[test]
fn a_stationary_pointer_stays_on_the_card_while_it_opens_and_closes() {
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
        let mut e = edge(&app, 100.0);
        e.set_rings(rings(&board()).into_iter().take(5).collect(), |_| None);
        let size = e.geo.size;
        let mut rt = rune::Runtime::new(e, view, size, rune::Env::new(false, scale));
        rt.frame(0.0);
        // Low on the bar, where the card has to keep covering the pointer.
        let (x, _) = rt.find("usage-edge").unwrap();
        let bar = height(&rt.state.rings);
        let y = bar - 40.0;
        // The window is taller than the bar, for the card to unfold into.
        assert!(size.1 > bar);
        assert!(rt.hit_regions().iter().all(|r| r[3] <= bar + 0.5));

        // The reserved space must neither start a hover nor intercept clicks.
        rt.pointer_move(x - WIDTH, y);
        rt.frame(0.0);
        rt.frame(1.0);
        assert!(!rt.state.hover && rt.state.slide.is_none());
        assert!(
            rt.hit_regions()
                .iter()
                .all(|r| r[0] >= size.0 - WIDTH - 0.5)
        );

        let sweep = |rt: &mut rune::Runtime<Edge>, target: f32| {
            assert_eq!(rt.state.slide.unwrap().1, target);
            let whole = if target > 0.0 { OPEN } else { CLOSE };
            for step in 0..=16 {
                rt.update(|e, tx| {
                    if let Some((_, _, start)) = &mut e.slide {
                        *start = Instant::now() - whole * step / 16;
                    }
                    tick(e, 0.0, tx);
                });
                rt.frame(0.0);
                // The OS can still be using the previous viewport when tick cuts the mask.
                let [left, top, w, h] = rt.state.geo.slab;
                assert!(left <= x && x < left + w);
                assert!(top <= y && y < top + h, "{step}: {top} {h}");
                assert_eq!(rt.state.geo.size, size);
                assert!(
                    rt.hit_regions()
                        .iter()
                        .any(|r| r[0] <= x && x < r[2] && r[1] <= y && y < r[3])
                );
                assert_eq!(rt.state.hover, target > 0.0);
            }
            assert_eq!(rt.state.reveal, target);
        };
        rt.pointer_move(x, y);
        rt.frame(0.0);
        rt.frame(DWELL.as_secs_f64() + 0.01);
        rt.frame(0.0);
        sweep(&mut rt, 1.0);
        // Cross the card before leaving through the transparent margin.
        rt.pointer_move(size.0 - rt.state.fit + 1.0, y);
        rt.frame(0.0);
        assert!(rt.state.hover && rt.state.slide.is_none());
        rt.pointer_move(LEFT / 2.0, y);
        rt.frame(0.0);
        sweep(&mut rt, 0.0);
    }
}

#[test]
fn edge_drag_distinguishes_vertical_moves_from_pulling_a_widget_out() {
    assert_eq!(drag_axis(-4.0, 3.0, true), None);
    assert_eq!(drag_axis(-DETACH + 1.0, 7.0, true), None);
    assert_eq!(drag_axis(-DETACH, 7.0, true), Some(Axis::Detach));
    assert_eq!(drag_axis(-DETACH, -51.0, true), Some(Axis::Vertical));
    assert_ne!(drag_axis(-DETACH, 7.0, false), Some(Axis::Detach));
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut rt = rune::Runtime::new(
        edge(&app, 100.0),
        view,
        (STRIP_WINDOW, 300.0),
        rune::Env::new(false, 2.0),
    );
    rt.set_window_pixels(Some((400, 120)));
    rt.frame(0.0);
    let (x, y) = rt.find("usage-edge").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_move(x - 1.0, y + 11.0);
    rt.frame(0.0);
    assert_eq!(rt.state.axis, Some(Axis::Vertical));
    assert!(rt.state.position.get().is_none());
    rt.pointer_move(x - 50.0, y + 12.0);
    rt.frame(0.0);
    assert_eq!(rt.state.axis, Some(Axis::Vertical));
    rt.cancel_pointer();
    rt.frame(0.0);
    assert_eq!(rt.state.at, 100.0);
    assert_eq!(rt.state.position.get(), Some([100.0, height(&[])]));
    rt.pointer_down(x, y);
    rt.pointer_move(x - DETACH - 2.0, y + 3.0);
    rt.frame(0.0);
    assert_eq!(rt.state.axis, Some(Axis::Detach));
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert_eq!(rt.state.at, 100.0);
    assert!(rt.state.pending.is_none() && !rt.state.open);
}

#[test]
fn the_folded_bar_drops_the_report_and_reduced_motion_skips_the_zoom() {
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut e = edge(&app, 100.0);
    crate::fixtures::usage(&mut e.view);
    e.set_rings(rings(&board()), bottom_margin);
    let mut rt = rune::Runtime::new(e, view, (LEFT + CARD, 900.0), rune::Env::new(false, 1.0));
    rt.set_system_reduced_motion(true);
    rt.frame(0.0);
    assert!(rt.presented("usage-edge-page").is_none());
    for open in [true, false] {
        rt.update(|edge, tx| {
            edge.set_open(open);
            assert!(tick(edge, 0.0, tx));
            assert!(edge.from.is_none());
            assert_eq!(edge.grow, if open { 1.0 } else { 0.0 });
        });
        rt.frame(0.0);
        assert_eq!(rt.presented("usage-edge-page").is_some(), open);
        assert_eq!(rt.presented("usage-report").is_some(), open);
    }
}

#[test]
fn the_edge_tracks_storage_loading_errors_reports_and_return_to_usage() {
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut main = State::default();
    crate::fixtures::usage(&mut main);
    main.usage.edge = true;
    main.show_usage_storage(true);
    let e = edge(&app, 100.);
    let mut rt = rune::Runtime::new(
        e,
        |e, _| usage_page(e, &crate::theme::kit(false), 520.),
        (520., 900.),
        rune::Env::new(false, 1.),
    );
    let sync = |rt: &mut rune::Runtime<Edge>, main: &State| {
        rt.update(|edge, _| apply_storage(&mut edge.view, storage_page(main)));
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
    };
    sync(&mut rt, &main);
    assert!(rt.find("usage-storage-loading").is_some());
    assert!(rt.find("usage-toolbar").is_none());
    main.usage.storage_error = Some("offline".into());
    sync(&mut rt, &main);
    assert!(rt.find("usage-storage-error").is_some());
    main.usage.storage_error = None;
    main.panel_cache
        .insert(USAGE_STORAGE.into(), json!({"free":4096, "kinds":[]}));
    sync(&mut rt, &main);
    assert!(rt.find("usage-storage-total").is_some());
    assert!(rt.find("usage-storage-error").is_none());
    main.show_usage_storage(false);
    sync(&mut rt, &main);
    assert!(rt.find("usage-toolbar").is_some());
    assert!(!rt.state.view.panel_cache.contains_key(USAGE_STORAGE));
    main.usage.storage = true;
    main.usage.edge = false;
    assert!(storage_page(&main).is_none());
    main.usage.edge = true;
    main.boot["team"] = json!({"user":"member"});
    assert!(storage_page(&main).is_none());
}

#[test]
fn a_pointer_back_elsewhere_while_the_card_closes_has_the_next_one_open_around_it() {
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut e = edge(&app, 100.0);
    e.set_rings(rings(&board()).into_iter().take(5).collect(), |_| None);
    let size = e.geo.size;
    let mut rt = rune::Runtime::new(e, view, size, rune::Env::new(false, 1.0));
    rt.frame(0.0);
    let (x, _) = rt.find("usage-edge").unwrap();
    let low = height(&rt.state.rings) - 40.0;
    let slide = |rt: &mut rune::Runtime<Edge>, part: f32| {
        rt.update(|e, tx| {
            let (from, to, start) = e.slide.as_mut().unwrap();
            let whole = if to > from { OPEN } else { CLOSE };
            *start = Instant::now() - whole.mul_f32((*to - *from).abs() * part);
            tick(e, 0.0, tx);
        });
        rt.frame(0.0);
    };
    let rest = |rt: &mut rune::Runtime<Edge>| {
        rt.frame(0.0);
        rt.frame(DWELL.as_secs_f64() + 0.01);
        rt.frame(0.0);
    };
    rt.pointer_move(x, FILLET + 10.0);
    rest(&mut rt);
    slide(&mut rt, 1.0);
    rt.pointer_move(-10.0, -10.0);
    rt.frame(0.0);
    // Back on the bar near its foot before the card has closed, and still from then on.
    slide(&mut rt, 0.7);
    assert!(rt.state.slide.is_some());
    rt.pointer_move(x, low);
    rt.frame(0.0);
    slide(&mut rt, 1.0);
    assert_eq!(rt.state.reveal, 0.0);
    rest(&mut rt);
    for step in 1..=16 {
        assert_eq!(rt.state.slide.map(|(_, to, _)| to), Some(1.0));
        let part = step as f32 / 16.0;
        rt.update(|e, tx| {
            e.slide = Some((0.0, 1.0, Instant::now() - OPEN.mul_f32(part)));
            tick(e, 0.0, tx);
        });
        rt.frame(0.0);
        let [_, top, _, h] = rt.state.geo.slab;
        assert!(
            rt.state.hover && top <= low && low < top + h,
            "{step}: {top} {h}"
        );
    }
    assert_eq!(rt.state.reveal, 1.0);
}

#[test]
fn the_usage_card_keeps_its_leading_edge_and_contents_on_reversal() {
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut e = edge(&app, 100.0);
    crate::fixtures::usage(&mut e.view);
    e.view.usage.wide = false;
    e.open = true;
    e.reveal = 1.0;
    e.grow = 0.5;
    e.set_rings(rings(&board()), bottom_margin);
    let mut rt = rune::Runtime::new(e, view, (LEFT + CARD, 900.0), rune::Env::new(false, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let (card, opacity) = rt.presented("usage-edge-card").unwrap();
    let (slab, _) = rt.presented("usage-edge").unwrap();
    assert_eq!(card[0], slab[0]);
    assert!(opacity > 0.0 && opacity < 1.0);
    let (report, _) = rt.presented("usage-edge-report-clip").unwrap();
    let (preview, _) = rt.presented("usage-edge-preview").unwrap();
    assert_eq!(report[0] + report[2], preview[0]);
    assert_eq!(preview[0] + preview[2], slab[0] + slab[2]);
    for clip in [report, preview] {
        assert_eq!(clip[1], slab[1] + FILLET);
        assert_eq!(clip[3], slab[3] - 2.0 * FILLET);
    }
    rt.update(|edge, tx| {
        edge.hover = true;
        edge.set_open(false);
        edge.place(bottom_margin);
        tx.instant();
    });
    rt.frame(0.0);
    assert_eq!(rt.presented("usage-edge-card"), Some((card, opacity)));
    assert_eq!(rt.presented("usage-edge-preview").unwrap().0, preview);
    assert!(rt.presented("usage-report").is_some());
}

#[test]
fn measuring_the_report_mid_open_keeps_the_slab_on_its_mask() {
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut e = edge(&app, TOP);
    crate::fixtures::usage(&mut e.view);
    e.view.usage.wide = false;
    // Reopen after a shorter report. The first layout replaces the old height.
    e.body = 120.0;
    e.reveal = 1.0;
    e.set_rings(rings(&board()), bottom_margin);
    let mut rt = rune::Runtime::new(e, view, (LEFT + CARD, 900.0), rune::Env::new(false, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.update(|edge, tx| {
        edge.open = true;
        edge.grow = 0.25;
        edge.place(bottom_margin);
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    rt.frame(0.0);
    assert!(rt.state.body > 120.0);
    let (painted, _) = rt.presented("usage-edge").unwrap();
    for (actual, mask) in painted.into_iter().zip(rt.state.geo.slab) {
        assert!((actual - mask).abs() < 0.5, "{actual} vs {mask}");
    }
}

#[test]
fn the_report_returns_directly_to_a_tall_bar_after_a_low_hover() {
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut e = edge(&app, 100.0);
    let screen = |height: f32| Some(900.0 - height);
    let mut many = rings(&board());
    for (i, ring) in many.iter_mut().enumerate() {
        ring.provider = format!("cli-{i}");
    }
    e.set_rings(many, screen);
    let bar = height(&e.rings);
    e.rested = bar - 40.0;
    e.reveal = 1.0;
    e.body = PAGE;
    e.set_open(true);
    e.from = Some((0.0, Instant::now() - GROW));
    e.advance();
    let full = e.layout(screen);
    assert!(full.slab[3] < bar);
    e.set_open(false);
    let mut last = full.slab[3];
    for step in 0..=20 {
        let elapsed = GROW * step / 20;
        e.from = Some((1.0, Instant::now() - elapsed));
        e.advance();
        let geo = e.layout(screen);
        assert!((last..=bar).contains(&geo.slab[3]));
        assert_eq!(geo.top + geo.slab[1], e.at);
        last = geo.slab[3];
    }
    assert_eq!(last, bar);
}

#[test]
fn the_bar_grows_left_and_down_into_the_card_and_back() {
    let screen = |height: f32| Some(900.0 - height);
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut edge = edge(&app, 200.0);
    // The narrow sheet, its card the width the bar grows into.
    edge.view.usage.wide = false;
    edge.set_rings(
        rings(&json!({"groups":[{"id":"claude","rows":[{"left":73}]}]})),
        screen,
    );
    edge.body = 300.0;
    let bar = height(&edge.rings);
    // The window also holds the hover card, which one ring's windows make taller than the bar.
    let low = opened(&edge.limits, bar, false, super::CARD, 1.0, bar, edge.room);
    let reach = low.top + low.height;
    assert!(reach > bar);
    assert_eq!(
        edge.geo,
        Geo {
            top: 200.0,
            size: (STRIP_WINDOW, reach),
            slab: [STRIP_WINDOW - WIDTH, 0.0, WIDTH, bar]
        }
    );
    let card = 300.0 + 2.0 * (FILLET + INSET);
    edge.open = true;
    for (grow, slab) in [
        (0.0, [LEFT + CARD - WIDTH, 0.0, WIDTH, bar]),
        (1.0, [LEFT, 0.0, CARD, card]),
    ] {
        edge.grow = grow;
        edge.place(screen);
        assert_eq!(edge.geo.slab, slab, "grow {grow}");
        // The window holds the bar and the card alike, the zoom key hanging off its left.
        assert_eq!(edge.geo.size, (LEFT + CARD, card));
        assert_eq!(edge.geo.top, 200.0);
    }
    edge.grow = 0.5;
    edge.place(screen);
    let [x, _, w, h] = edge.geo.slab;
    assert!(w > WIDTH && w < CARD && h > bar && h < card);
    assert_eq!(x + w, LEFT + CARD, "held against the bezel");
    // Low on the screen, the card rises to stay on it while the bar keeps its place.
    edge.at = 800.0;
    edge.grow = 1.0;
    edge.place(screen);
    assert_eq!(edge.geo.top, 900.0 - card);
    assert_eq!(edge.geo.slab[1], 0.0);
    edge.grow = 0.0;
    edge.place(screen);
    // Both kept above the screen's foot, the bar sits that much lower in the window.
    assert_eq!(edge.geo.slab[1], card - bar);
    // Folded back and settled, the window is the bar and its hover card again.
    edge.open = false;
    edge.place(screen);
    assert_eq!(edge.geo.size, (STRIP_WINDOW, reach));
}

#[test]
fn the_card_fits_a_screen_narrower_than_the_wide_sheet() {
    let wide = crate::view::panels::usage::WIDE;
    assert_eq!(super::fit_card(wide, None), wide);
    assert_eq!(super::fit_card(wide, Some(2000.0)), wide);
    assert!(super::fit_card(wide, Some(800.0)) + super::LEFT <= 800.0);

    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut e = edge(&app, 100.0);
    e.limits = rings(&board());
    e.limits[0].display_label = "A long model name ".repeat(12);
    let k = crate::theme::kit(false);
    let (full, natural) = measure_preview(&e, &k, None);
    assert_eq!(full, super::CARD);
    for screen in [320.0, 390.0, 480.0] {
        let (preview, fitted) = measure_preview(&e, &k, Some(screen));
        assert!(WIDTH < preview && preview < fit_card(CARD, Some(screen)));
        assert!(fitted[0] < natural[0]);
        assert_eq!(fitted[1..], natural[1..]);
    }
}

#[test]
fn wrapped_limits_and_resets_add_to_the_scroll_range_only_while_narrow() {
    let k = crate::theme::kit(false);
    let mut rows = rings(&board());
    rows.truncate(4);
    rows[0].display_label = "Claude / GPT\u{2003}7 Tage".to_owned();
    rows[1].reset = "Wird in 3 Std. 24 Min. zurückgesetzt".to_owned();
    let layout = |rows: &[Ring]| opened(rows, 150.0, false, 320.0, 1.0, 0.0, 240.0);
    let before = layout(&rows);
    fit_preview_rows(&mut rows, &k, [80.0, 130.0, 40.0]);
    assert!(rows[0].row_height > ROW && rows[1].row_height > ROW);
    assert_eq!(rows[2].row_height, ROW);
    let extra = rows[0].row_height + rows[1].row_height - 2.0 * ROW;
    let after = layout(&rows);
    assert_eq!(after.overflow - before.overflow, extra);
    assert_eq!(after.listed[1].y - before.listed[1].y, extra);
    fit_preview_rows(&mut rows, &k, [165.0, 256.0, 40.0]);
    assert!(rows.iter().all(|r| r.row_height == ROW));
    assert_eq!(layout(&rows).overflow, before.overflow);
}

#[test]
fn the_card_is_as_wide_as_the_main_windows_usage_sheet() {
    let screen = |height: f32| Some(900.0 - height);
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut edge = edge(&app, 200.0);
    edge.set_rings(
        rings(&json!({"groups":[{"id":"claude","rows":[{"left":73}]}]})),
        screen,
    );
    edge.body = 300.0;
    (edge.open, edge.grow) = (true, 1.0);
    for (wide, card) in [(false, CARD), (true, crate::view::panels::usage::WIDE)] {
        edge.view.usage.wide = wide;
        edge.place(screen);
        assert_eq!(edge.geo.slab[2], card, "wide {wide}");
        assert_eq!(edge.geo.size.0, LEFT + card);
    }
}

#[test]
fn the_collapsed_bar_s_wheel_goes_round_the_online_computers() {
    let mut s = State::default();
    s.panel_cache.insert(
        "/computers".into(),
        serde_json::json!({"computers": [
            {"id": "here", "name": "This", "online": true},
            {"id": "mac-1", "name": "Studio", "online": true},
            {"id": "mac-2", "name": "Away", "online": false},
            {"id": "mac-3", "name": "Laptop", "online": true},
        ]}),
    );
    assert_eq!(s.edge_limits(), crate::model::USAGE_LIMITS);
    s.turn_edge_computer(1);
    assert_eq!(s.edge_limits(), "/usage/limits?computer=mac-1");
    s.turn_edge_computer(1);
    assert_eq!(s.usage_edge_computer.as_deref(), Some("mac-3"));
    s.turn_edge_computer(1);
    assert_eq!(s.usage_edge_computer, None);
    s.turn_edge_computer(-1);
    assert_eq!(s.usage_edge_computer.as_deref(), Some("mac-3"));
    assert!(s.actions.iter().any(|action| matches!(action,
            crate::model::Action::ReadPanel(path) if path == "/usage/limits?computer=mac-3")));
}

#[test]
fn the_wheel_passes_over_a_computer_with_no_limits() {
    let mut s = State::default();
    s.panel_cache.insert(
        "/computers".into(),
        serde_json::json!({"computers": [
            {"id": "here", "name": "This", "online": true},
            {"id": "mac-1", "name": "Keys", "online": true},
            {"id": "mac-3", "name": "Laptop", "online": true},
        ]}),
    );
    s.turn_edge_computer(1);
    assert_eq!(s.usage_edge_computer.as_deref(), Some("mac-1"));
    s.panel_cache.insert(
        "/usage/limits?computer=mac-1".into(),
        serde_json::json!({"bars": [], "groups": []}),
    );
    // Sent back to the primary's, the next notch goes on to the one after.
    s.usage_edge_computer = None;
    s.actions.clear();
    s.turn_edge_computer(1);
    assert_eq!(s.usage_edge_computer.as_deref(), Some("mac-3"));
    // Passed over, but read again so it can come back.
    assert!(s.actions.iter().any(|action| matches!(action,
            crate::model::Action::ReadPanel(path) if path == "/usage/limits?computer=mac-1")));
    s.turn_edge_computer(-1);
    assert_eq!(s.usage_edge_computer, None);
}

#[test]
fn a_short_preview_scrolls_to_the_last_limit_without_switching_computers() {
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut edge = edge(&app, 250.0);
    let screen = |h| Some(460.0 - h);
    edge.computer = Some("Studio".into());
    edge.set_rings(quota_rows(&board(), &[], true), screen);
    let size = edge.geo.size;
    let mut rt = rune::Runtime::new(edge, view, size, rune::Env::new(false, 1.0));
    let show = |rt: &mut rune::Runtime<Edge>, reveal| {
        rt.update(|e, tx| {
            e.reveal = reveal;
            e.place(screen);
            tx.instant();
        });
        rt.frame(0.0);
        rt.frame(0.0);
    };
    show(&mut rt, 1.0);
    let last = |rt: &rune::Runtime<Edge>| {
        let (r, _) = rt.presented("usage-edge-windows-antigravity").unwrap();
        r[1] + r[3]
    };
    let [_, y, _, h] = rt.state.geo.slab;
    assert!(rt.state.geo.top + y + h <= 460.);
    let bottom = y + h - FILLET - rt.state.opened().gap;
    let before = last(&rt);
    assert!(before > bottom);
    let wheel = |rt: &mut rune::Runtime<Edge>, dy| {
        rt.update(|e, tx| e.wheel(dy, tx));
        rt.frame(0.);
        rt.frame(0.);
    };
    wheel(&mut rt, -20.);
    assert_eq!(last(&rt), before - 20.);
    wheel(&mut rt, -2000.);
    wheel(&mut rt, -10.);
    assert_eq!(last(&rt), bottom);
    assert_eq!(rt.state.turned, 0.);
    assert_eq!(rt.state.scrolled.get(), [0., 0.]);
    assert!(rt.presented("usage-edge-page").is_none());
    assert_eq!(rt.state.geo.size, size);
    wheel(&mut rt, 2000.);
    assert_eq!(last(&rt), before);
    wheel(&mut rt, -2000.);
    show(&mut rt, 0.0);
    show(&mut rt, 1.0);
    assert_eq!(last(&rt), before);
    assert_eq!(rt.state.preview_scroll.get()[0], 0.);

    // A refresh can remove a whole CLI while the pointer is still over the tables.
    wheel(&mut rt, -2000.);
    let fewer = quota_rows(&board(), &["antigravity".into(), "claude".into()], true);
    rt.update(|e, tx| e.refresh(fewer, screen, tx));
    rt.frame(0.);
    rt.frame(0.);
    assert!(rt.presented("usage-edge-tables").is_none());
    assert_eq!(rt.state.preview_scroll.get(), [0., 0.]);
    wheel(&mut rt, -10.);
    assert_eq!(rt.state.turned, 0.);
}

#[test]
fn a_wheel_turn_scrolls_the_open_card_within_its_page() {
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut edge = edge(&app, 100.0);
    crate::fixtures::usage(&mut edge.view);
    // Exercise a full wheel step even when the summary fits without scrolling.
    edge.view.usage.report["per_bot"] = Value::Array(
        (0..16)
            .map(|i| json!({"bot_id":format!("bot-{i}"),"runs":1,"tokens":900}))
            .collect(),
    );
    edge.open = true;
    edge.grow = 1.0;
    let mut rt = rune::Runtime::new(edge, view, (LEFT + CARD, 900.0), rune::Env::new(false, 1.0));
    for _ in 0..4 {
        rt.frame(0.0);
    }
    rt.settle_all();
    rt.frame(0.0);
    let top = |rt: &rune::Runtime<Edge>| rt.presented("usage-edge-page").unwrap().0[1];
    let card = rt.presented("usage-edge-card").unwrap().0;
    let start = top(&rt);
    assert!(
        rt.presented("usage-edge-page").unwrap().0[3] > card[3],
        "the page overflows"
    );
    rt.update(|edge, tx| edge.wheel(-200.0, tx));
    rt.frame(0.0);
    assert_eq!(top(&rt), start - 200.0);
    // Past the end, it stops at the page's foot; back up, at its head.
    rt.update(|edge, tx| edge.wheel(-5000.0, tx));
    rt.frame(0.0);
    let page = rt.presented("usage-edge-page").unwrap().0;
    assert!((page[1] + page[3] - (card[1] + card[3])).abs() < 0.5);
    rt.update(|edge, tx| edge.wheel(5000.0, tx));
    rt.frame(0.0);
    assert_eq!(top(&rt), start);
}

#[test]
fn the_windows_region_follows_the_slab_outline() {
    let geo = Geo {
        top: 0.0,
        size: (LEFT + WIDTH, 200.0),
        slab: [LEFT, 0.0, WIDTH, 200.0],
    };
    let points = polygon(geo);
    assert_eq!(points[0], [LEFT + WIDTH, 0.0]);
    assert!(points.iter().all(|&[x, y]| {
        (LEFT - 0.01..=LEFT + WIDTH + 0.01).contains(&x) && (-0.01..=200.01).contains(&y)
    }));
    // The rounded front reaches the slab's left edge, and each of the four curves is cut
    // into eight lines after the five straight ones.
    assert!(points.iter().any(|&[x, _]| (x - LEFT).abs() < 0.01));
    assert_eq!(points.len(), 1 + 5 + 4 * 8);
}

#[test]
fn a_press_off_the_open_card_folds_it() {
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut edge = edge(&app, 200.0);
    edge.set_open(true);
    edge.hover = true;
    edge.outside(true);
    assert!(edge.open, "a press on the card keeps it");
    edge.hover = false;
    edge.outside(false);
    assert!(edge.open, "the pointer only leaving keeps it");
    edge.outside(true);
    assert!(!edge.open);
}

#[test]
fn a_click_opens_the_card_but_a_double_click_does_not() {
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut edge = edge(&app, 200.0);
    let ago = |d: Duration| Instant::now().checked_sub(d).unwrap();
    // A lone click: once the double-click time is out, the card starts to grow.
    edge.press();
    assert!(edge.pending.is_some() && !edge.open);
    edge.pending = Some(ago(SINGLE));
    assert!(edge.advance());
    assert!(edge.open && edge.pending.is_none());
    edge.from = Some((0.0, ago(GROW)));
    edge.advance();
    assert_eq!((edge.grow, edge.from), (1.0, None));
    // A click on the card does nothing; the key folds it.
    edge.press();
    assert!(edge.pending.is_none());
    edge.set_open(false);
    edge.from = Some((1.0, ago(GROW / 2)));
    edge.advance();
    assert!(edge.grow > 0.0 && edge.grow < 1.0);
    edge.from = Some((1.0, ago(GROW)));
    edge.advance();
    assert_eq!(edge.grow, 0.0);
    // A double-click, its second click told before or after the double: no card.
    for double_first in [false, true] {
        edge.doubled = None;
        edge.press();
        if double_first {
            edge.double();
            edge.press();
        } else {
            edge.press();
            edge.double();
        }
        assert!(edge.pending.is_none() && !edge.open, "{double_first}");
    }
}

#[test]
fn the_card_takes_the_main_windows_look() {
    let main = State {
        glass_mode: "clay".into(),
        theme_mode: "dark".into(),
        ..Default::default()
    };
    let mut view = State::default();
    Look::of(&main).apply(&mut view);
    let k = crate::theme::with_system(&view, false);
    assert!(crate::theme::is_clay(&k));
    assert_eq!(view.theme_mode, "dark");
}

#[test]
fn the_docked_bar_follows_the_systems_transparency_setting() {
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let size = (LEFT + CARD, 900.0);
    let mut rt = rune::Runtime::new(edge(&app, 100.0), view, size, rune::Env::new(false, 1.0));
    for on in [true, false] {
        rt.set_system_reduced_transparency(on);
        rt.frame(0.0);
        assert_eq!(crate::theme::system_opaque(&rt.state.view), on);
    }
}

#[test]
fn the_bar_stays_below_the_menu_bar() {
    assert_eq!(fit_with_limit(-50.0, Some(600.0)), TOP);
    assert_eq!(fit_with_limit(300.0, Some(600.0)), 300.0);
}

#[test]
fn windows_bar_stops_at_the_work_area_with_a_top_or_bottom_taskbar() {
    let bar_height = 108.0;
    for (top, bottom, scale) in [(60, 1200, 1.5), (0, 1140, 1.5), (60, 1200, 100.0 / 96.0)] {
        let limit = windows_bottom_margin(top, bottom, scale, bar_height);
        let at = fit_with_limit(1200.0, Some(limit));
        let bottom_px = top
            + (f64::from(at) * scale).round() as i32
            + (f64::from(bar_height) * scale).round() as i32;
        assert_eq!(
            bottom_px, bottom,
            "work area {top}..{bottom}, scale {scale}"
        );
    }
}

#[test]
fn a_fable_ring_keeps_a_bottom_aligned_bar_in_the_windows_work_area() {
    let limit = |height| Some(windows_bottom_margin(60, 1200, 1.5, height));
    let mut board = json!({"groups":[{"id":"claude","rows":[{"left":73}]}]});
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut edge = edge(&app, 800.0);
    let initial_height = height(&edge.rings);
    edge.set_rings(rings(&board), limit);
    assert_eq!(height(&edge.rings), initial_height);
    let at = edge.at;
    // Within the physical pixel the height rounds to at this scale.
    let foot = |edge: &Edge| edge.at + height(&edge.rings);
    assert!((foot(&edge) - 760.0).abs() < 1.0 / 1.5, "{}", foot(&edge));

    let groups = board["groups"].as_array_mut().unwrap();
    groups.push(json!({"id":"claude:Fable","rows":[{"left":42}]}));
    edge.set_rings(rings(&board), limit);
    assert_eq!(edge.rings.len(), 1);
    assert_eq!(edge.rings[0].left, 42);
    assert_eq!(edge.limits.len(), 2);
    assert!(edge.at < at);
    assert!((foot(&edge) - 760.0).abs() < 1.0 / 1.5, "{}", foot(&edge));
}

#[test]
fn a_short_display_reduces_the_gaps_between_providers_before_clipping_rows() {
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut e = edge(&app, 140.0);
    e.computer = Some("Studio".into());
    let screen = |h| Some(480.0 - h);
    let mut shown = rings(&board());
    shown.remove(2);
    shown.truncate(5);
    e.set_rings(shown, screen);
    let size = e.geo.size;
    e.rested = height(&e.rings) - 1.0;
    e.reveal = 1.0;
    e.place(screen);
    let card = e.opened();
    assert!(card.gap < CARD_PAD);
    assert_eq!(card.listed.len(), 3);
    assert_eq!(card.listed[2].rings, 4..5);
    assert_eq!(e.geo.size, size);
    assert!(e.geo.top + size.1 <= 480.0);
    assert_eq!(
        card.listed[2].y + HEAD + HEAD_GAP + windows_height(&e.limits[4..5]) + card.gap + FILLET,
        card.height
    );
}

#[test]
fn a_short_screen_compacts_the_strip_without_dropping_preview_limits() {
    let rows: Vec<Value> = (0..8)
        .map(|at| json!({"label": format!("窗口 {at}"), "left": 50}))
        .collect();
    let board = json!({"groups": rows.into_iter().enumerate().map(|(i,r)| json!({"id":format!("cli-{i}"),"rows":[r]})).collect::<Vec<_>>()});
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let foot = |edge: &Edge| edge.at + height(&edge.rings);

    // With names, the eight need more than a 768pt work area has under the margin.
    let mut edge = edge(&app, 100.0);
    assert!(height(&rings(&board)) > 768.0 - TOP);
    edge.set_rings(rings(&board), |height| {
        Some(windows_bottom_margin(0, 768, 1.0, height))
    });
    assert_eq!(edge.rings.len(), 8);
    assert!(edge.rings.iter().all(|ring| ring.name.is_none()));
    assert!(
        edge.rings[0].tip.contains("窗口 0"),
        "{}",
        edge.rings[0].tip
    );
    assert!(edge.at >= TOP && foot(&edge) <= 768.0, "{}", foot(&edge));

    // Shorter still, the bar keeps as many as fit and stays on the screen.
    edge.set_rings(rings(&board), |height| {
        Some(windows_bottom_margin(0, 400, 1.0, height))
    });
    assert_eq!(edge.rings.len(), 4);
    assert_eq!(edge.limits.len(), 8);
    assert_eq!(edge.opened().listed.len(), 8);
    assert!(edge.opened().overflow > 0.0);
    assert!(edge.at >= TOP && foot(&edge) <= 400.0, "{}", foot(&edge));

    // With room, the names are back.
    edge.set_rings(rings(&board), |_| None);
    assert!(edge.rings.len() == 8 && edge.rings.iter().all(|ring| ring.name.is_some()));
}

#[test]
fn the_last_rings_name_sits_clear_of_the_bars_rounded_end() {
    let app = App::new(crate::app_spec::workbench(|_, _, _| false));
    let mut edge = edge(&app, 100.0);
    edge.set_rings(rings(&board()), |_| None);
    let bar = height(&edge.rings);
    let mut rt = rune::Runtime::new(edge, view, (STRIP_WINDOW, bar), rune::Env::new(false, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    // The bar's words, not the folded card's.
    let words: Vec<[f32; 4]> = rt
        .elements()
        .iter()
        .filter(|el| el.text.is_some() && el.path.contains("/usage-edge/usage-edge-preview/"))
        .map(|el| el.rect)
        .collect();
    assert_eq!(
        words.len(),
        6,
        "a share and a name under each of three CLI rings"
    );
    let foot = words.iter().map(|r| r[1] + r[3]).fold(0.0, f32::max);
    // At least FOOT above where the slab ends: with a line counted short, every ring pushed
    // the last name further into the rounded end, which cut it off.
    assert!(
        foot <= bar - FILLET - FOOT + 0.5 && foot >= bar - FILLET - FOOT - 8.0,
        "foot={foot}, limit={}",
        bar - FILLET - FOOT
    );
    assert!(
        words
            .iter()
            .all(|r| r[0] >= STRIP_WINDOW - WIDTH && r[0] + r[2] <= STRIP_WINDOW)
    );
}

#[test]
fn press_watch_shares_outside_clicks_between_overlays() {
    let mut usage = PressWatch::default();
    let mut island = PressWatch::default();
    // First look only baselines the counter so the opening click itself is ignored.
    assert!(!usage.check_with((10, true)));
    assert!(!island.check_with((10, true)));
    assert!(!usage.check_with((10, false)));
    assert!(!island.check_with((10, false)));
    // A quick outside click between ticks bumps the counter while `down` is already false;
    // both overlays independently observe it.
    assert!(usage.check_with((11, false)));
    assert!(island.check_with((11, false)));
    // No repeat on the next poll until another click happens.
    assert!(!usage.check_with((11, false)));
    assert!(!island.check_with((11, false)));
    // After reset, the next look baselines again.
    island.reset();
    assert!(!island.check_with((12, false)));
    assert!(usage.check_with((12, false)));
}

fn is_test_source_path(rel: &std::path::Path) -> bool {
    let file_is_test = rel
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == "tests.rs" || name.ends_with("_tests.rs"));
    let dir_is_test = rel
        .parent()
        .is_some_and(|parent| parent.components().any(|c| c.as_os_str() == "tests"));
    file_is_test || dir_is_test
}

#[test]
fn windows_builds_ban_get_window_subclass_and_embed_common_controls_v6_manifest() {
    fn collect_rs(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read src dir") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                collect_rs(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }

    let forbidden = concat!("GetWindow", "Subclass");
    // Verify the source scanner does not drop production code after string literals containing
    // comment tokens or after early `#[cfg(test)]` helper items.
    let sample = format!(
        "#[cfg(test)]\npub(crate) static LOCK: () = ();\n\
             fn keep() {{ let _ = \"/*\"; let _ = r#\"//\"#; {forbidden}(); }}\n\
             #[cfg(test)]\nmod tests {{ fn ignored() {{ let _ = \"{forbidden}\"; }} }}\n"
    );
    let sample_scanned = strip_cfg_test_items(&strip_rust_comments(&sample));
    assert!(
        sample_scanned.contains(forbidden),
        "scanner must retain production code after early #[cfg(test)] items and string literals"
    );
    assert!(
        !sample_scanned.contains("ignored"),
        "scanner must strip #[cfg(test)] mod tests blocks"
    );
    assert!(!is_test_source_path(std::path::Path::new("desktop.rs")));
    assert!(!is_test_source_path(std::path::Path::new(
        "desktop/edge.rs"
    )));
    assert!(is_test_source_path(std::path::Path::new(
        "presentation/tests.rs"
    )));
    assert!(is_test_source_path(std::path::Path::new("scale_tests.rs")));
    assert!(is_test_source_path(std::path::Path::new("tests/helper.rs")));

    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let src_dir = manifest_dir.join("src");
    let mut files = Vec::new();
    collect_rs(&src_dir, &mut files);
    assert!(
        files.len() >= 50,
        "expected to scan full client-rune/src tree, found only {} files",
        files.len()
    );

    let mut scanned = 0usize;
    let mut scanned_desktop = false;
    let mut scanned_edge = false;
    for path in &files {
        let rel = path.strip_prefix(&src_dir).expect("source path under src");
        if is_test_source_path(rel) {
            continue;
        }
        scanned += 1;
        let raw = std::fs::read_to_string(path).expect("read rust source");
        let stripped = strip_cfg_test_items(&strip_rust_comments(&raw));
        if rel == std::path::Path::new("desktop.rs") {
            scanned_desktop = true;
            assert!(
                stripped.len() > raw.len() / 2,
                "desktop.rs must not be truncated at its early #[cfg(test)] static"
            );
        } else if rel == std::path::Path::new("desktop").join("edge.rs") {
            scanned_edge = true;
        }
        assert!(
            !stripped.contains(forbidden),
            "Windows comctl32 v5.82 crash hazard: {} references {forbidden}",
            rel.display()
        );
    }
    assert!(
        scanned > 0,
        "expected to scan production Rust sources, scanned 0 files"
    );
    assert!(scanned_desktop, "expected to scan desktop.rs");
    assert!(scanned_edge, "expected to scan desktop/edge.rs");

    let build_rs = include_str!("../../../build.rs");
    assert!(build_rs.contains("windows_resources::embed("));
    assert!(build_rs.contains(r#"&["GenmubotRune", "GenmubotSetup"]"#));
    let resources = include_str!("../../../../shared/windows_resources.rs");
    for required in [
        r#"1 24 "genmubot.manifest""#,
        "Microsoft.Windows.Common-Controls",
        r#"version="6.0.0.0""#,
        r#"level="asInvoker""#,
        "cargo:rustc-link-arg-bin={bin}=",
    ] {
        assert!(resources.contains(required), "missing {required}");
    }
}

mod geometry_properties {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn edge_quota_bar_fits_windows_work_area_and_never_overflows_screen_height(
            top in 0i32..=120,
            work_h in 240i32..=2160,
            scale_pct in 100u32..=300,
            saved_at in -100.0f32..=2500.0,
            ring_count in 1usize..=12,
        ) {
            let bottom = top + work_h;
            let scale = f64::from(scale_pct) / 100.0;
            let all_rings: Vec<Ring> = (0..ring_count)
                .map(|idx| Ring {
                    key: format!("claude#窗口 {idx}"),
                    provider: format!("cli-{idx}"),
                    display_label: format!("窗口 {idx}"),
                    title: "Claude".into(),
                    reset: String::new(),
                    mark: "claude".into(),
                    name: Some(format!("窗口 {idx}")),
                    color: "#D97757".into(),
                    row_height: ROW,
                    left: 50,
                    tip: format!("Claude 窗口 {idx}：剩 50%"),
                })
                .collect();

            // Bar height is strictly monotonic in ring count and reserves FILLET + FOOT below
            // the last ring's name so the rounded bar end never clips it.
            let full_h = height(&all_rings);
            let expected_content =
                PAD + ring_count as f32 * (RING + DROP + LINE) + (ring_count - 1) as f32 * GAP + ring_count as f32 * LINE;
            prop_assert!(
                ((full_h - FILLET * 2.0 - FOOT) - expected_content).abs() < 1e-3,
                "full_h={full_h}, expected_content={expected_content}"
            );
            if ring_count > 1 {
                prop_assert!(full_h > height(&all_rings[..ring_count - 1]));
            }

            let room = windows_bottom_margin(top, bottom, scale, 0.0) - TOP;
            let shown = fitted(&all_rings, room);
            let bar_h = height(&shown);
            let limit = windows_bottom_margin(top, bottom, scale, bar_h);
            let at = fit_with_limit(saved_at, Some(limit));

            prop_assert!(!shown.is_empty() && shown.len() <= ring_count);
            prop_assert!(at >= TOP);

            let bare_one = height(&[Ring { name: None, ..all_rings[0].clone() }]);
            if room >= bare_one {
                prop_assert!(
                    bar_h <= room,
                    "visible rings overflow screen room: bar_h={bar_h} > room={room} (shown={})",
                    shown.len()
                );
                if full_h <= room {
                    prop_assert_eq!(shown.len(), ring_count);
                    prop_assert!(shown.iter().all(|r| r.name.is_some()));
                } else {
                    // Names are dropped before any ring is omitted.
                    prop_assert!(shown.iter().all(|r| r.name.is_none()));
                }
                // When the work area can hold TOP + bar_h in physical pixels, the placed bar
                // stays inside the Windows work area (margin above taskbar >= 0).
                let top_px = (f64::from(TOP) * scale).round() as i32;
                let bar_px = (f64::from(bar_h) * scale).round() as i32;
                if top + top_px + bar_px <= bottom {
                    let at_px = (f64::from(at) * scale).round() as i32;
                    prop_assert!(
                        top + at_px + bar_px <= bottom,
                        "bar overflowed Windows work area: top={top} at_px={at_px} bar_px={bar_px} bottom={bottom} scale={scale} limit={limit}"
                    );
                }
            }
        }
    }
}
