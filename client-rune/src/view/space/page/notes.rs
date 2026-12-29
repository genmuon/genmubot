//! Comments (docs/space.md): comments on a page, kept by the server beside its versions and not
//! in the file. One may quote the words selected when it was started and name people or Bots
//! with @. On personal pages a Bot picked from the list receives the saved comment in its chat.
use super::super::Op;
use super::Editor;
use crate::model::State;
use crate::theme::{FocusHalo, font, tr};
use genmubot_client_core::i18n::t;
use rune::{El, ScrollSpec, TextEdit, col, el, row, text};
use rune_kit::Kit;
use serde_json::{Value, json};

/// A page's comments once read, and the one being written.
#[derive(Default)]
pub(crate) struct Notes {
    pub(crate) open: bool,
    pub(crate) list: Option<Result<Vec<Value>, String>>,
    /// Who else sees the page and may be named: the company's members, on a company page.
    pub(crate) people: Vec<String>,
    pub(crate) edit: TextEdit,
    /// The name Return or Tab picks while the `@` list is open; Up and Down move it.
    pub(crate) active: usize,
    pub(crate) quote: Option<String>,
    pub(crate) resolved: bool,
    /// When `list` was read: read again while the comments are open, for others' new ones.
    pub(crate) read_at: Option<std::time::Instant>,
}

/// How often open comments are read again.
// Known limit: asked again on a timer, while open; pushed with the page's news if it ever lags.
pub(crate) const REREAD: std::time::Duration = std::time::Duration::from_secs(15);

pub(crate) fn personal_page(path: &str) -> bool {
    path.starts_with("mine/") || path.starts_with("bots/") || path == "shared"
}

impl Notes {
    /// The comment being written as it is left when the app quits: [`Notes::restored`] goes on
    /// from there. `None` when there is none.
    pub(crate) fn kept(&self) -> Option<Value> {
        let mut edit = self.edit.clone();
        edit.finish_composition();
        let names = edit.pills().map(|(at, id)| json!([at.start, at.end, id]));
        let kept =
            json!({"text": edit.text, "quote": self.quote, "names": names.collect::<Vec<_>>()});
        (!edit.text.trim().is_empty()).then_some(kept)
    }

    pub(crate) fn restored(kept: &Value) -> Notes {
        let mut edit = TextEdit::new(kept["text"].as_str().unwrap_or_default());
        for name in kept["names"].as_array().into_iter().flatten() {
            let end = |i: usize| name[i].as_u64().map_or(usize::MAX, |at| at as usize);
            let label = edit.text.get(end(0)..end(1)).map(str::to_owned);
            if let (Some(label), Some(id)) = (label, name[2].as_str()) {
                edit.replace_with_pill(end(0)..end(1), id, &label);
            }
        }
        Notes {
            open: true,
            edit,
            quote: kept["quote"].as_str().map(str::to_owned),
            ..Notes::default()
        }
    }

    /// Only a pick in this field makes a pill. Typing or pasting its label is plain text.
    pub(crate) fn selected_bots(&self, path: &str) -> Vec<String> {
        let mut bots = Vec::new();
        if personal_page(path) {
            for (_, id) in self.edit.pills() {
                if !bots.iter().any(|bot| bot == id) {
                    bots.push(id.to_owned());
                }
            }
        }
        bots
    }
}

fn named(s: &State, path: &str, notes: &Notes) -> Vec<(String, Option<String>)> {
    if !personal_page(path) {
        let mut seen = std::collections::HashSet::new();
        return notes
            .people
            .iter()
            .filter(|name| seen.insert(name.as_str()))
            .map(|name| (name.clone(), None))
            .collect();
    }
    s.work_bots()
        .filter(|bot| super::is_personal_reader(bot))
        .filter_map(|bot| {
            Some((
                bot["name"].as_str()?.to_owned(),
                Some(bot["id"].as_str()?.to_owned()),
            ))
        })
        .collect()
}

