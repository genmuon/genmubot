use super::*;
use crate::fixtures;
use crate::mail_operations::Filter;
use rune::{Env, Key, KeyEvent, Runtime};

const MAIL: &str = "fixture-mail";
const GH: &str = "fixture-github";
const INBOX: &str = "island-bookmark-fixture-mail";
const PULLS: &str = "island-bookmark-fixture-github";

fn bench() -> State {
    let mut s = State {
        fixture: true,
        ..State::default()
    };
    fixtures::shelf(&mut s);
    s
}

fn screen(setup: fn(&mut State), w: f32, h: f32) -> Runtime<State> {
    let mut s = State {
        fixture: true,
        ..State::default()
    };
    setup(&mut s);
    let mut rt = Runtime::new(s, crate::view::view, (w, h), Env::new(false, 1.0));
    rt.on_key = Some(crate::view::window_key);
    rt.frame(0.);
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<State>) {
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
    rt.presented(key)
        .unwrap_or_else(|| panic!("missing {key}"))
        .0
}

/// Whether a screen reader hears that what this bookmark opens is open.
fn expanded(rt: &Runtime<State>, key: &str) -> Option<bool> {
    let all = rt.elements();
    let bookmark = all.iter().find(|e| e.key.as_deref() == Some(key));
    bookmark.and_then(|e| e.expanded)
}

/// The element that has the keyboard, while it shows a focus ring.
fn focused(rt: &Runtime<State>) -> Option<String> {
    let mut all = rt.elements().into_iter();
    all.find(|e| e.focused && e.focus_visible)?.key
}

fn press_key(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Default::default(),
    });
    settle(rt);
}

/// Moves the keyboard to this control and presses it.
fn press_focused(rt: &mut Runtime<State>, key: &str) {
    let control = key.to_owned();
    rt.update(move |_, tx| tx.focus(control, true));
    settle(rt);
    assert_eq!(focused(rt).as_deref(), Some(key));
    press_key(rt, Key::Text(" ".into()));
}

fn click(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.);
}

fn hold(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.touch(1, rune::TouchPhase::Started, x, y, 1.);
    rt.frame(0.);
    rt.frame(0.6);
    rt.frame(0.);
    rt.touch(1, rune::TouchPhase::Ended, x, y, 1.6);
    settle(rt);
}

fn travel(rt: &mut Runtime<State>, x: f32, y: f32) {
    rt.pointer_move(x, y);
    rt.frame(0.);
    advance(rt, 15);
    settle(rt);
}

fn advance(rt: &mut Runtime<State>, frames: usize) {
    for _ in 0..frames {
        rt.frame(1. / 60.);
    }
}

fn rest_on(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    travel(rt, x, y);
    advance(rt, 45);
    settle(rt);
}

fn stack_mail(s: &mut State, filters: &[Filter]) {
    let folder = s.mail.boxes[MAIL].folder.clone();
    for filter in filters {
        links::add(
            s,
            Destination::Mail {
                pane: MAIL.into(),
                folder: folder.clone(),
                filter: *filter,
            },
        );
    }
    toggle_stack(s, MAIL);
}

#[test]
fn collaboration_preview_opens_visible_rooms_in_list_order_and_keeps_bots_separate() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.update(|s, _| {
        s.bots.splice(0..0, [
            serde_json::json!({"id":"chat","name":"Chat","members":["fixture-bot-notes","fixture-bot-design"]}),
            serde_json::json!({"id":"hidden","name":"Hidden","members":["a","b"],"hidden":true}),
            serde_json::json!({"id":"deleted","name":"Deleted","members":["a","b"],"deleted":true}),
            serde_json::json!({"id":"plan","name":"Plan","members":["fixture-bot-notes","fixture-bot-design"],
                "room_mode":"commander","pinned":true,"coordination":{
                    "plan_id":"p1","phase":"running","title":"Draft","commander":"fixture-bot-notes",
                    "tasks":[{"bot_id":"fixture-bot-design","title":"Draft","status":"running"}]
                }}),
        ]);
    });
    settle(&mut rt);
    let rows = cached_rows(&rt.state, COLLAB, 3);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].title, "Plan");
    assert!(rows[0].detail.contains("Draft"));
    assert_eq!(rows[1].title, "Chat");
    assert!(
        cached_rows(&rt.state, BOT, 3)
            .iter()
            .all(|r| !matches!(r.title.as_str(), "Chat" | "Plan"))
    );
    let (x, y) = rt.find(&key(COLLAB)).unwrap();
    travel(&mut rt, x, y);
    advance(&mut rt, 75);
    settle(&mut rt);
    assert_eq!(current(&rt.state), Some(COLLAB));
    let row = format!("glance-row-{COLLAB}-0");
    let (x, y) = rt.find(&row).unwrap();
    travel(&mut rt, x, y);
    click(&mut rt, &row);
    settle(&mut rt);
    assert!(!shown(&rt.state));
    assert_eq!(rt.state.selected.as_deref(), Some("plan"));
    assert!(rt.find("coord-work").is_some() && rt.find("chat-scroll").is_none());
    rt.update(|s, _| {
        s.bots[0]["hidden"] = true.into();
        rows[1].visit(s, COLLAB);
    });
    assert_eq!(rt.state.selected.as_deref(), Some("plan"));
}

#[test]
fn phone_widget_preview_reaches_a_discussion_without_other_widgets() {
    let mut rt = screen(fixtures::chat, 390., 844.);
    rt.update(|s, _| {
        s.bots.push(serde_json::json!({"id":"chat","name":"Chat",
            "members":["fixture-main", "fixture-work"]}));
        phone(s);
    });
    settle(&mut rt);
    assert_eq!(current(&rt.state), Some(COLLAB));
    click(&mut rt, &format!("glance-row-{COLLAB}-0"));
    settle(&mut rt);
    assert!(!shown(&rt.state));
    assert_eq!(rt.state.selected.as_deref(), Some("chat"));
    assert!(rt.find("chat-scroll").is_some());
}

#[test]
fn a_stationary_pointer_opens_below_the_caption_without_covering_the_bot_list() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    let base = rect(&rt, "composer");
    let bots = rect(&rt, "island-pane-bots");
    let [rail, _, width, _] = rect(&rt, "island-shelf");
    let (x, y) = rt.find(INBOX).unwrap();
    rt.pointer_move(x, y);
    rt.frame(0.);
    let caption = format!("{INBOX}/face/caption/title");
    advance(&mut rt, 6);
    assert!(rt.find(&caption).is_none());
    advance(&mut rt, 12);
    let (tx, ty) = rt.find(&caption).expect("caption");
    advance(&mut rt, 22);
    assert!(!shown(&rt.state), "wait for preview dwell after the title");
    advance(&mut rt, 10);
    settle(&mut rt);
    assert_eq!(current(&rt.state), Some(MAIL));
    let [left, top, w, h] = rect(&rt, "glance-card-fixture-mail");
    assert!(left >= bots[0] + bots[2] - 0.5);
    let (px, py) = rt.find("glance-row-fixture-mail-0").unwrap();
    assert!(px > rail + width && py > ty);
    assert!(left + w <= 1180.5 && top + h <= 780.5);
    travel(&mut rt, tx, ty);
    travel(&mut rt, px, py);
    assert_eq!(current(&rt.state), Some(MAIL));
    assert_eq!(bots, rect(&rt, "island-pane-bots"));
    assert_eq!(base, rect(&rt, "composer"));
    travel(&mut rt, 940., 420.);
    assert!(!shown(&rt.state));
    assert_eq!(base, rect(&rt, "composer"));
    click(&mut rt, INBOX);
    assert!(is_shown(&rt.state, MAIL));
}

#[test]
fn hovering_the_bottom_space_shortcut_keeps_the_title_at_the_pointer() {
    for scale in [100., 125.] {
        let mut rt = screen(fixtures::shelf, 1280., 500.);
        rt.update(|s, _| {
            s.owner_bar.push(SPACE.into());
            s.ui_size = scale;
        });
        settle(&mut rt);
        let (x, y) = rt.find("space-entry").unwrap();
        travel(&mut rt, x, y);
        advance(&mut rt, 75);
        settle(&mut rt);
        let [left, top, _, h] = rect(&rt, "glance-open-space");
        assert!(
            left > x && top <= y && top + h >= y,
            "at {scale}%: {x} {y} vs {left} {top} {h}"
        );
        let [_, py, _, ph] = rect(&rt, "widget-glance");
        assert!(py >= 0. && py + ph <= 500.5);
        travel(&mut rt, left + 8., y);
        assert_eq!(current(&rt.state), Some(SPACE));
        travel(&mut rt, 1070., 300.);
        advance(&mut rt, 20);
        assert!(!shown(&rt.state));
    }
}

#[test]
fn crossing_a_caption_does_not_skip_the_wait_or_leave_a_stale_preview() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    let (x, y) = rt.find(INBOX).unwrap();
    travel(&mut rt, x, y);
    let (tx, ty) = rt.find(&format!("{INBOX}/face/caption/title")).unwrap();
    travel(&mut rt, tx, ty);
    assert!(!shown(&rt.state));
    let (x, y) = rt.find(PULLS).unwrap();
    travel(&mut rt, x, y);
    advance(&mut rt, 22);
    assert!(!shown(&rt.state));
    advance(&mut rt, 12);
    settle(&mut rt);
    assert_eq!(current(&rt.state), Some(GH));
    let row = "glance-row-fixture-github-0";
    let (px, py) = rt.find(row).unwrap();
    travel(&mut rt, px, py);
    click(&mut rt, row);
    settle(&mut rt);
    assert!(!shown(&rt.state));
    assert!(rt.state.connector_widgets.pull.is_some());
}

#[test]
fn a_space_shortcut_keeps_the_preview_open_across_the_caption() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.update(|s, _| s.owner_bar.push(SPACE.into()));
    settle(&mut rt);
    let (x, y) = rt.find("space-entry").unwrap();
    travel(&mut rt, x, y);
    let (tx, ty) = rt.find("space-entry/face/caption/title").unwrap();
    travel(&mut rt, tx, ty);
    assert!(!shown(&rt.state));
    advance(&mut rt, 63);
    settle(&mut rt);
    assert_eq!(current(&rt.state), Some(SPACE));
    let (px, py) = rt.find(&format!("glance-row-{SPACE}-0")).unwrap();
    travel(&mut rt, px, py);
    assert_eq!(current(&rt.state), Some(SPACE));
    travel(&mut rt, 900., 400.);
    assert!(!shown(&rt.state));
}

#[test]
fn a_single_press_opens_the_full_widget_even_during_another_preview() {
    for (w, h) in [(1180., 780.), (390., 844.), (320., 568.)] {
        for preview in [None, Some(MAIL), Some("fixture-calendar")] {
            let mut rt = screen(fixtures::shelf, w, h);
            rt.update(|s, _| {
                if narrow(s) {
                    phone(s);
                }
                if let Some(id) = preview {
                    enter(s, id, true);
                }
            });
            settle(&mut rt);
            click(&mut rt, PULLS);
            settle(&mut rt);
            assert!(is_shown(&rt.state, GH), "{w}, preview: {preview:?}");
            assert!(!shown(&rt.state));
            assert!(rt.find("island-pane-fixture-github").is_some());
        }
    }
}

#[test]
fn the_preview_title_and_expand_button_open_the_same_widget() {
    for (w, h) in [(1180., 780.), (390., 844.)] {
        for action in ["open", "expand"] {
            let mut rt = screen(fixtures::shelf_glance, w, h);
            assert!(rt.find("glance-pin-fixture-mail").is_none());
            assert!(rt.find("glance-remember").is_none());
            click(&mut rt, &format!("glance-{action}-fixture-mail"));
            settle(&mut rt);
            assert!(is_shown(&rt.state, MAIL));
            assert!(!shown(&rt.state));
        }
    }
}

#[test]
fn bookmark_title_starts_one_read_before_preview_without_fetching_neighbors() {
    for (key, path, neighbor) in [
        (
            PULLS,
            "/project-updates/repositories",
            "/connector-widgets/notion?q=",
        ),
        (
            "island-bookmark-fixture-notion",
            "/connector-widgets/notion?q=",
            "/project-updates/repositories",
        ),
    ] {
        let mut rt = screen(fixtures::shelf, 1180., 780.);
        rt.update(|s, _| {
            s.panel_cache.remove(path);
            s.panel_cache.remove(neighbor);
            s.actions.clear();
        });
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.);
        let requests = |rt: &Runtime<State>, wanted: &str| {
            rt.state
                .actions
                .iter()
                .filter(|a| matches!(a, crate::model::Action::ReadPanel(p) if p == wanted))
                .count()
        };
        advance(&mut rt, 4);
        assert_eq!(requests(&rt, path), 0);
        advance(&mut rt, 14);
        assert!(!shown(&rt.state));
        assert_eq!(requests(&rt, path), 1, "{path}");
        advance(&mut rt, 65);
        assert!(shown(&rt.state));
        assert_eq!(requests(&rt, path), 1);
        assert_eq!(requests(&rt, neighbor), 0);
    }
}

#[test]
fn minimizing_after_hover_returns_to_the_resting_bookmark() {
    for target in [PULLS, "glance-open-fixture-github"] {
        let mut rt = screen(fixtures::shelf, 1180., 780.);
        let width = rect(&rt, PULLS)[2];
        let (x, y) = rt.find(PULLS).unwrap();
        travel(&mut rt, x, y);
        advance(&mut rt, 60);
        settle(&mut rt);
        assert!(hovering(&rt.state, GH));
        click(&mut rt, target);
        settle(&mut rt);
        click(&mut rt, "island-minimize-fixture-github");
        travel(&mut rt, 900., 500.);
        assert!(!shown(&rt.state), "{target}");
        assert!(rt.find("widget-glance").is_none());
        assert_eq!(rect(&rt, PULLS)[2], width);
    }
}

#[test]
fn notion_preview_shows_progress_only_while_reading_and_keeps_the_header_action() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    let path = "/connector-widgets/notion?q=";
    rt.update(|s, _| {
        s.panel_cache.remove(path);
        enter(s, "fixture-notion", true);
    });
    settle(&mut rt);
    assert!(rt.find("glance-more-fixture-notion").is_none());
    assert!(rt.find("glance-loading").is_some());
    assert!(rt.find("glance-expand-fixture-notion").is_some());
    rt.update(|s, _| {
        connector_widget::answer(s, path.into(), Ok(serde_json::json!({"pages": []})))
    });
    settle(&mut rt);
    assert!(rt.find("glance-loading").is_none());
    assert!(rt.find("glance-more-fixture-notion").is_none());
    assert!(rt.find("glance-empty").is_some());
    rt.update(|s, _| connector_widget::manual_refresh(s, "notion"));
    settle(&mut rt);
    assert!(rt.find("glance-loading").is_some());
    rt.update(|s, _| {
        connector_widget::answer(s, format!("{path}&fresh=true"), Err("Unavailable".into()));
    });
    settle(&mut rt);
    assert!(rt.find("glance-loading").is_none());
    assert!(rt.find("glance-failed").is_some());
    assert!(rt.find("glance-more-fixture-notion").is_none());
    rt.update(|s, _| {
        connector_widget::manual_refresh(s, "notion");
        let pages =
            serde_json::json!({"pages": [{"title": "Plan", "url": "https://www.notion.so/plan"}]});
        connector_widget::answer(s, format!("{path}&fresh=true"), Ok(pages));
    });
    settle(&mut rt);
    assert!(rt.find("glance-loading").is_none());
    assert!(rt.find("glance-row-fixture-notion-0").is_some());
}

