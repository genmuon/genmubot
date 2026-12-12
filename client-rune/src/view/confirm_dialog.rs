//! ConfirmDialog: one quiet card. The question, what happens, then Cancel and the action as two
//! capsules side by side at its foot; no shelf, no rule. While `busy` both keys lock and the
//! action shows it is working.
use super::*;
use rune_kit::{ButtonVariant, ControlSize};

pub struct Confirm<'a> {
    pub title: &'a str,
    pub body: El,
    pub confirm: &'a str,
    pub danger: bool,
    pub busy: bool,
    /// The action cannot run now, though nothing is in flight.
    pub blocked: bool,
    pub cancel_key: &'a str,
    pub confirm_key: &'a str,
}

impl Confirm<'_> {
    pub fn build(
        self,
        s: &State,
        k: &Kit,
        cancel: impl Fn(&mut State) + 'static,
        accept: impl Fn(&mut State) + 'static,
    ) -> El {
        let action = crate::theme::Button::new(self.confirm.to_owned())
            .variant(if self.danger {
                ButtonVariant::Danger
            } else {
                ButtonVariant::Submit
            })
            .control_size(ControlSize::Regular)
            .disabled(self.blocked)
            .loading(self.busy);
        let footer = row()
            .w_full()
            .mt(18.0)
            .gap(8.0)
            .center_y()
            .justify_end()
            .child(
                crate::theme::Button::new(tr("取消"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Regular)
                    .disabled(self.busy)
                    .on_press(cancel)
                    .build(k)
                    .key(self.cancel_key),
            )
            .child({
                let action = action.on_press(accept).build(k).key(self.confirm_key);
                if self.danger {
                    action
                } else {
                    action.default_button()
                }
            });
        col()
            .w_full()
            .h_full()
            .padding(PAD)
            .child(
                text(self.title.to_owned())
                    .role("heading")
                    .font(crate::theme::title_font(s, k))
                    .color(k.c.text_base)
                    .wrap_anywhere(),
            )
            .child(col().w_full().mt(6.0).gap(10.0).child(self.body))
            .child(el().grow(1.0))
            .child(footer)
    }
}

/// The card's inset on every side.
const PAD: f32 = 20.0;

/// The consequence, in the alert dialog's ink-2.
pub fn consequence(k: &Kit, words: impl rune::el::IntoTextStr) -> El {
    text(words)
        .font(ink_2(k))
        .color(k.c.text_weak)
        .wrap_anywhere()
}

fn ink_2(k: &Kit) -> rune::TextStyle {
    font(k, 13.0, 400.0).lh(crate::theme::line(k, 19.5))
}

/// How tall the card stands at `width` with this title and consequence, measured as they wrap:
/// the inset above and below, the title, 6pt and the consequence, then 18pt and the 32pt keys.
pub fn height(s: &State, k: &Kit, title: &str, details: &str, width: f32) -> f32 {
    let tall = |words: &str, style, room: f32| {
        let wrap = rune::text::RichLayoutOptions::new().wrap_anywhere();
        rune::text::measure_with(words, &[], style, Some(room.max(1.0)), wrap).1
    };
    let room = width - 2.0 * PAD;
    let title = tall(title, crate::theme::title_font(s, k), room);
    let details = if details.is_empty() {
        0.0
    } else {
        tall(details, ink_2(k), room)
    };
    2.0 * PAD + title + 6.0 + details + 18.0 + 32.0
}
