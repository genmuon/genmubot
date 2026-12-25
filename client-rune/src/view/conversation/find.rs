//! Finding words in the open conversation: one bar over the top right of its history.
use super::*;
use rune_kit::TextInput;

const WIDTH: f32 = 340.0;

pub(in crate::view) fn open(s: &mut State) -> bool {
    if s.selected.is_none() || s.messages.is_empty() {
        return false;
    }
    super::super::chat_side::close_overlay(s);
    if super::super::coordination::workspace_visible(s) {
        super::super::coordination::open_records(s);
    }
    s.composer.focused = false;
    s.search.find.open = true;
    s.search.find.input.focused = true;
    true
}

/// Typing goes on in the message box, except on a phone, whose keyboard stays folded.
pub(in crate::view) fn close(s: &mut State) -> bool {
    if !std::mem::take(&mut s.search.find).open {
        return false;
    }
    s.search.location = None;
    s.composer.focused |= !super::super::quota::PHONE;
    true
}

/// Goes to the match after this one, or before it, and round from either end.
fn step(s: &mut State, back: bool, tx: &mut rune::Tx) {
    let find = &mut s.search.find;
    let Some(count) = find.hits.as_ref().map(Vec::len) else {
        // The last read failed: ask again.
        if find.read.is_some() && find.due.is_none() {
            find.due = Some(0.0);
            tx.wake_after(std::time::Duration::ZERO);
        }
        return;
    };
    if count > 0 {
        find.at = (find.at + if back { count - 1 } else { 1 }) % count;
        crate::controller::jump_to_match(s, tx);
    }
}

/// A match in the first turn cannot scroll any lower, so its row leaves room for the bar. Only
/// then: room given as the bar opens would move what is being read.
pub(super) fn at_the_top(s: &State) -> bool {
    let find = &s.search.find;
    let hit = find.hits.as_ref().and_then(|hits| hits.get(find.at));
    s.older.is_none()
        && hit
            .zip(s.messages.first())
            .is_some_and(|(hit, first)| first["task_id"] == hit.task_id.as_str())
}

pub(super) fn bar(s: &State, k: &Kit, room: f32, right: f32) -> Option<El> {
    let find = &s.search.find;
    if !find.open {
        return None;
    }
    let count = find.hits.as_ref().map(Vec::len);
    let none = count.is_none_or(|count| count == 0);
    let input = crate::theme::search(
        k,
        TextInput::new(&find.input)
            .label(tr("查找…"))
            .placeholder(tr("查找…"))
            .on_edit(|s: &mut State| &mut s.search.find.input)
            .on_change(|_: &mut State, tx| tx.wake_after(std::time::Duration::ZERO))
            .on_key(|s: &mut State, event, tx| {
                if s.search.find.input.preedit().is_some() {
                    return false;
                }
                let shift = rune::Mods {
                    shift: true,
                    ..Default::default()
                };
                let plain = event.mods == rune::Mods::default();
                match event.key {
                    rune::Key::Escape => {
                        close(s);
                    }
                    // The bar opens on the newest match, so Enter reads on into older ones.
                    rune::Key::Enter if plain || event.mods == shift => step(s, plain, tx),
                    rune::Key::Down if plain => step(s, false, tx),
                    rune::Key::Up if plain => step(s, true, tx),
                    _ => return false,
                }
                true
            }),
        find.input.focused,
    )
    .key("chat-find-input")
    .grow(1.0)
    .min_w(0.0);
    let key = |key: &str, label: &str, icon: &'static rune::Icon, off: bool, back: bool| {
        super::super::icon_key::icon_key_tx(
            key,
            tr(label),
            icon,
            28.0,
            k,
            super::super::icon_key::Look::inline().disabled(off),
            move |s, tx| step(s, back, tx),
        )
        .help(tr(label))
    };
    let bar = row()
        .key("chat-find")
        .role("search")
        .label(tr("查找…"))
        .w(WIDTH.min(room))
        .padding(4.0)
        .gap(2.0)
        .center_y()
        .child(input)
        .child(
            // As wide while it is empty, so an answer moves nothing.
            row()
                .key("chat-find-count")
                .role("status")
                .min_w(48.0)
                .px(4.0)
                .justify_end()
                .children(count.map(|count| {
                    let at = if none { 0 } else { find.at + 1 };
                    text(format!("{at}\u{2003}{count}"))
                        .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                        .color(k.c.text_muted)
                })),
        )
        .child(key(
            "chat-find-up",
            "上一个",
            &icons::CHEVRON_UP,
            none,
            true,
        ))
        .child(key(
            "chat-find-down",
            "下一个",
            &icons::CHEVRON_DOWN,
            none,
            false,
        ))
        .child(
            super::super::icon_key::icon_key(
                "chat-find-close",
                tr("关闭"),
                &icons::X,
                28.0,
                k,
                super::super::icon_key::Look::inline(),
                |s| {
                    close(s);
                },
            )
            .help(tr("关闭")),
        );
    Some(crate::theme::surface(bar, s, k, 20).pin(None, Some(6.0), Some(right), None))
}