#[test]
fn minimizing_an_expanded_card_restores_only_its_own_preview() {
    for (w, h) in [(1180., 780.), (390., 844.)] {
        let mut rt = screen(fixtures::shelf_github, w, h);
        let bot = rt.state.selected.clone();
        rt.state.composer = TextEdit::new("unfinished reply");
        click(&mut rt, "glance-expand-fixture-github");
        settle(&mut rt);
        assert!(!shown(&rt.state));
        if narrow(&rt.state) {
            click(&mut rt, PULLS);
            settle(&mut rt);
        }
        click(&mut rt, "island-minimize-fixture-github");
        settle(&mut rt);
        assert_eq!(current(&rt.state), Some(GH));
        assert_eq!(bot, rt.state.selected);
        assert_eq!(rt.state.composer.text, "unfinished reply");
        assert!(rt.find("glance-row-fixture-github-0").is_some());
        click(&mut rt, "glance-open-fixture-github");
        settle(&mut rt);
        rt.update(|s, _| {
            s.island_dock.glance.change_view();
            minimize(s, GH);
        });
        assert!(!shown(&rt.state));
    }
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    click(&mut rt, PULLS);
    settle(&mut rt);
    click(&mut rt, "island-minimize-fixture-github");
    settle(&mut rt);
    assert!(!shown(&rt.state));
}

#[test]
fn only_a_held_preview_returns_when_its_widget_is_minimized() {
    for (held, inside) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut rt = screen(fixtures::shelf, 1180., 780.);
        if held {
            rt.update(|s, _| enter(s, GH, true));
            settle(&mut rt);
        } else {
            rest_on(&mut rt, PULLS);
        }
        assert_eq!(current(&rt.state), Some(GH));
        click(
            &mut rt,
            if inside {
                "glance-open-fixture-github"
            } else {
                PULLS
            },
        );
        assert!(expanding(&rt.state, GH), "it grows from the preview");
        settle(&mut rt);
        click(&mut rt, "island-minimize-fixture-github");
        settle(&mut rt);
        assert_eq!(shown(&rt.state), held, "held {held}, inside {inside}");
    }
}

#[test]
fn pressing_the_bookmark_of_an_open_widget_puts_it_away() {
    let mut rt = screen(fixtures::shelf_github, 1180., 780.);
    rt.set_full_keyboard_access(true);
    rt.update(|s, _| {
        s.owner_bar.extend([SPACE.to_owned(), USAGE.to_owned()]);
        // It keeps the rail where it is when the other widget goes.
        show(s, "fixture-calendar");
        enter(s, GH, true);
    });
    settle(&mut rt);
    // Its Minimize key would bring back the preview it was opened from.
    click(&mut rt, "glance-expand-fixture-github");
    settle(&mut rt);
    let (x, y) = rt.find(PULLS).unwrap();
    travel(&mut rt, x, y);
    // On the icon, not on the name that has opened beside it.
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.);
    assert!(!is_shown(&rt.state, GH) && !shown(&rt.state));
    rt.pointer_move(x + 1., y);
    advance(&mut rt, 60);
    assert!(!shown(&rt.state), "the pointer never left");
    travel(&mut rt, 1000., 500.);
    rest_on(&mut rt, PULLS);
    assert_eq!(current(&rt.state), Some(GH));

    for (key, id) in [(PULLS, GH), ("space-entry", SPACE), ("usage-entry", USAGE)] {
        for open in [true, false] {
            rt.update(|_, tx| tx.focus(key, true));
            rt.key(KeyEvent {
                key: Key::Enter,
                mods: Default::default(),
            });
            settle(&mut rt);
            assert_eq!(is_shown(&rt.state, id), open, "{key}");
            assert_eq!(expanded(&rt, key), Some(open), "{key}");
        }
    }

    // A mailbox at work stays, as its disabled Minimize key says.
    click(&mut rt, INBOX);
    settle(&mut rt);
    advance(&mut rt, 60);
    assert!(rt.state.mail.busy_for(MAIL));
    rt.update(|s, _| enter(s, GH, true));
    settle(&mut rt);
    click(&mut rt, INBOX);
    settle(&mut rt);
    assert!(is_shown(&rt.state, MAIL));
    assert_eq!(current(&rt.state), Some(GH));
    advance(&mut rt, 60);
    rt.update(|s, _| s.mail.actions.clear());
    click(&mut rt, INBOX);
    assert!(!is_shown(&rt.state, MAIL) && !shown(&rt.state));
}

#[test]
fn a_bookmark_previews_again_after_a_visit_to_its_neighbour() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.update(|s, _| {
        // It keeps the rail where it is when the other widget goes.
        show(s, "fixture-calendar");
        show(s, GH);
    });
    settle(&mut rt);
    rest_on(&mut rt, PULLS);
    click(&mut rt, PULLS);
    settle(&mut rt);
    assert!(!is_shown(&rt.state, GH));
    let (x, y) = rt.find("island-bookmark-fixture-notion").unwrap();
    rt.pointer_move(x, y);
    advance(&mut rt, 20);
    assert!(!shown(&rt.state), "it only passed the neighbour");
    rest_on(&mut rt, PULLS);
    assert_eq!(current(&rt.state), Some(GH));
}

#[test]
fn an_open_pane_dropped_on_the_rail_goes_away() {
    let carry = |rt: &mut Runtime<State>, id: &str, (x, y): (f32, f32)| {
        let [left, top, ..] = rect(rt, &format!("island-pane-{id}"));
        rt.pointer_down(left + 40., top + 18.);
        rt.pointer_move(left + 52., top + 18.);
        rt.frame(0.);
        rt.pointer_move(x, y);
        rt.frame(0.);
        let target = rt.presented("dock-drop-indicator").map(|(rect, _)| rect);
        rt.pointer_up(x, y);
        settle(rt);
        advance(rt, 60);
        assert!(
            !shown(&rt.state),
            "no preview of what lies under the pointer"
        );
        assert!(rt.state.selected_references().reply.is_none());
        target
    };
    for zoom in [100., 130.] {
        let mut rt = screen(fixtures::shelf, 1400., 900.);
        rt.update(|s, _| {
            s.ui_size = zoom;
            // It keeps the rail where it is when the other widget goes.
            show(s, "fixture-calendar");
            show(s, "fixture-notion");
        });
        settle(&mut rt);
        let rail = rect(&rt, "island-shelf");
        let at = rt.find(PULLS).unwrap();
        let target = carry(&mut rt, "fixture-notion", at).expect("the rail is the target");
        assert!(rail.iter().zip(target).all(|(a, b)| (a - b).abs() < 1.));
        assert!(!is_shown(&rt.state, "fixture-notion"));
        assert!(is_shown(&rt.state, "fixture-calendar"));
        assert_eq!(rect(&rt, "island-shelf"), rail);
    }
    // A mailbox at work stays.
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    click(&mut rt, INBOX);
    settle(&mut rt);
    let at = rt.find(PULLS).unwrap();
    assert!(rt.state.mail.busy_for(MAIL));
    assert_eq!(carry(&mut rt, MAIL, at), None);
    assert!(is_shown(&rt.state, MAIL));
}

#[test]
fn a_fast_double_click_on_a_bookmark_counts_once() {
    // In the smaller window a widget takes the place of the Bot list, whose bookmark then
    // comes up and shifts the others under the pointer.
    for (w, h) in [(1180., 780.), (800., 700.)] {
        let mut rt = screen(fixtures::shelf, w, h);
        for open in [true, false] {
            let (x, y) = rt.find(PULLS).unwrap();
            for _ in 0..2 {
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.1);
            }
            settle(&mut rt);
            let panes = columns(&rt.state).concat();
            assert_eq!(panes.contains(&GH), open, "{w}: {panes:?}");
            assert!(!panes.contains(&MAIL), "{w}: {panes:?}");
            assert!(rt.state.island_dock.window(GH).is_none());
            advance(&mut rt, 60);
        }
    }
    // Space and Usage open where the rail was, so the second press meets the page.
    for (key, id) in [("island-bookmark-space", SPACE), ("usage-entry", USAGE)] {
        let mut rt = screen(fixtures::shelf, 1180., 780.);
        rt.poll = Some(crate::view::poll_motion);
        // The right half overlaps the folder row or range button after opening.
        let [left, top, width, height] = rect(&rt, key);
        let (x, y) = (left + width * 0.75, top + height / 2.);
        for _ in 0..2 {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.1);
        }
        settle(&mut rt);
        assert!(is_shown(&rt.state, id));
        assert_eq!(rt.state.space.folder(), "");
        assert_eq!(rt.state.usage.days, 30);
        // The page answers again once that press would be another click.
        rt.frame(1.);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
        let page = (rt.state.space.folder(), rt.state.usage.days);
        assert_ne!(page, ("", 30), "{key}");
    }
}

/// Only a press waits for the end of the double-click.
#[test]
fn a_page_that_opened_under_the_pointer_scrolls_at_once() {
    let mut rt = screen(fixtures::shelf, 1180., 420.);
    let (x, y) = rt.find("usage-entry").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.1);
    settle(&mut rt);
    let words = |rt: &Runtime<State>| -> Vec<f32> {
        let all = rt.elements().into_iter();
        all.filter(|e| e.text.is_some() && e.path.contains("usage"))
            .map(|e| e.rect[1])
            .collect()
    };
    let before = words(&rt);
    rt.wheel(x, y, -40.);
    rt.frame(0.1);
    settle(&mut rt);
    assert_ne!(words(&rt), before);
}

/// It takes nothing in, so nothing says it would.
#[test]
fn a_letter_carried_over_an_archived_conversation_is_offered_no_place() {
    for archived in [false, true] {
        let mut rt = screen(fixtures::shelf, 1280., 780.);
        rt.update(|s, _| {
            show(s, MAIL);
            if archived {
                s.thread = Some("old".into());
                s.threads =
                    vec![serde_json::json!({"id": "old", "title": "Old", "archived": true})];
            }
        });
        settle(&mut rt);
        rt.update(|s, _| s.mail.actions.clear());
        settle(&mut rt);
        let (x, y) = rt.find("mail-message-sample-0").unwrap();
        let [left, top, w, h] = rect(&rt, "chat-surface");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        for (x, y) in [(x + 12., y + 3.), (left + w * 0.6, top + h * 0.5)] {
            rt.pointer_move(x, y);
            rt.frame(0.02);
            rt.frame(0.02);
        }
        assert_eq!(rt.presented("drop-veil").is_some(), !archived);
    }
}

#[test]
fn a_saved_bookmark_puts_its_widget_away_only_while_that_shows_it() {
    for target in [
        Destination::Mail {
            pane: MAIL.into(),
            folder: bench().mail.boxes[MAIL].folder.clone(),
            filter: Filter::Unread,
        },
        Destination::Repository {
            pane: GH.into(),
            repo: "example/studio".into(),
        },
        Destination::Folder {
            path: "mine/launch".into(),
        },
    ] {
        let mut rt = screen(fixtures::shelf, 1180., 780.);
        let own = target.pane().to_owned();
        rt.update(|s, _| links::add(s, target));
        settle(&mut rt);
        let saved = rt.state.island_dock.glance.saved.links[0].id.clone();
        for (press, open) in [
            (&own, true),
            (&saved, true),
            (&saved, false),
            (&saved, true),
        ] {
            rt.update(|s, _| s.mail.actions.clear());
            click(&mut rt, &key(press));
            settle(&mut rt);
            advance(&mut rt, 60);
            assert_eq!(is_shown(&rt.state, &own), open, "{press} of {own}");
            assert_eq!(links::showing(&rt.state, &saved), open && *press == saved);
        }
    }
}

#[test]
fn a_widgets_own_bookmark_shows_everything_again_after_a_saved_one() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.update(|s, _| {
        let repos = ["example/docs", "example/studio"];
        s.repositories.chosen = repos.map(String::from).into();
        s.panel_cache.insert(
            "/project-updates/repositories".into(),
            repos.map(|repo| serde_json::json!({"name": repo})).into(),
        );
        let feed = repos.map(|repo| {
            let updates = [serde_json::json!({"number": 1, "subject": repo, "labels": []})];
            serde_json::json!({"repo": repo, "status": "ok", "updates": updates})
        });
        s.panel_cache.insert(
            connector_widget::updates_path(s, "github").unwrap(),
            serde_json::json!({"projects": feed}),
        );
        for target in [
            Destination::Mail {
                pane: MAIL.into(),
                folder: "INBOX".into(),
                filter: Filter::Starred,
            },
            Destination::Repository {
                pane: GH.into(),
                repo: "example/studio".into(),
            },
        ] {
            links::add(s, target);
        }
    });
    settle(&mut rt);
    let press = |rt: &mut Runtime<State>, id: &str| {
        rt.update(|s, _| s.mail.actions.clear());
        click(rt, &key(id));
        settle(rt);
        advance(rt, 60);
    };
    let saved = &rt.state.island_dock.glance.saved.links;
    let [starred, studio] = [0, 1].map(|n| saved[n].id.clone());
    for (own, saved, rows) in [(MAIL, starred.as_str(), [3, 0]), (GH, &studio, [2, 1])] {
        let rows = |s: &State| [own, saved].map(|id| rows::list(s, id, 9).len()) == rows;
        press(&mut rt, saved);
        assert!(links::showing(&rt.state, saved) && !links::showing(&rt.state, own));
        press(&mut rt, own);
        assert!(links::showing(&rt.state, own) && !links::showing(&rt.state, saved));
        assert!(rows(&rt.state), "{own}");
        press(&mut rt, own);
        assert!(!is_shown(&rt.state, own));

        // Closed, too. A preview lists what a press will open and leaves the widget alone.
        press(&mut rt, saved);
        press(&mut rt, saved);
        rt.update(|s, _| enter(s, own, true));
        settle(&mut rt);
        assert!(rows(&rt.state), "{own}");
        assert!(links::destination(&rt.state, own).is_some());
        press(&mut rt, own);
        assert!(links::showing(&rt.state, own) && !links::showing(&rt.state, saved));
        press(&mut rt, own);
    }

    // Not while the mailbox works or a letter is open, nor for a filter that no bookmark has.
    let filter = |s: &State| s.mail.boxes[MAIL].filter;
    press(&mut rt, &starred);
    rt.update(|s, _| s.mail.refresh());
    click(&mut rt, INBOX);
    settle(&mut rt);
    assert!(is_shown(&rt.state, MAIL) && filter(&rt.state) == Filter::Starred);
    advance(&mut rt, 60);
    rt.update(|s, _| s.mail.mailbox_mut().unwrap().letter = Some(Default::default()));
    press(&mut rt, MAIL);
    assert!(!is_shown(&rt.state, MAIL) && filter(&rt.state) == Filter::Starred);
    rt.update(|s, _| {
        let b = s.mail.mailbox_mut().unwrap();
        b.letter = None;
        b.filter = Filter::Read;
    });
    press(&mut rt, MAIL);
    assert!(is_shown(&rt.state, MAIL) && filter(&rt.state) == Filter::Read);
    // On the desktop its window only comes to the front.
    rt.update(|s, tx| {
        s.mail.mailbox_mut().unwrap().filter = Filter::Starred;
        assert!(links::destination(s, MAIL).is_some());
        windows::open(s, MAIL, tx);
        assert!(links::destination(s, MAIL).is_none());
    });
}

#[test]
fn a_hold_replaces_the_only_preview_without_moving_the_conversation() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    let chat = rect(&rt, "chat-surface");
    hold(&mut rt, INBOX);
    assert_eq!(current(&rt.state), Some(MAIL));
    assert!(!is_shown(&rt.state, MAIL));
    hold(&mut rt, PULLS);
    assert_eq!(current(&rt.state), Some(GH));
    assert!(rt.find("glance-row-fixture-mail-0").is_none());
    hold(&mut rt, "island-bookmark-fixture-calendar");
    assert_eq!(current(&rt.state), Some("fixture-calendar"));
    click(&mut rt, "glance-close-fixture-calendar");
    settle(&mut rt);
    assert!(!shown(&rt.state));
    assert_eq!(chat, rect(&rt, "chat-surface"));
    hold(&mut rt, INBOX);
    rt.update(|s, _| s.island_dock.glance.change_view());
    assert!(current(&rt.state).is_none());
}

