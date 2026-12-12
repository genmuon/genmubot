//! A field: a 12/500 ink-2 label over the control, 4pt apart; an error replaces the hint and
//! leads with Solar's circle-alert in the danger ink.
use super::*;

pub(super) fn field(k: &Kit, label: impl Into<String>, optional: bool, control: El) -> El {
    let mut label = label.into();
    if optional {
        label.push_str(&tr("（可选）"));
    }
    col()
        .w_full()
        .gap(4.0)
        .child(
            text(label)
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_weak)
                .wrap_anywhere(),
        )
        .child(control)
}

/// A field's error in the reader's language: 12pt danger, the icon at 14 before the words.
pub(super) fn field_error(k: &Kit, words: impl Into<String>) -> El {
    // Button.css danger ink.
    let danger = crate::theme::danger(k);
    row()
        .w_full()
        .gap(4.0)
        .role("alert")
        .child(
            rune::icon(&icons::CIRCLE_ALERT, 14.0)
                .color(danger)
                .a11y_hidden(),
        )
        .child(
            text(genmubot_client_core::i18n::t_server(&words.into()))
                .font(font(k, 12.0, 400.0))
                .color(danger)
                .wrap_anywhere()
                .grow(1.0)
                .min_w(0.0),
        )
}
