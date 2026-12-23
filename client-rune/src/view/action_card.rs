//! The action card: an app mark and what it will do on top, the facts in the
//! middle, and a narrow grey shelf for the decision or what became of it. Still waiting, it
//! wears a 1.5pt ring of the theme's light and the shelf's words take the accent.
use super::*;
use rune::Icon;

/// web/src/ui/icons.tsx Monitor (Solar line): a computer-use grant.
pub static MONITOR: Icon = Icon {
    name: "web-Monitor",
    view: 24.0,
    body: r#"<path stroke-width="1.8" fill="none" stroke="currentColor" stroke-linecap="round" d="M2 10C2 6.22876 2 4.34315 3.17157 3.17157C4.34315 2 6.22876 2 10 2H14C17.7712 2 19.6569 2 20.8284 3.17157C22 4.34315 22 6.22876 22 10V11C22 13.8284 22 15.2426 21.1213 16.1213C20.2426 17 18.8284 17 16 17H8C5.17157 17 3.75736 17 2.87868 16.1213C2 15.2426 2 13.8284 2 11V10Z"/><path stroke-width="1.8" fill="none" stroke="currentColor" stroke-linecap="round" d="M16 22H8"/><path stroke-width="1.8" fill="none" stroke="currentColor" stroke-linecap="round" d="M12 17L12 22"/><path stroke-width="1.8" fill="none" stroke="currentColor" stroke-linecap="round" d="M22 13H2"/>"#,
};

/// web/src/ui/icons.tsx MessageCircleQuestion (Solar line): a question from the Bot.
pub(crate) static QUESTION: Icon = Icon {
    name: "web-MessageCircleQuestion",
    view: 24.0,
    body: r#"<path stroke-width="1.8" fill="none" stroke="currentColor" stroke-linecap="round" d="M2 12a10 10 0 1 0 20 0a10 10 0 1 0 -20 0Z"/><path stroke-width="1.8" fill="none" stroke="currentColor" stroke-linecap="round" d="M10.125 8.875C10.125 7.83947 10.9645 7 12 7C13.0355 7 13.875 7.83947 13.875 8.875C13.875 9.56245 13.505 10.1635 12.9534 10.4899C12.478 10.7711 12 11.1977 12 11.75V13"/><circle cx="12" cy="16" r="1.15" fill="currentColor"/>"#,
};

/// The app's mark on a raised 32pt key.
pub(crate) fn app_mark(mark: El, k: &Kit) -> El {
    crate::theme::raise_on(k, el(), crate::theme::face_fill(k))
        .size(32.0, 32.0)
        .radius(crate::theme::radius::MD)
        .center()
        .child(mark)
        .a11y_hidden()
}

/// How it ended, beside the words that say it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Ending {
    Done,
    Stopped,
    Failed,
}