#[test]
fn a_mouse_that_waits_on_a_bookmark_still_sorts_or_clicks() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    let press = |rt: &mut Runtime<State>, key: &str| {
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_down(x, y);
        rt.frame(0.);
        rt.frame(0.8);
        rt.frame(0.);
        assert!(!shown(&rt.state));
        (x, y)
    };
    let (x, y) = press(&mut rt, INBOX);
    rt.pointer_move(x, y + STEP);
    rt.frame(0.);
    assert!(rt.find("dock-sort-indicator").is_some());
    rt.pointer_up(x, y + STEP);
    settle(&mut rt);
    assert!(rect(&rt, INBOX)[1] > rect(&rt, PULLS)[1]);

    let (x, y) = press(&mut rt, PULLS);
    rt.pointer_up(x, y);
    settle(&mut rt);
    assert!(is_shown(&rt.state, GH) && !shown(&rt.state));
}

#[test]
fn hovering_does_not_repeat_what_the_open_pane_shows() {
    type Change = fn(&mut State);
    let cases: [(Destination, Change); 3] = [
        (
            Destination::Mail {
                pane: MAIL.into(),
                folder: bench().mail.boxes[MAIL].folder.clone(),
                filter: Filter::Unread,
            },
            |s| s.mail.boxes.get_mut(MAIL).unwrap().query = "invoice".into(),
        ),
        (
            Destination::Repository {
                pane: GH.into(),
                repo: "example/studio".into(),
            },
            |s| s.connector_widgets.pr_filter[0] = connector_widget::PrFilter::Merged,
        ),
        (
            Destination::Folder {
                path: "mine/launch".into(),
            },
            |s| space::go(s, &serde_json::json!({"kind": "trash", "path": "trash"})),
        ),
    ];
    for (target, show_other) in cases {
        let mut rt = screen(fixtures::shelf, 1180., 780.);
        let own = target.pane().to_owned();
        rt.update(|s, _| links::add(s, target));
        settle(&mut rt);
        let saved = rt.state.island_dock.glance.saved.links[0].id.clone();
        let hover = |rt: &mut Runtime<State>, id: &str| {
            travel(rt, 1000., 500.);
            rest_on(rt, &key(id));
            let name = rt.find(&format!("{}/face/caption/title", key(id)));
            assert!(name.is_some() || shown(&rt.state));
            current(&rt.state).map(str::to_owned)
        };
        assert_eq!(hover(&mut rt, &own).as_ref(), Some(&own));
        click(&mut rt, &key(&own));
        settle(&mut rt);
        assert_eq!(hover(&mut rt, &own), None, "{own}");
        assert_eq!(hover(&mut rt, &saved).as_ref(), Some(&saved));
        click(&mut rt, &key(&saved));
        settle(&mut rt);
        assert_eq!(hover(&mut rt, &saved), None, "{saved} in {own}");
        hold(&mut rt, &key(&saved));
        assert_eq!(current(&rt.state), Some(saved.as_str()));
        rt.update(|s, _| {
            escape(s);
            show_other(s);
        });
        settle(&mut rt);
        assert_eq!(hover(&mut rt, &saved).as_ref(), Some(&saved), "{own}");
    }
}

#[test]
fn legacy_pin_preferences_do_not_bring_back_an_old_preview() {
    let mut s = bench();
    let bot = s.selected.clone().unwrap();
    let saved = serde_json::json!({"combinations": { (bot): [MAIL, GH] }});
    s.island_dock.glance.restore(&saved);
    s.island_dock.glance.change_view();
    assert!(!shown(&s));
    let next = serde_json::to_value(&s.island_dock.glance.saved).unwrap();
    assert!(next.get("combinations").is_none());
}

#[test]
fn space_and_escape_are_non_destructive() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.set_full_keyboard_access(true);
    rt.update(|_, tx| tx.focus(INBOX, true));
    settle(&mut rt);
    rt.key(KeyEvent {
        key: Key::Text(" ".into()),
        mods: Default::default(),
    });
    settle(&mut rt);
    assert_eq!(current(&rt.state), Some(MAIL));
    assert!(!is_shown(&rt.state, MAIL));
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Default::default(),
    });
    settle(&mut rt);
    assert!(!shown(&rt.state));
}

#[test]
fn space_moves_the_keyboard_into_the_preview_or_list_it_opens() {
    // Beside the rail, on the page of a narrow window and over its conversation.
    for (w, chat) in [(1180., true), (600., false), (600., true)] {
        for (stacked, first) in [
            (false, "glance-open-fixture-mail"),
            (true, "glance-member-fixture-mail"),
        ] {
            let mut rt = screen(fixtures::shelf, w, 780.);
            rt.set_full_keyboard_access(true);
            rt.update(|s, _| {
                if !chat {
                    s.deselect_bot();
                    show(s, GH);
                }
                if stacked {
                    stack_mail(s, &[Filter::Unread]);
                }
                // The conversation shows its bookmarks only with a preview.
                enter(s, GH, true);
            });
            settle(&mut rt);
            // The second time it is open already.
            for _ in 0..2 {
                press_focused(&mut rt, INBOX);
                // Held down, it goes no further than the first control.
                rt.repeat_key(KeyEvent {
                    key: Key::Text(" ".into()),
                    mods: Default::default(),
                });
                settle(&mut rt);
                assert_eq!(focused(&rt).as_deref(), Some(first), "{w}");
                assert_eq!(rt.state.island_dock.glance.stack.is_some(), stacked);
            }
            let all = rt.elements();
            let preview = all
                .iter()
                .find(|e| e.key.as_deref() == Some("widget-glance"));
            let preview = preview.unwrap();
            assert_eq!(preview.role, "dialog");
            assert_eq!(preview.label.as_deref(), Some("工作邮箱"));
            press_key(&mut rt, Key::Escape);
            assert!(!shown(&rt.state));
            let back = if chat && narrow(&rt.state) {
                "composer-plus"
            } else {
                INBOX
            };
            assert_eq!(focused(&rt).as_deref(), Some(back), "{w}");
        }
    }
}

#[test]
fn what_hovering_opens_leaves_the_keyboard_alone() {
    for stacked in [false, true] {
        let mut rt = screen(fixtures::shelf, 1180., 780.);
        rt.set_full_keyboard_access(true);
        if stacked {
            rt.update(|s, _| stack_mail(s, &[Filter::Unread]));
            settle(&mut rt);
        }
        rt.update(|_, tx| tx.focus(INBOX, true));
        settle(&mut rt);
        rest_on(&mut rt, INBOX);
        assert!(passing(&rt.state));
        assert_eq!(focused(&rt).as_deref(), Some(INBOX));
        // The preview is the last thing in the window. Tab goes on with the first one.
        rt.update(|_, tx| tx.focus("dock-resize-left", true));
        settle(&mut rt);
        press_key(&mut rt, Key::Tab);
        assert!(passing(&rt.state));
        assert_eq!(focused(&rt).as_deref(), Some("sidebar-search"));
        // Nor does it take a key from someone who types.
        travel(&mut rt, 700., 300.);
        assert!(!shown(&rt.state));
        click(&mut rt, "composer-input/scroll/input");
        press_key(&mut rt, Key::Text("a".into()));
        rest_on(&mut rt, INBOX);
        assert!(passing(&rt.state));
        press_key(&mut rt, Key::Text(" ".into()));
        press_key(&mut rt, Key::Text("b".into()));
        assert_eq!(rt.state.composer.text, "a b");
        // Not even when the mouse opens the widget from there.
        let open = ["glance-open-fixture-mail", "glance-member-fixture-mail"];
        click(&mut rt, open[usize::from(stacked)]);
        settle(&mut rt);
        assert!(is_shown(&rt.state, MAIL));
        press_key(&mut rt, Key::Text("c".into()));
        assert_eq!(rt.state.composer.text, "a bc");
    }
}

#[test]
fn opening_a_list_over_a_narrow_chat_with_the_mouse_leaves_the_keyboard_in_the_draft() {
    let mut rt = screen(fixtures::shelf, 600., 780.);
    rt.update(|s, _| {
        stack_mail(s, &[Filter::Unread]);
        enter(s, GH, true);
    });
    settle(&mut rt);
    click(&mut rt, "composer-input/scroll/input");
    press_key(&mut rt, Key::Text("a".into()));
    click(&mut rt, INBOX);
    settle(&mut rt);
    assert_eq!(rt.state.island_dock.glance.stack.as_deref(), Some("mail"));
    press_key(&mut rt, Key::Text("b".into()));
    assert_eq!(rt.state.composer.text, "ab");
}

#[test]
fn a_closing_preview_or_list_gives_the_keyboard_back_to_its_bookmark() {
    // Beside the rail, on the page of a narrow window and over its conversation.
    for (w, chat) in [(1180., true), (600., false), (600., true)] {
        for (id, stacked, close) in [
            (MAIL, false, ""),
            (MAIL, false, "glance-close-fixture-mail"),
            (MAIL, false, "glance-expand-fixture-mail"),
            (MAIL, true, ""),
            (MAIL, true, "glance-dismiss-stack"),
            (SPACE, false, ""),
        ] {
            let mut rt = screen(fixtures::shelf, w, 780.);
            rt.set_full_keyboard_access(true);
            rt.update(|s, _| {
                s.owner_bar.push(SPACE.into());
                if !chat {
                    s.deselect_bot();
                    show(s, GH);
                }
                if stacked {
                    stack_mail(s, &[Filter::Unread]);
                    s.island_dock.glance.dismiss();
                }
                super::hold(s, id);
            });
            settle(&mut rt);
            if close.is_empty() {
                rt.update(|_, tx| tx.focus("widget-glance", true));
                settle(&mut rt);
                press_key(&mut rt, Key::Escape);
            } else {
                press_focused(&mut rt, close);
            }
            assert!(!shown(&rt.state), "{w} {close}");
            let bookmark = match (narrow(&rt.state), id) {
                // The row of bookmarks goes with the preview.
                (true, _) if rt.state.selected.is_some() => "composer-plus",
                (false, SPACE) => "space-entry",
                (_, SPACE) => "island-bookmark-space",
                _ => INBOX,
            };
            assert_eq!(focused(&rt).as_deref(), Some(bookmark), "{w} {close}");
        }
    }
}

#[test]
fn a_preview_without_a_bookmark_in_sight_gives_the_keyboard_to_what_leads_there() {
    let open = |w: f32, page: &'static str| {
        let mut rt = screen(fixtures::shelf, w, 780.);
        rt.set_full_keyboard_access(true);
        rt.update(move |s, _| {
            s.deselect_bot();
            show(s, page);
            enter(s, GH, true);
        });
        settle(&mut rt);
        rt
    };
    // The page of the Bots has no bookmarks.
    let mut rt = open(600., BOT);
    press_focused(&mut rt, "glance-close-fixture-github");
    assert_eq!(focused(&rt).as_deref(), Some("tab-widgets"));

    // An open card hides the row of bookmarks.
    let mut rt = open(600., MAIL);
    press_focused(&mut rt, "glance-row-fixture-github-0");
    assert!(rt.state.panel.is_some());
    press_key(&mut rt, Key::Escape);
    assert!(rt.state.panel.is_none());
    assert_eq!(focused(&rt).as_deref(), Some("tab-widgets"));

    // Another device deletes the widget.
    let mut rt = open(1180., BOT);
    rt.update(|_, tx| tx.focus("glance-close-fixture-github", true));
    settle(&mut rt);
    rt.update(|s, _| {
        s.islands.retain(|item| item["id"] != GH);
        sync(s);
    });
    settle(&mut rt);
    assert!(rt.find(PULLS).is_none());
    assert_eq!(
        focused(&rt).as_deref(),
        Some("island-bookmark-collaboration")
    );
}

#[test]
fn a_preview_closed_with_the_mouse_leaves_no_unseen_focus_behind() {
    // Beside the rail the bookmark stays. In a narrow window the bookmarks go with it: from the
    // page of the Bots, and with a list over a chat.
    for (w, chat, from, close) in [
        (
            1180.,
            false,
            "glance-open-fixture-mail",
            "glance-close-fixture-mail",
        ),
        (1180., true, "glance-member-fixture-mail", INBOX),
        (
            600.,
            false,
            "glance-open-fixture-mail",
            "glance-close-fixture-mail",
        ),
        (600., true, "glance-member-fixture-mail", INBOX),
        (600., true, INBOX, INBOX),
    ] {
        let mut rt = screen(fixtures::shelf, w, 780.);
        rt.set_full_keyboard_access(true);
        rt.update(move |s, _| {
            if chat {
                stack_mail(s, &[Filter::Unread]);
                s.island_dock.glance.dismiss();
            } else {
                s.deselect_bot();
            }
            super::hold(s, MAIL);
        });
        settle(&mut rt);
        rt.update(move |_, tx| tx.focus(from, true));
        settle(&mut rt);
        assert_eq!(focused(&rt).as_deref(), Some(from));
        click(&mut rt, close);
        settle(&mut rt);
        assert!(!shown(&rt.state) && !rt.has_focus(), "{from} at {w}");
    }
}

#[test]
fn a_menu_closed_with_the_mouse_leaves_no_unseen_focus_on_its_bookmark() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.set_full_keyboard_access(true);
    let (x, y) = rt.find(PULLS).unwrap();
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    settle(&mut rt);
    assert!(rt.state.panel.is_some() && rt.has_focus());
    rt.pointer_down(1140., 700.);
    rt.pointer_up(1140., 700.);
    settle(&mut rt);
    assert!(rt.state.panel.is_none() && !rt.has_focus());
}

#[test]
fn splitting_a_stack_over_a_narrow_chat_gives_the_keyboard_to_its_bookmark() {
    let mut rt = screen(fixtures::shelf, 600., 780.);
    rt.set_full_keyboard_access(true);
    rt.update(|s, _| stack_mail(s, &[Filter::Unread]));
    settle(&mut rt);
    press_focused(&mut rt, "glance-unstack");
    // The preview of the first member takes the place of the list.
    assert_eq!(current(&rt.state), Some(MAIL));
    assert_eq!(focused(&rt).as_deref(), Some(INBOX));
}

#[test]
fn a_preview_or_list_that_turns_over_keeps_the_keyboard() {
    let (row, member) = ("glance-row-fixture-mail-0", "glance-member-fixture-mail");
    for (control, first) in [
        ("glance-open-fixture-mail", row),
        (row, row),
        (member, member),
    ] {
        let mut rt = screen(fixtures::shelf, 1180., 640.);
        rt.set_full_keyboard_access(true);
        rt.update(move |s, _| {
            let extra = |n| serde_json::json!({"id": format!("extra-{n}"), "name": "Extra", "kind": "github"});
            s.islands.splice(0..0, (0..12).map(extra));
            if first == member {
                stack_mail(s, &[Filter::Unread]);
                s.island_dock.glance.dismiss();
            }
            super::hold(s, MAIL);
        });
        settle(&mut rt);
        rt.update(move |_, tx| tx.focus(control, true));
        settle(&mut rt);
        assert!(rect(&rt, first)[1] > rect(&rt, INBOX)[1], "{control}");
        // A lower window has room only above the bookmark.
        rt.set_viewport((1180., 470.), 1.);
        settle(&mut rt);
        assert!(rect(&rt, first)[1] < rect(&rt, INBOX)[1], "{control}");
        assert_eq!(focused(&rt).as_deref(), Some(control));
    }
}

#[test]
fn a_pane_that_closes_gives_the_keyboard_to_its_bookmark() {
    for (w, id, minimize, bookmark) in [
        (1180., MAIL, "mail-minimize", INBOX),
        (1180., GH, "island-minimize-fixture-github", PULLS),
        // One bookmark stands for the whole stack.
        (1180., "post", "mail-minimize", INBOX),
        (1180., SPACE, "space-minimize", "space-entry"),
        (1180., USAGE, "usage-minimize", "usage-entry"),
        (1180., BOT, "sidebar-minimize", "sidebar-restore"),
        // The Bot list comes next, on a page without bookmarks.
        (600., GH, "island-minimize-fixture-github", "tab-widgets"),
    ] {
        let mut rt = screen(fixtures::shelf, w, 780.);
        rt.set_full_keyboard_access(true);
        rt.update(|s, _| {
            s.deselect_bot();
            s.owner_bar.push(SPACE.into());
            s.islands
                .push(serde_json::json!({"id":"post","name":"Post","kind":"mail"}));
            toggle_stack(s, MAIL);
            show(s, id);
            s.mail.actions.clear();
        });
        settle(&mut rt);
        press_focused(&mut rt, minimize);
        assert!(!is_shown(&rt.state, id));
        assert_eq!(focused(&rt).as_deref(), Some(bookmark), "{id} at {w}");
    }
}

