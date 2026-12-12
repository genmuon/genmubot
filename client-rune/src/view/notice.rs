//! A notice: a short line of news on `--gm-tint`, inked by its tone.
use std::cell::Cell;

use rune::{El, row, text};
use rune_kit::Kit;

use crate::theme::font;

thread_local! {
    static ASK_CAT: Cell<bool> = const { Cell::new(true) };
}

pub(super) struct AskCatGuard(bool);

impl Drop for AskCatGuard {
    fn drop(&mut self) {
        ASK_CAT.with(|flag| flag.set(self.0));
    }
}

pub(super) fn scope_ask_cat(allowed: bool) -> AskCatGuard {
    let prev = ASK_CAT.with(|flag| flag.replace(allowed));
    AskCatGuard(prev)
}

/// Plain `danger` notice without the Ask Kitty button: used for pure local form validation errors
/// and whenever the cat cannot be opened.
pub(super) fn validation(k: &Kit, msg: impl Into<String>) -> El {
    let ink = crate::theme::danger(k);
    let words = genmubot_client_core::i18n::t_server(&msg.into());
    row()
        .w_full()
        .gap(6.0)
        .px(10.0)
        .py(6.0)
        .radius(crate::theme::radius::MD)
        .fill(crate::theme::tint(k))
        .role("alert")
        .child(
            rune::icon(&super::icons::CIRCLE_ALERT, 16.0)
                .color(ink)
                .mt(2.0)
                .a11y_hidden(),
        )
        .child(
            text(words)
                .font(font(k, 12.0, 400.0))
                .color(ink)
                .wrap_anywhere()
                .grow(1.0)
                .min_w(0.0),
        )
}

/// `danger` news: a failure to read or save, in the reader's language. Read out at once
/// (`role="alert"`). When the cat can be opened, it ends with a way to ask the cat about it,
/// the words waiting in the cat's composer.
pub fn danger(k: &Kit, words: impl Into<String>) -> El {
    if ASK_CAT.with(Cell::get) {
        danger_in(k, words, |s: &mut crate::model::State, question| {
            super::sidebar::ask_cat(s, Some(question))
        })
    } else {
        validation(k, words)
    }
}

/// The same danger notice for a host whose state is not [`crate::model::State`].
pub(super) fn danger_in<S: 'static>(
    k: &Kit,
    words: impl Into<String>,
    on_ask_cat: impl Fn(&mut S, String) + 'static,
) -> El {
    let ink = crate::theme::danger(k);
    let words = genmubot_client_core::i18n::t_server(&words.into());
    let question =
        genmubot_client_core::i18n::bundled_t("遇到这个报错，该怎么办？\n\n{0}", &[&words]);
    row()
        .w_full()
        .gap(6.0)
        .px(10.0)
        .py(6.0)
        .radius(crate::theme::radius::MD)
        .fill(crate::theme::tint(k))
        .role("alert")
        .child(
            rune::icon(&super::icons::CIRCLE_ALERT, 16.0)
                .color(ink)
                .mt(2.0)
                .a11y_hidden(),
        )
        .child(
            text(words)
                .font(font(k, 12.0, 400.0))
                .color(ink)
                .wrap_anywhere()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            crate::theme::Button::new(crate::theme::tr("问小猫"))
                .variant(rune_kit::ButtonVariant::Ghost)
                .control_size(rune_kit::ControlSize::Mini)
                .build(k)
                .key("notice-ask-cat")
                .press_scale(0.96)
                .on_press(move |s: &mut S| on_ask_cat(s, question.clone())),
        )
}

/// `caution`: something to keep in mind before acting, such as figures nobody has checked yet;
/// it stays, so it does not rise and fade like `success`.
pub fn caution(k: &Kit, words: impl rune::el::IntoTextStr) -> El {
    let ink = k.c.warning.fg;
    row()
        .w_full()
        .gap(6.0)
        .px(10.0)
        .py(6.0)
        .radius(crate::theme::radius::MD)
        .fill(crate::theme::tint(k))
        .role("status")
        .child(
            rune::icon(&super::icons::CIRCLE_ALERT, 16.0)
                .color(ink)
                .mt(2.0)
                .a11y_hidden(),
        )
        .child(
            text(words)
                .font(font(k, 12.0, 400.0))
                .color(ink)
                .wrap_anywhere()
                .grow(1.0)
                .min_w(0.0),
        )
}

/// `success` news, such as a letter saved to drafts; read out politely (`role="status"`).
pub fn success(k: &Kit, words: impl rune::el::IntoTextStr) -> El {
    let ink = k.c.text_accent;
    row()
        // A confirmation goes on its own after a few seconds: it rises and fades out.
        .transition(rune::Transition::opacity().combined(rune::Transition::offset(0.0, -6.0)))
        .w_full()
        .gap(6.0)
        .px(10.0)
        .py(6.0)
        .radius(crate::theme::radius::MD)
        .fill(crate::theme::tint(k))
        .role("status")
        .child(
            rune::icon(&super::icons::CHECK, 16.0)
                .color(ink)
                .mt(2.0)
                .a11y_hidden(),
        )
        .child(
            text(words)
                .font(font(k, 12.0, 400.0))
                .color(ink)
                .wrap_anywhere()
                .grow(1.0)
                .min_w(0.0),
        )
}