/// Who the `@` being typed may name, at most six: each name, its Bot's id, and its label.
fn mentions(s: &State, path: &str, notes: &Notes) -> Vec<(String, Option<String>, String)> {
    let Some((_, query)) =
        typing(&notes.edit.text, notes.edit.range().0).filter(|_| notes.edit.focused)
    else {
        return Vec::new();
    };
    let query = query.to_lowercase();
    let choices = named(s, path, notes);
    choices
        .iter()
        .filter(|(name, _)| name.to_lowercase().contains(&query))
        .take(6)
        .map(|(name, bot)| {
            let label = match bot {
                Some(id) if choices.iter().filter(|(n, _)| n == name).count() > 1 => {
                    format!("@{name} ({id})")
                }
                _ => format!("@{name}"),
            };
            (name.clone(), bot.clone(), label)
        })
        .collect()
}

/// Up, Down, Return and Tab while the `@` list is open: move through it or pick the name.
fn choose_key(s: &mut State, path: &str, key: &rune::Key) -> bool {
    let Some(notes) = s.pages.get(path).map(|ed| &ed.notes) else {
        return false;
    };
    let found = mentions(s, path, notes);
    if found.is_empty() {
        return false;
    }
    let n = found.len();
    let at = notes.active.min(n - 1);
    match key {
        rune::Key::Enter | rune::Key::Tab => {
            let (name, bot, _) = &found[at];
            pick(s, path, name, bot.as_deref());
        }
        rune::Key::Down | rune::Key::Up => {
            let next = if *key == rune::Key::Down {
                (at + 1) % n
            } else {
                (at + n - 1) % n
            };
            if let Some(ed) = s.pages.get_mut(path) {
                ed.notes.active = next;
            }
        }
        _ => return false,
    }
    true
}

/// The `@` being typed just before byte `caret`: where it is and what follows it.
pub(crate) fn typing(text: &str, caret: usize) -> Option<(usize, &str)> {
    let before = text.get(..caret)?;
    let at = before.rfind('@')?;
    let query = &before[at + 1..];
    (!query.contains(char::is_whitespace) && query.chars().count() <= 20).then_some((at, query))
}

/// What a Bot named in a comment is sent: where, the words it is about, and what was said.
pub(crate) fn told(path: &str, quote: &str, said: &str) -> String {
    // The Bot's space tools take My files without its `mine/` (docs/space.md).
    let named = path.strip_prefix("mine/").unwrap_or(path);
    let mut out = t("资料空间里的「{0}」有一条评论提到了你：", &[named]);
    if !quote.is_empty() {
        out.push_str("\n\n> ");
        out.push_str(&quote.replace('\n', "\n> "));
    }
    out.push_str("\n\n");
    out.push_str(said);
    out
}

fn sending(s: &State, path: &str) -> bool {
    s.space
        .pending
        .iter()
        .any(|request| matches!(&request.op, Op::Comment { path: at, .. } if at == path))
}

fn send(s: &mut State, path: &str) {
    let Some(notes) = s.pages.get(path).map(|ed| &ed.notes) else {
        return;
    };
    let text = notes.edit.text.trim().to_owned();
    if text.is_empty() || sending(s, path) {
        return;
    }
    let op = Op::Comment {
        path: path.to_owned(),
        text,
        quote: notes.quote.clone().unwrap_or_default(),
        bots: notes.selected_bots(path),
    };
    if let Some(action) = s.space.queue(op) {
        s.dispatch(action);
    }
}

/// The `@…` being typed becomes `@name `.
fn pick(s: &mut State, path: &str, name: &str, bot: Option<&str>) {
    let Some(edit) = s.pages.get_mut(path).map(|ed| &mut ed.notes.edit) else {
        return;
    };
    let caret = edit.range().0;
    if let Some((at, _)) = typing(&edit.text, caret) {
        if let Some(id) = bot {
            if !personal_page(path) {
                return;
            }
            edit.replace_with_pill(at..caret, id, &format!("@{name}"));
            edit.insert(" ");
        } else {
            edit.set_selection(at, caret);
            edit.insert(&format!("@{name} "));
        }
        edit.focused = true;
    }
}

fn settle(s: &mut State, path: &str, id: &str, done: Option<bool>) {
    let op = Op::Settle {
        path: path.to_owned(),
        id: id.to_owned(),
        done,
    };
    if let Some(action) = s.space.queue(op) {
        s.dispatch(action);
    }
}

