//! A badge: a count, a dot, or a word or two of status. An 18-high capsule, 7 aside, 12/500.
pub use super::*;

#[derive(Clone, Copy)]
pub enum Tone {
    Plain,
    /// A count: a pale accent capsule, the number in the accent's ink, a hairline ring.
    Iris,
    Success,
    Warning,
    Danger,
}

pub fn badge(words: impl Into<String>, tone: Tone, k: &Kit) -> El {
    use crate::theme::{Kind, status};
    let accent = k.c.bg_accent;
    let soft = |kind| {
        let s = status(k.dark, kind);
        (s.ink, s.surface.alpha(0.76), s.fill.alpha(0.24))
    };
    let (ink, surface, ring) = match tone {
        Tone::Plain => (k.c.text_weak, crate::theme::tint(k), Color::TRANSPARENT),
        Tone::Iris => (
            k.c.text_accent,
            crate::theme::accent_wash(k, crate::theme::face_fill(k)),
            accent.alpha(0.34),
        ),
        Tone::Success => soft(Kind::Success),
        Tone::Warning => soft(Kind::Warning),
        Tone::Danger => soft(Kind::Danger),
    };
    let iris = matches!(tone, Tone::Iris);
    let words = words.into();
    let mut e = row()
        .role("status")
        .label(words.clone())
        .h(18.0)
        .min_w(18.0)
        .px(7.0)
        .center()
        .radius(crate::theme::radius::PILL)
        .fill(surface)
        .border(0.5, ring)
        .child(
            text(words)
                .font(crate::theme::tnum(font(
                    k,
                    12.0,
                    if iris { 600.0 } else { 500.0 },
                )))
                .color(ink)
                .truncate()
                .a11y_hidden(),
        );
    if iris {
        e = e.shadow(1.0, 2.0, accent.alpha(0.2));
    }
    e
}

/// Keep alerts clear of the scope icon and the count in the rail's second column.
pub(super) fn bookmark_dot(dot: El) -> El {
    dot.size(5.0, 5.0).absolute(16.0, 3.0)
}

/// The desktop rail's fixed second column fits a plain count up to 99+.
pub(super) fn bookmark_count(count: u64, rail: bool, k: &Kit) -> El {
    let (label, size) = if count > 99 {
        ("99+".to_owned(), 10.0)
    } else {
        (count.to_string(), 12.0)
    };
    if !rail {
        return badge(label, Tone::Iris, k);
    }
    let style = crate::theme::ui(line(k, 12.0).min(size), 600.0);
    text(label)
        .font(crate::theme::tnum(style))
        .color(k.c.text_accent)
        .role("status")
}

/// A widget not opened yet. On the rail the word takes a count's place and type. In a language
/// where it is wider than "99+", and would touch the icon or the rim, a dot says it.
pub(super) fn bookmark_new(rail: bool, k: &Kit) -> El {
    let word = tr("新");
    if !rail {
        return badge(word, Tone::Iris, k);
    }
    let style = |size| crate::theme::ui(line(k, 12.0).min(size), 600.0);
    let fits = |size: &f32| rune::text::measure(&word, &[], style(*size), None).0 <= 20.0;
    match [12.0, 10.0].into_iter().find(fits) {
        Some(size) => text(word.clone())
            .font(style(size))
            .color(k.c.text_accent)
            .role("status")
            .label(word),
        None => dot(word, k),
    }
}

/// `dot`: 8pt of plain accent, only saying something is new; `label` is what a reader hears.
pub fn dot(label: impl Into<String>, k: &Kit) -> El {
    el().size(8.0, 8.0)
        .radius(crate::theme::radius::PILL)
        .fill(k.c.bg_accent)
        .role("status")
        .label(label)
}

/// A status in a list or a card header: a dot and a word. Normal words stay uncoloured, so only
/// what needs a look stands out; warning and danger take their tone, ended ones go muted.
pub fn state(words: impl Into<String>, tone: Tone, k: &Kit) -> El {
    use crate::theme::{Kind, status};
    let (dot, ink) = match tone {
        Tone::Plain => (k.c.text_muted.alpha(0.6), k.c.text_muted),
        Tone::Iris => (k.c.bg_accent, k.c.text_base),
        Tone::Success => (status(k.dark, Kind::Success).fill, k.c.text_base),
        Tone::Warning => {
            let s = status(k.dark, Kind::Warning);
            (s.fill, s.text)
        }
        Tone::Danger => {
            let s = status(k.dark, Kind::Danger);
            (s.fill, s.text)
        }
    };
    let words = words.into();
    row()
        .role("status")
        .label(words.clone())
        .gap(6.0)
        .center_y()
        .child(
            el().size(6.0, 6.0)
                .radius(crate::theme::radius::PILL)
                .fill(dot),
        )
        .child(
            text(words)
                .font(font(k, 13.0, 400.0))
                .color(ink)
                .max_lines(1)
                .a11y_hidden(),
        )
}
