//! A field: its label in a column of its own on the left, the control filling the rest. A row
//! too narrow for both puts the label on a line above. An error leads with Solar's circle-alert
//! in the danger ink.
use super::*;
use rune::TextEdit;

/// The label column, the same in every form so the controls start on one line. It widens with
/// the text, so a word that fits it does at every size.
pub(super) fn label_width(k: &Kit) -> f32 {
    // Words written with letters run longer than the same words in characters.
    let wide = !matches!(
        genmubot_client_core::i18n::current(),
        "zh" | "zh-Hant" | "ja" | "ko"
    );
    crate::theme::line(k, if wide { 116.0 } else { 88.0 })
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

/// The mark goes with the first letter typed, so what is typed is part of it, as a hash keyed
/// for this run: a password must not outlive its own field here.
fn asked(key: &str, edit: &TextEdit) -> String {
    use std::hash::{BuildHasher, RandomState};
    static KEYED: std::sync::LazyLock<RandomState> = std::sync::LazyLock::new(RandomState::new);
    format!("{key}\n{:x}", KEYED.hash_one(&edit.text))
}

/// Whether [`ask_for`] stopped at `key` and its text has not changed yet.
pub(crate) fn marked(s: &State, key: &str, edit: &TextEdit) -> bool {
    edit.focused
        && s.edits
            .get(MISSING)
            .is_some_and(|at| at.text == asked(key, edit))
}

/// How a field stands: being typed in, and marked while it is the one [`ask_for`] stopped at.
pub(crate) fn state(s: &State, key: &str, edit: &TextEdit) -> crate::theme::Field {
    crate::theme::Field::new(edit.focused).invalid(marked(s, key, edit))
}

pub(crate) fn field(k: &Kit, label: impl Into<String>, optional: bool, control: El) -> El {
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
                .flex_wrap()
                .child(
                    text(label.into())
                        .font(font(k, 13.0, 500.0))
                        .color(k.c.text_base)
                        .shrink()
                        .min_w(0.0)
                        .wrap_anywhere(),
                )
                // Apart from the label, so a narrow column never breaks inside the brackets.
                .children(optional.then(|| {
                    text(tr("（可选）"))
                        .font(font(k, 13.0, 400.0))
                        .color(k.c.text_muted)
                })),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marked_password_is_not_kept_beside_its_field() {
        let mut s = State::default();
        ask_for(&mut s, "password", |s| {
            let edit = s.edits.entry("password".into()).or_default();
            *edit = TextEdit::new("hunter2").secure();
            edit
        });
        assert!(state(&s, "password", &s.edits["password"]).invalid);
        assert!(!s.edits[MISSING].text.contains("hunter2"));
        s.edits.get_mut("password").unwrap().text.push('!');
        assert!(!state(&s, "password", &s.edits["password"]).invalid);
    }
}
