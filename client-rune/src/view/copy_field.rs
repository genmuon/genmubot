//! CopyField: text copied with one press. The value sits in a raised key, monospace, and the
//! copy mark is split off at the end; once copied, a green tick pops in for two seconds.
use super::*;
use std::time::Instant;

const SHOWN: std::time::Duration = std::time::Duration::from_secs(2);

/// The tick pops 0 → 1.45 → 0.96 → 1.06 → 1 over 800ms.
static POP: [rune::Beat; 5] = [
    rune::Beat::new(0.0).scale(0.0),
    rune::Beat::new(0.32).scale(1.45),
    rune::Beat::new(0.48).scale(0.96),
    rune::Beat::new(0.64).scale(1.06),
    rune::Beat::new(0.8).scale(1.0),
];
/// And a ring spreads behind it, fading in and out.
static RING: [rune::Beat; 3] = [
    rune::Beat::new(0.0).scale(1.0).opacity(0.0),
    rune::Beat::new(0.4).scale(1.45).opacity(1.0),
    rune::Beat::new(0.8).scale(1.9).opacity(0.0),
];

pub fn copy_field(s: &State, k: &Kit, key: &str, label: &str, value: &str) -> El {
    let copied = s.copied(key);
    let success = k.c.success.fg;
    let side = 32.0;
    let mark = if copied {
        el().key(format!("{key}-tick"))
            .role("status")
            .label(tr("已复制"))
            .size(side, side)
            .center()
            .child(
                el().absolute(side * 0.3, side * 0.3)
                    .size(side * 0.4, side * 0.4)
                    .radius(crate::theme::radius::PILL)
                    .border(1.5, success)
                    .sequence(rune::Sequence::new(&RING)),
            )
            .child(
                rune::icon(&icons::CHECK, 16.0)
                    .color(success)
                    .sequence(rune::Sequence::new(&POP)),
            )
    } else {
        el().size(side, side).center().a11y_hidden().child(
            rune::icon(&icons::COPY, 16.0)
                .color(k.c.icon_base)
                .group_color(k.c.text_accent),
        )
    };
    let value_text = value.to_owned();
    let key_owned = key.to_owned();
    let text = text(value)
        .font(k.ty.mono)
        .color(k.c.text_base)
        .wrap_anywhere();
    let copy_label = genmubot_client_core::i18n::t("复制{0}", &[&tr(label)]);
    crate::theme::raise_on(k, row(), crate::theme::face_fill(k))
        .key(key)
        .role("button")
        .label(copy_label.clone())
        .help(copy_label)
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .min_h(side)
        .radius(crate::theme::radius::MD)
        .clip_rounded(crate::theme::radius::MD)
        .items_stretch()
        .hover_group()
        .hover(crate::theme::key_hover(k))
        .focus_halo(k, crate::theme::radius::MD)
        .child(
            text.grow(1.0)
                .min_w(0.0)
                .self_center()
                .px(10.0)
                .py(6.0)
                .a11y_hidden(),
        )
        .child(el().w(1.0).fill(crate::theme::separator(k)).a11y_hidden())
        .child(mark.self_center())
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            tx.copy(value_text.clone());
            s.mark_copied(&key_owned);
            tx.wake_after(SHOWN);
        })
}

/// Puts each tick back to the copy mark two seconds after it was copied.
pub(super) fn poll(s: &mut State) -> bool {
    if s.copied
        .as_ref()
        .is_some_and(|(_, until)| Instant::now() >= *until)
    {
        s.copied = None;
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, Env, Runtime};

    fn view(s: &State, _: &mut Cx<State>) -> El {
        let k = crate::theme::with_system(s, false);
        col()
            .padding(10.0)
            .child(copy_field(s, &k, "code", "登录码", "ABCD-1234"))
    }

    #[test]
    fn pressing_copies_the_value_and_ticks_until_poll_expires_it() {
        let mut rt = Runtime::new(State::default(), view, (300.0, 80.0), Env::new(false, 1.0));
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        rt.frame(0.0);
        assert!(rt.find("code-tick").is_none());
        let (x, y) = rt.find("code").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.find("code-tick").is_some());
        assert_eq!(
            clipboard.text().as_deref().map(String::as_str),
            Some("ABCD-1234")
        );
        let nodes = rt.accessibility_tree().nodes;
        let (_, tick) = nodes
            .iter()
            .find(|(_, n)| n.author_id() == Some("code-tick"))
            .expect("the copy result is announced");
        assert_eq!(tick.label(), Some(tr("已复制").as_str()));
        assert_eq!(tick.live(), Some(rune::rune_a11y::Live::Polite));
        assert!(!poll(&mut rt.state), "still shown inside two seconds");
        rt.state.copied.as_mut().unwrap().1 -= SHOWN;
        assert!(poll(&mut rt.state));
        // The controller redraws after a poll that changed state.
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.find("code-tick").is_none());
    }
}
