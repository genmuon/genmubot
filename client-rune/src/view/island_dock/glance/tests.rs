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

fn click(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.);
}

fn hold(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_down(x, y);
    rt.frame(0.);
    rt.frame(0.6);
    rt.frame(0.);
    rt.pointer_up(x, y);
    settle(rt);
}

fn travel(rt: &mut Runtime<State>, x: f32, y: f32) {
    rt.pointer_move(x, y);
    rt.frame(0.);
    for _ in 0..15 {
        rt.frame(1. / 60.);
    }
    settle(rt);
}

#[test]
fn crossing_the_glyph_reveals_only_the_caption_then_the_sheet_survives_the_trip_back() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    let base = rect(&rt, "composer");
    let bots = rect(&rt, "island-pane-bots");
    let (x, y) = rt.find(INBOX).unwrap();
    travel(&mut rt, x, y);
    assert!(rect(&rt, INBOX)[2] > RAIL);
    assert!(!shown(&rt.state));
    let (tx, ty) = rt
        .find(&format!("{INBOX}/face/caption/title"))
        .expect("caption");
    travel(&mut rt, tx, ty);
    assert_eq!(current(&rt.state), [MAIL]);
    assert!(rt.find(&format!("{INBOX}/face/caption/title")).is_none());
    assert!(rt.find(&format!("{INBOX}/face/track/extension")).is_none());
    // Passing back across the retracted label keeps the preview alive.
    travel(&mut rt, tx - 4., ty);
    assert_eq!(current(&rt.state), [MAIL]);
    let (px, py) = rt.find("glance-row-fixture-mail-0").unwrap();
    rt.pointer_move(x, y);
    rt.frame(0.01);
    let [left, _, width, _] = rect(&rt, "glance-card-fixture-mail");
    let edge = bots[0] + bots[2];
    assert!((left - bots[0] - 40.0).abs() < 0.5);
    assert!((left + width - rect(&rt, "island-shelf")[0]).abs() < 0.5);
    travel(&mut rt, edge - 2.0, py);
    assert!(shown(&rt.state));
    travel(&mut rt, px, py);
    assert!(shown(&rt.state));
    assert_eq!(bots, rect(&rt, "island-pane-bots"));
    assert_eq!(base, rect(&rt, "composer"));
    travel(&mut rt, 940., 420.);
    assert!(!shown(&rt.state));
    assert_eq!(base, rect(&rt, "composer"));
    click(&mut rt, INBOX);
    assert!(is_shown(&rt.state, MAIL));
}

#[test]
fn a_space_shortcut_keeps_the_path_back_across_the_hidden_name() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    rt.update(|s, _| s.owner_bar.push(SPACE.into()));
    settle(&mut rt);
    let (x, y) = rt.find("space-entry").unwrap();
    travel(&mut rt, x, y);
    let (tx, ty) = rt.find("space-entry/face/caption/title").unwrap();
    travel(&mut rt, tx, ty);
    travel(&mut rt, tx - 3., ty);
    assert_eq!(current(&rt.state), [SPACE]);
    assert!(rt.find("space-entry/linked-tab").is_some());
    travel(&mut rt, 900., 400.);
    assert!(!shown(&rt.state));
}

#[test]
fn a_single_press_opens_the_full_widget_even_during_comparison() {
    for (w, h) in [(1180., 780.), (390., 844.), (320., 568.)] {
        for count in 0..=2 {
            let mut rt = screen(fixtures::shelf, w, h);
            let bot = rt.state.selected.clone().unwrap();
            rt.update(|s, _| {
                if narrow(s) {
                    phone(s);
                }
                if count >= 1 {
                    pin(s, MAIL);
                }
                if count == 2 {
                    pin(s, "fixture-calendar");
                    remember(s);
                }
            });
            settle(&mut rt);
            click(&mut rt, PULLS);
            settle(&mut rt);
            assert!(is_shown(&rt.state, GH), "{w}, pins: {count}");
            assert!(!shown(&rt.state));
            assert!(rt.find("island-pane-fixture-github").is_some());
            if count == 2 {
                assert_eq!(
                    rt.state.island_dock.glance.saved.combinations[&bot],
                    [MAIL, "fixture-calendar"]
                );
            }
        }
    }
}

