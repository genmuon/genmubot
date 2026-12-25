//! Words people can select and copy wherever they read them: cards, forms, dialogs and lists.
use rune::{Cursor, El, el};

/// Parts that are pressed, typed in or drawn rather than read.
const CONTROLS: [&str; 13] = [
    "button",
    "link",
    "tab",
    "switch",
    "slider",
    "combobox",
    "textbox",
    "spinbutton",
    "menu",
    "menuitem",
    "menuitemradio",
    "menuitemcheckbox",
    "img",
];

/// `e` with every text in it selectable as one run, except on its controls. A box to tick or an
/// answer to pick is read before it is pressed, so its words select too; a click still picks it.
///
/// Known limit: rows built later (`virtual_rows`, `rune::memo`) are not reached; their builders
/// call this themselves.
pub(crate) fn readable(mut e: El) -> El {
    words(&mut e, false);
    e.selection_group(true)
}

/// `rune::memo` whose words are [`readable`].
pub(super) fn readable_memo(
    key: impl rune::memo::IntoMemoKey,
    version: impl std::hash::Hash,
    build: impl FnOnce() -> El,
) -> El {
    rune::memo(key, version, || readable(build()))
}

/// [`readable`] for the words of a row or card that is itself pressed. They keep its pointer.
pub(super) fn on_key(mut e: El) -> El {
    words(&mut e, true);
    e.selection_group(true)
}

/// The words in `e`, whatever `e` itself is.
fn words(e: &mut El, on_key: bool) {
    if e.text.as_ref().is_some_and(|text| !text.selectable) {
        e.set_selectable(true);
        if on_key {
            *e = std::mem::replace(e, el()).cursor(Cursor::Default);
        }
    }
    for child in &mut e.children {
        part(child, on_key);
    }
}

fn part(e: &mut El, on_key: bool) {
    // A list's own mark is already in what its item copies; a line number or a window's title is
    // marked `unselectable` where it is drawn.
    let mark = e.role_name() == "list-marker"
        || e.text
            .as_ref()
            .is_some_and(|text| text.content.as_str() == "•");
    if mark || e.cold.a11y.unselectable {
        return;
    }
    let picks = matches!(e.role_name(), "checkbox" | "radio");
    let pressed = e.handlers.get().is_some_and(|h| h.on_press.is_some());
    if CONTROLS.contains(&e.role_name()) || (pressed && !picks) {
        return;
    }
    words(e, on_key || picks);
}

/// `e` moves when dragged by a bare part, while a mouse drag that starts on its words selects
/// them. The limitless threshold leaves presses on its keys theirs. A finger has no such
/// threshold: sliding off a key would carry the whole card, so a phone keeps the plain drag.
///
/// Known limit: a finger sliding sideways off a key on a Windows touchscreen still moves the card.
pub(super) fn words_before_drag(e: El) -> El {
    if super::quota::PHONE {
        return e;
    }
    e.claims_drag_axis(true).drag_threshold(f32::INFINITY)
}
