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

impl<'a> Confirm<'a> {
    pub(in crate::view) fn body(
        (title, body, confirm): (&'a str, El, &'a str),
        (cancel_key, confirm_key): (&'a str, &'a str),
        (danger, busy, blocked): (bool, bool, bool),
    ) -> Self {
        Self {
            title,
            body,
            confirm,
            danger,
            busy,
            blocked,
            cancel_key,
            confirm_key,
        }
    }

    pub(in crate::view) fn ask(
        k: &Kit,
        (title, details, confirm): (&'a str, &str, &'a str),
        keys: (&'a str, &'a str),
        flags: (bool, bool, bool),
    ) -> Self {
        let body = if details.is_empty() {
            el()
        } else {
            consequence(k, details.to_owned())
        };
        Self::body((title, body, confirm), keys, flags)
    }

    pub fn build(
        self,
        s: &State,
        k: &Kit,
        cancel: impl Fn(&mut State) + 'static,
        accept: impl Fn(&mut State) + 'static,
    ) -> El {
        self.build_fitting(s, k, false, cancel, accept)
    }

    fn build_fitting(
        self,
        s: &State,
        k: &Kit,
        scroll: bool,
        cancel: impl Fn(&mut State) + 'static,
        accept: impl Fn(&mut State) + 'static,
    ) -> El {
        let variant = if self.danger {
            ButtonVariant::Danger
        } else {
            ButtonVariant::Submit
        };
        let action = crate::theme::Button::new(self.confirm.to_owned())
            .variant(variant)
            .control_size(ControlSize::Regular)
            .disabled(self.blocked)
            .loading(self.busy)
            .on_press(accept)
            .build(k)
            .key(self.confirm_key);
        let cancel_key = self.danger.then(|| self.cancel_key.to_owned());
        let footer = row()
            .w_full()
            .mt(18.0)
            .flex_wrap()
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
                    .key(self.cancel_key)
                    .on_mount(move |_: &mut State, tx| {
                        if let Some(key) = &cancel_key {
                            tx.focus(key.clone(), true);
                        }
                    }),
            )
            .child(if self.danger {
                action
            } else {
                action.default_button()
            });
        let title = text(self.title.to_owned())
            .role("heading")
            .font(crate::theme::title_font(s, k))
            .color(k.c.text_base)
            // As wide as its words: what is left of the row drags the window.
            .self_start()
            .wrap_anywhere();
        let body = col().w_full().mt(6.0).gap(10.0).child(self.body);
        let dialog = col().w_full().h_full().padding(PAD);
        let dialog = if scroll {
            // A subject or filename in the question can itself fill the sheet.
            dialog.child(super::parts::dialog_scroll(
                k,
                col()
                    .key(format!("{}-scroll", self.confirm_key))
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .scroll(rune::ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(title)
                    .child(body),
            ))
        } else {
            dialog.child(title).child(body).child(el().grow(1.0))
        };
        super::readable::readable(dialog.child(footer))
    }

    pub(in crate::view) fn alert(
        self,
        s: &State,
        k: &Kit,
        cancel: impl Fn(&mut State) + 'static,
        accept: impl Fn(&mut State) + 'static,
    ) -> El {
        let label = self.title.to_owned();
        self.build(s, k, cancel, accept)
            .role("alertdialog")
            .label(label)
    }

    pub(in crate::view) fn card(
        self,
        s: &State,
        k: &Kit,
        cancel: impl Fn(&mut State) + 'static,
        accept: impl Fn(&mut State) + 'static,
    ) -> El {
        let label = self.title.to_owned();
        crate::theme::card(k)
            .role("alertdialog")
            .label(label)
            .child(
                self.build(s, k, cancel, accept)
                    .clip_rounded(crate::theme::radius::MD),
            )
    }

    fn prompt_or_shell(
        self,
        (s, k, details, clamp): (&State, &Kit, &str, bool),
        (shade_key, sheet_key, [bw, bh]): (Option<&'static str>, &'static str, [f32; 2]),
        cancel: impl Fn(&mut State) + 'static,
        accept: impl Fn(&mut State) + 'static,
    ) -> (El, Option<super::panels::ModalShell>) {
        let label = self.title.to_owned();
        let confirm = self.confirm;
        if super::popout::in_prompt(s) {
            let dialog = self.build(s, k, cancel, accept);
            let need = height(s, k, &label, details, bw) + wrapped_footer_height(k, confirm, bw);
            return (
                super::popout::grow_to(s, dialog, [bw, bh], need)
                    .key(sheet_key)
                    .role("alertdialog")
                    .label(label)
                    .window_drag(),
                None,
            );
        }
        let min = if clamp { 1.0 } else { f32::NEG_INFINITY };
        let width = 400.0_f32.min(bw - 32.0).max(min);
        let need = height(s, k, &label, details, width) + wrapped_footer_height(k, confirm, width);
        let height = need.min(bh - 32.0).max(min);
        let dialog = self.build_fitting(s, k, need > height, cancel, accept);
        (
            dialog,
            Some(super::panels::ModalShell {
                shade_key,
                sheet_key,
                role: "alertdialog",
                label,
                width,
                height,
                fixed_height: true,
            }),
        )
    }