pub(super) fn open(s: &mut State, path: &str) {
    let Some(ed) = s.pages.get_mut(path) else {
        return;
    };
    ed.notes.open = true;
    // Opened: what others said since is read again.
    ed.notes.read_at = None;
    super::mirror(ed);
    let (from, to) = ed.edit.range();
    let selected = ed.edit.text.get(from..to).filter(|w| !w.trim().is_empty());
    if let Some(words) = selected {
        ed.notes.quote = Some(words.to_owned());
    }
    ed.block.focused = false;
    ed.notes.edit.focused = true;
}

/// Comments in the card header while the page has comments, or they are shown: opens or closes
/// them. New ones start from the selection toolbar over selected words, which only an editable
/// page has, so a read-only page always keeps it: readers may comment too.
#[cfg(test)]
pub(super) fn toggle(k: &Kit, path: &str, ed: &Editor, writable: bool) -> Option<El> {
    toggle_sized(
        k,
        path,
        ed,
        writable,
        if crate::view::quota::PHONE {
            36.0
        } else {
            28.0
        },
    )
}

pub(super) fn toggle_sized(
    k: &Kit,
    path: &str,
    ed: &Editor,
    writable: bool,
    size: f32,
) -> Option<El> {
    let list = ed.notes.list.as_ref().and_then(|list| list.as_ref().ok());
    let total = list.map_or(0, Vec::len);
    let unsettled = list.map_or(0, |list| list.iter().filter(|c| c["done"] != true).count());
    if total == 0 && !ed.notes.open && writable {
        return None;
    }
    let label = match unsettled {
        0 => tr("评论"),
        n => t("评论 {0}", &[&n.to_string()]),
    };
    let path = path.to_owned();
    let press = move |s: &mut State| match s.pages.get_mut(&path) {
        Some(ed) if ed.notes.open => ed.notes.open = false,
        Some(_) => open(s, &path),
        None => {}
    };
    // Open comments keep their count in sight.
    if unsettled > 0 {
        return Some(
            crate::theme::Button::new(label.clone())
                .compact()
                .variant(rune_kit::ButtonVariant::Ghost)
                .label_with(move |style, ink| {
                    row()
                        .gap(4.0)
                        .center_y()
                        .child(rune::icon(&crate::view::icons::REPLY, 14.0).color(ink))
                        .child(text(unsettled.to_string()).font(style).color(ink))
                })
                .on_press(press)
                .build(k)
                .label(label.clone())
                .help(label)
                .px(8.0)
                .keeps_text_selection()
                .key("page-notes"),
        );
    }
    let look = if ed.notes.open {
        crate::view::icon_key::Look::secondary()
    } else {
        crate::view::icon_key::Look::default()
    };
    Some(
        crate::view::icon_key::icon_key(
            "page-notes",
            label.clone(),
            &crate::view::icons::REPLY,
            size,
            k,
            look,
            press,
        )
        .help(label)
        .keeps_text_selection(),
    )
}

/// `@name`s in the accent's ink.
fn said(k: &Kit, words: &str) -> El {
    let mut spans = Vec::new();
    let mut from = None;
    for (i, c) in words.char_indices().chain([(words.len(), ' ')]) {
        match (c, from) {
            ('@', None) => from = Some(i),
            (c, Some(at)) if c.is_whitespace() => {
                if i > at + 1 {
                    spans.push(rune::Span::new(at, i).color(k.c.text_accent).weight(500.0));
                }
                from = None;
            }
            _ => {}
        }
    }
    rune::rich(words.to_owned(), spans)
        .font(font(k, 13.0, 400.0))
        .color(k.c.text_base)
        .wrap_anywhere()
        .w_full()
}

/// The words a comment is about, on a tint.
fn quoted(k: &Kit, quote: &str, lines: usize) -> El {
    text(quote.to_owned())
        .font(font(k, 12.0, 400.0))
        .color(k.c.text_muted)
        .max_lines(lines)
        .wrap_anywhere()
        .w_full()
        .min_w(0.0)
        .px(6.0)
        .py(2.0)
        .radius(crate::theme::radius::XS)
        .fill(crate::theme::tint(k))
}