impl Ending {
    pub(crate) fn of(status: &str) -> Option<Self> {
        match status {
            "executed" => Some(Self::Done),
            "rejected" | "denied" | "cancelled" | "expired" => Some(Self::Stopped),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

pub(crate) fn result_mark(ending: Ending, k: &Kit) -> El {
    let (glyph, color) = match ending {
        Ending::Done => (&super::icons::CHECK, k.c.success.fg),
        Ending::Stopped => (&super::icons::X, k.c.text_muted),
        Ending::Failed => (&super::icons::X, crate::theme::danger(k)),
    };
    rune::icon(glyph, 14.0)
        .color(color)
        .key(format!("result-mark-{ending:?}"))
        .a11y_hidden()
}

/// The shelf's words: accent ink and 500 while the card still waits.
pub(crate) fn shelf_note(words: impl rune::el::IntoTextStr, waiting: bool, k: &Kit) -> El {
    text(words)
        .font(font(k, 12.0, if waiting { 500.0 } else { 400.0 }))
        .color(if waiting {
            k.c.text_accent
        } else {
            k.c.text_muted
        })
        .wrap_anywhere()
}

pub(crate) struct ActionCard {
    pub key: String,
    pub app: El,
    pub title: El,
    pub detail: Option<El>,
    pub pending: bool,
    pub body: Vec<El>,
    pub footer: Vec<El>,
}

/// Once a card is answered, also from another device, the focus stays with it and does not pass to
/// the keys of the next one.
pub(crate) fn keep_focus(card: El, key: &str, pending: bool, k: &Kit) -> El {
    if pending {
        // Takes no room, and hands the focus to the card when it goes. Nowhere else: a card that
        // scrolls out of view loses it too, and keeps the words being typed in it.
        return card.child(
            el().key("unanswered")
                .absolute(0.0, 0.0)
                .size(0.0, 0.0)
                .focus_return(key),
        );
    }
    card.focusable(!super::quota::PHONE)
        .tab_index(-1)
        .keyboard_focus_only()
        .focus_halo(k, crate::theme::radius::MD)
}

impl ActionCard {
    pub(crate) fn build(self, k: &Kit) -> El {
        let copy = match self.detail {
            // Without room for both on one line, the detail goes under the title: what is asked
            // for never gives way to why.
            Some(detail) => row()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(self.title.shrink().min_w(0.0))
                .child(detail.shrink().min_w(0.0)),
            None => self.title.grow(1.0).min_w(0.0),
        };
        let mut card = keep_focus(crate::theme::card(k), &self.key, self.pending, k)
            .key(self.key)
            .min_w(0.0)
            // A card like every card.
            .radius(crate::theme::radius::MD)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .px(10.0)
                    .py(8.0)
                    .gap(8.0)
                    .center_y()
                    .child(self.app)
                    .child(copy),
            );
        if self.pending {
            card = awaiting(k, card);
        }
        if !self.body.is_empty() {
            card = card.child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .px(10.0)
                    .pb(8.0)
                    .gap(8.0)
                    .children(self.body),
            );
        }
        card.child(crate::theme::hairline(k))
            .child(shelf(k).children(self.footer))
    }
}

/// A card that waits on the person: 1.5 of the accent around it.
pub(crate) fn awaiting(k: &Kit, card: El) -> El {
    // The solid look's accent is its ink, which as a ring is a heavy dark frame.
    let ring = if crate::theme::is_solid(k) {
        k.c.bg_accent.alpha(0.16)
    } else {
        k.c.bg_accent.alpha(0.46)
    };
    card.outline(1.5, 0.0, crate::theme::accent_line(k, ring))
}

/// The grey strip at a card's foot that holds its keys, under a hairline.
pub(crate) fn shelf(k: &Kit) -> El {
    row()
        .w_full()
        .min_h(32.0)
        .px(8.0)
        // Room under the keys for their own shadow, inside the card's edge.
        .py(6.0)
        .gap(8.0)
        .center_y()
        .justify_end()
        .flex_wrap()
        // The shelf's grey follows the card's rounded bottom corners.
        .corners([0.0, 0.0, crate::theme::radius::MD, crate::theme::radius::MD])
        .fill(crate::theme::well_fill(k))
}

/// The ending's mark, then its words, filling the shelf from the left.
pub(crate) fn outcome(words: impl rune::el::IntoTextStr, ending: Option<Ending>, k: &Kit) -> El {
    row()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .center_y()
        .children(ending.map(|e| result_mark(e, k)))
        .child(shelf_note(words, false, k).key("approval-outcome").shrink())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_reason_goes_under_the_request_and_never_squeezes_it() {
        const ASK: &str = "Bot wants to run a system command";
        const WHY: &str = "This step goes beyond its current permissions, so it waits for your \
                           decision before it runs on this computer";
        let k = Kit::neutral(false);
        let words = |width: f32, why: &'static str| {
            let mut rt = rune::Runtime::new(
                why,
                |why: &&'static str, _| {
                    let k = Kit::neutral(false);
                    ActionCard {
                        key: "card".into(),
                        app: el().size(20.0, 20.0),
                        title: text(ASK).font(font(&k, 13.0, 600.0)).wrap_anywhere(),
                        detail: Some(text(*why).font(font(&k, 12.0, 400.0)).wrap_anywhere()),
                        pending: false,
                        body: vec![],
                        footer: vec![],
                    }
                    .build(&k)
                },
                (width, 400.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            let all = rt.elements();
            let rect = |words: &str| {
                let found = all.iter().find(|e| e.text.as_deref() == Some(words));
                found.expect("the words are drawn").rect
            };
            (rect(ASK), rect(why))
        };
        let (natural, _) = rune::text::measure(ASK, &[], font(&k, 13.0, 600.0), None);
        for width in [300.0, 390.0, 560.0] {
            let ([_, y, w, h], [_, why_y, why_w, _]) = words(width, WHY);
            assert!(
                w + 1.0 >= natural,
                "{width}: the request keeps its width, got {w}"
            );
            assert!(
                why_y >= y + h,
                "{width}: the reason stands under the request"
            );
            assert!(why_w <= width, "{width}: the reason stays inside the card");
        }
        let ([_, y, _, h], [_, why_y, ..]) = words(560.0, "Read only");
        assert!(why_y < y + h, "a short reason stays beside the request");
    }
}