#[test]
fn a_preview_title_opens_the_same_widget_before_and_after_pinning() {
    for (w, h) in [(1180., 780.), (390., 844.)] {
        for pinned in [false, true] {
            let mut rt = screen(fixtures::shelf_glance, w, h);
            if pinned {
                click(&mut rt, "glance-pin-fixture-mail");
                settle(&mut rt);
            }
            click(&mut rt, "glance-open-fixture-mail");
            settle(&mut rt);
            assert!(is_shown(&rt.state, MAIL));
            assert!(!shown(&rt.state));
        }
    }
}

#[test]
fn minimizing_an_expanded_card_restores_only_its_own_live_deck() {
    for (w, h) in [(1180., 780.), (390., 844.)] {
        let mut rt = screen(fixtures::shelf_compare, w, h);
        let bot = rt.state.selected.clone();
        rt.state.composer = TextEdit::new("unfinished reply");
        click(&mut rt, "glance-expand-fixture-github");
        assert!(rt.find("return-slot-fixture-mail").is_none());
        settle(&mut rt);
        assert!(!shown(&rt.state));
        click(&mut rt, PULLS);
        settle(&mut rt);
        click(&mut rt, "island-minimize-fixture-github");
        settle(&mut rt);
        assert_eq!(current(&rt.state), [MAIL, GH]);
        assert_eq!(bot, rt.state.selected);
        assert_eq!(rt.state.composer.text, "unfinished reply");
        assert!(rt.find("glance-row-fixture-github-0").is_some());
        click(&mut rt, "glance-open-fixture-github");
        settle(&mut rt);
        rt.update(|s, _| {
            s.island_dock.glance.change_view(Some("other"));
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
fn rear_hover_links_to_its_bookmark_without_moving_the_hit_region() {
    let mut rt = screen(fixtures::shelf_compare, 1180., 780.);
    let edge = "glance-front-fixture-mail";
    let hit = rect(&rt, edge);
    let front = rect(&rt, "glance-surface");
    let (x, y) = rt.find(edge).unwrap();
    travel(&mut rt, x, y);
    assert!(rt.find(&format!("{INBOX}/linked-tab")).is_some());
    assert_eq!(rect(&rt, edge), hit);
    assert_eq!(rect(&rt, "glance-surface"), front);
    assert!(rect(&rt, "glance-back-glass")[0] < hit[0]);
    travel(&mut rt, 900., 500.);
    assert!(rt.find(&format!("{INBOX}/linked-tab")).is_none());
    assert_eq!(current(&rt.state), [MAIL, GH]);
}

#[test]
fn hold_pin_and_borrow_a_third_slot_without_moving_the_conversation() {
    let mut rt = screen(fixtures::shelf, 1180., 780.);
    let mail = rect(&rt, INBOX);
    let chat = rect(&rt, "chat-surface");
    hold(&mut rt, INBOX);
    assert_eq!(current(&rt.state), [MAIL]);
    assert!(!is_shown(&rt.state, MAIL));
    click(&mut rt, "glance-pin-fixture-mail");
    settle(&mut rt);
    let (x, y) = rt.find(PULLS).unwrap();
    travel(&mut rt, x, y);
    let (x, y) = rt.find(&format!("{PULLS}/face/caption/title")).unwrap();
    travel(&mut rt, x, y);
    assert_eq!(current(&rt.state), [MAIL, GH]);
    click(&mut rt, "glance-pin-fixture-github");
    settle(&mut rt);
    assert_eq!(current(&rt.state), [MAIL, GH]);
    assert!(rt.state.island_dock.glance.saved.combinations.is_empty());
    click(&mut rt, "glance-remember");
    hold(&mut rt, "island-bookmark-fixture-calendar");
    assert_eq!(current(&rt.state), ["fixture-calendar"]);
    click(&mut rt, "glance-close-fixture-calendar");
    settle(&mut rt);
    assert_eq!(current(&rt.state), [MAIL, GH]);
    assert_eq!(mail, rect(&rt, INBOX));
    assert_eq!(chat, rect(&rt, "chat-surface"));
    let bot = rt.state.selected.clone().unwrap();
    rt.update(|s, _| s.island_dock.glance.change_view(Some("other")));
    assert!(current(&rt.state).is_empty());
    rt.update(|s, _| s.island_dock.glance.change_view(Some(&bot)));
    assert_eq!(current(&rt.state), [MAIL, GH]);
    rt.update(|s, _| {
        assert!(escape(s));
    });
    assert!(current(&rt.state).is_empty());
    assert_eq!(
        rt.state.island_dock.glance.saved.combinations[&bot],
        [MAIL, GH]
    );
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
    assert_eq!(current(&rt.state), [MAIL]);
    assert!(!is_shown(&rt.state, MAIL));
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Default::default(),
    });
    settle(&mut rt);
    assert!(!shown(&rt.state));
}

#[test]
fn the_horizontal_pair_spans_the_widget_and_only_the_exposed_edge_switches() {
    for (w, h) in [(1180., 780.), (320., 568.), (390., 844.)] {
        let mut rt = screen(fixtures::shelf_compare, w, h);
        rt.update(|s, _| s.island_dock.panel.right = PANEL_GAP + resize::MIN_WIDTH);
        settle(&mut rt);
        let bot = rt.state.selected.clone().unwrap();
        click(&mut rt, "glance-remember");
        settle(&mut rt);
        for (id, back) in [(GH, MAIL), (MAIL, GH), (GH, MAIL)] {
            let [x, _, width, _] = rect(&rt, "widget-glance");
            let [left, y, card, height] = rect(&rt, &format!("glance-card-{id}"));
            let [bx, by, bw, bh] = rect(&rt, &format!("glance-rear-{back}"));
            let inset = left - x;
            let [tx, ty, tw, th] = rect(&rt, &format!("glance-front-{back}"));
            assert!((inset - if w > 600. { 40. } else { 32. }).abs() < 0.5);
            assert!((bx - x).abs() < 0.5 && (left + card - x - width).abs() < 0.5);
            assert!(bx < left && bx + bw > left && by >= y && by + bh <= y + height + 0.5);
            assert!((tx - bx).abs() < 0.5 && (tw - inset).abs() < 0.5);
            assert!(ty >= y && th >= 32. && ty + th <= y + height + 0.5);
            if w > 600. {
                assert!((left + card - rect(&rt, "island-shelf")[0]).abs() < 0.5);
            }
            let [rx, _, rw, _] = rect(&rt, "glance-remember");
            assert!(rx >= left && rx + rw <= left + card + 0.5);
            assert!(rt.find(&format!("glance-open-{back}")).is_none());
            assert!(rt.find(&format!("glance-row-{back}-0")).is_none());
            assert!(rt.find(&format!("glance-row-{id}-0")).is_some());
            for key in ["open", "expand", "close"] {
                let [cx, _, cw, _] = rect(&rt, &format!("glance-{key}-{id}"));
                assert!(cw > 0.0 && cx >= left && cx + cw <= left + card + 0.5);
            }
            rt.pointer_down(left - 4.0, ty + th * 0.5);
            rt.pointer_up(left - 4.0, ty + th * 0.5);
            for _ in 0..16 {
                rt.frame(1.0 / 60.0);
                let [sx, _, sw, _] = rect(&rt, "glance-surface");
                assert!((sx + sw - x - width).abs() < 0.5);
            }
            settle(&mut rt);
            assert_eq!(rt.state.selected.as_ref(), Some(&bot));
            assert_eq!(
                rt.state.island_dock.glance.saved.combinations[&bot],
                [MAIL, GH]
            );
        }
        rt.update(|s, _| enter(s, "fixture-calendar", true));
        settle(&mut rt);
        click(&mut rt, "glance-close-fixture-calendar");
        settle(&mut rt);
        assert!(rt.find("glance-row-fixture-mail-0").is_some());
        click(&mut rt, "glance-close-fixture-mail");
        settle(&mut rt);
        assert_eq!(current(&rt.state), [GH]);
        assert!(rt.find("glance-row-fixture-github-0").is_some());
    }
}

#[test]
fn the_preview_overlay_tracks_the_full_widget_edges() {
    for (w, h) in [(1180., 780.), (390., 844.)] {
        let mut rt = screen(fixtures::shelf, w, h);
        if narrow(&rt.state) {
            rt.update(|s, _| phone(s));
            settle(&mut rt);
        }
        click(&mut rt, INBOX);
        settle(&mut rt);
        let [x, _, width, _] = rect(&rt, "island-pane-fixture-mail");
        rt.update(|s, _| {
            pin(s, MAIL);
            pin(s, GH);
        });
        settle(&mut rt);
        let [left, _, _, _] = rect(&rt, "glance-rear-fixture-mail");
        let [front, _, card, _] = rect(&rt, "glance-card-fixture-github");
        assert!(
            (left - x).abs() < 0.5 && (front + card - x - width).abs() < 0.5,
            "{w}: pane {x} + {width}, pair {left} to {front} + {card}"
        );
        if !narrow(&rt.state) {
            assert!((front + card - rect(&rt, "island-shelf")[0]).abs() < 0.5);
        }
    }
}

#[test]
fn a_keyboard_switch_keeps_the_promoted_title_focused() {
    let mut rt = screen(fixtures::shelf_compare, 1180., 780.);
    rt.set_full_keyboard_access(true);
    rt.update(|_, tx| tx.focus("glance-front-fixture-mail", true));
    settle(&mut rt);
    for step in 0..2 {
        rt.key(KeyEvent {
            key: Key::Text(" ".into()),
            mods: Default::default(),
        });
        settle(&mut rt);
        if step == 0 {
            assert_eq!(current(&rt.state), [GH, MAIL]);
            assert!(!is_shown(&rt.state, MAIL));
        }
    }
    assert!(is_shown(&rt.state, MAIL));
}

#[test]
fn a_short_window_keeps_the_front_controls_inside_the_preview_budget() {
    let rt = screen(fixtures::shelf_compare, 390., 240.);
    let [_, y, _, h] = rect(&rt, "widget-glance");
    let [_, top, _, height] = rect(&rt, "glance-close-fixture-github");
    assert!(rt.find("glance-front-fixture-mail").is_some());
    assert!(
        h <= 64.5 && top >= y && top + height <= y + h,
        "{h}: {y} {top} {height}"
    );
    assert_eq!(current(&rt.state), [MAIL, GH]);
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
            "glance-rear-fixture-mail",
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
    let mut rt = screen(fixtures::shelf_compare, 1180., 780.);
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
    let mut rt = screen(fixtures::shelf_compare, 1180., 780.);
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
        assert!((slot[0]..slot[0] + RAIL).contains(&final_pos[0]));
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
        pin(s, MAIL);
        let other = s.island_dock.glance.saved.links[0].id.clone();
        pin(s, &other);
        toggle_stack(s, MAIL);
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
    assert_eq!(current(&rt.state), [MAIL]);
    assert!(rt.find("island-shelf").is_some());
    hold(&mut rt, PULLS);
    assert_eq!(current(&rt.state), [GH]);
    assert_eq!(rt.state.selected, bench().selected);
    click(&mut rt, "glance-close-fixture-github");
    settle(&mut rt);
    assert!(rt.find("widget-glance").is_none());
    assert!(rt.find("island-shelf").is_none());
}

#[test]
fn dragging_a_row_uses_the_same_draft_target_and_never_follows_a_chat_switch() {
    for change in [false, true] {
        let mut rt = screen(fixtures::shelf_compare, 1180., 780.);
        let (x, y) = rt.find("glance-row-fixture-github-0").unwrap();
        let (cx, cy) = rt.find("composer").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_move(x + 12., y);
        rt.frame(0.016);
        assert!(rt.state.chat_carry.is_some());
        if change {
            rt.update(|s, _| s.chat_view += 1);
        }
        rt.pointer_move(cx, cy);
        rt.frame(0.016);
        rt.pointer_up(cx, cy);
        settle(&mut rt);
        assert!(rt.state.chat_carry.is_none());
        assert_eq!(rt.state.selected_references().reply.is_some(), !change);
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
    assert_eq!(current(&rt.state), [id.as_str()]);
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