/// One comment: who and when, then the words it quotes and what it says.
fn note(k: &Kit, path: &str, comment: &Value, people: &[String]) -> El {
    let id = comment["id"].as_str().unwrap_or_default().to_owned();
    let who = comment["who"].as_str().unwrap_or_default().to_owned();
    let done = comment["done"] == true;
    let mut head = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            text(who.clone())
                .font(font(k, 13.0, 600.0))
                .color(k.c.text_base)
                .max_lines(1)
                .min_w(0.0),
        )
        .child(
            text(super::super::when(
                comment["at"].as_i64().unwrap_or_default(),
            ))
            .font(font(k, 12.0, 400.0))
            .color(k.c.text_muted)
            .max_lines(1),
        )
        .child(el().grow(1.0));
    // A reply names whom it answers; there is someone to answer only where others see the page.
    if !done && people.contains(&who) {
        let (at, name) = (path.to_owned(), who.clone());
        head = head.child(crate::view::icon_button_corner(
            format!("page-note-reply-{id}"),
            tr("回复"),
            &crate::view::icons::REPLY,
            24.0,
            crate::theme::radius::XS,
            k,
            move |s| {
                if let Some(ed) = s.pages.get_mut(&at) {
                    // Into what is typed already, at the caret.
                    ed.notes.edit.insert(&format!("@{name} "));
                    ed.notes.edit.focused = true;
                }
            },
        ));
    }
    let (at, which) = (path.to_owned(), id.clone());
    head = head.child(crate::view::icon_button_corner(
        format!("page-note-done-{id}"),
        tr(if done { "重新打开" } else { "解决" }),
        if done {
            &crate::view::icons::REPEAT
        } else {
            &crate::view::icons::CHECK
        },
        24.0,
        crate::theme::radius::XS,
        k,
        move |s| settle(s, &at, &which, Some(!done)),
    ));
    if comment["mine"] == true {
        let (at, which) = (path.to_owned(), id.clone());
        head = head.child(crate::view::icon_button_corner(
            format!("page-note-delete-{id}"),
            tr("删除"),
            &crate::view::icons::TRASH_2,
            24.0,
            crate::theme::radius::XS,
            k,
            move |s| settle(s, &at, &which, None),
        ));
    }
    let quote = comment["quote"]
        .as_str()
        .filter(|q| !q.is_empty())
        .map(|quote| quoted(k, quote, 2));
    col()
        .key(format!("page-note-{id}"))
        .w_full()
        .gap(4.0)
        .child(head)
        .children(quote)
        .child(said(k, comment["text"].as_str().unwrap_or_default()))
}

