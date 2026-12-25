//! CardWindow: settings, a letter, a file of the space, an attachment and a remote screen open as
//! one kind of card over the window. Its size is a share of the window, drawn for a 1180 × 800
//! window at 100%: it grows and shrinks with the window and with UI size, keeping at least
//! 480 × 360 and 16pt from every edge. Its edges and corners resize it, settings can be dragged
//! by any bare part, and what was set holds for that card until the app quits. On a phone it is
//! a sheet risen from the bottom instead.
use super::connector_widget::{notion, pull};
use super::{mail, panels, space};
use crate::model::State;
use crate::theme::{FocusHalo as _, tr};
use rune::{Cursor, El, Key, Phase, el};
use rune_kit::Kit;

pub(crate) const MARGIN: f32 = 16.0;
const MIN: [f32; 2] = [480.0, 360.0];
/// Settings has its pages' list, a page and often a list in the page side by side.
const SETTINGS_MIN: [f32; 2] = [720.0, 480.0];
/// The window the base sizes are drawn for, in pixels at 100%.
const REFERENCE: [f32; 2] = [1180.0, 800.0];
/// A grip reaches 6pt out past the card's edge and only 2pt into it, clear of the scrollbar
/// the card's content keeps 2pt in from its edge; a corner's grip is 10 square.
pub(super) const OUT: f32 = 6.0;
const IN: f32 = 2.0;
const CORNER: f32 = 10.0;

/// Which card a panel opens, and that card's size in the reference window; `None` for dialogs.
pub(super) fn base(s: &State, panel: &str) -> Option<(&'static str, [f32; 2])> {
    Some(if panels::is_settings_page(panel) {
        ("settings", [760.0, 560.0])
    } else if panel == "bot-settings" {
        ("bot-settings", [760.0, 560.0])
    } else if panel == mail::CARD {
        (mail::CARD, [720.0, 760.0])
    } else if panel == pull::CARD {
        (pull::CARD, [720.0, 760.0])
    } else if panel == super::bot_exchange::CARD {
        (super::bot_exchange::CARD, [720.0, 760.0])
    } else if panel == notion::CARD {
        (notion::CARD, [720.0, 760.0])
    } else if panel == super::connector_widget::calendar::CARD {
        (
            super::connector_widget::calendar::CARD,
            super::connector_widget::calendar::preferred_size(s),
        )
    } else if panel == space::CARD {
        let width = space::card_width(s);
        // A table and a page keep their own sizes: one is wide, the other reads in a column.
        (
            if width > 720.0 {
                "space-wide"
            } else {
                space::CARD
            },
            [width, 760.0],
        )
    } else if matches!(panel, "content" | panels::screen::PAGE) {
        ("content", [980.0, 760.0])
    } else if panel == super::stage::CARD {
        // The dashboard's four figures side by side, its chart beside a breakdown; the chat's
        // words still show under it, for a record dragged off it.
        (super::stage::CARD, super::stage::DEFAULT_SIZE)
    } else if panel == super::stage::MARKET_CARD {
        (super::stage::MARKET_CARD, super::stage::DEFAULT_SIZE)
    } else {
        return None;
    })
}

/// The least a card can be, when the window has the room.
pub(super) fn floor(panel: &str) -> [f32; 2] {
    if panel == super::connector_widget::calendar::CARD {
        return [MIN[0], 180.0];
    }
    if panels::is_settings_page(panel)
        || matches!(
            panel,
            "bot-settings" | super::stage::CARD | super::stage::MARKET_CARD
        )
    {
        SETTINGS_MIN
    } else {
        MIN
    }
}

/// A length between the floor and the room there is; the room wins when the window is small.
fn fit(value: f32, floor: f32, room: f32) -> f32 {
    value.max(floor.min(room)).min(room)
}