#[test]
fn a_pane_without_a_bookmark_in_sight_gives_the_keyboard_to_what_leads_there() {
    type Change = fn(&mut Runtime<State>);
    let narrowed: Change = |rt| rt.set_viewport((600., 780.), 1.);
    let cases: [(&str, &str, Change, Option<&str>); 4] = [
        (
            GH,
            "island-minimize-fixture-github",
            |rt| rt.update(|s, _| collapse(s)),
            Some("island-restore-all"),
        ),
        // The widget is deleted.
        (
            GH,
            "island-minimize-fixture-github",
            |rt| {
                rt.update(|s, _| {
                    s.islands.retain(|item| item["id"] != GH);
                    sync(s);
                })
            },
            Some("island-bookmark-collaboration"),
        ),
        // The chat is left alone in the window.
        (
            GH,
            "island-minimize-fixture-github",
            narrowed,
            Some("composer-plus"),
        ),
        (BOT, "bot-fixture-work", narrowed, None),
    ];
    for (id, control, change, next) in cases {
        let mut rt = screen(fixtures::shelf, 1180., 780.);
        rt.set_full_keyboard_access(true);
        rt.update(move |s, tx| {
            show(s, id);
            tx.focus(control, true);
        });
        settle(&mut rt);
        assert_eq!(focused(&rt).as_deref(), Some(control));
        change(&mut rt);
        settle(&mut rt);
        assert!(rt.find(PULLS).is_none());
        assert_eq!(focused(&rt).as_deref(), next, "{id}");
    }
}

#[test]
fn hiding_and_restoring_all_widgets_passes_the_keyboard_on() {
    // From the menu of a bookmark and from the window of the + key.
    for from in [INBOX, "island-add"] {
        let mut rt = screen(fixtures::shelf, 1180., 780.);
        rt.set_full_keyboard_access(true);
        rt.update(move |_, tx| tx.focus(from, true));
        settle(&mut rt);
        if from == INBOX {
            rt.update(|s, _| open_menu(s, MAIL, None));
            settle(&mut rt);
        } else {
            press_key(&mut rt, Key::Text(" ".into()));
        }
        press_focused(&mut rt, "island-collapse-all");
        assert_eq!(focused(&rt).as_deref(), Some("island-restore-all"));
        press_key(&mut rt, Key::Text(" ".into()));
        // The first bookmark on the rail.
        assert_eq!(
            focused(&rt).as_deref(),
            Some("island-bookmark-collaboration")
        );
    }

    // A message that somebody types goes on, also in a window that gets wide again.
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.update(|_, tx| tx.focus("composer-input", true));
    settle(&mut rt);
    rt.update(|s, _| open_menu(s, MAIL, None));
    settle(&mut rt);
    press_focused(&mut rt, "island-collapse-all");
    for (w, letter) in [(1180., "a"), (600., "b"), (1180., "c")] {
        rt.set_viewport((w, 780.), 1.);
        settle(&mut rt);
        press_key(&mut rt, Key::Text(letter.into()));
    }
    assert_eq!(rt.state.composer.text, "abc");

    // The mouse leaves no unseen focus behind.
    rt.update(|_, tx| tx.blur());
    click(&mut rt, "island-restore-all");
    settle(&mut rt);
    assert!(rt.find(INBOX).is_some() && !rt.has_focus());
    rt.update(|s, _| open_menu(s, MAIL, None));
    settle(&mut rt);
    click(&mut rt, "island-collapse-all");
    settle(&mut rt);
    assert!(rt.find("island-restore-all").is_some() && !rt.has_focus());
}

#[test]
fn a_pane_opened_from_a_narrow_chat_gives_the_keyboard_to_its_bookmark_there() {
    let mut rt = screen(fixtures::shelf, 600., 780.);
    rt.set_full_keyboard_access(true);
    rt.update(|s, _| enter(s, GH, true));
    settle(&mut rt);
    press_focused(&mut rt, "glance-expand-fixture-github");
    assert!(is_shown(&rt.state, GH));
    press_focused(&mut rt, "island-minimize-fixture-github");
    assert!(shown(&rt.state) && rt.state.selected.is_some());
    assert_eq!(focused(&rt).as_deref(), Some(PULLS));
}

#[test]
fn a_bookmark_scrolled_out_of_sight_comes_back_with_the_keyboard() {
    for (control, deleted) in [
        ("island-minimize-extra-19", false),
        ("island-minimize-extra-19", true),
        ("glance-close-extra-19", false),
        ("glance-close-extra-19", true),
    ] {
        let mut rt = screen(fixtures::shelf, 1180., 480.);
        rt.set_full_keyboard_access(true);
        rt.update(move |s, _| {
            for i in 0..20 {
                s.islands.push(serde_json::json!({
                    "id": format!("extra-{i}"), "name": "Extra", "kind": "github"
                }));
            }
            if control.starts_with("glance") {
                super::hold(s, "extra-19");
            } else {
                show(s, "extra-19");
            }
        });
        settle(&mut rt);
        let bookmark = if deleted {
            // The first one takes over, far above the end of the rail.
            rt.update(|_, tx| tx.scroll_into_view(key("extra-19")));
            settle(&mut rt);
            key(COLLAB)
        } else {
            key("extra-19")
        };
        let in_sight = |rt: &Runtime<State>| {
            let [_, y, _, h] = rect(rt, &bookmark);
            y > 0. && y + h < 480.
        };
        assert!(!in_sight(&rt));
        rt.update(move |_, tx| tx.focus(control, true));
        settle(&mut rt);
        if deleted {
            rt.update(|s, _| {
                s.islands.retain(|item| item["id"] != "extra-19");
                sync(s);
            });
        } else {
            press_key(&mut rt, Key::Text(" ".into()));
        }
        settle(&mut rt);
        assert_eq!(focused(&rt).as_deref(), Some(bookmark.as_str()));
        assert!(in_sight(&rt), "{control} {deleted}");
    }
}

#[test]
fn a_pane_that_moves_keeps_the_keyboard_until_it_leaves_the_window() {
    type Change = fn(&mut State);
    fn place(s: &mut State, side: layout::Placement) {
        let space = s.island_dock.space.get();
        assert!(s.island_dock.layout.place(MAIL, BOT, side, space));
    }
    let mut rt = screen(fixtures::shelf, 1280., 860.);
    rt.set_full_keyboard_access(true);
    rt.update(|s, tx| {
        s.deselect_bot();
        show(s, MAIL);
        s.mail.actions.clear();
        tx.focus("mail-folders-more-fixture-mail", true);
    });
    settle(&mut rt);
    press_key(&mut rt, Key::Tab);
    let search_has_it = |rt: &Runtime<State>| {
        let mut all = rt.elements().into_iter();
        let pane = "/island-pane-fixture-mail/";
        all.any(|e| e.focused && e.path.contains(pane) && e.path.ends_with("/input"))
    };
    assert!(search_has_it(&rt));
    let changes: [(&str, Change); 5] = [
        ("first column", |s| place(s, layout::Placement::Top)),
        ("second column", |s| place(s, layout::Placement::Right)),
        ("first column closes", |s| minimize(s, BOT)),
        ("second column opens", |s| show(s, GH)),
        ("second column closes", |s| minimize(s, GH)),
    ];
    for (change, make) in changes {
        rt.update(move |s, _| make(s));
        settle(&mut rt);
        assert!(search_has_it(&rt), "{change}");
    }
    // The last size has room for one pane only.
    for size in [(600., 860.), (1280., 860.), (880., 700.)] {
        rt.set_viewport(size, 1.);
        settle(&mut rt);
        assert!(search_has_it(&rt), "{size:?}");
    }
    rt.update(|s, _| show(s, GH));
    settle(&mut rt);
    assert!(!is_shown(&rt.state, MAIL));
    assert_eq!(focused(&rt).as_deref(), Some(INBOX));
}

#[test]
fn a_space_typed_after_closing_something_with_the_mouse_presses_nothing() {
    const INPUT: &str = "composer-input/scroll/input";
    for (w, id, close) in [
        (1180., GH, "island-minimize-fixture-github"),
        (1180., BOT, "sidebar-minimize"),
        (1180., GH, "glance-close-fixture-github"),
        (600., GH, "glance-close-fixture-github"),
        (600., GH, "island-minimize-fixture-github"),
    ] {
        let mut rt = screen(fixtures::shelf, w, 780.);
        rt.update(move |s, _| {
            if close.starts_with("glance") {
                return enter(s, id, true);
            }
            if narrow(s) {
                s.deselect_bot();
            }
            show(s, id);
        });
        settle(&mut rt);
        if rt.find(INPUT).is_some() {
            click(&mut rt, INPUT);
        }
        let bot = rt.state.selected.clone();
        click(&mut rt, close);
        settle(&mut rt);
        assert!(!is_shown(&rt.state, id) && !shown(&rt.state), "{close}");
        press_key(&mut rt, Key::Text(" ".into()));
        assert!(!is_shown(&rt.state, id) && !shown(&rt.state), "{close}");
        assert_eq!(rt.state.selected, bot, "{close}");
        assert!(rt.find("composer-reply").is_none(), "{close}");
        assert!(rt.state.panel.is_none(), "{close}");
    }
}

#[test]
fn a_message_box_that_takes_the_place_of_a_pane_keeps_the_keyboard() {
    for by_keyboard in [false, true] {
        let mut rt = screen(fixtures::shelf, 600., 780.);
        let bot = rt.state.selected.clone().unwrap();
        rt.update(|s, _| {
            s.deselect_bot();
            show(s, GH);
        });
        settle(&mut rt);
        rt.update(move |_, tx| tx.focus("island-minimize-fixture-github", by_keyboard));
        settle(&mut rt);
        rt.update(move |s, _| {
            s.select_bot(bot);
            s.composer.focused = true;
        });
        settle(&mut rt);
        assert!(!is_shown(&rt.state, GH));
        press_key(&mut rt, Key::Text("a".into()));
        assert_eq!(rt.state.composer.text, "a", "{by_keyboard}");
    }
}

#[test]
fn a_single_held_preview_keeps_its_controls_and_right_edge_when_switching() {
    for (w, h) in [(1180., 780.), (320., 568.), (390., 844.)] {
        let mut rt = screen(fixtures::shelf_github, w, h);
        rt.update(|s, _| s.island_dock.panel.right = PANEL_GAP + resize::MIN_WIDTH);
        settle(&mut rt);
        let bot = rt.state.selected.clone();
        for (id, other) in [(GH, MAIL), (MAIL, GH), (GH, MAIL)] {
            let [x, _, width, _] = rect(&rt, "widget-glance");
            let [left, _, card, _] = rect(&rt, &format!("glance-card-{id}"));
            assert!((left - x).abs() < 0.5 && (left + card - x - width).abs() < 0.5);
            assert!(left >= 0. && left + card <= w + 0.5);
            assert!(rt.find("glance-back-glass").is_none());
            assert!(rt.find(&format!("glance-open-{other}")).is_none());
            assert!(rt.find(&format!("glance-row-{other}-0")).is_none());
            assert!(rt.find(&format!("glance-row-{id}-0")).is_some());
            for key in ["open", "expand", "close"] {
                let [cx, _, cw, _] = rect(&rt, &format!("glance-{key}-{id}"));
                assert!(cw > 0.0 && cx >= left && cx + cw <= left + card + 0.5);
            }
            rt.update(|s, _| enter(s, other, true));
            for _ in 0..16 {
                rt.frame(1.0 / 60.0);
                let [sx, _, sw, _] = rect(&rt, "glance-surface");
                assert!((sx + sw - x - width).abs() < 0.5);
            }
            settle(&mut rt);
            assert_eq!(rt.state.selected, bot);
            assert_eq!(current(&rt.state), Some(other));
        }
    }
}

#[test]
fn the_held_preview_overlay_tracks_the_full_widget_edge() {
    for (w, h) in [(1180., 780.), (390., 844.)] {
        let mut rt = screen(fixtures::shelf, w, h);
        if narrow(&rt.state) {
            rt.update(|s, _| phone(s));
            settle(&mut rt);
        }
        click(&mut rt, INBOX);
        settle(&mut rt);
        let [x, _, width, _] = rect(&rt, "island-pane-fixture-mail");
        rt.update(|s, _| enter(s, GH, true));
        settle(&mut rt);
        let [left, _, card, _] = rect(&rt, "glance-card-fixture-github");
        if narrow(&rt.state) {
            assert!((left - x).abs() < 0.5 && (left + card - x - width).abs() < 0.5);
        } else {
            let [rail_x, _, rail_w, _] = rect(&rt, "island-shelf");
            assert!(x + width <= rail_x + 0.5);
            assert!((left - (rail_x + rail_w)).abs() < 0.5);
        }
    }
}

#[test]
fn hovering_a_stacked_bookmark_opens_and_dismisses_the_chooser_unless_clicked() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.update(|s, _| {
        let folder = s.mail.boxes[MAIL].folder.clone();
        links::add(
            s,
            Destination::Mail {
                pane: MAIL.into(),
                folder,
                filter: Filter::Unread,
            },
        );
        toggle_stack(s, MAIL);
    });
    settle(&mut rt);
    let [rail_x, _, rail_w, _] = rect(&rt, "island-shelf");
    let (x, y) = rt.find(INBOX).unwrap();
    travel(&mut rt, x, y);
    advance(&mut rt, 22);
    assert!(!shown(&rt.state));
    advance(&mut rt, 12);
    settle(&mut rt);
    assert_eq!(rt.state.island_dock.glance.stack.as_deref(), Some("mail"));
    assert!(!rt.state.island_dock.glance.held);
    let [chooser_x, _, _, _] = rect(&rt, "glance-chooser");
    assert!((chooser_x - (rail_x + rail_w)).abs() < 0.5);
    let [_, tab_y, _, tab_h] = rect(&rt, INBOX);
    let [_, title_y, _, title_h] = rect(&rt, "glance-stack-caption");
    assert!((title_y - tab_y).abs() < 0.5 && (tab_h - title_h).abs() < 0.5);
    let [_, glass_y, _, glass_h] = rect(&rt, "glance-extension");
    assert!((glass_y - title_y).abs() < 0.5 && glass_h > title_h);
    let (mx, my) = rt.find(&format!("glance-member-{MAIL}")).unwrap();
    assert!(my > title_y + title_h);
    travel(&mut rt, mx, my);
    assert_eq!(rt.state.island_dock.glance.stack.as_deref(), Some("mail"));
    travel(&mut rt, 940., 420.);
    assert!(!shown(&rt.state));
    click(&mut rt, INBOX);
    settle(&mut rt);
    assert_eq!(rt.state.island_dock.glance.stack.as_deref(), Some("mail"));
    assert!(rt.state.island_dock.glance.held);
    travel(&mut rt, 940., 420.);
    assert_eq!(rt.state.island_dock.glance.stack.as_deref(), Some("mail"));
    click(&mut rt, INBOX);
    settle(&mut rt);
    assert!(!shown(&rt.state));
}

