//! The one layout every reading card uses: a file, a Notion page, a PR, a letter, a space file
//! (the UI spec's reading layout). The preview page's half is in `assets/documents/viewer.css`.
use super::*;

/// The title bar: 48 high, the title 20 from the left edge, the keys 10 from the right.
const BAR: f32 = 48.0;
/// The room either side of what is read, the same in the preview page: the cards' old 16 and
/// one character of the 15pt body more.
pub(super) const SIDE: f32 = 31.0;
const NARROW_SIDE: f32 = 12.0;
const NARROW_VIEWPORT_MAX: f32 = 480.0;
pub(super) const TOP: f32 = 20.0;
const BOTTOM: f32 = 32.0;

thread_local! {
    static NARROW_VIEWPORT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn side_padding() -> f32 {
    if NARROW_VIEWPORT.with(std::cell::Cell::get) {
        NARROW_SIDE
    } else {
        SIDE
    }
}

/// The bar's row: keys go in it after [`title`].
pub(super) fn bar(key: &str) -> El {
    row()
        .key(key)
        .w_full()
        .min_h(BAR)
        .center_y()
        .gap(2.0)
        .pl(20.0)
        .pr(10.0)
}

pub(super) fn title(s: &State, k: &Kit, key: &str, name: String) -> El {
    let viewport = super::island_dock::window_width(s);
    NARROW_VIEWPORT.with(|narrow| narrow.set(viewport > 0.0 && viewport < NARROW_VIEWPORT_MAX));
    text(name)
        .key(key)
        .role("heading")
        .font(crate::theme::reading_title_font(s, k))
        .color(k.c.text_base)
        .max_lines(1)
        .grow(1.0)
        .min_w(0.0)
}

/// The bar over its hairline, which keeps the title apart from the words under it.
pub(super) fn head(k: &Kit, bar: El) -> El {
    col().w_full().child(bar).child(crate::theme::hairline(k))
}

/// Words across the card's width, [`SIDE`] from its edges (12pt on narrow viewports).
pub(super) fn column(words: El) -> El {
    col()
        .w_full()
        .px(side_padding())
        .pt(TOP)
        .pb(BOTTOM)
        .child(words)
}

/// A picture or a table runs the card's whole width, [`SIDE`] from its edges (12pt on narrow viewports).
pub(super) fn bleed(words: El) -> El {
    col()
        .w_full()
        .px(side_padding())
        .pt(TOP)
        .pb(SIDE)
        .child(words)
}

pub(super) fn fact(k: &Kit, label: &str, value: El) -> El {
    fact_with_width(k, label, value, crate::theme::line(k, 80.0))
}

pub(super) fn fact_with_width(k: &Kit, label: &str, value: El, width: f32) -> El {
    row()
        .w_full()
        .min_h(32.0)
        .py(5.0)
        .gap(10.0)
        .center_y()
        .child(
            text(tr(label))
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_muted)
                .w(width)
                .wrap_anywhere(),
        )
        .child(value.grow(1.0).min_w(0.0))
}

pub(super) fn value(k: &Kit, words: String) -> El {
    text(words)
        .font(font(k, 13.0, 400.0))
        .color(k.c.text_base)
        .wrap_anywhere()
        .selectable(true)
}

pub(super) fn card_shell(k: &Kit, key: &str, top: El, body: El, instant: bool) -> El {
    let scroll = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(column(body));
    let scroll = if instant {
        scroll.instant_changes()
    } else {
        scroll
    };
    col()
        .key(key)
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(top)
        .child(super::parts::dialog_scroll(k, scroll))
}