/// Where a card sits, as left, top, width and height in the window's points.
pub(super) fn frame(
    s: &State,
    panel: &str,
    [width, height]: [f32; 2],
    zoom: f32,
) -> Option<[f32; 4]> {
    let (name, [w, h]) = base(s, panel)?;
    let room = [
        (width - 2.0 * MARGIN).max(0.0),
        (height - 2.0 * MARGIN).max(0.0),
    ];
    if s.card_full && matches!(panel, "content" | space::CARD | panels::screen::PAGE) {
        return Some([MARGIN, MARGIN, room[0], room[1]]);
    }
    let [cx, cy, fw, fh] =
        s.card_boxes
            .get(name)
            .copied()
            .unwrap_or([0.5, 0.5, w / REFERENCE[0], h / REFERENCE[1]]);
    let floor = floor(panel);
    let w = fit(fw * width * zoom, floor[0], room[0]);
    let mut h = fit(fh * height * zoom, floor[1], room[1]);
    if s.hooks.navigation().account_pay_open(s) {
        // The ways to pay and the pay page under them: room for the page to fit whole.
        h = h.max(760.0_f32.min(room[1]));
    }
    let left = (cx * width - w / 2.0).clamp(MARGIN, (width - MARGIN - w).max(MARGIN));
    let top = (cy * height - h / 2.0).clamp(MARGIN, (height - MARGIN - h).max(MARGIN));
    // Whole points, so the edges stay sharp.
    Some([left, top, w, h].map(f32::round))
}

/// Keeps a card at `rect`, as shares of the window, so it scales with the window from now on.
fn keep(
    s: &mut State,
    panel: &str,
    [left, top, w, h]: [f32; 4],
    [width, height]: [f32; 2],
    zoom: f32,
) {
    if let Some((name, _)) = base(s, panel) {
        let share = [
            (left + w / 2.0) / width,
            (top + h / 2.0) / height,
            w / (width * zoom),
            h / (height * zoom),
        ];
        s.card_boxes.insert(name.to_owned(), share);
    }
}

/// Dragging settings, Company or Market by a bare part moves it; a press on a key, field or list
/// goes to that one, and dragging on its words selects them. The other cards stay put: dragging in
/// a letter or a page selects its words.
pub(super) fn drag(card: El, panel: &str, rect: [f32; 4], window: [f32; 2], zoom: f32) -> El {
    if !panels::is_settings_page(panel)
        && !matches!(
            panel,
            "bot-settings" | super::stage::CARD | super::stage::MARKET_CARD
        )
    {
        return card;
    }
    let panel = panel.to_owned();
    super::readable::words_before_drag(card).on_drag(move |s: &mut State, drag, tx| {
        if drag.phase == Phase::Down {
            s.card_grab = rect;
            return;
        }
        let [left, top, w, h] = if drag.phase == Phase::Up && drag.cancelled() {
            s.card_grab
        } else {
            let [left, top, w, h] = s.card_grab;
            [left + drag.dx / zoom, top + drag.dy / zoom, w, h]
        };
        keep(s, &panel, [left, top, w, h], window, zoom);
        tx.instant();
    })
}

/// The rect after pulling the edges a grip holds by `dx`, `dy`, kept inside the window and
/// no smaller than the floor.
fn pulled(
    [left, top, w, h]: [f32; 4],
    [x, y]: [i8; 2],
    [dx, dy]: [f32; 2],
    [width, height]: [f32; 2],
    least: [f32; 2],
) -> [f32; 4] {
    let axis = |start: f32, size: f32, side: i8, by: f32, window: f32, floor: f32| {
        let end = start + size;
        let floor = floor.min(size);
        match side {
            -1 => {
                let start = (start + by).clamp(MARGIN.min(start), end - floor);
                (start, end - start)
            }
            1 => {
                let end = (end + by).clamp(start + floor, (window - MARGIN).max(end));
                (start, end - start)
            }
            _ => (start, size),
        }
    };
    let (left, w) = axis(left, w, x, dx, width, least[0]);
    let (top, h) = axis(top, h, y, dy, height, least[1]);
    [left, top, w, h]
}

const GRIPS: [([i8; 2], &str); 8] = [
    ([-1, 0], "左"),
    ([1, 0], "右"),
    ([0, -1], "上"),
    ([0, 1], "下"),
    ([-1, -1], ""),
    ([1, -1], ""),
    ([-1, 1], ""),
    ([1, 1], ""),
];

/// The card at `rect` with its grips around it, in one frame reaching 6pt past the card on
/// every side: the frame is what is modal, so a press on a grip outside the card keeps it open.
pub(super) fn hold(
    card: El,
    s: &State,
    k: &Kit,
    panel: &str,
    rect: [f32; 4],
    window: [f32; 2],
    zoom: f32,
) -> El {
    let [left, top, w, h] = rect;
    el().absolute(left - OUT, top - OUT)
        .size(w + 2.0 * OUT, h + 2.0 * OUT)
        // The frame carries the entrance; the card inside it holds still in it.
        .child(
            card.absolute(OUT, OUT)
                .size(w, h)
                .transition(rune::Transition::none()),
        )
        .children(grips(s, k, panel, rect, window, zoom))
}