pub(super) fn card(s: &State, k: &Kit, path: &str, notes: &Notes) -> El {
    let mut card = crate::theme::card(k)
        .key("page-notes-card")
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0);
    match &notes.list {
        None => card = card.child(crate::view::loading(k)),
        Some(Err(error)) => {
            card = card.child(crate::view::notice::danger(
                k,
                genmubot_client_core::i18n::t_server(error),
            ))
        }
        Some(Ok(list)) => {
            let (done, open): (Vec<&Value>, Vec<&Value>) =
                list.iter().partition(|c| c["done"] == true);
            let mut all = col().w_full().gap(10.0);
            if open.is_empty() && done.is_empty() {
                all = all.child(crate::view::empty_note(k, "还没有评论"));
            }
            for (i, comment) in open.iter().enumerate() {
                if i > 0 {
                    all = all.child(crate::theme::hairline(k));
                }
                all = all.child(note(k, path, comment, &notes.people));
            }
            if !done.is_empty() {
                let at = path.to_owned();
                let title = t("已解决 {0}", &[&done.len().to_string()]);
                all = all.child(
                    crate::view::quiet_disclosure(k, "page-notes-resolved", title, notes.resolved)
                        .self_start()
                        .radius(crate::theme::radius::XS)
                        .on_press(move |s: &mut State| {
                            if let Some(ed) = s.pages.get_mut(&at) {
                                ed.notes.resolved = !ed.notes.resolved;
                            }
                        }),
                );
                if notes.resolved {
                    for comment in done {
                        all = all.child(note(k, path, comment, &notes.people));
                    }
                }
            }
            card = card.child(crate::view::parts::dialog_scroll(
                k,
                col()
                    .key("page-notes-list")
                    .w_full()
                    .max_h(260.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(all),
            ));
        }
    }
    if let Some(quote) = &notes.quote {
        let at = path.to_owned();
        card = card.child(
            row()
                .key("page-notes-quote")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(quoted(k, quote, 1).grow(1.0))
                .child(crate::view::icon_button_corner(
                    "page-notes-unquote",
                    tr("不引用"),
                    &crate::view::icons::X,
                    24.0,
                    crate::theme::radius::XS,
                    k,
                    move |s| {
                        if let Some(ed) = s.pages.get_mut(&at) {
                            ed.notes.quote = None;
                        }
                    },
                )),
        );
    }
    let (edit_path, change_path, submit_path, key_path, go_path) = (
        path.to_owned(),
        path.to_owned(),
        path.to_owned(),
        path.to_owned(),
        path.to_owned(),
    );
    let input = crate::theme::well(
        k,
        rune_kit::TextInput::new(&notes.edit)
            .label(tr("写评论"))
            .placeholder(tr(if personal_page(path) {
                "写评论，@ 选择 Bot"
            } else if !notes.people.is_empty() {
                "写评论，@ 提到成员"
            } else {
                "写评论"
            }))
            .width(None)
            .height(32.0)
            .on_edit(move |s: &mut State| {
                &mut s.pages.entry(edit_path.clone()).or_default().notes.edit
            })
            .on_change(move |s: &mut State, _| {
                if let Some(ed) = s.pages.get_mut(&change_path) {
                    ed.notes.active = 0;
                }
            })
            .on_submit(move |s: &mut State, _| send(s, &submit_path))
            .on_key(move |s: &mut State, event, _| {
                let composing = s
                    .pages
                    .get(&key_path)
                    .is_some_and(|ed| ed.notes.edit.preedit().is_some());
                let m = event.mods;
                if !composing
                    && !(m.cmd || m.ctrl || m.alt || m.shift)
                    && choose_key(s, &key_path, &event.key)
                {
                    return true;
                }
                if event.key != rune::Key::Escape {
                    return false;
                }
                if composing {
                    return true;
                }
                if let Some(ed) = s.pages.get_mut(&key_path) {
                    ed.notes.open = false;
                }
                true
            })
            .plain()
            .build(k),
        notes.edit.focused,
    )
    .key("page-notes-input")
    .grow(1.0);
    let busy = sending(s, path);
    let go = crate::theme::Button::new(tr("发送"))
        .control_size(rune_kit::ControlSize::Small)
        .variant(rune_kit::ButtonVariant::Submit)
        .disabled(!s.ready || busy || notes.edit.text.trim().is_empty())
        .on_press(move |s: &mut State| send(s, &go_path))
        .build_beside_chat(s, k)
        .key("page-notes-send");
    card = card.child(row().w_full().gap(8.0).center_y().child(input).child(go));
    // Who the `@` being typed may name.
    let found = mentions(s, path, notes);
    if !found.is_empty() {
        let active = notes.active.min(found.len() - 1);
        let mut list = col()
            .key("page-notes-names")
            .role("listbox")
            .w_full()
            .gap(2.0);
        for (i, (name, bot, label)) in found.into_iter().enumerate() {
            let is_bot = bot.is_some();
            let at = path.to_owned();
            let mut line = row()
                .key(format!("page-notes-name-{i}"))
                .role("option")
                .label(label.clone())
                .checked(i == active)
                .focusable(true)
                .w_full()
                .min_h(28.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(crate::theme::radius::XS)
                .hover(crate::theme::hover_fill(k))
                .focus_halo(k, crate::theme::radius::XS)
                .child(
                    text(label)
                        .font(font(k, 13.0, 500.0))
                        .color(k.c.text_base)
                        .max_lines(1)
                        .grow(1.0)
                        .min_w(0.0),
                )
                .on_press(move |s: &mut State| pick(s, &at, &name, bot.as_deref()));
            if i == active {
                line = line.fill(crate::theme::hover_fill(k));
            }
            if is_bot {
                line = line.child(
                    text(tr("Bot"))
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted),
                );
            }
            list = list.child(line);
        }
        card = card.child(list);
    }
    card
}