#[test]
fn a_name_is_never_printed_over_a_held_list_or_preview() {
    for stacked in [true, false] {
        let mut rt = screen(fixtures::shelf, 1180., 780.);
        rt.set_full_keyboard_access(true);
        if stacked {
            rt.update(|s, _| {
                stack_mail(s, &[Filter::Unread]);
                press(s, MAIL);
            });
        } else {
            rt.update(|s, _| enter(s, MAIL, true));
        }
        settle(&mut rt);
        let name = format!("{PULLS}/face/caption/title");
        let (x, y) = rt.find(PULLS).unwrap();
        travel(&mut rt, x, y);
        assert_eq!(rt.state.island_dock.flyout.as_deref(), Some(PULLS));
        assert!(rt.find(&name).is_none(), "hover, stacked: {stacked}");
        travel(&mut rt, 940., 420.);
        for _ in 0..200 {
            rt.key(KeyEvent {
                key: Key::Tab,
                mods: Default::default(),
            });
            rt.frame(0.);
            if rt.state.island_dock.flyout.as_deref() == Some(PULLS) {
                break;
            }
        }
        settle(&mut rt);
        let button = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(PULLS))
            .unwrap();
        assert!(button.focused);
        assert!(button.label.is_some_and(|label| label.contains("GitHub")));
        assert!(rt.find(&name).is_none(), "focus, stacked: {stacked}");
        assert!(shown(&rt.state));
        rt.update(|s, _| s.island_dock.glance.dismiss());
        settle(&mut rt);
        assert!(rt.find(&name).is_some(), "closed, stacked: {stacked}");
    }
}

#[test]
fn a_straight_move_into_an_open_list_may_brush_the_next_bookmark() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.update(|s, _| stack_mail(s, &[Filter::Unread, Filter::Read, Filter::Starred]));
    settle(&mut rt);
    rest_on(&mut rt, INBOX);
    let last = group_ids(&rt.state, "mail").pop().unwrap();
    let (x, y) = rt.find(INBOX).unwrap();
    let (to_x, to_y) = rt.find(&format!("glance-member-{last}")).unwrap();
    let [left, top, width, height] = rect(&rt, PULLS);
    // Cross the narrower rail slowly enough to trigger a normal hover.
    let steps = ((to_x - x).hypot(to_y - y) * 60. / 100.).ceil();
    let mut brushed = Duration::ZERO;
    for step in 1..=steps as usize {
        let part = step as f32 / steps;
        let (px, py) = (x + (to_x - x) * part, y + (to_y - y) * part);
        if (left..left + width).contains(&px) && (top..top + height).contains(&py) {
            brushed += Duration::from_secs_f32(1. / 60.);
        }
        rt.pointer_move(px, py);
        advance(&mut rt, 1);
        assert!(shown(&rt.state), "{px} {py}");
    }
    assert!(brushed > TAB_DWELL && brushed < PASS_DWELL, "{brushed:?}");
    advance(&mut rt, 30);
    assert_eq!(rt.state.island_dock.glance.stack.as_deref(), Some("mail"));
    // The way back does not close it either.
    rt.pointer_move(x, y);
    for frame in 0..30 {
        advance(&mut rt, 1);
        assert!(shown(&rt.state), "{frame}");
    }

    // Resting on the next bookmark switches to it.
    rest_on(&mut rt, INBOX);
    rt.pointer_move(left + 12., top + height / 2.);
    advance(&mut rt, 24);
    assert!(!shown(&rt.state));
    assert_eq!(rt.state.island_dock.flyout.as_deref(), Some(PULLS));
    advance(&mut rt, 30);
    assert_eq!(current(&rt.state), Some(GH));

    // A pointer that goes to the conversation closes it without that patience.
    rt.pointer_move(940., 420.);
    advance(&mut rt, 10);
    assert!(!shown(&rt.state));
}

#[test]
fn a_preview_closes_beside_a_rail_that_scrolls() {
    let mut rt = screen(fixtures::shelf, 1180., 420.);
    rt.update(|s, _| {
        s.islands.extend(
            (0..14).map(
                |n| serde_json::json!({"id": format!("w{n}"), "name": "Extra", "version": "1"}),
            ),
        );
    });
    settle(&mut rt);
    let [left, top, width, _] = rect(&rt, "island-shelf");
    for beside in [6., 24.] {
        rest_on(&mut rt, INBOX);
        assert_eq!(current(&rt.state), Some(MAIL));
        rt.pointer_move(left + width + beside, top + 8.);
        advance(&mut rt, 10);
        assert!(!shown(&rt.state), "{beside}");
    }
}

#[test]
fn previews_go_on_when_what_was_held_open_is_gone() {
    for stacked in [false, true] {
        let mut rt = screen(fixtures::shelf, 1180., 780.);
        rt.update(|s, _| {
            if stacked {
                stack_mail(s, &[Filter::Unread]);
                press(s, MAIL);
            } else {
                enter(s, MAIL, true);
            }
        });
        settle(&mut rt);
        assert!(rt.find("widget-glance").is_some());
        rt.update(|s, _| s.islands.retain(|item| item["id"] != MAIL));
        settle(&mut rt);
        let (x, y) = rt.find(PULLS).unwrap();
        travel(&mut rt, x, y);
        let name = format!("{PULLS}/face/caption/title");
        assert!(rt.find(&name).is_some(), "stacked: {stacked}");
        advance(&mut rt, 45);
        assert_eq!(current(&rt.state), Some(GH), "stacked: {stacked}");
    }
}

#[test]
fn a_keyboard_user_can_expand_from_the_preview_title() {
    let mut rt = screen(fixtures::shelf_glance, 1180., 780.);
    rt.set_full_keyboard_access(true);
    rt.update(|_, tx| tx.focus("glance-open-fixture-mail", true));
    settle(&mut rt);
    rt.key(KeyEvent {
        key: Key::Text(" ".into()),
        mods: Default::default(),
    });
    settle(&mut rt);
    assert!(is_shown(&rt.state, MAIL));
}

/// A tablet's workbench starts inside the system bars, and positions are read from the window's
/// corner.
#[test]
fn a_preview_meets_its_bookmark_inside_a_tablets_safe_area() {
    const SAFE: [f32; 2] = [62., 24.];
    fn tablet(s: &State, _: &mut rune::Cx<State>) -> El {
        let k = crate::theme::with_system(s, false);
        let canvas = el()
            .absolute(SAFE[0], SAFE[1])
            .size(1180., 780.)
            .child(el().key(INBOX).absolute(300., 200.).size(RAIL, STEP))
            .children(overlay(s, &k, SAFE));
        el().w_full().h_full().child(canvas)
    }
    let s = std::mem::take(&mut screen(fixtures::shelf_glance, 1180., 780.).state);
    let mut rt = Runtime::new(s, tablet, (1242., 804.), Env::new(false, 1.0));
    settle(&mut rt);
    settle(&mut rt);
    let [x, y, ..] = rect(&rt, INBOX);
    assert_eq!(rect(&rt, "widget-glance")[..2], [x + RAIL, y]);
}

#[test]
fn a_short_window_keeps_the_front_controls_inside_the_preview_budget() {
    let rt = screen(fixtures::shelf_github, 390., 240.);
    let [_, y, _, h] = rect(&rt, "widget-glance");
    let [_, top, _, height] = rect(&rt, "glance-close-fixture-github");
    assert!(rt.find("glance-expand-fixture-github").is_some());
    assert!(
        h <= 64.5 && top >= y && top + height <= y + h,
        "{h}: {y} {top} {height}"
    );
    assert_eq!(current(&rt.state), Some(GH));
}

#[test]
fn a_preview_is_outlined_while_a_system_setting_takes_its_glass_away() {
    let mut rt = screen(fixtures::shelf_glance, 1180., 780.);
    let outlined = |rt: &Runtime<State>| {
        rt.elements()
            .iter()
            .find(|e| e.key.as_deref() == Some("glance-extension"))
            .unwrap()
            .border_color
            .is_some()
    };
    assert!(!outlined(&rt));
    rt.set_system_reduced_transparency(true);
    settle(&mut rt);
    assert!(outlined(&rt));
    rt.set_system_reduced_transparency(false);
    settle(&mut rt);
    assert!(!outlined(&rt));
}

/// The lens melts a tab into the rail; an outline would run across it.
#[test]
fn a_name_tab_starts_at_the_rails_edge_while_a_system_setting_takes_its_glass_away() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    let (x, y) = rt.find("island-add").unwrap();
    travel(&mut rt, x, y);
    for (on, inside) in [(false, TAB_OVERLAP), (true, 0.), (false, TAB_OVERLAP)] {
        rt.set_system_reduced_transparency(on);
        settle(&mut rt);
        let edge = rect(&rt, "island-add")[0] + RAIL;
        assert_eq!(edge - rect(&rt, "extension")[0], inside);
    }
}

#[test]
fn narrow_drafts_and_bookmark_row_leave_all_actions_reachable() {
    for (w, h) in [(320., 568.), (390., 844.), (430., 932.)] {
        let rt = screen(fixtures::shelf_references, w, h);
        let [_, y, _, height] = rect(&rt, "widget-glance");
        let [_, sy, _, sh] = rect(&rt, "island-shelf");
        let [_, cy, _, ch] = rect(&rt, "composer");
        assert!(
            sy + sh <= y && y + height <= cy + 0.5 && cy + ch <= h,
            "{w}: {sy} {sh} {y} {height} {cy} {ch}"
        );
        for key in [
            "composer-reply",
            "attachment-sample",
            "glance-card-fixture-github",
        ] {
            let [x, y, width, height] = rect(&rt, key);
            assert!(
                x >= 0.0 && width >= 125. && x + width <= w + 0.5 && y + height <= h,
                "{key} on {w}: {x} {width} {y} {height}"
            );
        }
    }
}

#[test]
fn calling_reply_after_picking_sources_keeps_both_sources_and_their_order() {
    let mut rt = screen(fixtures::shelf_github, 1180., 780.);
    for index in 0..2 {
        click(&mut rt, &format!("glance-add-fixture-github-{index}"));
        settle(&mut rt);
    }
    let q = rt.state.selected_references().reply.unwrap();
    rt.update(|s, _| s.queue_reply(11, crate::composition::ReplyFrom::Bot, "message", None));
    let mixed = rt.state.selected_references().reply.unwrap();
    assert_eq!(mixed.entry, 11);
    assert_eq!(mixed.sources.len(), 2);
    rt.update(|s, _| s.remove_source(0));
    assert_eq!(rt.state.selected_references().reply.as_ref(), Some(&q));
}

#[test]
fn rows_add_once_to_the_open_draft_and_can_be_removed_independently() {
    let mut rt = screen(fixtures::shelf_github, 1180., 780.);
    let count = rt.state.messages.len();
    for i in [0, 0, 1] {
        click(&mut rt, &format!("glance-add-fixture-github-{i}"));
        settle(&mut rt);
    }
    assert_eq!(rt.state.messages.len(), count);
    let q = rt.state.selected_references().reply.unwrap();
    assert_eq!(q.sources.len(), 1);
    click(&mut rt, "composer-cancel-reply");
    settle(&mut rt);
    let remaining = rt.state.selected_references().reply.unwrap();
    assert_eq!(remaining.card.as_deref(), Some(&q.sources[0].card));
    assert!(remaining.sources.is_empty());
    click(&mut rt, "composer-cancel-reply");
    assert!(rt.state.selected_references().reply.is_none());
    assert_eq!(rt.state.messages.len(), count);
}

#[test]
fn the_resting_slot_uses_the_final_column_position_and_reduced_motion_skips_the_flight() {
    for reduced in [true, false] {
        let mut rt = screen(fixtures::shelf, 1180., 780.);
        rt.set_system_reduced_motion(reduced);
        click(&mut rt, PULLS);
        settle(&mut rt);
        let start = rt.presented("return-from-fixture-github");
        assert_eq!(start.is_none(), reduced);
        click(&mut rt, "island-minimize-fixture-github");
        rt.frame(0.045);
        let glyph = if reduced {
            "island-bookmark-fixture-github/face/glyph"
        } else {
            "return-slot-fixture-github"
        };
        let moving = rect(&rt, glyph);
        for _ in 0..26 {
            rt.frame(1. / 60.);
        }
        settle(&mut rt);
        let final_pos = rect(&rt, glyph);
        let slot = rect(&rt, PULLS);
        assert!((slot[0]..slot[0] + slot[2]).contains(&final_pos[0]));
        assert!((slot[1]..slot[1] + STEP).contains(&final_pos[1]));
        assert_eq!(
            moving == final_pos,
            reduced,
            "{start:?} {moving:?} {final_pos:?}"
        );
        assert!(!is_shown(&rt.state, GH));
    }
}

#[test]
fn icons_stay_in_the_rail_while_the_bot_list_is_put_away_and_restored() {
    for full in [false, true] {
        let mut rt = screen(fixtures::shelf, 1180., 780.);
        // On a full rail the Bot list's own bookmark is the one too many, and it scrolls.
        if full {
            loop {
                let height = rect(&rt, "island-shelf")[3];
                rt.update(|s, _| {
                    let id = format!("extra-{}", s.islands.len());
                    s.islands
                        .push(serde_json::json!({"id": id, "name": "Extra", "version": "1"}));
                });
                settle(&mut rt);
                if rect(&rt, "island-shelf")[3] < height + STEP {
                    rt.update(|s, _| s.islands.truncate(s.islands.len() - 1));
                    settle(&mut rt);
                    break;
                }
            }
        }
        for key in ["sidebar-minimize", "sidebar-restore"] {
            let [from, ..] = rect(&rt, "island-shelf");
            // The frame between lets the bookmark's own press glide as well.
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_down(x, y);
            advance(&mut rt, 1);
            rt.pointer_up(x, y);
            let mut path = vec![];
            for frame in 0..40 {
                advance(&mut rt, 1);
                let [rail, ..] = rect(&rt, "island-shelf");
                path.push(rail);
                for id in [MAIL, GH] {
                    let [x, _, w, _] = rect(&rt, &format!("return-slot-{id}"));
                    assert!(
                        (rail..rail + RAIL).contains(&(x + w / 2.)),
                        "{key} {frame}, full {full}: {id} at {x} beside the rail at {rail}"
                    );
                }
            }
            settle(&mut rt);
            let [to, ..] = rect(&rt, "island-shelf");
            path.retain(|x| (from.min(to) + 1.0..from.max(to) - 1.0).contains(x));
            assert!(path.len() > 5, "{key} moves the rail at once");
        }
    }
}

#[test]
fn a_dropped_bookmark_glides_from_the_pointer_and_its_neighbours_make_room() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    let icon = |rt: &Runtime<State>, id: &str| rect(rt, &format!("return-slot-{id}"))[1];
    let (home, next) = (icon(&rt, MAIL), icon(&rt, GH));
    let (x, y) = rt.find(INBOX).unwrap();
    let travel = STEP * 1.4;
    rt.pointer_down(x, y);
    rt.frame(0.);
    rt.pointer_move(x, y + travel);
    rt.frame(0.);
    rt.pointer_up(x, y + travel);
    advance(&mut rt, 1);
    assert!((icon(&rt, MAIL) - home - travel).abs() < 3.);
    assert!((icon(&rt, GH) - next).abs() < 3.);
    settle(&mut rt);
    assert!((icon(&rt, MAIL) - next).abs() < 1.);
    assert!((icon(&rt, GH) - home).abs() < 1.);
}

#[test]
fn a_pane_and_its_preview_share_one_return_origin_even_when_stacked() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    click(&mut rt, INBOX);
    settle(&mut rt);
    rt.update(|s, _| enter(s, MAIL, true));
    settle(&mut rt);
    assert!(rt.find("glance-card-fixture-mail").is_some());
    assert!(return_origin_visible(&rt.state, MAIL, false));
    assert!(!return_origin_visible(&rt.state, MAIL, true));
    rt.update(|s, _| {
        minimize(s, MAIL);
        let folder = s.mail.boxes[MAIL].folder.clone();
        links::add(
            s,
            Destination::Mail {
                pane: MAIL.into(),
                folder,
                filter: Filter::Unread,
            },
        );
        let other = s.island_dock.glance.saved.links[0].id.clone();
        toggle_stack(s, MAIL);
        enter(s, MAIL, true);
        assert!(return_origin_visible(s, MAIL, true));
        assert!(!return_origin_visible(s, &other, true));
    });
    settle(&mut rt);
    assert_eq!(
        rt.elements()
            .iter()
            .filter(|el| el
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("return-from-") && key != "return-from-bots")
                && !el.exiting)
            .count(),
        1
    );
}

