//! Shared connector card primitives: draft settlement, Bot handoff, card chrome,
//! hairlined lists, and reusable layout builders.
use super::*;
use crate::theme::radius;
use crate::view::reader;
use rune::TextEdit;

pub(super) fn writing(s: &State, writes: fn(&str) -> bool) -> bool {
    s.connector_widgets.reading.iter().any(|path| writes(path))
}

pub(super) fn take_draft<T>(drafts: &mut Vec<T>, matches: impl Fn(&T) -> bool) -> Option<T> {
    drafts.iter().position(matches).map(|i| drafts.remove(i))
}

pub(super) fn send_write(s: &mut State, path: String, body: Value) {
    s.connector_widgets.reading.insert(path.clone());
    s.dispatch(Action::ConnectorWrite(path, body));
}

/// `lost` hears of a failure whose card is gone, and with it the place to say so.
pub(super) fn settle_drafts<T>(
    drafts: &mut Vec<T>,
    lost: &mut Option<String>,
    is_origin: impl Fn(&T) -> bool,
    on_error: impl FnOnce(&mut T, String),
    reply: Result<Value, String>,
) -> bool {
    match reply {
        Ok(_) => {
            drafts.retain(|c| !is_origin(c));
            true
        }
        Err(error) => {
            match drafts.iter_mut().find(|c| is_origin(c)) {
                Some(c) => on_error(c, error),
                None => *lost = Some(error),
            }
            false
        }
    }
}

pub(super) fn https_url<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v[key].as_str().filter(|u| u.starts_with("https://"))
}

pub(super) fn non_empty_or(raw: Option<&str>, fallback: &str) -> String {
    raw.filter(|t| !t.trim().is_empty())
        .map_or_else(|| tr(fallback), str::to_owned)
}

pub(super) fn handoff_note(
    s: &mut State,
    (bot_id, thread_id): (&str, Option<&str>),
    (quote_name, quote_text, max_bytes): (String, &str, usize),
    prompt: &str,
    close: impl FnOnce(&mut State),
) -> bool {
    if !s.allow_chat_texts(&[quote_text, &quote_name, prompt]) {
        return false;
    }
    close(s);
    s.select_bot_and_thread(bot_id, thread_id);
    if s.selected.as_deref() != Some(bot_id) {
        return false;
    }
    s.handoff_selection_note(quote_name, quote_text, max_bytes, prompt, true);
    true
}

pub(super) fn memo_env<'a>(s: &State, k: &'a Kit) -> impl std::hash::Hash + Copy + 'a {
    (
        s.backend_session,
        genmubot_client_core::i18n::current(),
        k.dark,
        &k.c,
        &k.ty,
    )
}

pub(super) fn v(gap: f32) -> El {
    col().w_full().gap(gap)
}

pub(super) fn h(gap: f32) -> El {
    row().w_full().gap(gap).center_y()
}

pub(super) fn wrap_row(gap: f32) -> El {
    h(gap).flex_wrap()
}

pub(super) fn interactive(
    el: El,
    k: &Kit,
    role: &'static str,
    label: String,
    focusable: bool,
    r: f32,
) -> El {
    el.role(role)
        .label(label)
        .focusable(focusable)
        .focus_halo(k, r)
        .hover(crate::theme::hover_fill(k))
        .cursor(rune::Cursor::Pointer)
}

pub(super) fn sheet(k: &Kit) -> El {
    crate::theme::raise_on(k, col(), crate::theme::face_fill(k))
        .w_full()
        .px(12.0)
        .py(8.0)
        .radius(radius::MD)
}

pub(super) fn label(k: &Kit, words: impl Into<String>, size: f32, weight: f32, color: Color) -> El {
    text(words.into()).font(font(k, size, weight)).color(color)
}

pub(super) fn heading(k: &Kit, title: impl Into<String>) -> El {
    label(k, title, 12.0, 600.0, k.c.text_muted)
}

pub(super) fn wrap_text(label: impl Into<String>, face: rune::TextStyle, color: Color) -> El {
    text(label.into())
        .font(face)
        .color(color)
        .wrap_anywhere()
        .grow(1.0)
        .min_w(0.0)
}

