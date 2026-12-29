//! CardWindow: settings, a letter, a file of the space, an attachment and a remote screen open as
//! one kind of card over the window. Its size is a share of the window, drawn for a 1180 × 800
//! window at 100%: it grows and shrinks with the window and with UI size, keeping at least
//! 480 × 360 and 16pt from every edge. Its edges and corners resize it, settings can be dragged
//! by any bare part, and what was set holds for that card until the app quits. On a phone it is
//! a sheet risen from the bottom instead.
use super::connector_widget::{calendar, notion, pull};
use super::{bot_exchange, content, mail, panels, space, stage};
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
/// The ways to pay and the pay page under them: room for the page to fit whole.
pub(super) const PAY_HEIGHT: f32 = 760.0;

/// One description for the inline sheet, native host and phone. A reader gets
/// selection and its optional external link without a separate menu registry.
type Reader = fn(&State, &Kit, f32) -> El;
type External = (&'static str, fn(&State) -> Option<String>);

#[derive(Clone, Copy)]
pub(super) struct Card {
    key: &'static str,
    pub title: &'static str,
    size: fn(&State) -> [f32; 2],
    pub min: [f32; 2],
    pub reader: Option<Reader>,
    pub close: Option<fn(&mut State)>,
    pub link: Option<External>,
    pub pinned: bool,
    pub fullscreen: bool,
    bare_drag: bool,
}

impl Card {
    pub fn geometry(self, s: &State) -> (&'static str, [f32; 2]) {
        let size = (self.size)(s);
        // Keep a separate placement for a table and a page in the same reader.
        let key = if self.key == space::CARD && size[0] > 720.0 {
            "space-wide"
        } else {
            self.key
        };
        (key, size)
    }
}

/// Non-card dialogs keep their existing intrinsic sizing and navigation.
pub(super) fn get(panel: &str) -> Option<Card> {
    let reader = |key, title, render: Reader, close: Option<fn(&mut State)>| Card {
        key,
        title,
        size: |_| [720.0, 760.0],
        min: MIN,
        reader: Some(render),
        close,
        link: None,
        pinned: false,
        fullscreen: false,
        bare_drag: false,
    };
    let settings = Card {
        key: "settings",
        title: "设置",
        size: |_| [760.0, 560.0],
        min: SETTINGS_MIN,
        reader: None,
        close: None,
        link: None,
        pinned: false,
        fullscreen: false,
        bare_drag: true,
    };
    Some(match panel {
        "bot-settings" => Card {
            key: "bot-settings",
            title: "Bot 设置",
            ..settings
        },
        stage::CARD => Card {
            key: stage::CARD,
            title: "公司",
            size: |_| stage::DEFAULT_SIZE,
            ..settings
        },
        stage::MARKET_CARD => Card {
            key: stage::MARKET_CARD,
            title: "市场",
            size: |_| stage::DEFAULT_SIZE,
            ..settings
        },
        mail::CARD => Card {
            pinned: true,
            ..reader(mail::CARD, "邮件", mail::card, Some(mail::close_card))
        },
        pull::CARD => Card {
            link: Some(("在 GitHub 打开", pull::link)),
            ..reader(
                pull::CARD,
                "PR",
                |s, k, _| pull::card(s, k),
                Some(pull::close),
            )
        },
        notion::CARD => Card {
            link: Some(("在 Notion 打开", notion::link)),
            ..reader(
                notion::CARD,
                "Notion",
                |s, k, _| notion::card(s, k),
                Some(notion::close),
            )
        },
        calendar::CARD => Card {
            link: Some(("在 Google 日历打开", calendar::link)),
            size: calendar::preferred_size,
            min: [MIN[0], 180.0],
            ..reader(
                calendar::CARD,
                "Google 日历",
                |s, k, _| calendar::card(s, k),
                Some(calendar::close),
            )
        },
        bot_exchange::CARD => reader(
            bot_exchange::CARD,
            "对话",
            |s, k, _| bot_exchange::card(s, k),
            None,
        ),
        space::CARD => Card {
            size: |s| [space::card_width(s), 760.0],
            pinned: true,
            fullscreen: true,
            ..reader(
                space::CARD,
                "资料空间",
                |s, k, _| space::card(s, k),
                Some(space::close_card),
            )
        },
        "content" => Card {
            size: |_| [980.0, 760.0],
            pinned: true,
            fullscreen: true,
            ..reader(
                "content",
                "附件预览",
                |s, k, _| content::panel(s, k),
                Some(content::close),
            )
        },
        panels::screen::PAGE => Card {
            key: panels::screen::PAGE,
            title: "远程屏幕",
            size: |_| [980.0, 760.0],
            min: MIN,
            pinned: true,
            fullscreen: true,
            bare_drag: false,
            ..settings
        },
        _ if panels::is_settings_page(panel) => settings,
        _ => return None,
    })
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
    let spec = get(panel)?;
    let (name, [w, h]) = spec.geometry(s);
    let room = [
        (width - 2.0 * MARGIN).max(0.0),
        (height - 2.0 * MARGIN).max(0.0),
    ];
    if s.card_full && spec.fullscreen {
        return Some([MARGIN, MARGIN, room[0], room[1]]);
    }
    let [cx, cy, fw, fh] =
        s.card_boxes
            .get(name)
            .copied()
            .unwrap_or([0.5, 0.5, w / REFERENCE[0], h / REFERENCE[1]]);
    let floor = spec.min;
    let w = fit(fw * width * zoom, floor[0], room[0]);
    let mut h = fit(fh * height * zoom, floor[1], room[1]);
    if s.hooks.navigation().account_pay_open(s) {
        h = h.max(PAY_HEIGHT.min(room[1]));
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
    if let Some(spec) = get(panel) {
        let (name, _) = spec.geometry(s);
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
    if !get(panel).is_some_and(|spec| spec.bare_drag) {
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
    let Some(spec) = get(panel) else {
        return Vec::new();
    };
    if s.card_full && spec.fullscreen {
        return Vec::new();
    }
    let [_, _, w, h] = rect;
    let least = spec.min;
    let name = spec.title;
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
    fn new_bot_sheets_keep_the_dialog_title_in_a_native_window() {
        let mut s = State::default();
        let title = |s: &State| super::super::sheet_title(s, "new-bot");
        assert_eq!(title(&s), tr("新建 Bot"));
        s.edits
            .insert(panels::TEAM_BOT.into(), rune::TextEdit::new("on"));
        assert_eq!(title(&s), tr("新建团队 Bot"));
    }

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
    fn all_readers_share_window_and_menu_rules_at_every_size() {
        let s = State::default();
        for panel in [
            mail::CARD,
            pull::CARD,
            notion::CARD,
            calendar::CARD,
            space::CARD,
            bot_exchange::CARD,
            "content",
        ] {
            let card = get(panel).unwrap();
            assert!(card.reader.is_some() && !card.bare_drag);
            assert_eq!(
                card.link.is_some(),
                matches!(panel, pull::CARD | notion::CARD | calendar::CARD)
            );
            assert_eq!(card.close.is_some(), panel != bot_exchange::CARD);
            assert!(!card.title.is_empty());
            for size in [[360., 640.], [1180., 800.], [2280., 1440.]] {
                let [x, y, w, h] = frame(&s, panel, size, 1.25).unwrap();
                assert!(
                    w > 0.0
                        && h > 0.0
                        && x >= MARGIN
                        && y >= MARGIN
                        && x + w <= size[0]
                        && y + h <= size[1],
                    "{panel}"
                );
            }
        }
    }

    #[test]
    fn resizing_a_preview_never_repositions_the_remote_screen() {
        let mut s = State::default();
        let window = [1180.0, 800.0];
        let screen = frame(&s, panels::screen::PAGE, window, 1.0);
        keep(&mut s, "content", [30.0, 50.0, 500.0, 480.0], window, 1.0);
        assert_eq!(frame(&s, panels::screen::PAGE, window, 1.0), screen);
        assert_ne!(frame(&s, "content", window, 1.0), screen);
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