#[test]
fn saved_links_keep_only_valid_addresses_and_resolve_against_the_live_workbench() {
    let mut s = bench();
    let folder = s.mail.boxes[MAIL].folder.clone();
    for _ in 0..2 {
        links::add(
            &mut s,
            Destination::Mail {
                pane: MAIL.into(),
                folder: folder.clone(),
                filter: Filter::Unread,
            },
        );
        links::add(
            &mut s,
            Destination::Repository {
                pane: GH.into(),
                repo: "example/studio".into(),
            },
        );
        links::add(
            &mut s,
            Destination::Folder {
                path: "../private".into(),
            },
        );
    }
    let saved = &s.island_dock.glance.saved;
    assert_eq!(saved.links.len(), 2);
    let inbox = saved.links[0].id.clone();
    let repo = saved.links[1].id.clone();
    assert_eq!(rows::list(&s, &inbox, 3).len(), 1);
    assert_eq!(rows::list(&s, &repo, 3).len(), 3);
    toggle_stack(&mut s, MAIL);
    assert_eq!(group(&s, MAIL), Some("mail"));
    assert!(!bookmarks(&s).iter().any(|b| b.id == inbox));
    press(&mut s, MAIL);
    assert_eq!(s.island_dock.glance.stack.as_deref(), Some("mail"));
    toggle_stack(&mut s, MAIL);
    assert!(bookmarks(&s).iter().any(|b| b.id == inbox));
    let saved = serde_json::to_value(&s.island_dock.glance.saved).unwrap();
    assert!(!saved.to_string().contains("Mira"));
    let mut other = bench();
    other.islands.retain(|p| p["id"] != GH);
    other.island_dock.glance.restore(&saved);
    assert!(!allowed(&other, &repo));
    assert!(allowed(&other, &inbox));
    links::remove(&mut other, &inbox);
    assert!(!allowed(&other, &inbox));
}

#[test]
fn phone_plus_opens_the_shelf_and_a_hold_does_not_open_the_full_pane() {
    let mut rt = screen(fixtures::shelf, 390., 844.);
    click(&mut rt, "composer-plus");
    settle(&mut rt);
    click(&mut rt, "composer-widget-glance");
    settle(&mut rt);
    assert_eq!(current(&rt.state), Some(MAIL));
    assert!(rt.find("island-shelf").is_some());
    hold(&mut rt, PULLS);
    assert_eq!(current(&rt.state), Some(GH));
    assert_eq!(rt.state.selected, bench().selected);
    click(&mut rt, "glance-close-fixture-github");
    settle(&mut rt);
    assert!(rt.find("widget-glance").is_none());
    assert!(rt.find("island-shelf").is_none());
}

#[test]
fn dragging_a_row_uses_the_same_draft_target_and_never_follows_a_chat_switch() {
    for change in [false, true] {
        let mut rt = screen(fixtures::shelf, 1180., 780.);
        let (x, y) = rt.find(PULLS).unwrap();
        travel(&mut rt, x, y);
        advance(&mut rt, 75);
        settle(&mut rt);
        assert!(rt.find("glance-open-fixture-github").is_some());
        assert!(rt.find("glance-expand-fixture-github").is_none());
        assert!(rt.find("glance-close-fixture-github").is_none());
        let (x, y) = rt.find("glance-row-fixture-github-0").unwrap();
        travel(&mut rt, x, y);
        let (cx, cy) = rt.find("composer").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_move(x + 12., y);
        rt.frame(0.016);
        assert!(rt.state.chat_carry.is_some());
        if change {
            rt.update(|s, _| s.chat_view += 1);
        }
        rt.pointer_move(cx, cy);
        advance(&mut rt, 14);
        rt.pointer_up(cx, cy);
        settle(&mut rt);
        assert!(rt.state.chat_carry.is_none());
        assert!(!shown(&rt.state));
        assert_eq!(rt.state.selected_references().reply.is_some(), !change);
    }
}

#[test]
fn dragging_a_bookmark_closes_the_preview_or_list_it_had_opened() {
    for stacked in [false, true] {
        for cancel in [false, true] {
            let mut rt = screen(fixtures::shelf, 1180., 780.);
            if stacked {
                rt.update(|s, _| stack_mail(s, &[Filter::Unread]));
                settle(&mut rt);
            }
            rest_on(&mut rt, INBOX);
            assert!(shown(&rt.state));
            let (x, y) = rt.find(INBOX).unwrap();
            let (cx, cy) = rt.find("composer").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_move(x + 12., y);
            rt.frame(0.);
            assert!(!shown(&rt.state), "stacked: {stacked}");
            rt.pointer_move(cx, cy);
            rt.frame(0.);
            if cancel {
                rt.key(KeyEvent {
                    key: Key::Escape,
                    mods: Default::default(),
                });
            }
            rt.pointer_up(cx, cy);
            settle(&mut rt);
            assert!(rt.state.island_dock.carry.is_none());
            assert!(!shown(&rt.state), "stacked: {stacked}, cancel: {cancel}");
        }
    }
}

#[test]
fn attachments_are_matched_by_the_exported_id_in_this_draft_only() {
    let mut s = bench();
    fixtures::shelf_references(&mut s);
    let items = rows::list(&s, MAIL, 2);
    assert!(items[0].item.as_ref().unwrap().included(&s));
    assert!(!items[1].item.as_ref().unwrap().included(&s));
    s.draft_attachments.clear();
    assert!(!items[0].item.as_ref().unwrap().included(&s));
}

#[test]
fn stacking_folders_leaves_the_owner_shortcut_independent() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.update(|s, _| {
        s.owner_bar.push(SPACE.into());
        for path in ["mine/one", "mine/two"] {
            links::add(s, Destination::Folder { path: path.into() });
        }
        let id = s.island_dock.glance.saved.links[0].id.clone();
        toggle_stack(s, &id);
        assert_eq!(group(s, &id), Some(SPACE));
        assert_eq!(group(s, SPACE), None);
    });
    settle(&mut rt);
    click(&mut rt, "space-entry");
    settle(&mut rt);
    assert!(is_shown(&rt.state, SPACE));
    assert!(rt.state.island_dock.glance.stack.is_none());
}

#[test]
fn an_inbox_appears_once_in_its_stack_count_even_with_a_saved_filter() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.update(|s, _| {
        let b = &s.mail.boxes[MAIL];
        let folder = b.folder.clone();
        let other = crate::mail_operations::Mailbox {
            pages: b.pages.clone(),
            ..Default::default()
        };
        s.mail.boxes.insert("mail-2".into(), other);
        s.islands
            .push(serde_json::json!({"id":"mail-2","name":"Support","kind":"mail"}));
        links::add(
            s,
            Destination::Mail {
                pane: MAIL.into(),
                folder,
                filter: Filter::Unread,
            },
        );
        toggle_stack(s, MAIL);
    });
    settle(&mut rt);
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.key.as_deref() == Some("island-badge-fixture-mail")
                && el.text.as_deref() == Some("2"))
    );
    click(&mut rt, INBOX);
    settle(&mut rt);
    for id in [MAIL, "mail-2"] {
        assert!(rt.find(&format!("island-badge-member-{id}")).is_some());
    }
    assert_eq!(
        rt.elements()
            .iter()
            .filter(|e| e
                .key
                .as_deref()
                .is_some_and(|k| k.starts_with("island-badge-member-")))
            .count(),
        2
    );
}

#[test]
fn a_bookmark_that_makes_way_passes_the_keyboard_on() {
    // Its page takes the place of the chat and has its own row of bookmarks.
    let bookmark = "island-bookmark-extra-19";
    for preview in [false, true] {
        let mut rt = screen(fixtures::shelf, 600., 780.);
        rt.set_full_keyboard_access(true);
        rt.update(|s, _| {
            for i in 0..20 {
                s.islands.push(serde_json::json!({
                    "id": format!("extra-{i}"), "name": "Extra", "kind": "github"
                }));
            }
            enter(s, GH, true);
        });
        settle(&mut rt);
        rt.update(move |_, tx| tx.focus(bookmark, true));
        if preview {
            press_key(&mut rt, Key::Text(" ".into()));
            press_focused(&mut rt, "glance-expand-extra-19");
        } else {
            press_key(&mut rt, Key::Enter);
        }
        assert!(rt.state.selected.is_none() && is_shown(&rt.state, "extra-19"));
        settle(&mut rt);
        assert_eq!(focused(&rt).as_deref(), Some(bookmark));
        let [x, _, w, _] = rect(&rt, bookmark);
        assert!(x >= 0. && x + w <= 600., "{preview} {x} {w}");
    }

    // The list of the Bots takes its bookmark away. The key that brings it back is next.
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.set_full_keyboard_access(true);
    press_focused(&mut rt, "sidebar-minimize");
    assert_eq!(focused(&rt).as_deref(), Some("sidebar-restore"));
    press_key(&mut rt, Key::Text(" ".into()));
    assert_eq!(focused(&rt).as_deref(), Some("sidebar-minimize"));
}

#[test]
fn a_bookmark_says_its_name_its_count_and_whether_it_is_open() {
    fn spoken(rt: &Runtime<State>, key: &str) -> String {
        let all = rt.accessibility_tree().nodes;
        let mut found = all.iter().filter(|(_, n)| n.author_id() == Some(key));
        let node = &found.next().unwrap_or_else(|| panic!("missing {key}")).1;
        let state = match (node.is_expanded(), node.aria_current()) {
            (Some(true), None) => Some("expanded"),
            (Some(false), None) => Some("collapsed"),
            (None, Some(_)) => Some("current"),
            _ => None,
        };
        let parts = [node.label(), node.value(), node.description(), state];
        parts.into_iter().flatten().collect::<Vec<_>>().join(", ")
    }
    // On a narrow page a press never puts the open widget away.
    for (w, open, closed) in [
        (1180., ", expanded", ", collapsed"),
        (390., ", current", ""),
    ] {
        let mut rt = screen(fixtures::shelf, w, 844.);
        rt.update(|s, _| {
            s.deselect_bot();
            s.bots[0]["pending_actions"] = 2.into();
            s.bots.push(serde_json::json!({
                "id": "group", "name": "Group", "members": ["a", "b"], "unread": true
            }));
            // On a phone this many leave only the icons of the two pages every workbench has.
            for i in 0..3 {
                s.islands
                    .push(serde_json::json!({"id": format!("extra-{i}"), "name": "Extra"}));
            }
            minimize(s, BOT);
            show(s, GH);
        });
        settle(&mut rt);
        for (key, words) in [
            (
                PULLS,
                if narrow(&rt.state) {
                    format!("GitHub, 有 PR 待审阅{open}")
                } else {
                    format!("GitHub\u{2003}个人, 有 PR 待审阅{open}")
                },
            ),
            (INBOX, format!("工作邮箱, 1 封未读邮件{closed}")),
            ("island-bookmark-space", format!("资料空间{closed}")),
            (
                "island-bookmark-collaboration",
                format!("协作列表, 未读{closed}"),
            ),
        ] {
            assert_eq!(spoken(&rt, key), words);
        }
        if !narrow(&rt.state) {
            let bots = spoken(&rt, "sidebar-restore");
            assert_eq!(bots, "Bot, 2 项等你处理, collapsed");
        }
        // The badge itself still speaks up when the count changes.
        let all = rt.accessibility_tree().nodes;
        let badge = Some("island-badge-fixture-mail");
        let (_, badge) = all.iter().find(|(_, n)| n.author_id() == badge).unwrap();
        assert_eq!(badge.live(), Some(rune::rune_a11y::Live::Polite));

        // A press on a stack opens and closes its list at any width.
        rt.update(|s, _| stack_mail(s, &[Filter::Unread]));
        for state in ["collapsed", "expanded", "collapsed"] {
            settle(&mut rt);
            let stack = format!("工作邮箱, 1 封未读邮件, 2 个书签, {state}");
            assert_eq!(spoken(&rt, INBOX), stack);
            click(&mut rt, INBOX);
        }
    }
    // The keys at the foot of the rail say their name only once, too.
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.update(|s, _| s.owner_bar.push(SPACE.to_owned()));
    settle(&mut rt);
    let all = rt.accessibility_tree().nodes;
    for key in ["space-entry", "usage-entry"] {
        let (_, button) = all
            .iter()
            .find(|(_, n)| n.author_id() == Some(key))
            .unwrap();
        let same = all.iter().filter(|(_, n)| n.label() == button.label());
        let keys: Vec<_> = same.map(|(_, n)| n.author_id()).collect();
        assert_eq!(keys, [Some(key)]);
    }
}

#[test]
fn the_collaborations_can_be_moved_along_a_phones_bookmarks() {
    let mut rt = screen(fixtures::shelf, 390., 844.);
    rt.update(|s, _| s.deselect_bot());
    settle(&mut rt);
    click(&mut rt, "tab-widgets");
    settle(&mut rt);
    hold(&mut rt, "island-bookmark-collaboration");
    click(&mut rt, "glance-actions-collaboration");
    settle(&mut rt);
    click(&mut rt, "island-later");
    let order: Vec<_> = items(&rt.state).iter().map(|b| b.id.to_owned()).collect();
    let place = |id| order.iter().position(|x| x == id);
    assert!(place(SPACE) < place(COLLAB), "{order:?}");
}

#[test]
fn phone_stacks_choose_the_right_filter_and_can_be_split_again() {
    let mut rt = screen(fixtures::shelf_glance, 390., 844.);
    rt.update(|s, _| {
        let folder = s.mail.boxes[MAIL].folder.clone();
        links::add(
            s,
            Destination::Mail {
                pane: MAIL.into(),
                folder,
                filter: Filter::Unread,
            },
        );
    });
    settle(&mut rt);
    let id = rt.state.island_dock.glance.saved.links[0].id.clone();
    click(&mut rt, "glance-actions-fixture-mail");
    settle(&mut rt);
    click(&mut rt, "glance-stack");
    settle(&mut rt);
    assert_eq!(group(&rt.state, MAIL), Some("mail"));
    assert!(rt.find(INBOX).is_some());
    let member = format!("glance-member-{id}");
    hold(&mut rt, &member);
    assert_eq!(current(&rt.state), Some(id.as_str()));
    assert!(!is_shown(&rt.state, MAIL));
    click(&mut rt, INBOX);
    settle(&mut rt);
    click(&mut rt, &member);
    settle(&mut rt);
    assert!(is_shown(&rt.state, MAIL));
    assert_eq!(rt.state.mail.boxes[MAIL].filter, Filter::Unread);
    assert!(!shown(&rt.state));
    click(&mut rt, INBOX);
    settle(&mut rt);
    click(&mut rt, "glance-unstack");
    settle(&mut rt);
    assert_eq!(group(&rt.state, MAIL), None);
}

#[test]
fn escape_closes_an_open_list_before_a_field_drops_its_words() {
    fn setup(s: &mut State) {
        fixtures::shelf(s);
        stack_mail(s, &[Filter::Unread]);
        s.island_dock.glance.dismiss();
        s.queued_messages = Some(vec![crate::model::QueuedMessage {
            task: "later".into(),
            text: "Later".into(),
            held: false,
            follow_up: None,
            has_attachments: false,
            receiving: false,
        }]);
    }
    let words = |rt: &Runtime<State>| rt.elements().into_iter().find(|e| e.focused)?.text;
    // A queued message, the name of a Bot and the search of a widget.
    for keys in [
        &["queue-edit-later"][..],
        &["chat-side-toggle", "bot-name-edit"],
        &[
            "island-bookmark-fixture-notion",
            "notion-search/value/input",
        ],
    ] {
        let mut rt = screen(setup, 1280., 860.);
        for key in keys {
            click(&mut rt, key);
            settle(&mut rt);
        }
        press_key(&mut rt, Key::Text("abc".into()));
        let typed = words(&rt);
        assert!(
            typed.as_ref().is_some_and(|w| w.ends_with("abc")),
            "{keys:?}"
        );
        click(&mut rt, INBOX);
        settle(&mut rt);
        assert!(shown(&rt.state), "{keys:?}");
        press_key(&mut rt, Key::Escape);
        assert!(!shown(&rt.state), "{keys:?}");
        assert_eq!(words(&rt), typed, "{keys:?}");
        // The next one is the field's own again.
        press_key(&mut rt, Key::Escape);
        assert_ne!(words(&rt), typed, "{keys:?}");
    }
}