/// The `space-page-notes` scene: the comments open on `path` with `comments`, `people` to name,
/// a quote, and `typed` in the box.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn scene(
    s: &mut State,
    path: &str,
    comments: Vec<Value>,
    people: &[&str],
    quote: &str,
    typed: &str,
) {
    let ed = s.pages.entry(path.to_owned()).or_default();
    let mut edit = TextEdit::new(typed);
    edit.focused = true;
    let end = edit.text.len();
    edit.set_selection(end, end);
    ed.block.focused = false;
    ed.notes = Notes {
        open: true,
        list: Some(Ok(comments)),
        people: people.iter().map(|p| (*p).to_owned()).collect(),
        edit,
        active: 0,
        quote: Some(quote.to_owned()),
        resolved: true,
        read_at: Some(std::time::Instant::now()),
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_personal_comment_only_notifies_the_picked_ids_still_in_the_draft() {
        let path = "mine/sample.md";
        let mut s = State {
            bots: vec![
                json!({"id": "bot-1", "name": "Helper"}),
                json!({"id": "bot-2", "name": "Helper"}),
                json!({"id": "room-1", "name": "Chat", "provider": "room"}),
                json!({"id": "team-1", "name": "Helper", "team": {"role": "member"}}),
            ],
            ..State::default()
        };
        scene(&mut s, path, vec![], &[], "", "@Helper @H");
        assert_eq!(named(&s, path, &s.pages[path].notes).len(), 2);
        pick(&mut s, path, "Helper", Some("bot-2"));
        let notes = &mut s.pages.get_mut(path).unwrap().notes;
        assert_eq!(notes.selected_bots(path), ["bot-2"]);
        assert_eq!(notes.edit.text, "@Helper @Helper ");
        notes.edit.set_caret(0);
        notes.edit.insert("Message: ");
        assert_eq!(notes.selected_bots(path), ["bot-2"]);
        let (range, _) = notes.edit.pills().next().unwrap();
        notes.edit.set_selection(range.start, range.end);
        notes.edit.paste("@Helper");
        assert_eq!(notes.edit.text, "Message: @Helper @Helper ");
        assert!(notes.selected_bots(path).is_empty());
    }

    #[test]
    fn company_candidates_and_member_mentions_do_not_select_personal_bots() {
        let mut s = State {
            bots: vec![json!({"id": "bot-1", "name": "Sam"})],
            ..State::default()
        };
        for path in ["company/team/sample.md", "files/team/sample.md"] {
            scene(&mut s, path, vec![], &["Sam"], "", "Hello @");
            assert_eq!(
                named(&s, path, &s.pages[path].notes),
                [("Sam".into(), None)]
            );
            pick(&mut s, path, "Sam", None);
            let notes = &s.pages[path].notes;
            assert_eq!(notes.edit.text, "Hello @Sam ");
            assert!(notes.selected_bots(path).is_empty());
        }
    }

    #[test]
    fn toggle_stays_visible_on_writable_page_when_all_comments_are_resolved() {
        let k = crate::theme::kit(false);
        let path = "mine/sample.md";

        let mut empty = Editor::default();
        empty.notes.open = false;
        empty.notes.list = Some(Ok(Vec::new()));
        assert!(toggle(&k, path, &empty, true).is_none());

        let mut resolved_only = Editor::default();
        resolved_only.notes.open = false;
        resolved_only.notes.list = Some(Ok(vec![json!({"id": "c1", "done": true})]));
        assert!(
            toggle(&k, path, &resolved_only, true).is_some(),
            "resolved comments must keep toggle visible so users can reopen history"
        );

        let mut unsettled = Editor::default();
        unsettled.notes.open = false;
        unsettled.notes.list = Some(Ok(vec![
            json!({"id": "c1", "done": true}),
            json!({"id": "c2", "done": false}),
        ]));
        assert!(toggle(&k, path, &unsettled, true).is_some());
    }
}