pub(super) fn hairlined(k: &Kit, mut container: El, items: impl IntoIterator<Item = El>) -> El {
    for (idx, item) in items.into_iter().enumerate() {
        if idx > 0 {
            container = container.child(crate::theme::hairline(k));
        }
        container = container.child(item);
    }
    container
}

#[allow(clippy::too_many_arguments)]
pub(super) fn shell(
    s: &State,
    k: &Kit,
    (prefix, title, multiline): (&'static str, String, bool),
    actions: impl IntoIterator<Item = El>,
    (close_off, on_close): (bool, fn(&mut State)),
    tabs: Option<El>,
    body: El,
) -> El {
    let mut title_el = reader::title(s, k, &format!("{prefix}-title"), title);
    let mut bar = reader::bar(&format!("{prefix}-header"));
    if multiline {
        title_el = title_el.max_lines(2);
        bar = bar.py(8.0);
    }
    let header = bar.child(title_el).children(actions).child(icon_button_off(
        format!("{prefix}-close"),
        tr("关闭面板"),
        &icons::X,
        28.0,
        k,
        close_off,
        on_close,
    ));
    let head = match tabs {
        Some(t) => col().w_full().child(header).child(t),
        None => reader::head(k, header),
    };
    reader::card_shell(s, k, prefix, head, body, multiline)
}

pub(super) fn clear_edit(edit: &mut TextEdit) {
    let focused = edit.focused;
    *edit = TextEdit::new("");
    edit.focused = focused;
}

pub(super) fn open_url_btn(
    k: &Kit,
    key: &'static str,
    label: &str,
    glyph: &'static rune::Icon,
    url: String,
) -> El {
    icon_button(key, tr(label), glyph, 28.0, k, move |s: &mut State| {
        s.dispatch(Action::OpenUrl(url.clone()));
    })
}

pub(super) fn choice_strip<I, F>(
    k: &Kit,
    strip_key: &str,
    label: &str,
    pad_x: Option<f32>,
    items: I,
) -> El
where
    I: IntoIterator<Item = (String, String, bool, bool, F)>,
    F: Fn(&mut State) + 'static,
{
    let mut strip = crate::view::tabs::choices(k, strip_key, label);
    for (key, caption, selected, off, on_press) in items {
        let mut item =
            crate::view::tabs::choice_on(k, strip_key, &key, &caption, selected, off, on_press);
        if let Some(px) = pad_x {
            item = item.px(px);
        }
        strip = strip.child(item);
    }
    strip
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyDraft {
        kind: &'static str,
        id: u32,
        sent: bool,
        error: Option<String>,
    }

    #[test]
    fn draft_settlement_keeps_failed_draft_and_clears_succeeded_draft_across_switches() {
        let mut drafts = vec![
            DummyDraft {
                kind: "calendar",
                id: 1,
                sent: true,
                error: None,
            },
            DummyDraft {
                kind: "calendar",
                id: 2,
                sent: false,
                error: None,
            },
            DummyDraft {
                kind: "team-calendar",
                id: 3,
                sent: true,
                error: None,
            },
        ];

        let mut lost = None;
        assert!(!settle_drafts(
            &mut drafts,
            &mut lost,
            |d| d.sent && d.kind == "calendar",
            |d, err| {
                d.sent = false;
                d.error = Some(err);
            },
            Err("rate limit".into()),
        ));
        assert_eq!(drafts.len(), 3);
        assert!(!drafts[0].sent);
        assert_eq!(drafts[0].error.as_deref(), Some("rate limit"));
        assert!(drafts[2].sent);
        assert!(drafts[2].error.is_none());
        assert!(lost.is_none());

        assert!(settle_drafts(
            &mut drafts,
            &mut lost,
            |d| d.sent && d.kind == "team-calendar",
            |_, _| {},
            Ok(json!({"ok": true})),
        ));
        assert_eq!(drafts.len(), 2);
        assert_eq!(drafts.iter().map(|d| d.id).collect::<Vec<_>>(), vec![1, 2]);

        let taken = take_draft(&mut drafts, |d| d.id == 2).unwrap();
        assert_eq!(taken.id, 2);
        assert_eq!(drafts.len(), 1);
    }
}