#[test]
fn opening_a_bookmark_alongside_market_needs_only_one_press() {
    for (width, stays) in [(1440., false), (1900., true)] {
        let mut rt = screen(fixtures::shelf, width, 820.);
        click(&mut rt, "market-entry");
        assert!(rt.state.stage.open.is_some());
        assert!(is_shown(&rt.state, BOT));
        click(&mut rt, PULLS);
        assert!(is_shown(&rt.state, GH));
        assert_eq!(rt.state.stage.open.is_some(), stays);
    }
}

#[test]
fn collapsed_owner_shortcuts_keep_the_bookmark_menu() {
    for button in ["space-entry", "usage-entry"] {
        let mut rt = screen(fixtures::shelf, 1180., 780.);
        rt.set_window_pixels(Some((0, 0)));
        rt.update(|s, _| {
            s.owner_bar.push(SPACE.to_owned());
            super::super::collapse(s);
        });
        settle(&mut rt);
        let (x, y) = rt.find(button).unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        settle(&mut rt);
        assert!(rt.find("island-collapse-all").is_none());
        click(&mut rt, "glance-preview");
        settle(&mut rt);
        assert!(rt.state.island_dock.collapsed);
        let [_, top, _, height] = rect(&rt, "widget-glance");
        assert!(top + height <= rect(&rt, "owner-bar")[1], "{button}");
    }
}

#[test]
fn a_stack_that_does_not_fit_scrolls_and_keeps_its_buttons() {
    for (w, h) in [(1180., 520.), (390., 640.)] {
        let mut rt = screen(fixtures::shelf_glance, w, h);
        rt.update(|s, _| {
            // With Space at the foot of the rail, saved folders make a stack of their own.
            s.owner_bar.push(SPACE.to_owned());
            for i in 0..14 {
                let path = format!("mine/{}-{i}", "folder".repeat(12));
                links::add(s, Destination::Folder { path });
            }
            let first = s.island_dock.glance.saved.links[0].id.clone();
            toggle_stack(s, &first);
            s.island_dock.glance.stack = group(s, &first).map(str::to_owned);
        });
        settle(&mut rt);
        let last = &rt.state.island_dock.glance.saved.links[13].id;
        let last = format!("glance-member-{last}");
        let row = last.clone();
        rt.update(move |_, tx| tx.scroll_into_view(row));
        settle(&mut rt);
        let [_, top, _, height] = rect(&rt, "widget-glance");
        let [_, split, _, tall] = rect(&rt, "glance-unstack");
        let [_, y, _, row] = rect(&rt, &last);
        let full = format!("{}-13", "folder".repeat(12));
        let label = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some(&full))
            .expect("stack member label");
        assert!(label.text_cut, "{w}: {:?}", label.rect);
        assert_eq!(label.help, Some(full), "{w}: {:?}", label.rect);
        assert!(top <= y && y + row <= split, "{w}: {y} above {split}");
        assert!(split + tall <= top + height && top + height <= h, "{w}");
    }
}

#[test]
fn a_stack_offers_and_follows_only_what_applies_to_all_of_it() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.set_window_pixels(Some((0, 0)));
    rt.update(|s, _| {
        // With Space at the foot of the rail, saved folders make a stack of their own.
        s.owner_bar.push(SPACE.to_owned());
        links::add(
            s,
            Destination::Repository {
                pane: GH.into(),
                repo: "example/studio".into(),
            },
        );
        for path in ["mine/launch", "mine/notes"] {
            links::add(s, Destination::Folder { path: path.into() });
        }
        toggle_stack(s, GH);
        let folder = s.island_dock.glance.saved.links[1].id.clone();
        toggle_stack(s, &folder);
    });
    settle(&mut rt);
    let folders = key(&rt.state.island_dock.glance.saved.links[1].id);
    // The second time its list is already open.
    for bookmark in [PULLS, PULLS, &folders] {
        let (x, y) = rt.find(bookmark).unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        settle(&mut rt);
        for entry in [
            "glance-preview",
            "glance-stack",
            "island-layouts",
            "island-collapse-all",
        ] {
            assert!(rt.find(entry).is_some(), "{bookmark}: {entry}");
        }
        for entry in [
            "glance-remove",
            "island-rename",
            "island-icon",
            "island-pin",
            "island-popout",
            "island-delete",
        ] {
            assert!(rt.find(entry).is_none(), "{bookmark}: {entry}");
        }
        click(&mut rt, "glance-preview");
        settle(&mut rt);
        assert!(rt.find("glance-chooser").is_some() && current(&rt.state).is_none());
        assert_eq!(expanded(&rt, bookmark), Some(true));
    }

    // Closed, then open: the pane of its first member stays in place.
    for open in [false, true] {
        if open {
            rt.update(|s, _| show(s, GH));
            settle(&mut rt);
        }
        let pane = rt.presented("island-pane-fixture-github");
        let (x, y) = rt.find(PULLS).unwrap();
        rt.pointer_down(x, y);
        for at in [900., 1179.] {
            rt.pointer_move(at, 400.);
            rt.frame(0.);
            assert!(rt.find("dock-drop-indicator").is_none(), "{open} {at}");
            assert!(rt.shared_window_keys().is_empty(), "{open} {at}");
            assert_eq!(rt.presented("island-pane-fixture-github"), pane, "{at}");
        }
        rt.pointer_up(1179., 400.);
        settle(&mut rt);
        assert_eq!(columns(&rt.state).concat().contains(&GH), open);
    }

    // The pane of one member keeps that member's menu, and so does its preview on a phone.
    let [x, y, ..] = rect(&rt, "island-pane-fixture-github");
    rt.secondary_down(x + 40., y + 18.);
    rt.secondary_up(x + 40., y + 18.);
    settle(&mut rt);
    assert!(rt.find("island-rename").is_some());
    let mut rt = screen(fixtures::shelf_glance, 390., 844.);
    rt.update(|s, _| {
        stack_mail(s, &[Filter::Unread]);
        enter(s, MAIL, true);
    });
    settle(&mut rt);
    click(&mut rt, "glance-actions-fixture-mail");
    settle(&mut rt);
    assert!(rt.find("island-rename").is_some());
}

#[test]
fn removing_a_bookmark_from_a_stack_asks_first() {
    for (setup, w, h) in [
        (fixtures::shelf as fn(&mut State), 1180., 780.),
        (fixtures::shelf_glance, 390., 844.),
    ] {
        let mut rt = screen(setup, w, h);
        rt.update(|s, _| stack_mail(s, &[Filter::Unread, Filter::Starred]));
        settle(&mut rt);
        if !shown(&rt.state) {
            click(&mut rt, INBOX);
            settle(&mut rt);
        }
        let id = group_ids(&rt.state, "mail").pop().unwrap();
        let bin = format!("glance-unlink-{id}");
        for (answer, stays) in [
            ("island-popup-close", true),
            ("island-delete-confirm", false),
        ] {
            click(&mut rt, &bin);
            // A refresh of the widgets leaves the question open.
            rt.update(|s, _| sync(s));
            settle(&mut rt);
            assert!(link(&rt.state, &id).is_some(), "removed before the answer");
            click(&mut rt, answer);
            settle(&mut rt);
            assert!(rt.state.island_dock.popup.is_none());
            assert_eq!(link(&rt.state, &id).is_some(), stays, "{answer}");
            assert_eq!(rt.find(&bin).is_some(), stays, "{answer}");
        }
    }
}

#[test]
fn the_question_from_a_stack_list_gives_the_keyboard_to_the_stack() {
    for answer in ["island-popup-close", "island-delete-confirm"] {
        let mut rt = screen(fixtures::shelf, 1180., 780.);
        rt.set_full_keyboard_access(true);
        rt.update(|s, _| {
            stack_mail(s, &[Filter::Unread]);
            super::hold(s, MAIL);
        });
        settle(&mut rt);
        let id = group_ids(&rt.state, "mail").pop().unwrap();
        press_focused(&mut rt, &format!("glance-unlink-{id}"));
        press_focused(&mut rt, answer);
        assert_eq!(focused(&rt).as_deref(), Some(INBOX), "{answer}");
    }
}

#[test]
fn a_list_opened_by_hover_does_not_come_back_after_the_question() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.set_full_keyboard_access(true);
    rt.window_focus(true);
    rt.update(|s, _| stack_mail(s, &[Filter::Unread]));
    settle(&mut rt);
    rest_on(&mut rt, INBOX);
    let id = group_ids(&rt.state, "mail").pop().unwrap();
    // By keyboard, as a pointer on its way to the answer would close the list anyway.
    rt.update(|_, tx| tx.focus(format!("glance-unlink-{id}"), true));
    settle(&mut rt);
    for (key, asked) in [(Key::Text(" ".into()), true), (Key::Escape, false)] {
        rt.key(KeyEvent {
            key,
            mods: Default::default(),
        });
        settle(&mut rt);
        assert_eq!(rt.state.island_dock.popup.is_some(), asked);
    }
    assert!(link(&rt.state, &id).is_some());
    assert!(!shown(&rt.state));
}

#[test]
fn dragging_a_repository_bookmark_hits_only_the_drawn_rail_at_each_zoom() {
    for scale in [80., 100., 115.] {
        let mut rt = screen(fixtures::shelf, 1460., 880.);
        rt.update(|s, _| s.ui_size = scale);
        settle(&mut rt);
        click(&mut rt, PULLS);
        settle(&mut rt);
        let [l, t, w, h] = rect(&rt, "island-shelf");
        for (target, expected) in [(t + h + 50., 0), (t + 0.5 * h, 1)] {
            let (x, y) = rt.find("widget-project-bookmark-r.0").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_move(x + 14., y);
            rt.frame(0.016);
            rt.pointer_move(l + 0.5 * w, target);
            rt.frame(0.016);
            rt.pointer_up(l + 0.5 * w, target);
            settle(&mut rt);
            assert_eq!(
                rt.state.island_dock.glance.saved.links.len(),
                expected,
                "{scale} {target}"
            );
            assert!(rt.state.selected_references().reply.is_none());
        }
        let id = rt.state.island_dock.glance.saved.links[0].id.clone();
        click(&mut rt, &key(&id));
        settle(&mut rt);
        assert_eq!(rows::list(&rt.state, &id, 3).len(), 3);
        assert!(rt.state.repositories.chosen == ["example/studio"]);
        click(&mut rt, "widget-project-bookmark-r.0");
        assert!(rt.state.island_dock.glance.saved.links.is_empty());
    }
}

/// A large iPhone on its side has room for the dock, beside its notch and below its status bar.
#[test]
fn what_is_carried_lands_under_the_finger_inside_a_safe_area() {
    fn window(s: &State, cx: &mut rune::Cx<State>) -> El {
        let [top, _, _, left] = s.hooks.mobile().insets();
        let canvas = el().absolute(left, top).size(1400., 900.);
        let canvas = canvas.child(crate::view::view(s, cx));
        el().w_full().h_full().child(canvas)
    }
    let [plain, inset] = [[0., 0.], [62., 24.]].map(|by| {
        let mut s = bench();
        s.hooks = std::sync::Arc::new(crate::view::tests::SafeArea(by));
        show(&mut s, "fixture-calendar");
        show(&mut s, "fixture-notion");
        let mut rt = Runtime::new(s, window, (1500., 960.), Env::new(false, 1.));
        rt.frame(0.);
        settle(&mut rt);
        let carry = |rt: &mut Runtime<State>, [x, y]: [f32; 2], to: [f32; 2]| {
            rt.pointer_down(x, y);
            rt.pointer_move(x + 8., y);
            rt.frame(0.);
            rt.pointer_move(to[0], to[1]);
            rt.frame(0.);
            let mark = ["dock-sort-indicator", "dock-drop-indicator"]
                .iter()
                .find_map(|key| rt.presented(key))
                .map(|([x, y, w, h], _)| [x - by[0], y - by[1], w, h].map(f32::round));
            rt.pointer_up(to[0], to[1]);
            settle(rt);
            mark
        };
        let center = |rt: &Runtime<State>, key: &str| <[f32; 2]>::from(rt.find(key).unwrap());
        // Past the next bookmark.
        let at = center(&rt, INBOX);
        let sorted = carry(&mut rt, at, [at[0], at[1] + STEP]);
        // Just above the middle of a pane, so above that pane.
        let at = center(&rt, PULLS);
        let [x, y, w, h] = rect(&rt, "island-pane-fixture-calendar");
        let placed = carry(&mut rt, at, [x + 0.5 * w, y + 0.5 * h - 10.]);
        // A pane by its header, back onto the rail.
        let [x, y, ..] = rect(&rt, "island-pane-fixture-notion");
        let at = center(&rt, INBOX);
        let put_away = carry(&mut rt, [x + 40., y + 18.], at);
        // A repository's bookmark key, onto the rail.
        let at = center(&rt, "widget-project-bookmark-r.0");
        let to = center(&rt, INBOX);
        carry(&mut rt, at, to);
        let saved = rt.state.island_dock.glance.saved.links.len();
        let columns = rt.state.island_dock.layout.columns.clone();
        (sorted, placed, put_away, saved, columns)
    });
    assert!(plain.0.is_some() && plain.1.is_some() && plain.2.is_some());
    assert_eq!(plain.3, 1);
    assert_eq!(inset, plain);
}

#[test]
fn open_a_saved_folder_does_not_mutate_or_reveal_an_unavailable_source() {
    let mut s = bench();
    for path in [
        "mine/launch",
        "mine//dir",
        "mine/.private",
        "bots/missing/outputs",
        "company",
        "files/../etc",
    ] {
        links::add(&mut s, Destination::Folder { path: path.into() });
    }
    assert_eq!(s.island_dock.glance.saved.links.len(), 1);
    let id = s.island_dock.glance.saved.links[0].id.clone();
    press(&mut s, &id);
    assert_eq!(s.space.folder(), "mine/launch");
    links::remove(&mut s, &id);
    assert_eq!(s.space.folder(), "mine/launch");
}

#[test]
fn a_saved_inbox_can_be_previewed_and_attached_from_another_folder() {
    use crate::mail_operations::{Folder, MailAction};
    let mut s = bench();
    let b = s.mail.boxes.get_mut(MAIL).unwrap();
    let folder = b.folder.clone();
    b.folders.push(Folder {
        name: folder.clone(),
        label: "Inbox".into(),
        role: Some("inbox".into()),
    });
    let target = Destination::Mail {
        pane: MAIL.into(),
        folder: folder.clone(),
        filter: Filter::Unread,
    };
    links::add(&mut s, target.clone());
    let id = s.island_dock.glance.saved.links[0].id.clone();
    s.mail.boxes.get_mut(MAIL).unwrap().folder = "Archive".into();
    enter(&mut s, &id, true);
    assert!(s.mail.actions.iter().any(
        |a| matches!(a,MailAction::List{scope,filter:Filter::Unread,..} if scope.folder==folder)
    ));
    let row = rows::list(&s, &id, 3).pop().unwrap();
    row.visit(&mut s, &id);
    assert!(shown(&s));
    s.mail.actions.clear();
    row.item.unwrap().add(&mut s);
    assert_eq!(s.mail.boxes[MAIL].folder, "Archive");
    assert!(s.mail.actions.iter().any(|a|matches!(a,MailAction::ToChat{scope,transfer} if scope.folder==folder && transfer.reference.folder==folder)));
    s.mail.actions.clear();
    target.open(&mut s);
    assert_eq!(s.mail.boxes[MAIL].folder, folder);
    assert_eq!(s.mail.boxes[MAIL].filter, Filter::Unread);
}

