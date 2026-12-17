//! The one row every list is built from.
use rune::{El, row};
use rune_kit::Kit;

/// A row that can be pressed, before its children: 8pt in and between, and `states`.
pub fn pressable(k: &Kit, selected: bool) -> El {
    let e = row()
        .role("button")
        .focusable(true)
        .w_full()
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(crate::theme::radius::MD);
    states(k, e, selected)
}

/// A pressable row's states: `theme::hover_fill` under the pointer, `selected` on
/// `theme::chosen` (and then no hover), pressed sunk to `--gm-sunken-fill` at 98.5%, and the
/// keyboard's `--gm-focus-ring`.
pub(super) fn states(k: &Kit, e: El, selected: bool) -> El {
    let e = e
        .hover_group()
        .press(super::menu::sunken(k))
        .press_scale(0.985)
        .press_motion(super::motion::PRESS, super::motion::CONTROL_SPRING);
    let e = if selected {
        crate::theme::chosen(k, e)
    } else {
        e.hover(crate::theme::hover_fill(k))
    };
    crate::theme::focus_ring(k, e, crate::theme::radius::MD)
}

/// `states` for a row running edge to edge in a card that clips (`parts::list_box`): no hover
/// once pressed, nothing to shrink away from, and the ring inside the row, where the clip
/// cannot cut it.
pub fn boxed(k: &Kit, e: El) -> El {
    e.hover(crate::theme::hover_fill(k))
        .press(super::menu::sunken(k))
        .focus_ring(1.5, -1.5, k.c.border_focus)
}
