//! A field: its label in a column of its own on the left, the control filling the rest. A row
//! too narrow for both puts the label on a line above. An error leads with Solar's circle-alert
//! in the danger ink.
use super::*;
use rune::TextEdit;

/// The label column, the same in every form so the controls start on one line. It widens with
/// the text, so a word that fits it does at every size.
pub(super) fn label_width(k: &Kit) -> f32 {
    crate::theme::line(k, 88.0)
}
/// The least a control is squeezed to before its label moves above it.
pub(super) const CONTROL: f32 = 180.0;
/// Between the two.
pub(super) const BETWEEN: f32 = 12.0;
/// Which field the last press on a form's main key stopped at.
const MISSING: &str = "missing-field";

/// A form's main key stays lit while something is still to fill in: pressing it goes to that
/// field and marks it, rather than leaving the reader to guess why a grey key does nothing.
pub(crate) fn ask_for(s: &mut State, key: &str, edit: impl FnOnce(&mut State) -> &mut TextEdit) {
    let field = edit(s);
    field.focused = true;
    let at = asked(key, field);
    s.edits.insert(MISSING.into(), TextEdit::new(&at));
}

/// The mark goes with the first letter typed, so what is typed is part of it.
fn asked(key: &str, edit: &TextEdit) -> String {
    format!("{key}\n{}", edit.text)
}

/// How a field stands: being typed in, and marked while it is the one [`ask_for`] stopped at.
pub(crate) fn state(s: &State, key: &str, edit: &TextEdit) -> crate::theme::Field {
    let marked = edit.focused
        && s.edits
            .get(MISSING)
            .is_some_and(|at| at.text == asked(key, edit));
    crate::theme::Field::new(edit.focused).invalid(marked)
}

pub(crate) fn field(k: &Kit, label: impl Into<String>, optional: bool, control: El) -> El {
    let mut label = label.into();
    if optional {
        label.push_str(&tr("（可选）"));
    }
    row()
        .w_full()
        .flex_wrap()
        .items_start()
        .gaps(0.0, BETWEEN)
        .child(
            // A sliver of the spare room keeps the columns in line; alone on its line it is all
            // of it, so a long label is not broken early.
            row()
                .grow(0.001)
                .flex_basis(label_width(k))
                .min_w(0.0)
                .min_h(32.0)
                .center_y()
                .child(
                    text(label)
                        .font(font(k, 13.0, 500.0))
                        .color(k.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap_anywhere(),
                ),
        )
        .child(
            row()
                .grow(1.0)
                .flex_basis(CONTROL)
                .min_w(0.0)
                .min_h(32.0)
                .center_y()
                .child(control.min_w(0.0).grow(1.0)),
        )
}

/// A field's error in the reader's language: 12pt danger, the icon at 14 before the words.
pub(crate) fn field_error(k: &Kit, words: impl Into<String>) -> El {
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
