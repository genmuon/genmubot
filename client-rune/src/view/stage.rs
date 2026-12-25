//! Company and Market share one page in a desktop window, an inline fallback or a phone tab.
use std::cell::Cell;

use rune::{El, col, row};
use rune_kit::Kit;

use crate::model::State;
use crate::theme::tr;

use super::icons;

pub const COMPANY: &str = "company";
pub(crate) const MARKET: &str = "market";
/// The cards' names among CardWindows.
pub(crate) const CARD: &str = "company";
pub(crate) const MARKET_CARD: &str = "market-sheet";
pub(super) const DEFAULT_SIZE: [f32; 2] = [960., 640.];

#[derive(Debug)]
pub struct Stage {
    /// Which card is open: `Some(COMPANY)` or `Some(MARKET)`.
    pub open: Option<&'static str>,
    /// The card as last drawn, left, top, width and height in layout points; zero while closed.
    /// A drop over it is not one over the chat it covers.
    pub card: Cell<[f32; 4]>,
    /// The company card's page: `company::OVERVIEW` and the rest.
    pub page: &'static str,
    /// The market card's page: `market::sheet::APPS` and the rest.
    pub market: &'static str,
    /// On a phone: a page chosen from the list, rather than the list.
    pub reading: bool,
    /// Sections hidden in the navigation without changing the selected page.
    pub collapsed_groups: std::collections::BTreeSet<&'static str>,
}

impl Default for Stage {
    fn default() -> Self {
        Self {
            open: None,
            card: Cell::new([0.0; 4]),
            page: "overview",
            market: super::market::sheet::APPS,
            reading: false,
            collapsed_groups: Default::default(),
        }
    }
}

pub fn shows(s: &State, which: &str) -> bool {
    s.stage.open == Some(which)
}

pub fn available(s: &State) -> bool {
    s.stage.open == Some(MARKET)
        || (s.hooks.policy().shows_company_stage
            && s.hooks
                .navigation()
                .company_stage()
                .is_some_and(|c| c.available(s)))
}

pub fn open(s: &mut State, which: &'static str) {
    s.error = None;
    if s.panel.is_some() {
        super::panels::close(s);
    }
    if s.stage.open.is_some_and(|open| open != which) {
        close(s);
    }
    if s.stage.open == Some(which)
        && !s.popouts.has_panel()
        && let Some(window) = s.popouts.top()
    {
        window.focus();
    }
    s.stage.open = Some(which);
    if which == MARKET {
        super::market::sheet::visited(s);
    } else {
        s.with_hooks(|h, s| h.navigation().company_stage().map(|c| c.on_opened(s)));
    }
}

pub fn close(s: &mut State) {
    if s.stage.open == Some(MARKET) {
        super::market::sheet::leave(s);
    } else {
        s.with_hooks(|h, s| h.navigation().company_stage().map(|c| c.on_closed(s)));
    }
    s.stage.open = None;
    s.stage.reading = false;
    s.stage.card.set([0.0; 4]);
}

/// Whether a window point (in layout points) is on the card.
pub(crate) fn covers(s: &State, [x, y]: [f32; 2]) -> bool {
    if s.popouts.has_stage() {
        return false;
    }
    let [left, top, w, h] = s.stage.card.get();
    w > 0.0 && x >= left && x <= left + w && y >= top && y <= top + h
}

/// The company card's content, as both a card and a phone's page show it.
pub(crate) fn page(s: &State, k: &Kit, narrow: bool) -> Option<El> {
    if !available(s) {
        return None;
    }
    let market = s.stage.open? == MARKET;
    if narrow {
        // Nothing floats on a phone.
        s.stage.card.set([0.0; 4]);
    }
    let corner = if narrow {
        0.0
    } else {
        crate::theme::corner(s, 5)
    };
    let content = super::readable::readable(
        col()
            .key(if market {
                "stage-market"
            } else {
                "stage-company"
            })
            .role("region")
            .label(title(s))
            .w_full()
            .h_full()
            .min_h(0.0)
            // A clip on the card itself would cut its shadow too.
            .child(super::clip_inside(
                if market {
                    super::market::sheet::page(s, k, narrow)
                } else {
                    s.hooks
                        .navigation()
                        .company_stage()
                        .map_or_else(rune::el, |c| c.page(s, k, narrow))
                },
                [corner; 4],
            )),
    );
    Some(crate::theme::surface(
        content, s, k,
        // A card over the chat is paper as settings is, so the chat's words don't show through.
        5,
    ))
}

/// The card over the workbench of a `window` at `zoom`, with its grips.
pub(crate) fn card(s: &State, k: &Kit, window: [f32; 2], zoom: f32, rail_right: f32) -> Option<El> {
    if !available(s) {
        return None;
    }
    let name = if s.stage.open? == MARKET {
        MARKET_CARD
    } else {
        CARD
    };
    let mut rect = super::card_window::frame(s, name, window, zoom)?;
    // The rail can move when panes reappear after a resize. Fit the displayed
    // card without overwriting the user's saved position or size.
    use super::{
        card_window::MARGIN,
        island_dock::{OWNER_HEIGHT, OWNER_WIDTH, PANEL_GAP},
    };
    rect[0] = rect[0].max(rail_right + PANEL_GAP);
    rect[2] = rect[2].min(window[0] - rect[0] - MARGIN);
    if s.island_dock.collapsed && rect[0] < OWNER_WIDTH + 2.0 * PANEL_GAP {
        let bottom = window[1] - OWNER_HEIGHT - 2.0 * PANEL_GAP;
        rect[3] = rect[3].min((bottom - MARGIN).max(0.0));
        rect[1] = rect[1].min(bottom - rect[3]).max(MARGIN);
    }
    s.stage.card.set(rect);
    let radius = crate::theme::corner(s, 5);
    let card = page(s, k, false)?
        .key("stage")
        .corners([radius; 4])
        .role("dialog")
        .label(title(s));
    let card = super::card_window::drag(card, name, rect, window, zoom);
    Some(super::card_window::hold(
        card, s, k, name, rect, window, zoom,
    ))
}

pub(super) fn title(s: &State) -> String {
    tr(if s.stage.open == Some(MARKET) {
        "市场"
    } else {
        s.hooks
            .navigation()
            .company_stage()
            .map_or("公司", |c| c.title(s))
    })
}

/// The card's close key.
pub fn close_key(k: &Kit) -> El {
    super::icon_button(
        "stage-close",
        tr("关闭"),
        &icons::X,
        super::panels::KEY,
        k,
        close,
    )
}

/// Header of a page on the card. Its one line is as tall as the close key (44 less 8 above
/// and below), so the title, tabs and keys centred on it share the close key's centre; the
/// close key itself is pinned to the top for when the tools wrap onto a second line.
pub fn header(key: &str) -> El {
    row()
        .key(key)
        .w_full()
        .min_h(44.0)
        .flex_wrap()
        .center_y()
        .gap(6.0)
        .pl(16.0)
        .pr(8.0)
        .py(8.0)
}

/// The rest of a title row, a page's tools at its right at their own width and wrapping onto a
/// second line when they don't fit on one. Grown themselves, a tab strip's track filled the row
/// (the Team vault's dark bar).
pub fn header_tools(tools: Option<El>) -> El {
    let rest = row().grow(1.0).w(0.0).min_w(0.0).justify_end().center_y();
    rest.children(tools.map(|tools| tools.shrink().min_w(0.0)))
}