    pub(in crate::view) fn overlay(
        self,
        (s, k, details): (&State, &Kit, &str),
        (shade_key, sheet_key, bounds): (Option<&'static str>, &'static str, [f32; 2]),
        cancel: impl Fn(&mut State) + 'static,
        accept: impl Fn(&mut State) + 'static,
        dismiss: impl Fn(&mut State) + 'static,
    ) -> El {
        match self.prompt_or_shell(
            (s, k, details, true),
            (shade_key, sheet_key, bounds),
            cancel,
            accept,
        ) {
            (d, Some(sh)) => super::panels::modal_overlay(s, k, d, sh, bounds, dismiss),
            (prompt, None) => prompt,
        }
    }

    pub(in crate::view) fn layer(
        self,
        (s, k, details): (&State, &Kit, &str),
        (shade_key, sheet_key, anchor): (&'static str, &'static str, &str),
        (view, reduced): ([f32; 2], bool),
        cancel: impl Fn(&mut State) + 'static,
        accept: impl Fn(&mut State) + 'static,
        dismiss: impl Fn(&mut State) + 'static,
    ) -> Vec<El> {
        match self.prompt_or_shell(
            (s, k, details, false),
            (Some(shade_key), sheet_key, view),
            cancel,
            accept,
        ) {
            (d, Some(sh)) => {
                super::panels::modal_layer(s, k, d, sh, anchor, view, reduced, dismiss).into()
            }
            (prompt, None) => vec![prompt],
        }
    }
}

/// The card's inset on every side.
const PAD: f32 = 20.0;

pub(super) fn wrapped_footer_height(k: &Kit, confirm: &str, width: f32) -> f32 {
    let keys_width = [&tr("取消"), confirm]
        .into_iter()
        .map(|words| {
            rune::text::measure(words, &[], font(k, 13., 600.), None)
                .0
                .ceil()
                + 24.
        })
        .sum::<f32>()
        + 8.;
    if keys_width > width - 2. * PAD {
        40.
    } else {
        0.
    }
}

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

/// The room an error takes under the consequence, with the gap above it. Beside its words
/// stand the insets, a glyph and the key that asks Kitty, 112pt and the key's own words.
pub fn error_height(k: &Kit, error: &str, width: f32) -> f32 {
    let words = genmubot_client_core::i18n::t_server(error);
    let ask = rune::text::measure(&tr("问小猫"), &[], font(k, 12.0, 600.0), None).0;
    let room = (width - 112.0 - ask).max(1.0);
    let wrap = rune::text::RichLayoutOptions::new().wrap_anywhere();
    let style = font(k, 12.0, 400.0);
    let (_, h) = rune::text::measure_with(&words, &[], style, Some(room), wrap);
    (h + 16.0).max(36.0) + 10.0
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

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn long_questions_scroll_above_the_decision() {
        for title in ["Delete this message?".to_owned(), "Subject ".repeat(180)] {
            let state = State {
                composer: rune::TextEdit::new(title),
                ..State::default()
            };
            let mut rt = Runtime::new(
                state,
                |s, _| {
                    let k = &crate::theme::kit(false);
                    let details = "This cannot be undone.";
                    let body = consequence(k, details).key("effect");
                    Confirm::body(
                        (&s.composer.text, body, "Delete"),
                        ("cancel", "delete"),
                        (true, false, false),
                    )
                    .overlay(
                        (s, k, details),
                        (None, "question", [360., 300.]),
                        |_| {},
                        |s| s.composer.text.clear(),
                        |_| {},
                    )
                },
                (360., 300.),
                Env::new(false, 1.0),
            );
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let (x, y) = rt.find("delete").unwrap();
            assert!((16.0..284.0).contains(&y));
            rt.wheel(180., 120., -10000.);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            assert_eq!(rt.find("delete"), Some((x, y)));
            assert!((16.0..y).contains(&rt.find("effect").unwrap().1));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
            assert!(rt.state.composer.text.is_empty());
        }
    }
}