#[test]
fn previewing_mail_keeps_the_unrelated_mailbox_and_never_requests_a_message_body() {
    let mut s = bench();
    s.mail.activate(Some("elsewhere".into()));
    enter(&mut s, MAIL, true);
    assert_eq!(s.mail.current.as_deref(), Some("elsewhere"));
    assert!(s.mail.boxes[MAIL].letter.is_none());
    assert!(
        !s.mail
            .actions
            .iter()
            .any(|a| matches!(a, crate::mail_operations::MailAction::Letter { .. }))
    );
    let item = rows::list(&s, MAIL, 1).pop().unwrap().item.unwrap();
    item.add(&mut s);
    assert_eq!(s.mail.current.as_deref(), Some("elsewhere"));
    assert!(s.mail.actions.iter().any(
        |a| matches!(a,crate::mail_operations::MailAction::ToChat{scope,..} if scope.island==MAIL)
    ));
}

#[test]
fn kept_mail_rows_follow_the_mailbox_when_its_view_changes() {
    let mut s = bench();
    let folder = s.mail.boxes[MAIL].folder.clone();
    links::add(
        &mut s,
        Destination::Mail {
            pane: MAIL.into(),
            folder,
            filter: Filter::Unread,
        },
    );
    let id = s.island_dock.glance.saved.links[0].id.clone();
    let usable = |s: &State| {
        let rows = rows::cached(s, &id, 3);
        assert!(!rows.is_empty());
        rows.iter().all(|r| r.item.as_ref().unwrap().available(s))
    };
    assert!(usable(&s));
    // The same letters after another folder, filter or search was opened and closed.
    s.mail.boxes.get_mut(MAIL).unwrap().revision += 1;
    assert!(usable(&s));
}

#[test]
fn a_mail_bookmark_refreshes_the_saved_view_once_even_before_the_first_status() {
    use crate::mail_operations::MailAction;
    let mut s = bench();
    s.mail.activate(None);
    s.mail.boxes.remove(MAIL);
    Destination::Mail {
        pane: MAIL.into(),
        folder: "Archive".into(),
        filter: Filter::Unread,
    }
    .open(&mut s);
    assert_eq!(s.mail.actions.len(), 1);
    let selected = s.mail.scope_for(MAIL).unwrap();
    assert_eq!(selected.folder, "Archive");
    assert!(matches!(s.mail.actions.front(), Some(MailAction::Refresh {
        scope, filter: Some(Filter::Unread), q, ..
    }) if *scope == selected && q.is_empty() && scope.address.is_none()));
}

#[test]
fn a_mail_bookmark_replaces_the_queued_preview_of_the_same_mailbox() {
    use crate::mail_operations::MailAction;
    let mut s = bench();
    s.mail.activate(Some(MAIL.into()));
    s.mail.mailbox_mut().unwrap().query = "previous".into();
    s.mail.refresh();
    let stale = s.mail.scope_for(MAIL).unwrap();
    assert!(s.mail.busy_for(MAIL));
    Destination::Mail {
        pane: MAIL.into(),
        folder: "INBOX".into(),
        filter: Filter::Read,
    }
    .open(&mut s);
    let selected = s.mail.scope_for(MAIL).unwrap();
    assert_eq!(s.mail.actions.len(), 1);
    assert_ne!(selected.revision, stale.revision);
    assert!(matches!(s.mail.actions.back(), Some(MailAction::Refresh {
        scope, filter: Some(Filter::Read), q, ..
    }) if *scope == selected && q.is_empty()));
}

#[test]
fn preview_file_name() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    let name = format!("{}.pdf", "report".repeat(16));
    rt.update(|s, _| {
        space::scene_folder(
            s,
            "",
            vec![serde_json::json!({"path":"mine/report.pdf","name":name,"kind":"file","size":42})],
        );
        enter(s, SPACE, true);
    });
    settle(&mut rt);
    let title = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(&name))
        .unwrap();
    assert!(title.text_cut);
    assert_eq!(title.help.as_deref(), Some(name.as_str()));
    let nodes = rt.accessibility_tree().nodes;
    let (_, row) = nodes
        .iter()
        .find(|(_, n)| n.author_id() == Some("glance-row-space-0"))
        .unwrap();
    let expected = format!("{name}, {}, 42 B", tr("文件"));
    assert_eq!(row.label(), Some(expected.as_str()));
}

#[test]
fn preview_shares() {
    let mut s = bench();
    let source = serde_json::json!({"t":"card","p":{"title":"Goals"},"c":[
        {"t":"ring","p":{"label":"A","value":null,"max":4}},
        {"t":"progress","p":{"label":"B","value":8,"max":0}},
        {"t":"ring","p":{"label":"C","value":0,"max":4}},
        {"t":"progress","p":{"label":"D","value":8}}
    ]});
    let bot = s.selected.clone().unwrap();
    s.replies.pins.push(serde_json::json!({
        "kind":"reply","id":"reply-goals","name":"Goals",
        "bot_id":bot,"chat_id":bot,"source":source.to_string()
    }));
    let rows = rows::list(&s, "reply-goals", 4);
    let values: Vec<_> = rows.iter().map(|row| row.end.as_str()).collect();
    assert_eq!(values, ["—", "—", "0/4", "8/100"]);
}

#[test]
fn link_bookmarks_reorder_on_the_rail_and_pinned_reply_cards_preview_live_rows() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.update(|s, _| {
        let folder = s.mail.boxes[MAIL].folder.clone();
        links::add(
            s,
            Destination::Mail {
                pane: MAIL.into(),
                folder,
                filter: Filter::Unread,
            },
        );
        let source = serde_json::json!({
            "t": "card",
            "p": {"title": "Extra spend"},
            "c": [
                {"t": "slider", "p": {"key": "daily", "label": "Per day", "min": 0, "max": 50, "step": 1, "value": 5}},
                {"t": "stat", "p": {"label": "Total", "value": "150 USD"}}
            ]
        });
        let bot = s.selected.clone().unwrap();
        s.replies.pins.push(serde_json::json!({
            "kind": "reply",
            "id": "reply-spend",
            "name": "Extra spend",
            "bot_id": bot,
            "chat_id": bot,
            "source": source.to_string(),
        }));
    });
    settle(&mut rt);
    let link_id = rt.state.island_dock.glance.saved.links[0].id.clone();
    let before: Vec<String> = bookmarks(&rt.state)
        .into_iter()
        .map(|b| b.id.to_owned())
        .collect();
    assert_eq!(before.last().map(String::as_str), Some(link_id.as_str()));
    rt.update(|s, _| move_bookmark(s, &link_id, -1));
    settle(&mut rt);
    let after: Vec<String> = bookmarks(&rt.state)
        .into_iter()
        .map(|b| b.id.to_owned())
        .collect();
    let pos = after.iter().position(|id| id == &link_id).unwrap();
    assert_eq!(pos + 2, after.len());

    rt.update(|s, _| enter(s, "reply-spend", true));
    settle(&mut rt);
    assert!(rt.find("glance-more-reply-spend").is_none());
    assert!(rt.find("glance-row-reply-spend-0").is_some());
    let nodes = rt.accessibility_tree().nodes;
    let (_, total) = nodes
        .iter()
        .find(|(_, n)| n.author_id() == Some("glance-row-reply-spend-1"))
        .unwrap();
    assert_eq!(total.label(), Some("Total, 150 USD"));
    for i in [0, 1] {
        click(&mut rt, &format!("glance-add-reply-spend-{i}"));
        settle(&mut rt);
    }
    let reply = rt.state.selected_references().reply.unwrap();
    let daily = reply.card.as_deref().unwrap();
    assert_eq!(daily.title, "Per day");
    assert!(daily.meta.starts_with('5') && daily.meta.ends_with("\u{2003}Extra spend"));
    assert_eq!(reply.name.as_deref(), Some("Extra spend"));
    assert!(reply.text.contains("Per day: 5"));
    assert_eq!(reply.sources.len(), 1);
    let total = &reply.sources[0];
    assert_eq!(total.card.title, "Total");
    assert_eq!(total.card.meta, "150 USD\u{2003}Extra spend");
    assert_eq!(total.name, "Extra spend");
    assert!(total.text.contains("Total: 150 USD"));
    assert_eq!(
        crate::composition::MessageReply::from_value(&reply.value()).unwrap(),
        reply
    );
}

#[test]
fn a_recent_card_can_tear_off_and_reopen_without_a_second_pin() {
    let mut rt = screen(fixtures::recent_cards, 1440., 900.);
    let handle = "chat-side-pin-20-0";
    let (x, y) = rt.find(handle).unwrap();
    rt.pointer_down(x, y);
    travel(&mut rt, 1450., y);
    rt.pointer_up(1450., y);
    settle(&mut rt);
    assert_eq!(rt.state.replies.pins.len(), 1);
    let pin = rt.state.replies.pins[0].clone();
    assert!(crate::view::island_dock::detached(
        &rt.state,
        pin["id"].as_str().unwrap()
    ));
    assert!(rt.state.replies.preview.is_none());
    click(&mut rt, handle);
    settle(&mut rt);
    assert_eq!(rt.state.replies.pins, [pin]);
}

#[test]
fn pinning_a_recent_card_from_the_member_drawer_dismisses_the_menu() {
    let mut rt = screen(
        |s| {
            fixtures::recent_cards(s);
            s.chat_side = false;
            s.developer = false;
            s.bots[0]["team"] = serde_json::json!({"role":"member","private":false});
        },
        390.,
        844.,
    );
    click(&mut rt, "chat-side-toggle");
    settle(&mut rt);
    assert_eq!(
        rt.state.panel.as_deref(),
        Some(crate::view::conversation::THREAD_MENU)
    );
    click(&mut rt, "chat-side-pin-20-0");
    settle(&mut rt);
    assert!(rt.state.panel.is_none());
    assert_eq!(rt.state.replies.pins.len(), 1);
    let id = rt.state.replies.pins[0]["id"].as_str().unwrap();
    assert!(is_shown(&rt.state, id));
}

#[test]
fn stacking_promotes_real_widget_over_earlier_shortcut_and_moving_preserves_unloaded_ids() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.update(|s, _| {
        let folder = s.mail.boxes[MAIL].folder.clone();
        links::add(
            s,
            Destination::Mail {
                pane: MAIL.into(),
                folder,
                filter: Filter::Unread,
            },
        );
        let link_id = s.island_dock.glance.saved.links[0].id.clone();
        // Order the shortcut ahead of its parent widget and include a temporarily unloaded ID.
        s.island_dock.order = vec![
            link_id.clone(),
            MAIL.into(),
            GH.into(),
            "unloaded-widget".into(),
        ];
        toggle_stack(s, &link_id);
        let visible: Vec<String> = bookmarks(s).into_iter().map(|b| b.id.to_owned()).collect();
        assert!(visible.iter().any(|id| id == MAIL));
        assert!(!visible.iter().any(|id| id == &link_id));
        move_bookmark(s, MAIL, 1);
        assert!(s.island_dock.order.iter().any(|id| id == "unloaded-widget"));
    });
}

#[test]
fn a_fast_double_click_that_closes_a_widget_presses_no_other_key_of_the_rail() {
    // One pane fits. Closing it brings the Bot list back and takes that list's bookmark off
    // the rail, so the keys below move up under the pointer.
    let mut wrong = vec![];
    for (w, h, zoom) in [(800., 700., 100.), (1100., 800., 130.)] {
        for id in ["fixture-notion", USAGE, SPACE] {
            let mut rt = screen(fixtures::shelf, w, h);
            rt.update(|s, _| {
                s.ui_size = zoom;
                if id == SPACE {
                    s.owner_bar.push(SPACE.to_owned());
                }
                s.mail.actions.clear();
                show(s, id);
            });
            settle(&mut rt);
            advance(&mut rt, 60);
            let (x, y) = rt.find(&bookmark_key(&rt.state, id)).unwrap();
            for _ in 0..2 {
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.1);
            }
            settle(&mut rt);
            let s = &rt.state;
            assert!(!is_shown(s, id), "{w} {id}");
            if popup_open(s) {
                wrong.push(format!("{w} at {zoom} %, {id}: New widget opened"));
            }
            if s.stage.open.is_some() {
                wrong.push(format!("{w} at {zoom} %, {id}: the Market opened"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_passing_preview_ends_with_the_rail_it_came_from() {
    // A tiling key makes the window narrow while the pointer rests on the first bookmark.
    let mut wrong = vec![];
    for list in [false, true] {
        for chat in [true, false] {
            let mut rt = screen(fixtures::shelf, 1180., 780.);
            rt.update(|s, _| {
                if list {
                    stack_mail(s, &[Filter::Unread]);
                    s.island_dock.glance.dismiss();
                }
                s.mail.actions.clear();
                if !chat {
                    s.deselect_bot();
                    show(s, "fixture-calendar");
                }
            });
            settle(&mut rt);
            rest_on(&mut rt, INBOX);
            assert!(passing(&rt.state) && shown(&rt.state));
            rt.set_viewport((600., 780.), 1.);
            settle(&mut rt);
            advance(&mut rt, 60);
            assert!(narrow(&rt.state));
            // The pointer goes on in the middle of the page.
            travel(&mut rt, 300., 400.);
            advance(&mut rt, 60);
            settle(&mut rt);
            if shown(&rt.state) {
                let what = if list { "list" } else { "preview" };
                let [x, y, w, h] = rect(&rt, "widget-glance");
                wrong.push(format!(
                    "chat {chat}: the {what} still covers {w}x{h} at {x},{y}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn tab_brings_a_row_of_a_tall_stack_into_view_with_its_whole_ring() {
    let mut cut = vec![];
    for (w, h) in [(1180., 520.), (390., 640.)] {
        let mut rt = screen(fixtures::shelf_glance, w, h);
        rt.set_full_keyboard_access(true);
        rt.update(|s, tx| {
            s.owner_bar.push(SPACE.to_owned());
            for i in 0..14 {
                let path = format!("mine/folder-{i}");
                links::add(s, Destination::Folder { path });
            }
            let first = s.island_dock.glance.saved.links[0].id.clone();
            toggle_stack(s, &first);
            s.island_dock.glance.stack = group(s, &first).map(str::to_owned);
            s.island_dock.glance.held = true;
            tx.focus(format!("glance-member-{first}"), true);
        });
        settle(&mut rt);
        // The list clips at the top of its buttons.
        let [_, edge, _, _] = rect(&rt, "glance-unstack");
        let mut rows = 0;
        loop {
            let key = focused(&rt).unwrap();
            if key == "glance-unstack" {
                break;
            }
            rows += 1;
            let [_, y, _, height] = rect(&rt, &key);
            let below = edge - (y + height);
            if below < crate::theme::RING {
                cut.push(format!("{w}x{h}: {below} pt below {key}"));
            }
            press_key(&mut rt, Key::Tab);
        }
        assert_eq!(rows, 28, "a row and its bin for each of the 14 folders");
    }
    assert!(cut.is_empty(), "{cut:#?}");
}

#[test]
fn space_shows_the_row_that_it_moves_the_keyboard_to() {
    let mut rt = screen(fixtures::shelf_glance, 1180., 520.);
    rt.set_full_keyboard_access(true);
    let mut first = String::new();
    rt.update(|s, _| {
        s.owner_bar.push(SPACE.to_owned());
        for i in 0..14 {
            let path = format!("mine/folder-{i}");
            links::add(s, Destination::Folder { path });
        }
        first = s.island_dock.glance.saved.links[0].id.clone();
        toggle_stack(s, &first);
        s.island_dock.glance.dismiss();
    });
    settle(&mut rt);
    let bookmark = bookmark_key(&rt.state, &first);
    press_focused(&mut rt, &bookmark);
    // Tab goes down the list, which scrolls along, and round to the bookmark again.
    press_key(&mut rt, Key::Tab);
    while focused(&rt).as_deref() != Some(&*bookmark) {
        press_key(&mut rt, Key::Tab);
    }
    assert!(shown(&rt.state));
    press_key(&mut rt, Key::Text(" ".into()));
    advance(&mut rt, 60);
    settle(&mut rt);
    let row = format!("glance-member-{first}");
    assert_eq!(focused(&rt).as_deref(), Some(&*row));
    let all = rt.elements();
    let row = all.iter().find(|e| e.key.as_deref() == Some(&*row));
    let row = row.unwrap();
    assert_eq!(
        row.visible[3], row.rect[3],
        "the row with the keyboard is out of sight at y {}, above the window",
        row.rect[1]
    );
}
