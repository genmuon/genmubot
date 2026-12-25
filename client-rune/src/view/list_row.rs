//! The one row every list is built from.
use rune::{El, row};
use rune_kit::Kit;

/// A row that can be pressed, before its children: 8pt in and between, and `states`.
pub fn pressable(k: &Kit, selected: bool) -> El {
    pressable_with_corner(k, selected, crate::theme::radius::MD)
}

/// A pressable row stepped down to `corner` when nested inside a padded card.
pub(super) fn pressable_with_corner(k: &Kit, selected: bool, corner: f32) -> El {
    let e = row()
        .role("button")
        .focusable(true)
        .w_full()
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(corner);
    states_with_corner(k, e, selected, corner)
}

/// A pressable row's states: `theme::hover_fill` under the pointer, `selected` on
/// `theme::chosen` (and then no hover), pressed sunk to `--gm-sunken-fill` at 98.5%, and the
/// keyboard's `--gm-focus-ring`.
pub(super) fn states(k: &Kit, e: El, selected: bool) -> El {
    states_with_corner(k, e, selected, crate::theme::radius::MD)
}

pub(super) fn states_with_corner(k: &Kit, e: El, selected: bool, corner: f32) -> El {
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
    crate::theme::focus_ring(k, e, corner)
}

/// `states` for a row running edge to edge in a card that clips (`parts::list_box`): no hover
/// once pressed, nothing to shrink away from, and the ring inside the row, where the clip
/// cannot cut it.
pub fn boxed(k: &Kit, e: El) -> El {
    e.hover(crate::theme::hover_fill(k))
        .press(super::menu::sunken(k))
        .focus_ring(1.5, -1.5, k.c.border_focus)
}

/// A full-width setting row whose switch toggles when pressing anywhere on the row.
pub fn switch_row(
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    title: impl Into<String>,
    checked: bool,
    disabled: bool,
    on_toggle: impl Fn(&mut crate::model::State) + 'static,
) -> El {
    switch_row_with(k, key, title, None, checked, disabled, on_toggle)
}

pub(crate) fn switch_row_with(
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    title: impl Into<String>,
    lead: Option<El>,
    checked: bool,
    disabled: bool,
    on_toggle: impl Fn(&mut crate::model::State) + 'static,
) -> El {
    let title = title.into();
    let label_font = crate::theme::font(k, 13.0, 500.0).lh(crate::theme::line(k, 18.2));
    let mut line = row()
        .key(key)
        .role("switch")
        .label(title.clone())
        .checked(checked)
        .focusable(!disabled)
        .disabled(disabled)
        .w_full()
        .min_h(36.0)
        .px(10.0)
        .py(3.0)
        .gap(12.0)
        .center_y()
        .radius(crate::theme::radius::MD);
    if let Some(lead) = lead {
        line = line.child(lead);
    }
    line = line
        .child(
            rune::text(title)
                .font(label_font)
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .wrap()
                .a11y_hidden(),
        )
        .child(crate::theme::switch_track(checked, disabled, k));
    if disabled {
        return line.opacity(0.5);
    }
    states(k, line, false).on_press(on_toggle)
}