/// The card's edges and corners, mostly outside its rim so a scrollbar at its edge still
/// scrolls; placed in [`hold`]'s frame, whose origin is 6pt above and left of the card. An
/// edge is a ResizeHandle: a 4 × 40 bar lit under the pointer or focus, named and moved by the
/// arrow keys (Shift for 40pt); a corner pulls two edges.
fn grips(s: &State, k: &Kit, panel: &str, rect: [f32; 4], window: [f32; 2], zoom: f32) -> Vec<El> {
    if s.card_full && matches!(panel, "content" | space::CARD | panels::screen::PAGE) {
        return Vec::new();
    }
    let [_, _, w, h] = rect;
    let least = floor(panel);
    let name = if panels::is_settings_page(panel) {
        "设置"
    } else if panel == "bot-settings" {
        "Bot 设置"
    } else if panel == mail::CARD {
        "邮件"
    } else if panel == space::CARD {
        "资料空间"
    } else if panel == "content" {
        "附件预览"
    } else if panel == pull::CARD {
        "PR"
    } else if panel == super::bot_exchange::CARD {
        "对话"
    } else if panel == notion::CARD {
        "Notion"
    } else if panel == super::connector_widget::calendar::CARD {
        "日历"
    } else if panel == super::stage::CARD {
        "公司"
    } else if panel == super::stage::MARKET_CARD {
        "市场"
    } else {
        "远程屏幕"
    };
    GRIPS
        .into_iter()
        .map(|([x, y], edge)| {
            // Along an edge from corner to corner; across it, from 6 outside to 2 inside.
            let corner = x != 0 && y != 0;
            let across = if corner { CORNER } else { OUT + IN };
            let place = |side: i8, size: f32| match side {
                -1 => (-OUT, across),
                1 => (size - IN, across),
                _ => (CORNER - OUT, (size - 2.0 * (CORNER - OUT)).max(0.0)),
            };
            let (gx, gw) = place(x, w);
            let (gy, gh) = place(y, h);
            let (gx, gy) = (gx + OUT, gy + OUT);
            let owner = panel.to_owned();
            let mut grip = el()
                .key(format!("card-resize-{panel}-{x}{y}"))
                .absolute(gx, gy)
                .size(gw, gh)
                .cursor(if corner {
                    Cursor::Move
                } else if x != 0 {
                    Cursor::ResizeColumn
                } else {
                    Cursor::ResizeRow
                })
                .on_drag(move |s: &mut State, drag, tx| {
                    if drag.phase == Phase::Down {
                        s.card_grab = rect;
                        return;
                    }
                    let to = if drag.phase == Phase::Up && drag.cancelled() {
                        s.card_grab
                    } else {
                        pulled(
                            s.card_grab,
                            [x, y],
                            [drag.dx / zoom, drag.dy / zoom],
                            window,
                            least,
                        )
                    };
                    keep(s, &owner, to, window, zoom);
                    tx.instant();
                });
            if corner {
                // The edges have the names and take the arrow keys; the corner is the pointer's.
                return grip.a11y_hidden();
            }
            let bar = super::parts::resize_bar(k, x != 0, false);
            let (bw, bh) = if x != 0 { (4.0, 40.0) } else { (40.0, 4.0) };
            // The bar is centred on the card's edge, as ResizeHandle is on any edge.
            let on_edge = |side: i8, long: f32, thick: f32| match side {
                -1 => OUT - thick / 2.0,
                1 => IN - thick / 2.0,
                _ => (long - thick) / 2.0,
            };
            let bx = on_edge(x, gw, bw);
            let by = on_edge(y, gh, bh);
            let owner = panel.to_owned();
            let (value, across) = if x != 0 {
                (w, window[0])
            } else {
                (h, window[1])
            };
            grip = grip
                .hover_group()
                .range_value(f64::from(value), 0.0, f64::from(across))
                .child(bar.absolute(bx, by))
                .role("separator")
                .label(genmubot_client_core::i18n::t(
                    "调整{0}{1}边",
                    &[&tr(name), &tr(edge)],
                ))
                .focusable(true)
                .focus_halo(k, crate::theme::radius::XS)
                .on_key(move |s: &mut State, event, tx| {
                    let step = if event.mods.shift { 40.0 } else { 10.0 };
                    let by = match event.key {
                        Key::Left if x != 0 => [-step, 0.0],
                        Key::Right if x != 0 => [step, 0.0],
                        Key::Up if y != 0 => [0.0, -step],
                        Key::Down if y != 0 => [0.0, step],
                        _ => return false,
                    };
                    keep(
                        s,
                        &owner,
                        pulled(rect, [x, y], by, window, least),
                        window,
                        zoom,
                    );
                    tx.instant();
                    true
                });
            grip
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_is_a_share_of_the_window_and_keeps_a_pulled_size_as_one() {
        let mut s = State::default();
        let small = [1180.0, 800.0];
        let large = [1770.0, 1200.0];
        assert_eq!(
            frame(&s, "settings", small, 1.0),
            Some([210.0, 120.0, 760.0, 560.0])
        );
        // A window half as big again: the card is too, still in the middle.
        assert_eq!(
            frame(&s, "settings", large, 1.0),
            Some([315.0, 180.0, 1140.0, 840.0])
        );
        let [_, _, w, _] = frame(&s, "settings", [944.0, 640.0], 1.25).unwrap();
        assert_eq!(w * 1.25, 950.0);
        // The right edge pulled out 40: kept, then grown with the window.
        let rect = pulled(
            [210.0, 120.0, 760.0, 560.0],
            [1, 0],
            [40.0, 0.0],
            small,
            SETTINGS_MIN,
        );
        keep(&mut s, "providers", rect, small, 1.0);
        assert_eq!(
            frame(&s, "settings", small, 1.0),
            Some([210.0, 120.0, 800.0, 560.0])
        );
        assert_eq!(
            frame(&s, "account", large, 1.0),
            Some([315.0, 180.0, 1200.0, 840.0])
        );
        // Dialogs are not cards.
        assert_eq!(frame(&s, "new-bot", small, 1.0), None);
    }

    #[test]
    fn a_pull_stops_at_the_floor_and_the_window_margin() {
        let window = [1180.0, 800.0];
        let card = [210.0, 120.0, 760.0, 560.0];
        // The right edge out by 40: only the width changes.
        assert_eq!(
            pulled(card, [1, 0], [40.0, 0.0], window, MIN),
            [210.0, 120.0, 800.0, 560.0]
        );
        // The top-left corner in by a lot: the far edges stay, the size stops at the floor.
        assert_eq!(
            pulled(card, [-1, -1], [600.0, 600.0], window, MIN),
            [490.0, 320.0, 480.0, 360.0]
        );
        // Out past the window: 16pt short of each edge.
        assert_eq!(
            pulled(card, [1, 1], [900.0, 900.0], window, MIN),
            [210.0, 120.0, 954.0, 664.0]
        );
    }

    #[test]
    fn remote_screen_card_toggles_fullscreen_and_preserves_default_size() {
        let mut s = State::default();
        let window = [1180.0, 800.0];
        assert_eq!(
            frame(&s, panels::screen::PAGE, window, 1.0),
            Some([100.0, 20.0, 980.0, 760.0])
        );
        s.card_full = true;
        assert_eq!(
            frame(&s, panels::screen::PAGE, window, 1.0),
            Some([MARGIN, MARGIN, 1180.0 - 2.0 * MARGIN, 800.0 - 2.0 * MARGIN])
        );
    }

    #[test]
    fn market_card_registers_drag_and_localized_resize_grips() {
        let s = State::default();
        let window = [1280.0, 860.0];
        assert!(
            frame(&s, crate::view::stage::MARKET_CARD, window, 1.0).is_some(),
            "MARKET_CARD must have a card frame"
        );
        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                let window = [1280.0, 860.0];
                let rect = frame(s, crate::view::stage::MARKET_CARD, window, 1.0).unwrap();
                let k = crate::theme::kit(false);
                let body = drag(
                    rune::el().size(rect[2], rect[3]),
                    crate::view::stage::MARKET_CARD,
                    rect,
                    window,
                    1.0,
                );
                let grip_list = grips(s, &k, crate::view::stage::MARKET_CARD, rect, window, 1.0);
                rune::el()
                    .size(window[0], window[1])
                    .child(body.absolute(rect[0], rect[1]))
                    .children(grip_list)
            },
            (window[0], window[1]),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| { e.label.as_deref().is_some_and(|l| l.contains("市场")) })
        );
    }
}
