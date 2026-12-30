//! A page of the space being edited, with everyone else's carets (docs/space.md).
//!
//! The field holds plain Markdown. What is typed goes into the shared document as one splice
//! ([`collab::type_into`]), so undo ([`collab::Undo`]) takes back only words typed here; what
//! others type comes back into the field with this caret kept beside the same words. Bot
//! persona, memory, skills and the shared memory open here too: they are pages to the server.
use crate::model::JsonExt;
use crate::model::{Action, State, TeamChange, TeamReply};
use crate::theme::{FocusHalo as _, font, line, radius, tr};
use genmubot_client_core::collab::{self, Kind, live::Replica, yrs::Doc};
use genmubot_client_core::i18n::t;
use rune::{Color, El, ScrollSpec, TextEdit, TextHighlight, col, el, row, text};
use rune_kit::Kit;
use serde_json::Value;

pub(crate) const MEMORY_PROMPT_LIMIT: usize = 8 * 1024;
pub(crate) const MEMORY_WARN_BYTES: usize = 6 * 1024;
pub(crate) const MEMORY_MAX_BYTES: usize = 64 * 1024;
const MEMORY_RESTORED_PREFIX: &str = "/memory/restored?";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MemoryScope {
    pub(crate) scope: String,
    pub(crate) bot: Option<String>,
    pub(crate) shared: bool,
    pub(crate) persona: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MemoryCapacity {
    pub(crate) bytes: usize,
    pub(crate) display_limit: usize,
    pub(crate) near_limit: bool,
    pub(crate) over_prompt_limit: bool,
    pub(crate) persona: bool,
}

pub(crate) fn memory_scope(path: &str) -> Option<MemoryScope> {
    if path == "shared" {
        return Some(MemoryScope {
            scope: "shared".into(),
            bot: None,
            shared: true,
            persona: false,
        });
    }
    let rest = path.strip_prefix("bots/")?;
    if let Some(id) = rest
        .strip_suffix("/memory")
        .filter(|id| !id.is_empty() && !id.contains('/'))
    {
        return Some(MemoryScope {
            scope: format!("bot:{id}:MEMORY.md"),
            bot: Some(id.to_owned()),
            shared: false,
            persona: false,
        });
    }
    if let Some(id) = rest
        .strip_suffix("/persona")
        .filter(|id| !id.is_empty() && !id.contains('/'))
    {
        return Some(MemoryScope {
            scope: format!("bot:{id}:AGENTS.md"),
            bot: Some(id.to_owned()),
            shared: false,
            persona: true,
        });
    }
    None
}

pub(crate) fn memory_capacity(scope: &MemoryScope, text: &str) -> MemoryCapacity {
    let bytes = text.len();
    if scope.persona {
        MemoryCapacity {
            bytes,
            display_limit: MEMORY_MAX_BYTES,
            near_limit: bytes >= MEMORY_MAX_BYTES * 3 / 4,
            over_prompt_limit: false,
            persona: true,
        }
    } else {
        MemoryCapacity {
            bytes,
            display_limit: MEMORY_PROMPT_LIMIT,
            near_limit: bytes >= MEMORY_WARN_BYTES,
            over_prompt_limit: bytes > MEMORY_PROMPT_LIMIT,
            persona: false,
        }
    }
}

pub(crate) fn memory_history_path(scope: &str) -> String {
    format!("/memory/history?scope={}", crate::model::segment(scope))
}

fn memory_restored_reply(path: &str, scope: &str) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    ser.append_pair("path", path);
    ser.append_pair("scope", scope);
    format!("{MEMORY_RESTORED_PREFIX}{}", ser.finish())
}

pub(crate) fn memory_restore_answered(
    s: &mut State,
    reply_path: &str,
    result: &Result<Value, String>,
) -> bool {
    let Some(qs) = reply_path.strip_prefix(MEMORY_RESTORED_PREFIX) else {
        return false;
    };
    let (mut doc_path, mut scope) = (String::new(), String::new());
    for (k, v) in url::form_urlencoded::parse(qs.as_bytes()) {
        match k.as_ref() {
            "path" => doc_path = v.into_owned(),
            "scope" => scope = v.into_owned(),
            _ => {}
        }
    }
    if let Some(ed) = s.pages.get_mut(&doc_path) {
        ed.restoring = None;
    }
    match result {
        Ok(value) => {
            let live = !doc_path.is_empty() && s.space.live.as_deref() == Some(doc_path.as_str());
            let still_shown =
                live || (s.fixture && !doc_path.is_empty() && s.documents.contains_key(&doc_path));
            if still_shown {
                s.space.error = None;
            }
            if let Some(ed) = s.pages.get_mut(&doc_path) {
                ed.base = None;
                ed.block.focused = false;
            }
            if !doc_path.is_empty() {
                if s.fixture {
                    if let Some(restored) = value["text"].as_str()
                        && let Some(link) = s.documents.get(&doc_path)
                        && let Some(replica) = link.shared.lock().unwrap().replica.as_mut()
                    {
                        replica.doc =
                            collab::load(Kind::Page, restored).unwrap_or_else(|_| collab::doc());
                    }
                } else if live {
                    super::close(s, &doc_path);
                    super::open(s, &doc_path);
                }
            }
            let history_open =
                still_shown && s.pages.get(&doc_path).is_some_and(|ed| ed.history_open);
            if !scope.is_empty() {
                let history_path = memory_history_path(&scope);
                if history_open {
                    s.dispatch(Action::ReadPanel(history_path));
                } else {
                    s.panel_cache.remove(&history_path);
                }
            }
        }
        Err(error) => {
            s.space.error = Some(error.clone());
        }
    }
    true
}

fn can_compact_bot(b: &Value, shared: bool) -> bool {
    b["provider"] != "room"
        && b["id"].is_string()
        && b["special"].is_null()
        && (!shared || b["team"].is_null())
}

fn compaction_bot(s: &State, scope: &MemoryScope) -> Option<String> {
    if let Some(id) = &scope.bot {
        return s
            .bots
            .iter()
            .find(|b| b["id"].as_str() == Some(id.as_str()) && can_compact_bot(b, false))
            .and_then(|b| b["id"].as_str().map(str::to_owned));
    }
    let shared = scope.shared;
    s.bots
        .iter()
        .find(|b| b["main"] == true && can_compact_bot(b, shared))
        .or_else(|| {
            s.selected
                .as_deref()
                .and_then(|id| s.bots.iter().find(|b| b["id"].as_str() == Some(id)))
                .filter(|b| can_compact_bot(b, shared))
        })
        .or_else(|| s.bots.iter().find(|b| can_compact_bot(b, shared)))
        .and_then(|b| b["id"].as_str().map(str::to_owned))
}

fn compacting(s: &State, path: &str) -> bool {
    s.pages.get(path).is_some_and(|ed| ed.compact_base.is_some())
        || s.space.pending.iter().any(|req| matches!(&req.op, super::Op::CompactMemory { path: target, .. } if target == path))
}

fn compact_memory(s: &mut State, path: &str) {
    if !s.ready
        || compacting(s, path)
        || s.space
            .shown
            .as_ref()
            .is_none_or(|item| item["path"] != path)
    {
        return;
    }
    let Some(scope) = memory_scope(path).filter(|scope| !scope.persona) else {
        return;
    };
    let Some(bot) = compaction_bot(s, &scope) else {
        return;
    };
    let Some(link) = s.documents.get(path) else {
        return;
    };
    let mut shared = link.shared.lock().unwrap();
    if shared.error.is_some() || shared.writable_replica().is_none() {
        return;
    }
    drop(shared);
    with(s, path, sync);
    let Some(ed) = s.pages.get(path) else { return };
    if ed.restoring.is_some() || ed.edit.text.trim().is_empty() || ed.block.preedit().is_some() {
        return;
    }
    let op = super::Op::CompactMemory {
        path: path.to_owned(),
        bot,
        base: std::sync::Arc::from(ed.edit.text.as_str()),
    };
    if let Some(action) = s.space.queue(op) {
        s.space.error = None;
        s.dispatch(action);
    }
}

fn compact_button(s: &State, k: &Kit, path: &str, key: &'static str, offline: bool) -> El {
    let loading = compacting(s, path);
    let disabled =
        offline || !s.ready || s.pages.get(path).is_some_and(|ed| ed.restoring.is_some());
    let path = path.to_owned();
    crate::view::quick_action::button(k, tr("让 AI 整理去重"), loading, disabled, move |s| {
        compact_memory(s, &path);
    })
    .key(key)
}

pub(super) fn compaction_answered(
    s: &mut State,
    path: &str,
    base: std::sync::Arc<str>,
    reply: Result<bool, String>,
) {
    let Some(scope) = memory_scope(path) else {
        return;
    };
    let shown = s
        .space
        .shown
        .as_ref()
        .is_some_and(|item| item["path"] == path);
    match reply {
        Ok(false) => return,
        Ok(true) => {}
        Err(message) => {
            if shown {
                s.space.error = Some(message);
            }
            return;
        }
    };
    // The server broadcasts the saved edit over the live document. Keep the control busy
    // until that change arrives, without replacing the replica or losing local keystrokes.
    if let Some(ed) = s.pages.get_mut(path)
        && ed.base.as_deref() == Some(base.as_ref())
    {
        ed.compact_base = Some(base);
    }
    let history = memory_history_path(&scope.scope);
    s.panel_cache.remove(&history);
    if shown && s.pages.get(path).is_some_and(|ed| ed.history_open) {
        s.dispatch(Action::ReadPanel(history));
    }
}

fn snapshot_time(raw: &str) -> String {
    use chrono::{DateTime, Local, NaiveDateTime};
    DateTime::parse_from_rfc3339(raw)
        .map(|time| {
            time.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .or_else(|_| {
            NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f").map(|time| {
                time.and_utc()
                    .with_timezone(&Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
        })
        .unwrap_or_else(|_| raw.to_owned())
}

fn memory_history_drawer(
    s: &State,
    k: &Kit,
    path: &str,
    scope: &MemoryScope,
    writable: bool,
) -> El {
    let history_path = memory_history_path(&scope.scope);
    let restoring = s.pages.get(path).and_then(|ed| ed.restoring);
    let mut card = crate::theme::card(k)
        .key("memory-history-drawer")
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0);
    let Some(data) = s.panel_cache.get(&history_path) else {
        return card.child(crate::view::loading(k));
    };
    if let Some(error) = data["error"].as_str() {
        return card.child(crate::view::notice::danger(
            k,
            genmubot_client_core::i18n::t_server(error),
        ));
    }
    let snapshots = data["snapshots"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if snapshots.is_empty() {
        return card.child(crate::view::empty_note(k, "还没有历史版本"));
    }
    let mut list = col().w_full().gap(8.0);
    for (idx, snap) in snapshots.iter().enumerate() {
        if idx > 0 {
            list = list.child(crate::theme::hairline(k));
        }
        let id = snap["id"].as_i64().unwrap_or(idx as i64);
        let source = snap["source"].as_str().unwrap_or("");
        let (source_label, source_tone) = match source {
            "owner" => (tr("手动保存"), crate::view::badge::Tone::Plain),
            "bot" => (tr("Bot 更新"), crate::view::badge::Tone::Iris),
            "before_restore" => (tr("恢复前备份"), crate::view::badge::Tone::Warning),
            other => (other.to_owned(), crate::view::badge::Tone::Plain),
        };
        let created = snapshot_time(snap["created_at"].as_str().unwrap_or(""));
        let bytes = snap["bytes"].as_u64().unwrap_or(0);
        let size_text = crate::view::composer_attachments::file_size(bytes);
        let preview = snap["preview"]
            .as_str()
            .filter(|p| !p.trim().is_empty())
            .or_else(|| snap["text"].as_str().filter(|p| !p.trim().is_empty()))
            .unwrap_or("");
        let restore_path = path.to_owned();
        let restore_scope = scope.scope.clone();
        let disabled =
            !writable || !s.ready || s.busy || restoring.is_some() || compacting(s, path);
        let head = row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(
                text(created)
                    .font(crate::theme::tnum(font(k, 12.0, 500.0)))
                    .color(k.c.text_base)
                    .max_lines(1),
            )
            .child(crate::view::badge::badge(source_label, source_tone, k))
            .child(
                text(size_text)
                    .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                    .color(k.c.text_muted)
                    .max_lines(1),
            )
            .child(el().grow(1.0))
            .children(writable.then(|| {
                crate::view::icon_button_off_corner(
                    format!("memory-restore-{id}"),
                    tr("恢复此版本"),
                    &crate::view::icons::UNDO,
                    24.0,
                    radius::XS,
                    k,
                    disabled,
                    move |s: &mut State| {
                        s.error = None;
                        s.space.error = None;
                        if s.fixture {
                            return;
                        }
                        s.pages.entry(restore_path.clone()).or_default().restoring = Some(id);
                        s.dispatch(Action::Team {
                            path: "/memory/restore".into(),
                            change: TeamChange::Post(serde_json::json!({
                                "scope": restore_scope,
                                "snapshot_id": id,
                            })),
                            reply: TeamReply::Inline(memory_restored_reply(
                                &restore_path,
                                &restore_scope,
                            )),
                        });
                    },
                )
            }));
        let mut item = col()
            .key(format!("memory-snapshot-{id}"))
            .w_full()
            .gap(4.0)
            .child(head);
        if !preview.is_empty() {
            item = item.child(
                text(preview.to_owned())
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .max_lines(2)
                    .wrap_anywhere()
                    .w_full(),
            );
        }
        list = list.child(item);
    }
    card = card.child(crate::view::parts::dialog_scroll(
        k,
        col()
            .key("memory-history-list")
            .w_full()
            .max_h(260.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(list),
    ));
    card
}

/// One open page's field, by path in [`State::pages`].
#[derive(Default)]
pub(crate) struct Editor {
    pub(crate) edit: TextEdit,
    /// What the field said when it last matched the document; `None` until it first does.
    base: Option<String>,
    /// The document's state when the field last matched it, to find places of `base` in the
    /// document after others changed it ([`collab::moved`]).
    snap: Vec<u8>,
    /// Which document `snap` is of: a rejoin makes a new one with a history of its own.
    snap_of: Option<std::sync::Arc<str>>,
    /// The caret last sent, in bytes.
    sent: Option<(usize, usize)>,
    undo: Option<collab::Undo>,
    /// The block being typed in, as quiet.md has it: the rest of the page stays set as it reads.
    pub(crate) block: TextEdit,
    /// Where `block` is in `edit`, in bytes.
    span: (usize, usize),
    /// An ↑ (`true`) or ↓ left to the field, and where its caret was: still there afterwards,
    /// the caret was on the block's first or last line as drawn, so it goes to the next block.
    nudge: Option<(bool, usize)>,
    pub(crate) ask: Option<Ask>,
    pub(crate) earlier: Option<(ReadBaseline, Result<String, String>)>,
    pub(crate) notes: notes::Notes,
    /// Inline memory/persona snapshot drawer open state.
    pub(crate) history_open: bool,
    /// Snapshot ID currently being restored via `POST /memory/restore`.
    pub(crate) restoring: Option<i64>,
    pub(super) compact_base: Option<std::sync::Arc<str>>,
    /// Code, settings or data ([`collab::plain`]): one block, and nothing in it is Markdown.
    plain: bool,
    /// Pictures saved while the IME is composing a word: their links go in after it.
    pictures: Vec<String>,
    /// Block index last jumped to from the widescreen document outline (TOC).
    active_toc: Option<usize>,
}

/// The version in the open document's change notice. Reopening the same path creates a new Doc.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ReadBaseline {
    document: std::sync::Arc<str>,
    pub(super) id: String,
}

impl ReadBaseline {
    pub(super) fn of(replica: &Replica) -> Option<Self> {
        Some(Self {
            document: replica.doc.guid(),
            id: replica.changed.as_ref()?["then"].as_str()?.to_owned(),
        })
    }
}

/// Ask the Bot to edit (docs/space.md): the words selected when it was asked, and what the Bot
/// made of them, shown until accepted or let go.
#[derive(Default)]
pub(crate) struct Ask {
    /// The selection, in bytes of the document as `snap` saved it.
    from: usize,
    to: usize,
    snap: Vec<u8>,
    snap_of: Option<std::sync::Arc<str>>,
    original: String,
    bot: String,
    pub(crate) edit: TextEdit,
    pub(super) request_id: Option<String>,
    pub(crate) said: Option<Result<String, String>>,
}

/// The Bot that rewrites: the one open in the chat, or else the first that can.
pub(super) fn rewriter(s: &State) -> Option<(String, String)> {
    chosen(s, |bot| bot["provider"] == "claude")
}

/// A Bot of your own: a shared Team Bot reads nothing personal, and others read its chat.
pub(super) fn is_personal_reader(bot: &Value) -> bool {
    bot["provider"] != "room"
        && bot["id"].is_string()
        && !bot["team"].is_object()
        && bot["special"].is_null()
        && bot["members"].is_null()
}

/// The Bot to talk about a file with: as [`rewriter`], one that may read the space.
/// Excludes shared Team Bots, `special` Bots, and rooms.
pub(super) fn reader(s: &State) -> Option<(String, String)> {
    chosen(s, |_| true)
}

/// Like [`reader`], but for `bots/<bot_id>/outputs/...` prefers `<bot_id>` when it is an
/// eligible personal Bot.
pub(super) fn reader_for(s: &State, path: &str) -> Option<(String, String)> {
    if let Some(bot_id) = path
        .strip_prefix("bots/")
        .and_then(|rest| rest.split_once("/outputs/"))
        .map(|(id, _)| id)
        && let Some(bot) = s
            .bots
            .iter()
            .find(|bot| bot["id"] == bot_id && is_personal_reader(bot))
    {
        return Some((
            bot_id.to_owned(),
            bot["name"].as_str().unwrap_or_default().to_owned(),
        ));
    }
    reader(s)
}

fn chosen(s: &State, also: impl Fn(&Value) -> bool) -> Option<(String, String)> {
    let can = |bot: &&Value| is_personal_reader(bot) && also(bot);
    s.selected
        .as_ref()
        .and_then(|id| s.bots.iter().find(|bot| bot["id"] == id.as_str()))
        .filter(can)
        .or_else(|| s.bots.iter().find(can))
        .map(|bot| {
            let name = bot["name"].as_str().unwrap_or_default();
            (
                bot["id"].as_str().unwrap_or_default().to_owned(),
                name.to_owned(),
            )
        })
}

fn start_ask(s: &mut State, path: &str) {
    let Some((bot, _)) = rewriter(s) else {
        return;
    };
    // What was typed goes in first, so the selection is a stretch of the document.
    with(s, path, sync);
    let Some(ed) = s.pages.get_mut(path) else {
        return;
    };
    let (from, to) = (
        ed.edit.anchor.min(ed.edit.focus),
        ed.edit.anchor.max(ed.edit.focus),
    );
    let Some(original) = ed.edit.text.get(from..to).filter(|t| !t.trim().is_empty()) else {
        return;
    };
    let mut edit = TextEdit::default();
    edit.focused = true;
    ed.block.focused = false;
    ed.ask = Some(Ask {
        from,
        to,
        snap: ed.snap.clone(),
        snap_of: ed.snap_of.clone(),
        original: original.to_owned(),
        bot,
        edit,
        ..Ask::default()
    });
}

fn send_ask(s: &mut State, path: &str) {
    let Some(ask) = s.pages.get_mut(path).and_then(|ed| ed.ask.as_mut()) else {
        return;
    };
    let words = ask.edit.text.trim().to_owned();
    if words.is_empty() || ask.request_id.is_some() || ask.said.is_some() {
        return;
    }
    let request_id = genmubot_client_core::Api::request_id();
    let op = super::Op::Rewrite {
        request_id: request_id.clone(),
        path: path.to_owned(),
        bot: ask.bot.clone(),
        text: ask.original.clone(),
        ask: words,
    };
    if let Some(action) = s.space.queue(op) {
        ask.request_id = Some(request_id);
        s.dispatch(action);
    }
}

/// What the Bot wrote goes in place of what was selected, wherever others' typing moved it; typed
/// here, so ⌘Z takes it back. Refused once the selected words themselves changed.
fn accept(s: &mut State, path: &str) {
    let mut changed = false;
    with(s, path, |ed, r| {
        let Some(Ask {
            from,
            to,
            snap,
            snap_of,
            original,
            said: Some(Ok(new)),
            ..
        }) = ed.ask.take()
        else {
            return Synced::default();
        };
        let first = sync(ed, r);
        let now = r.text();
        let at = (snap_of == Some(r.doc.guid()))
            .then(|| collab::moved(&snap, from, to, &r.doc))
            .flatten()
            .filter(|&(f, t)| now.get(f..t) == Some(original.as_str()) && ed.edit.text == now);
        let Some((f, t)) = at else {
            changed = true;
            return first;
        };
        ed.edit.set_selection(f, t);
        ed.edit.insert(&new);
        let then = sync(ed, r);
        Synced {
            dirty: first.dirty || then.dirty,
            caret: then.caret.or(first.caret),
            redraw: true,
        }
    });
    if changed {
        s.space.error = Some(tr("选中的文字已经变了"));
    }
}

impl Editor {
    fn undo(&mut self, doc: &Doc) -> &mut collab::Undo {
        if !self.undo.as_ref().is_some_and(|undo| undo.of(doc)) {
            self.undo = Some(collab::Undo::new(doc));
        }
        self.undo.as_mut().expect("just made")
    }
}

/// What a [`sync`] did.
#[derive(Debug, Default, PartialEq)]
struct Synced {
    /// The document changed here: post it.
    dirty: bool,
    /// The caret to post, when it moved.
    caret: Option<Value>,
    /// The field changed: draw again.
    redraw: bool,
}

/// The bytes `old` and `new` share at the start and at the end, at character boundaries.
fn common(old: &str, new: &str) -> (usize, usize) {
    let start: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let end = old[start..]
        .chars()
        .rev()
        .zip(new[start..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    (start, end)
}

/// Where byte `at` of `old` is in `new`, by text alone: a place inside what changed goes to its
/// start, or its end when `after`.
// Known limit: one stretch from the first to the last difference, used only across a rejoin, where
// the document has a new history and CRDT positions of the old one mean nothing.
fn shift(old: &str, new: &str, at: usize, after: bool) -> usize {
    let (start, end) = common(old, new);
    if at <= start {
        at
    } else if at >= old.len() - end {
        at + new.len() - old.len()
    } else if after {
        new.len() - end
    } else {
        start
    }
}

/// Gives the field `text` with the selection `anchor..focus`, keeping focus and the composer
/// out of it. The field's own undo history goes: undo is the document's (see [`undo`]).
fn put(edit: &mut TextEdit, text: String, anchor: usize, focus: usize) {
    edit.replace_text(text);
    edit.mark_edited();
    let len = edit.text.len();
    edit.set_selection(anchor.min(len), focus.min(len));
}

/// The field matches the document again: `text` is what both say.
fn settle(ed: &mut Editor, r: &Replica, text: String) {
    ed.base = Some(text);
    ed.snap = collab::state(&r.doc);
    ed.snap_of = Some(r.doc.guid());
}

/// Brings the field and the document together: what was typed here goes in, what came from
/// everyone else comes out, and this caret is posted when it moved.
fn sync(ed: &mut Editor, r: &mut Replica) -> Synced {
    let mut out = Synced::default();
    let theirs = r.text();
    if ed
        .compact_base
        .as_deref()
        .is_some_and(|before| before != theirs)
    {
        ed.compact_base = None;
        out.redraw = true;
    }
    let Some(base) = ed.base.clone() else {
        put(&mut ed.edit, theirs.clone(), 0, 0);
        settle(ed, r, theirs);
        ed.undo(&r.doc);
        out.redraw = true;
        return out;
    };
    // Nothing moves under a word being composed: what others wrote waits for it, and what was
    // typed here since goes in with it.
    if theirs != base && (ed.edit.preedit().is_some() || ed.block.preedit().is_some()) {
        return out;
    }
    // The server opened the file again since the field last matched: a new history.
    let rejoined = ed.snap_of != Some(r.doc.guid());
    // Typed while the page still took it, as its field shows: kept, sent or not.
    let takes = r.writable || ed.block.focused;
    if ed.edit.text != base && takes && rejoined && theirs != base {
        // What was typed here goes on top by text, the rejoined document's changes kept.
        // Merged on a copy, then typed into the document so ⌘Z takes it back.
        let mine = ed.edit.text.clone();
        let copy = collab::doc();
        let merged = collab::apply(&copy, &collab::state(&r.doc))
            .and_then(|()| collab::rebase(Kind::Page, &base, &mine, &copy))
            .map_or_else(|_| theirs.clone(), |_| collab::text(&copy, Kind::Page));
        let (start, end) = common(&theirs, &merged);
        ed.undo(&r.doc);
        collab::type_into(
            &r.doc,
            start,
            theirs.len() - end,
            &merged[start..merged.len() - end],
        );
        let now = r.text();
        let at = |caret| shift(&mine, &now, caret, true);
        let (anchor, focus) = (at(ed.edit.anchor), at(ed.edit.focus));
        put(&mut ed.edit, now.clone(), anchor, focus);
        settle(ed, r, now);
        out.dirty = true;
        out.redraw = true;
    } else if ed.edit.text != base && takes {
        let mine = ed.edit.text.clone();
        let (start, end) = common(&base, &mine);
        let typed = &mine[start..mine.len() - end];
        let (from, to) = if theirs == base {
            (start, base.len() - end)
        } else {
            // Where that stretch of `base` is now, others' words around and in it left alone.
            collab::moved(&ed.snap, start, base.len() - end, &r.doc)
                .unwrap_or((theirs.len(), theirs.len()))
        };
        ed.undo(&r.doc);
        collab::type_into(&r.doc, from, to, typed);
        let now = r.text();
        if now != mine {
            // Others typed in the moment between: this caret stays at the end of what it typed.
            let at = |caret: usize| from + caret.saturating_sub(start).min(typed.len());
            let (anchor, focus) = (at(ed.edit.anchor), at(ed.edit.focus));
            put(&mut ed.edit, now.clone(), anchor, focus);
            out.redraw = true;
        }
        settle(ed, r, now);
        out.dirty = true;
    } else if ed.edit.text != base {
        // Read-only: what was typed goes back.
        let (anchor, focus) = (ed.edit.anchor, ed.edit.focus);
        put(&mut ed.edit, theirs.clone(), anchor, focus);
        settle(ed, r, theirs);
        out.redraw = true;
    } else if theirs != base {
        // The caret where it is now, which may have moved since it was last posted.
        let caret = (ed.edit.anchor, ed.edit.focus);
        let snap = &ed.snap;
        let place = |at| match rejoined {
            true => shift(&base, &theirs, at, false),
            false => collab::moved(snap, at, at, &r.doc).map_or(at, |(at, _)| at),
        };
        let (anchor, focus) = (place(caret.0), place(caret.1));
        put(&mut ed.edit, theirs.clone(), anchor, focus);
        // The others move a caret that only rode along with their words themselves.
        if ed.sent == Some(caret) {
            ed.sent = Some((ed.edit.anchor, ed.edit.focus));
        }
        settle(ed, r, theirs);
        out.redraw = true;
    }
    let caret = (ed.edit.anchor, ed.edit.focus);
    if out.dirty || ed.sent != Some(caret) {
        ed.sent = Some(caret);
        out.caret = Some(r.caret(caret.0, caret.1));
    }
    out
}

/// What was typed in the block goes into the page's words, and its caret is the page's.
fn mirror(ed: &mut Editor) {
    if !ed.block.focused {
        return;
    }
    let (from, to) = ed.span;
    let block = &ed.block;
    let (anchor, focus) = (from + block.anchor, from + block.focus);
    match ed.edit.text.get(from..to) {
        Some(words) if words == block.text => ed.edit.set_selection(anchor, focus),
        Some(_) => {
            let text = format!(
                "{}{}{}",
                &ed.edit.text[..from],
                block.text,
                &ed.edit.text[to..]
            );
            ed.span.1 = from + block.text.len();
            put(&mut ed.edit, text, anchor, focus);
        }
        None => {}
    }
}

/// The block is whichever one the caret is in now, as the page's words say it.
fn reblock(ed: &mut Editor) -> bool {
    // Not under a word the IME is still composing.
    if !(ed.block.focused || ed.plain) || ed.block.preedit().is_some() {
        return false;
    }
    let (anchor, focus) = (ed.edit.anchor, ed.edit.focus);
    let span = if ed.plain {
        (0, ed.edit.text.len())
    } else {
        span_at(&ed.edit.text, focus)
    };
    let words = &ed.edit.text[span.0..span.1];
    let inside = |at: usize| at.clamp(span.0, span.1) - span.0;
    let (anchor, focus) = (inside(anchor), inside(focus));
    if span != ed.span || ed.block.text != words {
        let words = words.to_owned();
        put(&mut ed.block, words, anchor, focus);
        ed.span = span;
        true
    } else if (ed.block.anchor, ed.block.focus) != (anchor, focus) {
        // Only the selection moved, as `select` or ⌘Z leave it.
        ed.block.set_selection(anchor, focus);
        true
    } else {
        false
    }
}

/// Typing starts in the block from `from` to `to`, the caret at its end.
fn enter(ed: &mut Editor, (from, to): (usize, usize)) {
    if ed.block.focused {
        mirror(ed);
    }
    ed.nudge = None;
    let (from, to) = if ed.edit.text.get(from..to).is_some() {
        (from, to)
    } else {
        let safe = ed.edit.text.floor_char_boundary(from);
        span_at(&ed.edit.text, safe)
    };
    ed.edit.set_selection(to, to);
    ed.span = (from, to);
    let words = ed.edit.text[from..to].to_owned();
    let end = words.len();
    put(&mut ed.block, words, end, end);
    ed.block.focused = true;
}

/// Runs [`sync`] on `path`'s document and posts what it says to.
fn with(s: &mut State, path: &str, f: impl FnOnce(&mut Editor, &mut Replica) -> Synced) -> bool {
    let Some(link) = super::document(s, path).cloned() else {
        return false;
    };
    let mut shared = link.shared.lock().unwrap();
    let interrupted = shared.gone || shared.error.is_some();
    let Some(replica) = shared.replica.as_mut().filter(|r| r.kind == Kind::Page) else {
        return false;
    };
    let ed = s.pages.entry(path.to_owned()).or_default();
    ed.plain = collab::plain(path);
    // The live page already surfaces the connection error. Don't leave a saved
    // edit spinning indefinitely if its document update cannot be delivered.
    let stopped = interrupted && ed.compact_base.take().is_some();
    if !replica.writable {
        // No field shows any more: a word being composed in it goes.
        ed.block.cancel_composition();
    }
    mirror(ed);
    let before = ed.span;
    if let Some((up, at)) = ed.nudge.take()
        && ed.block.focused
        && !ed.plain
        && ed.block.preedit().is_none()
        && (ed.block.anchor, ed.block.focus) == (at, at)
    {
        step(ed, up);
    }
    let stepped = ed.span != before;
    if replica.writable && ed.block.preedit().is_none() {
        for file in std::mem::take(&mut ed.pictures) {
            link_picture(ed, &file);
        }
    }
    let out = f(ed, replica);
    let reblocked = reblock(ed);
    drop(shared);
    if out.dirty || out.caret.is_some() {
        link.changed(out.caret);
    }
    out.redraw || stepped || reblocked || stopped
}

/// What the page's field said when it last matched the document, and what it says now: with what
/// was typed since the last frame, a word still being composed as it stands. `None` when that is
/// the same.
pub(super) fn typed(ed: &Editor) -> Option<(&str, String)> {
    let (base, mut page) = (ed.base.as_deref()?, ed.edit.text.clone());
    let (from, to) = ed.span;
    if ed.block.focused && page.get(from..to).is_some() {
        page.replace_range(from..to, &crate::composition::whole(&ed.block));
    }
    (page != base).then_some((base, page))
}

/// The page closes: what is typed in it goes in, a word still being composed as it stands.
pub(super) fn keep(s: &mut State, path: &str) {
    if let Some(ed) = s.pages.get_mut(path) {
        ed.block.finish_composition();
        with(s, path, sync);
    }
}

/// Every frame: each open page's field and document brought together, a caret that only moved
/// posted too. Fields of pages no longer open go, all but a comment being written.
// Known limit: kept while the app runs and by path. One moved by someone else while it is closed
// leaves its comment behind.
pub(crate) fn poll(s: &mut State) -> bool {
    s.pages.retain(|path, ed| {
        let open = s.documents.contains_key(path) && !s.space.leaving.contains(path);
        if open || s.opening.contains(path) {
            return true;
        }
        s.space.unlinked_images.append(&mut ed.pictures);
        let mut notes = std::mem::take(&mut ed.notes);
        notes.edit.finish_composition();
        notes.edit.focused = false;
        let kept = !notes.edit.text.trim().is_empty();
        *ed = Editor {
            notes: notes::Notes {
                open: notes.open,
                edit: notes.edit,
                quote: notes.quote,
                ..Default::default()
            },
            ..Editor::default()
        };
        kept
    });
    let mut paths: Vec<String> = s.documents.keys().cloned().collect();
    paths.retain(|path| !s.space.leaving.contains(path));
    // Every page, not only up to the first that changed.
    let mut redraw = false;
    for path in &paths {
        redraw |= with(s, path, sync);
    }
    redraw
}

/// ⌘Z and ⇧⌘Z: the last words typed here, not anyone else's.
fn undo(s: &mut State, path: &str, redo: bool) {
    with(s, path, |ed, r| {
        let mut out = sync(ed, r);
        let undo = ed.undo(&r.doc);
        if if redo { undo.redo() } else { undo.undo() } {
            let after = sync(ed, r);
            out = Synced {
                dirty: true,
                caret: after.caret.or(out.caret),
                redraw: true,
            };
        }
        out
    });
}

/// A list item's start, and how the next line starts: a bullet the same, a number one more, a
/// box unticked.
fn marker(rest: &str) -> Option<(usize, String)> {
    for task in ["- [ ] ", "- [x] ", "- [X] ", "* [ ] ", "* [x] ", "* [X] "] {
        if rest.starts_with(task) {
            return Some((task.len(), format!("{} [ ] ", &task[..1])));
        }
    }
    for bullet in ["- ", "* ", "+ "] {
        if rest.starts_with(bullet) {
            return Some((2, bullet.to_owned()));
        }
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let sep = rest
        .get(digits..digits + 2)
        .filter(|sep| matches!(*sep, ". " | ") "))?;
    let n: u64 = rest.get(..digits).filter(|_| digits <= 9)?.parse().ok()?;
    Some((digits + 2, format!("{}{sep}", n + 1)))
}

/// Return at byte `at` in a list item: what goes where (`from`, `to`, the words). The next line
/// starts as this one does; in an item with nothing in it the start goes instead. `None` is a
/// plain line break.
pub(crate) fn continued(text: &str, at: usize) -> Option<(usize, usize, String)> {
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    let line = &text[start..end];
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    let (len, next) = marker(&line[indent..])?;
    if at < start + indent + len {
        return None;
    }
    if line[indent + len..].trim().is_empty() {
        return Some((start, end, String::new()));
    }
    Some((at, at, format!("\n{}{next}", &line[..indent])))
}

/// Return in a block: a list goes on (see [`continued`]), a code block breaks the line, and
/// anything else starts the next block, as in quiet.md.
fn newline(s: &mut State, path: &str) {
    if let Some(ed) = s.pages.get_mut(path) {
        let block = &mut ed.block;
        let (from, to) = block.range();
        if ed.plain {
            // The next line starts as far in as this one, and ends as the file's lines do.
            let line = block.text[..from].rsplit('\n').next().unwrap_or_default();
            let inner = line.len() - line.trim_start_matches([' ', '\t']).len();
            let end = if block.text.contains("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            let words = format!("{end}{}", &line[..inner]);
            block.insert(&words);
            with(s, path, sync);
            return;
        }
        let code = in_code(&block.text[..from]);
        match continued(&block.text, from).filter(|_| from == to) {
            Some((from, to, words)) => {
                block.set_selection(from, to);
                block.insert(&words);
            }
            None if code => block.insert("\n"),
            None => block.insert("\n\n"),
        }
    }
    with(s, path, sync);
}

/// Up from a block's first line or down from its last goes to the block beside it; Backspace at
/// a block's start joins it to the one before. `true` when the key was taken.
fn across(s: &mut State, path: &str, key: &rune::Key, shift: bool) -> bool {
    let Some(ed) = s.pages.get_mut(path) else {
        return false;
    };
    if ed.block.preedit().is_some() {
        ed.nudge = None;
        return false;
    }
    if ed.plain {
        if *key != rune::Key::Tab || shift {
            return false;
        }
        let words = indent(&ed.block.text);
        ed.block.insert(&words);
        with(s, path, sync);
        return true;
    }
    mirror(ed);
    let block = &ed.block;
    let (at, still) = (block.focus, block.anchor == block.focus);
    let from = ed.span.0;
    ed.nudge = None;
    match key {
        rune::Key::Up | rune::Key::Down if still && !shift => {
            ed.nudge = Some((*key == rune::Key::Up, at));
            return false;
        }
        rune::Key::Backspace if still && at == 0 && from > 0 => {
            let Some(before) = ed.edit.text.get(..from) else {
                return false;
            };
            let joined = before.trim_end_matches(['\n', '\r']).len();
            let text = format!("{}{}", &before[..joined], &ed.edit.text[from..]);
            put(&mut ed.edit, text, joined, joined);
            reblock(ed);
        }
        _ => return false,
    }
    with(s, path, sync);
    true
}

/// After an ↑ or ↓ the field did not move the caret for: the block before, or the next one with
/// the caret at its start.
fn step(ed: &mut Editor, up: bool) {
    if ed.block.preedit().is_some() {
        return;
    }
    if ed.block.focused {
        mirror(ed);
    }
    let (from, to) = ed.span;
    let all = spans(&ed.edit.text);
    if up {
        if let Some(&before) = all.iter().rev().find(|span| span.1 < from) {
            enter(ed, before);
        }
    } else if let Some(&(start, end)) = all.iter().find(|span| span.0 > to) {
        enter(ed, (start, end));
        ed.edit.set_selection(start, start);
        ed.block.set_caret(0);
    }
}

/// An image pasted into the page goes into its folder, and its link where the caret is once it
/// is there (`space::receive`). Only where files can be added beside the page.
fn paste(
    s: &mut State,
    path: &str,
    doc: &std::sync::Arc<str>,
    content: &rune::ClipboardContent,
) -> bool {
    let Some(image) = crate::view::composer_attachments::copied_picture(content) else {
        return false;
    };
    if collab::plain(path) {
        return false;
    }
    if !(path.starts_with("mine/") || path.starts_with("company/") || super::outputs(path)) {
        return false;
    }
    let bytes = image.png().to_vec();
    if bytes.len() as u64 > super::UPLOAD_LIMIT {
        s.space.error = Some(tr("文件超过 25 MB"));
        return true;
    }
    let name = format!("image-{}.png", chrono::Local::now().format("%Y%m%d-%H%M%S"));
    let op = super::Op::Paste {
        folder: super::parent(path).to_owned(),
        doc: doc.clone(),
        name,
        bytes,
    };
    if let Some(action) = s.space.queue(op) {
        s.dispatch(action);
    }
    true
}

/// Insert the uploaded file's link only in the same live page, while a relative link still works.
pub(super) fn insert_picture(s: &mut State, doc: &str, file: &str) -> bool {
    if !s.ready || !super::card_open(s) {
        return false;
    }
    let Some((folder, _)) = file.rsplit_once('/') else {
        return false;
    };
    let Some(path) = s
        .space
        .shown
        .as_ref()
        .filter(|item| item["kind"] == "page")
        .and_then(|item| item["path"].as_str())
    else {
        return false;
    };
    let (Some(link), Some(ed)) = (s.documents.get(path), s.pages.get_mut(path)) else {
        return false;
    };
    let mut shared = link.shared.lock().unwrap();
    if super::parent(&shared.path) != folder {
        return false;
    }
    let Some(r) = shared.writable_replica().filter(|r| {
        r.kind == Kind::Page && r.doc.guid().as_ref() == doc && ed.snap_of.as_deref() == Some(doc)
    }) else {
        return false;
    };
    if ed.block.preedit().is_some() {
        ed.pictures.push(file.to_owned());
        return true;
    }
    sync(ed, r);
    link_picture(ed, file);
    let out = sync(ed, r);
    reblock(ed);
    drop(shared);
    link.changed(out.caret);
    true
}

/// The link to `file` beside the page goes in at the caret, on its own line.
fn link_picture(ed: &mut Editor, file: &str) {
    let name = file.rsplit('/').next().unwrap_or(file);
    let name = if name.contains([' ', '(', ')', '<', '>']) {
        format!("<{name}>")
    } else {
        name.to_owned()
    };
    let (from, _) = ed.edit.range();
    let before = if from == 0 || ed.edit.text[..from].ends_with('\n') {
        ""
    } else {
        "\n"
    };
    ed.edit.insert(&format!("{before}![]({name})\n"));
}

fn picture(line: &str) -> Option<&str> {
    let (_, dest) = line.trim().strip_prefix("![")?.split_once("](")?;
    let dest = dest.strip_suffix(')')?;
    let dest = dest
        .strip_prefix('<')
        .and_then(|d| d.strip_suffix('>'))
        .unwrap_or(dest);
    let plain = !dest.starts_with('.') && !dest.contains(['/', '\\', ':', '\0']);
    (!dest.is_empty() && plain).then_some(dest)
}

/// A page cut into its blocks, in bytes: runs of lines between blank ones, and an image that
/// stands alone on a line. Lines in a fenced code block stay with it, blank or not.
pub(crate) fn spans(text: &str) -> Vec<(usize, usize)> {
    use crate::view::markdown::{fence_closes, fence_opens};
    let mut out = Vec::new();
    let (mut open, mut fence, mut at) = (None::<(usize, usize)>, None, 0);
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    // A list goes on past a blank line while what follows is its next item or indented under it.
    let item = |line: &str| marker(line.trim_start_matches([' ', '\t'])).is_some();
    let goes_on = |next: Option<&&str>| {
        next.is_some_and(|line| item(line) || line.starts_with(['\t']) || line.starts_with("  "))
    };
    for (n, line) in lines.iter().copied().enumerate() {
        let (from, to) = (at, at + line.trim_end_matches(['\n', '\r']).len());
        at += line.len();
        let listing = open.is_some_and(|(start, _)| item(&text[start..]));
        if fence.is_none()
            && listing
            && line.trim().is_empty()
            && goes_on(lines[n + 1..].iter().find(|l| !l.trim().is_empty()))
        {
            continue;
        }
        let code = match fence {
            Some(opened) => {
                if fence_closes(line, opened) {
                    fence = None;
                }
                true
            }
            None => {
                fence = fence_opens(line);
                fence.is_some()
            }
        };
        if !code && (line.trim().is_empty() || picture(line).is_some()) {
            out.extend(open.take());
            if !line.trim().is_empty() {
                out.push((from, to));
            }
            continue;
        }
        open = Some((open.map_or(from, |(start, _)| start), to));
    }
    out.extend(open);
    out
}

/// Whether the end of `text` is inside a fenced code block.
fn in_code(text: &str) -> bool {
    use crate::view::markdown::{fence_closes, fence_opens};
    let mut fence = None;
    for line in text.split_inclusive('\n') {
        fence = match fence {
            Some(opened) if fence_closes(line, opened) => None,
            Some(opened) => Some(opened),
            None => fence_opens(line),
        };
    }
    fence.is_some()
}

/// Every reference definition (`[name]: url`) outside code, so a block set on its own still
/// finds the links the rest of the page defines.
fn references(text: &str) -> String {
    use crate::view::markdown::{fence_closes, fence_opens};
    let (mut fence, mut out) = (None, String::new());
    for line in text.split_inclusive('\n') {
        if let Some(opened) = fence {
            if fence_closes(line, opened) {
                fence = None;
            }
            continue;
        }
        fence = fence_opens(line);
        let start = line.trim_start_matches(' ');
        if fence.is_none()
            && line.len() - start.len() <= 3
            && start.starts_with('[')
            && start.find("]:").is_some_and(|end| end > 1)
        {
            out.push_str(line.trim_end());
            out.push('\n');
        }
    }
    out
}

const PAGE_PARSE_CACHE_CAP: usize = 32;
const PAGE_PARSE_CACHE_MAX_BYTES: usize = 4 * 1024 * 1024;
const PAGE_PARSE_ENTRY_MAX_BYTES: usize = 2 * 1024 * 1024;

type PageParseOut = (std::sync::Arc<[(usize, usize)]>, std::sync::Arc<str>);

thread_local! {
    static PAGE_PARSE_CACHE: std::cell::RefCell<crate::view::StrCache<PageParseOut>> =
        std::cell::RefCell::new(crate::view::BoundedCache::new(
            PAGE_PARSE_CACHE_CAP,
            PAGE_PARSE_CACHE_MAX_BYTES,
        ));
}

pub(in crate::view) fn clear_cache() {
    PAGE_PARSE_CACHE.with(|cache| cache.borrow_mut().clear());
}

#[cfg(test)]
pub(crate) fn page_parse_cache_bytes() -> usize {
    PAGE_PARSE_CACHE.with(|cache| cache.borrow().total_bytes)
}

#[cfg(test)]
pub(crate) fn cached_spans_len_for_test(text: &str) -> usize {
    cached_spans_and_refs(text).0.len()
}

fn cached_spans_and_refs(text: &str) -> PageParseOut {
    if text.len() > PAGE_PARSE_ENTRY_MAX_BYTES {
        return (spans(text).into(), references(text).into());
    }
    PAGE_PARSE_CACHE.with(|cache| {
        cache.borrow_mut().get_or_insert_str(
            text,
            |(sp, rf)| rf.len() + sp.len() * std::mem::size_of::<(usize, usize)>(),
            |_| (spans(text).into(), references(text).into()),
        )
    })
}

/// The block the caret at `at` is in, or an empty one there when it is between blocks.
fn span_at(text: &str, at: usize) -> (usize, usize) {
    let at = text.floor_char_boundary(at);
    let (all, _) = cached_spans_and_refs(text);
    all.iter()
        .copied()
        .find(|&(from, to)| from <= at && at <= to)
        .unwrap_or((at, at))
}

/// The page's blocks: words as `Ok`, an image's name as `Err`.
pub(crate) fn blocks(text: &str) -> Vec<Result<String, String>> {
    spans(text)
        .into_iter()
        .map(|(from, to)| {
            let words = &text[from..to];
            picture(words).map_or_else(|| Ok(words.to_owned()), |name| Err(name.to_owned()))
        })
        .collect()
}

/// The images a page shows while it is shown as it reads, by path, to fetch (`space::read`).
pub(super) fn pictures_shown(s: &State, path: &str) -> Vec<String> {
    let Some(link) = super::document(s, path) else {
        return Vec::new();
    };
    let shared = link.shared.lock().unwrap();
    let Some(r) = shared.replica.as_ref() else {
        return Vec::new();
    };
    let folder = super::parent(path);
    blocks(&r.text())
        .into_iter()
        .filter_map(Result::err)
        .map(|name| format!("{folder}/{name}"))
        .collect()
}

/// An image in the preview: as wide as the page, at most 360 high; its name until it is read.
fn picture_el(s: &State, k: &Kit, path: &str, name: &str) -> El {
    let full = format!("{}/{name}", super::parent(path));
    match s.space.pictures.get(&full) {
        // One that will not decode keeps its name, as one that was never read does.
        Some(Ok(image)) if image.error().is_none() => {
            let width = rune::memo::layout_size("page-scroll").map_or(400.0, |size| size[0] - 8.0);
            let height = image
                .size()
                .map_or(240.0, |[w, h]| width * h as f32 / w.max(1) as f32)
                .clamp(24.0, 360.0);
            el().key(format!("page-picture-{name}"))
                .w_full()
                .h(height)
                .radius(radius::XS)
                .clip_rounded(radius::XS)
                .pixels_fit(image.pixels(), rune::SurfaceFit::Fit)
                .label(name.to_owned())
        }
        _ => text(name.to_owned())
            .font(font(k, 13.0, 400.0))
            .color(k.c.text_muted),
    }
}

/// Soft, and as clear on dark glass as on light: one per person, by their client id.
fn tone(client: &str) -> Color {
    const TONES: [&str; 6] = [
        "#f08a6e", "#5cc08a", "#7aa7f5", "#c49bea", "#f2c14e", "#4fc4c0",
    ];
    let hash = crate::fnv1a_64(client.as_bytes());
    crate::theme::parse(TONES[(hash % TONES.len() as u64) as usize]).expect("a fixed colour")
}

fn ask_card(s: &State, k: &Kit, path: &str, ask: &Ask) -> El {
    let button = |label: &str, submit: bool| {
        crate::theme::Button::new(tr(label))
            .control_size(rune_kit::ControlSize::Small)
            .variant(if submit {
                rune_kit::ButtonVariant::Submit
            } else {
                rune_kit::ButtonVariant::Ghost
            })
            .disabled(!s.ready)
    };
    let (drop_path, card) = (
        path.to_owned(),
        crate::theme::card(k).w_full().px(12.0).py(10.0).gap(8.0),
    );
    let drop = button("放弃", false)
        .on_press(move |s: &mut State| {
            if let Some(ed) = s.pages.get_mut(&drop_path) {
                ed.ask = None;
            }
        })
        .build_beside_chat(s, k)
        .key("page-ask-drop");
    let muted = |words: String| text(words).font(font(k, 13.0, 400.0)).color(k.c.text_muted);
    match &ask.said {
        None if ask.request_id.is_none() => {
            let (edit_path, submit_path, key_path, go_path) = (
                path.to_owned(),
                path.to_owned(),
                path.to_owned(),
                path.to_owned(),
            );
            let input = crate::theme::well(
                k,
                rune_kit::TextInput::new(&ask.edit)
                    .label(tr("怎么改？"))
                    .placeholder(tr("怎么改？"))
                    .width(None)
                    .height(32.0)
                    .on_edit(move |s: &mut State| {
                        if let Some(ask) =
                            s.pages.get_mut(&edit_path).and_then(|ed| ed.ask.as_mut())
                        {
                            &mut ask.edit
                        } else {
                            // A final input event after dismissal must leave the card closed.
                            s.edits.entry("page-ask-input".into()).or_default()
                        }
                    })
                    .on_submit(move |s: &mut State, _| send_ask(s, &submit_path))
                    .on_key(move |s: &mut State, event, _| {
                        if event.key != rune::Key::Escape {
                            return false;
                        }
                        if s.pages
                            .get(&key_path)
                            .and_then(|ed| ed.ask.as_ref())
                            .is_some_and(|ask| ask.edit.preedit().is_some())
                        {
                            return true;
                        }
                        if let Some(ed) = s.pages.get_mut(&key_path) {
                            ed.ask = None;
                        }
                        true
                    })
                    .plain()
                    .build(k),
                ask.edit.focused,
            )
            .key("page-ask-input")
            .min_w(140.0)
            .grow(1.0);
            let go = button("开始修改", true)
                .disabled(!s.ready || ask.edit.text.trim().is_empty())
                .on_press(move |s: &mut State| send_ask(s, &go_path))
                .build_beside_chat(s, k)
                .key("page-ask-go");
            card.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .flex_wrap()
                    .center_y()
                    .child(input)
                    .child(drop)
                    .child(go),
            )
        }
        None => {
            let cancel_path = path.to_owned();
            let compact_drop = crate::theme::Button::new(tr("取消"))
                .compact()
                .variant(rune_kit::ButtonVariant::Ghost)
                .on_press(move |s: &mut State| {
                    if let Some(ed) = s.pages.get_mut(&cancel_path) {
                        ed.ask = None;
                    }
                })
                .build_beside_chat(s, k)
                .key("page-ask-drop");
            card.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(muted(tr("正在改…")).grow(1.0).role("status"))
                    .child(compact_drop),
            )
        }
        Some(Err(error)) => card
            .child(crate::view::notice::danger(
                k,
                genmubot_client_core::i18n::t_server(error),
            ))
            .child(row().w_full().justify_end().child(drop)),
        Some(Ok(new)) => {
            let take = path.to_owned();
            let accept = button("接受", true)
                .on_press(move |s: &mut State| accept(s, &take))
                .build_beside_chat(s, k)
                .key("page-ask-accept");
            card.child(crate::view::parts::dialog_scroll(
                k,
                col()
                    .key("page-ask-said")
                    .w_full()
                    .max_h(240.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(changes(k, &ask.original, new)),
            ))
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .justify_end()
                    .child(drop)
                    .child(accept),
            )
        }
    }
}

/// `old` against `new`, line by line: what went struck through in red, what came in green.
fn changes(k: &Kit, old: &str, new: &str) -> El {
    use collab::similar::{ChangeTag, TextDiff};
    let diff = TextDiff::from_lines(old, new);
    let mut lines = col().w_full().gap(2.0);
    let groups = diff.grouped_ops(1);
    if groups.is_empty() {
        return lines.child(
            text(tr("和现在一样"))
                .font(font(k, 13.0, 400.0))
                .color(k.c.text_muted),
        );
    }
    for (i, group) in groups.iter().enumerate() {
        if i > 0 {
            lines = lines.child(text("⋯").font(font(k, 13.0, 400.0)).color(k.c.text_weak));
        }
        for change in group.iter().flat_map(|op| diff.iter_changes(op)) {
            let (mark, ink) = match change.tag() {
                ChangeTag::Delete => ("− ", crate::theme::danger(k)),
                ChangeTag::Insert => ("+ ", k.c.success.fg),
                ChangeTag::Equal => ("  ", k.c.text_muted),
            };
            let words = bulleted(change.value().trim_end_matches('\n'));
            let mut line = text(format!("{mark}{words}"))
                .font(font(k, 13.0, 400.0))
                .color(ink)
                .wrap_anywhere()
                .w_full();
            if change.tag() == ChangeTag::Delete {
                line = line.strike(mark.len(), mark.len() + words.len(), None);
            }
            lines = lines.child(line);
        }
    }
    lines
}

/// A diff line as read: a plain list item's `-`, `*` or `+` shows as a bullet, so it is not
/// taken for the line's own mark. Task boxes and headings stay as written.
fn bulleted(words: &str) -> std::borrow::Cow<'_, str> {
    let item = words.trim_start();
    let indent = &words[..words.len() - item.len()];
    match item
        .strip_prefix(['-', '*', '+'])
        .and_then(|rest| rest.strip_prefix(' '))
    {
        Some(rest) if !["[ ]", "[x]", "[X]"].iter().any(|b| rest.starts_with(b)) => {
            format!("{indent}• {rest}").into()
        }
        _ => words.into(),
    }
}

pub(crate) fn changed_note(s: &State, k: &Kit, path: &str) -> Option<El> {
    let link = super::document(s, path)?;
    let shared = link.shared.lock().unwrap();
    let replica = shared.replica.as_ref()?;
    let changed = replica.changed.as_ref()?;
    let who: Vec<&str> = changed
        .list("who")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let said = t("上次看过之后，{0} 改过", &[&who.join(&tr("、"))]);
    let baseline = ReadBaseline::of(replica);
    drop(shared);
    let earlier = s
        .pages
        .get(path)
        .and_then(|ed| ed.earlier.as_ref())
        .filter(|(from, _)| Some(from) == baseline.as_ref())
        .map(|(_, text)| text);
    let close_path = path.to_owned();
    let close = crate::view::icon_button_corner(
        "space-changed-close",
        tr("关闭提示"),
        &crate::view::icons::X,
        24.0,
        radius::XS,
        k,
        move |s: &mut State| {
            if let Some(link) = super::document(s, &close_path).cloned()
                && let Some(replica) = link.shared.lock().unwrap().replica.as_mut()
            {
                replica.changed = None;
            }
            if let Some(ed) = s.pages.get_mut(&close_path) {
                ed.earlier = None;
            }
        },
    );
    let mut line = row().w_full().min_w(0.0).gap(8.0).center_y().child(
        text(said)
            .font(font(k, 13.0, 500.0))
            .color(k.c.text_base)
            .wrap_anywhere()
            .min_w(0.0)
            .grow(1.0),
    );
    if let (None, Some(baseline), false) = (earlier, baseline, path.ends_with(".table")) {
        let look_path = path.to_owned();
        line = line.child(
            crate::theme::Button::new(tr("看改了什么"))
                .compact()
                .variant(rune_kit::ButtonVariant::Neutral)
                .disabled(!s.ready)
                .on_press(move |s: &mut State| {
                    let op = super::Op::ReadBaseline {
                        path: look_path.clone(),
                        baseline: baseline.clone(),
                    };
                    if let Some(action) = s.space.queue(op) {
                        s.dispatch(action);
                    }
                })
                .build_beside_chat(s, k)
                .key("space-changed-look"),
        );
    }
    let mut card = crate::theme::card(k)
        .key("space-changed")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .child(line.child(close));
    match earlier {
        Some(Ok(old)) => {
            let now = link
                .shared
                .lock()
                .unwrap()
                .replica
                .as_ref()
                .map(Replica::text)?;
            card = card.child(crate::view::parts::dialog_scroll(
                k,
                col()
                    .key("space-changed-lines")
                    .w_full()
                    .max_h(240.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(changes(k, old, &now)),
            ));
        }
        Some(Err(error)) => {
            card = card.child(crate::view::notice::danger(
                k,
                genmubot_client_core::i18n::t_server(error),
            ));
        }
        None => {}
    }
    Some(card)
}

/// How wide a page reads, as quiet.md keeps its column.
const COLUMN: f32 = 780.0;
const TOC_MIN_WIDTH: f32 = 920.0;
const TOC_WIDTH: f32 = 208.0;
const TOC_INDENT: f32 = 14.0;

#[derive(Clone, Debug, PartialEq, Eq)]
struct TocEntry {
    block: usize,
    level: usize,
    title: String,
}

fn heading_entry(words: &str) -> Option<(usize, String)> {
    let lvl = level(words)?;
    if lvl > 3 {
        return None;
    }
    let title = words[lvl..].trim().trim_end_matches('#').trim();
    (!title.is_empty()).then(|| (lvl, title.to_owned()))
}

fn collect_toc(words_now: &str, spans: &[(usize, usize)], is_memory: bool) -> Vec<TocEntry> {
    let mut entries = Vec::new();
    for (i, &(from, to)) in spans.iter().enumerate() {
        let Some((lvl, title)) = heading_entry(&words_now[from..to]) else {
            continue;
        };
        // Skip a redundant top-level Memory / Shared memory heading duplicating the modal header.
        if is_memory && i == 0 && lvl == 1 {
            continue;
        }
        entries.push(TocEntry {
            block: i,
            level: lvl,
            title,
        });
    }
    entries
}

fn toc_sidebar(s: &State, k: &Kit, path: &str, entries: &[TocEntry], active: Option<usize>) -> El {
    let min_level = entries.iter().map(|e| e.level).min().unwrap_or(2);
    let mut list = col().w_full().gap(2.0);
    for entry in entries {
        let rank = entry.level.saturating_sub(min_level).min(2);
        let selected = active == Some(entry.block);
        let target_key = format!("page-block-{}", entry.block);
        let doc_path = path.to_owned();
        let block_idx = entry.block;
        let indicator = el()
            .w(2.0)
            .h(14.0)
            .radius(radius::PILL)
            .fill(if selected {
                crate::theme::accent_line(k, k.c.bg_accent)
            } else {
                Color::TRANSPARENT
            })
            .a11y_hidden();
        let item = row()
            .key(format!("page-toc-{}", entry.block))
            .role("button")
            .label(entry.title.clone())
            .focusable(true)
            .w_full()
            .min_h(28.0)
            .pl(8.0 + rank as f32 * TOC_INDENT)
            .pr(8.0)
            .py(4.0)
            .gap(6.0)
            .center_y()
            .radius(radius::SM)
            .fill(if selected {
                crate::theme::chosen_fill(k)
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(if selected {
                crate::theme::chosen_fill(k)
            } else {
                crate::theme::hover_fill(k)
            })
            .child(indicator)
            .child(
                text(entry.title.clone())
                    .font(font(k, 13.0, 500.0))
                    .color(if selected {
                        k.c.text_accent
                    } else if rank == 0 {
                        k.c.text_base
                    } else {
                        k.c.text_muted
                    })
                    .max_lines(1)
                    .grow(1.0)
                    .min_w(0.0),
            )
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                s.pages.entry(doc_path.clone()).or_default().active_toc = Some(block_idx);
                tx.scroll_into_view(target_key.clone());
            });
        list = list.child(crate::theme::focus_ring(k, item, radius::SM));
    }
    let _ = s;
    col()
        .key("page-toc")
        .role("navigation")
        .label(tr("目录"))
        .w(TOC_WIDTH)
        .h_full()
        .min_h(0.0)
        .pt(14.0)
        .pb(16.0)
        .px(10.0)
        .gap(8.0)
        .child(
            text(tr("目录"))
                .font(font(k, 12.0, 600.0))
                .color(k.c.text_faint)
                .px(8.0),
        )
        .child(crate::view::parts::bare_dialog_scroll(
            k,
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list),
        ))
}

/// Name the edit action from the rendered words, keeping Markdown and link targets out.
fn block_words(node: &El) -> Option<&str> {
    if node.role_name() == "list-marker" || node.cold.a11y.unselectable {
        return None;
    }
    node.text
        .as_ref()
        .map(|text| text.content.as_str().trim())
        .filter(|words| !words.is_empty() && *words != "•")
        .or_else(|| node.children.iter().find_map(block_words))
}

pub(crate) fn view(s: &State, k: &Kit, path: &str) -> El {
    let page = col()
        .key("space-page")
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(0.0);
    // Before the lock below: it takes it too.
    let note = changed_note(s, k, path);
    let Some(link) = super::document(s, path) else {
        return page.child(crate::view::loading(k));
    };
    let shared = link.shared.lock().unwrap();
    let mut page = page;
    if shared.gone {
        page = page.child(
            col()
                .w_full()
                .px(16.0)
                .pt(8.0)
                .child(crate::view::notice::danger(k, tr("这份资料已被删除"))),
        );
    } else if let Some(error) = &shared.error {
        page = page.child(
            col()
                .w_full()
                .px(16.0)
                .pt(8.0)
                .child(crate::view::notice::danger(k, error.clone())),
        );
    }
    let editor = s.pages.get(path).filter(|ed| ed.base.is_some());
    let Some(r) = shared.replica.as_ref() else {
        // Nothing more is coming when it can't be opened.
        if shared.gone || shared.error.is_some() {
            return page;
        }
        return page.child(crate::view::loading(k));
    };
    let writable = r.writable && !shared.gone;
    // The words as this field has them, so the block typed in stays put between two syncs.
    let words_now: std::borrow::Cow<'_, str> = match editor {
        Some(ed) => std::borrow::Cow::Borrowed(&ed.edit.text),
        None => std::borrow::Cow::Owned(r.text()),
    };
    if collab::plain(path) {
        let editor = editor.filter(|_| writable);
        return page.child(code(k, path, editor, r, &words_now));
    }
    let mem_scope = memory_scope(path);
    let mem_cap = mem_scope
        .as_ref()
        .map(|scope| memory_capacity(scope, &words_now));
    let pane_width = rune::memo::layout_size("space-page").map_or(0.0, |size| size[0]);
    let narrow = mem_scope.is_some() && pane_width < 640.0;
    let show_compact_banner = mem_scope.as_ref().is_some_and(|scope| !scope.persona)
        && mem_cap.is_some_and(|cap| cap.near_limit);
    let show_inline_compact = mem_scope.as_ref().is_some_and(|scope| {
        writable
            && !scope.persona
            && !show_compact_banner
            && !words_now.trim().is_empty()
            && compaction_bot(s, scope).is_some()
    });
    if !writable || mem_scope.is_some() {
        let mut top = row().w_full().gap(8.0).center_y().px(16.0).py(6.0);
        if !writable {
            top = top.child(crate::view::badge::badge(
                tr("只读"),
                crate::view::badge::Tone::Plain,
                k,
            ));
        }
        if let (Some(_scope), Some(cap)) = (&mem_scope, mem_cap) {
            let kb = format!("{:.1}", cap.bytes as f64 / 1024.0);
            let meter = if cap.persona {
                format!("{kb} KB\u{2003}64 KB")
            } else {
                format!("{kb} KB\u{2003}8 KB")
            };
            let ratio = (cap.bytes as f32 / cap.display_limit.max(1) as f32).clamp(0.0, 1.0);
            let bar_fill = if cap.over_prompt_limit {
                crate::theme::danger(k)
            } else if cap.near_limit {
                k.c.warning.fg
            } else {
                k.c.border_focus
            };
            let ink = if cap.over_prompt_limit {
                crate::theme::danger(k)
            } else if cap.near_limit {
                k.c.warning.fg
            } else {
                k.c.text_muted
            };
            let track_w = if narrow { 48.0 } else { 72.0 };
            let fill_w = (track_w * ratio).max(if cap.bytes > 0 { 4.0 } else { 0.0 });
            let bar = crate::theme::groove(k, el())
                .key("memory-capacity-bar")
                .w(track_w)
                .h(5.0)
                .radius(radius::PILL)
                .a11y_hidden()
                .children((fill_w > 0.0).then(|| {
                    crate::theme::groove_fill(k, el(), bar_fill)
                        .w(fill_w)
                        .h(5.0)
                        .radius(radius::PILL)
                }));
            let mut meter_row = row()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(bar)
                .child(
                    text(meter)
                        .key("memory-capacity-meter")
                        .font(crate::theme::tnum(font(k, 12.0, 500.0)))
                        .color(ink)
                        .min_w(0.0)
                        .shrink()
                        .max_lines(1),
                );
            if !cap.persona && cap.near_limit {
                meter_row = meter_row.help(tr(if cap.over_prompt_limit {
                    "记忆已超过 8 KB，新对话将只加载前 8 KB，建议让 AI 整理去重。"
                } else {
                    "记忆接近 8 KB 新对话可见上限，建议让 AI 整理去重。"
                }));
            }
            top = top.child(meter_row);
        }
        if show_inline_compact {
            let compact = compact_button(s, k, path, "memory-compact", shared.error.is_some());
            if narrow {
                page = page
                    .child(top.pb(0.0))
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .center_y()
                            .px(16.0)
                            .py(6.0)
                            .gap(8.0)
                            .child(compact),
                    )
                    .child(crate::theme::hairline(k));
            } else {
                page = page
                    .child(top.child(compact))
                    .child(crate::theme::hairline(k));
            }
        } else {
            page = page.child(top).child(crate::theme::hairline(k));
        }
    }
    if let (Some(scope), Some(cap)) = (&mem_scope, mem_cap)
        && (if scope.persona {
            // The guide gives engines the persona trimmed and cut at 8 KB (`memory::file_note`).
            words_now.trim().len() > MEMORY_PROMPT_LIMIT
        } else {
            cap.near_limit
        })
    {
        let warning_text = if scope.persona {
            tr("人格超过 8 KB，有的引擎只读得到前 8 KB，重要的写在前面。")
        } else if cap.over_prompt_limit {
            tr("记忆已超过 8 KB，新对话将只加载前 8 KB，建议让 AI 整理去重。")
        } else {
            tr("记忆接近 8 KB 新对话可见上限，建议让 AI 整理去重。")
        };
        // A persona is not memory: compaction_bot would pick the persona's own Bot.
        let can_compact = writable && !scope.persona && compaction_bot(s, scope).is_some();
        let mut banner = row()
            .key("memory-capacity-warning")
            .w_full()
            .gap(8.0)
            .px(10.0)
            .py(6.0)
            .center_y()
            .radius(radius::MD)
            .fill(crate::theme::tint(k))
            .role("status")
            .child(
                rune::icon(&crate::view::icons::TRIANGLE_ALERT, 16.0)
                    .color(k.c.warning.fg)
                    .a11y_hidden(),
            )
            .child(
                text(warning_text)
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.warning.fg)
                    .wrap_anywhere()
                    .grow(1.0)
                    .min_w(0.0),
            );
        if can_compact {
            banner = banner.child(compact_button(
                s,
                k,
                path,
                "memory-compact-banner",
                shared.error.is_some(),
            ));
        }
        page = page.child(col().w_full().px(16.0).pt(8.0).child(banner));
    }
    if let Some(scope) = &mem_scope
        && s.pages.get(path).is_some_and(|ed| ed.history_open)
    {
        page = page.child(
            col()
                .w_full()
                .px(16.0)
                .pt(8.0)
                .child(memory_history_drawer(s, k, path, scope, writable)),
        );
    }
    if let Some(note) = note {
        page = page.child(note);
    }
    if let Some(ask) = editor.and_then(|ed| ed.ask.as_ref()).filter(|_| writable) {
        page = page.child(ask_card(s, k, path, ask));
    }
    if let Some(ed) = editor.filter(|ed| ed.notes.open) {
        page = page.child(notes::card(s, k, path, &ed.notes));
    }
    let scroll = |content: El| {
        crate::view::parts::dialog_scroll(
            k,
            col()
                .key("page-scroll")
                .w_full()
                .grow(1.0)
                .h_full()
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(content),
        )
    };
    let (cached_spans, refs) = cached_spans_and_refs(&words_now);
    let typing = editor.filter(|ed| writable && ed.block.focused);
    let mut peers = Vec::new();
    for (i, (client, peer)) in r.peers.iter().enumerate() {
        if let Some((_, head)) = r.place(&peer.cursor) {
            peers.push((i, peer.name.as_str(), tone(client), head));
        }
    }
    let mut all: std::borrow::Cow<'_, [(usize, usize)]> = std::borrow::Cow::Borrowed(&cached_spans);
    // The block being typed in, even an empty one between two others.
    if let Some(ed) = typing
        && words_now.get(ed.span.0..ed.span.1).is_some()
        && !all.contains(&ed.span)
    {
        let at = all.partition_point(|span| span.0 < ed.span.0);
        all.to_mut().insert(at, ed.span);
    }
    let toc_entries = collect_toc(&words_now, &all, mem_scope.is_some());
    let show_toc = toc_entries.len() >= 2 && pane_width >= TOC_MIN_WIDTH;
    let render_block = |i: usize, (from, to): (usize, usize)| -> El {
        let words = &words_now[from..to];
        // An empty block being typed in counts in `i` and not among the `spans`.
        let nth = cached_spans.partition_point(|span| span.0 < from);
        let here: Vec<_> = peers
            .iter()
            .filter(|peer| from <= peer.3 && peer.3 <= to.max(from))
            .collect();
        let is_editing = typing.is_some_and(|ed| ed.span == (from, to));
        let shown = match typing.filter(|ed| ed.span == (from, to)) {
            Some(ed) => col()
                .key(format!("page-block-{i}"))
                .w_full()
                .px(8.0)
                .py(4.0)
                .radius(radius::XS)
                .fill(k.c.bg_accent.alpha(0.06))
                .child(field(k, path, ed, r, from)),
            None => {
                let shown = match picture(words) {
                    Some(name) => picture_el(s, k, path, name),
                    None if refs.is_empty() || !words.contains('[') => {
                        crate::view::markdown::document(s, words, k)
                    }
                    None => crate::view::markdown::document(s, &format!("{words}\n\n{refs}"), k),
                };
                let mut block = col()
                    .key(format!("page-block-{i}"))
                    .w_full()
                    .px(8.0)
                    .py(3.0)
                    .radius(radius::XS)
                    .child(shown);
                if writable {
                    let path = path.to_owned();
                    let composing = typing.is_some_and(|ed| ed.block.preedit().is_some());
                    let label = match picture(words).or_else(|| block_words(&block)) {
                        Some(target) => format!("{}, {target:.80}", tr("编辑")),
                        None => format!("{}, {} {}", tr("编辑"), tr("段落"), i + 1),
                    };
                    block = block
                        .label(label)
                        .hover_fill(crate::theme::hover_fill(k))
                        .preserve_focus_on_press(!composing)
                        .on_press(move |s: &mut State| {
                            if s.pages
                                .get(&path)
                                .is_some_and(|ed| ed.block.preedit().is_some())
                            {
                                return;
                            }
                            if s.pages.get(&path).is_some_and(|ed| ed.block.focused) {
                                with(s, &path, sync);
                            }
                            if let Some(ed) = s.pages.get_mut(&path) {
                                let target =
                                    spans(&ed.edit.text).get(nth).copied().unwrap_or((from, to));
                                enter(ed, target);
                            }
                        });
                    // A memory page is edited section by section, from the keyboard too.
                    if mem_scope.is_some() {
                        block = block.focusable(true).focus_halo(k, radius::XS);
                    }
                }
                block
            }
        };
        // Someone else in a block shows as a bar beside it; otherwise editing or hover gives a crisp rail.
        let bar = if let Some(peer) = here.first() {
            peer.2
        } else if is_editing {
            crate::theme::accent_line(k, k.c.bg_accent)
        } else {
            Color::TRANSPARENT
        };
        let rail = if bar != Color::TRANSPARENT {
            el().w(2.5)
                .self_stretch()
                .radius(radius::XS)
                .fill(bar)
                .a11y_hidden()
        } else if writable {
            el().w(2.5)
                .self_stretch()
                .radius(radius::XS)
                .fill(crate::theme::accent_line(k, k.c.bg_accent.alpha(0.45)))
                .group_opacity(0.0, 1.0)
                .a11y_hidden()
        } else {
            el().w(2.5).self_stretch().a11y_hidden()
        };
        let mut line = row()
            .w_full()
            .gap(6.0)
            .hover_group()
            .child(rail)
            .child(shown.grow(1.0).min_w(0.0));
        if let Some(&&(i, name, tone, _)) = here.first()
            && typing.is_none_or(|ed| ed.span != (from, to))
        {
            line = line.child(
                text(name.to_owned())
                    .key(format!("page-peer-{i}"))
                    .font(font(k, 12.0, 500.0))
                    .color(crate::theme::parse("#1d1d1f").expect("a fixed colour"))
                    .absolute(-4.0, -16.0)
                    .px(4.0)
                    .radius(radius::XS)
                    .fill(tone)
                    .a11y_hidden(),
            );
        }
        line
    };
    // A press below the last block, or on an empty page's Start writing…, writes at the end.
    let composing = typing.is_some_and(|ed| ed.block.preedit().is_some());
    let start = {
        let path = path.to_owned();
        move |s: &mut State| {
            if s.pages
                .get(&path)
                .is_some_and(|ed| ed.block.preedit().is_some())
            {
                return;
            }
            if s.pages.get(&path).is_some_and(|ed| ed.block.focused) {
                with(s, &path, sync);
            }
            if let Some(ed) = s.pages.get_mut(&path) {
                mirror(ed);
                let span = span_at(&ed.edit.text, ed.edit.text.len());
                enter(ed, span);
            }
        }
    };
    let memory_cards_mode = mem_scope.as_ref().is_some_and(|scope| !scope.persona)
        && all
            .iter()
            .any(|&(from, to)| level(&words_now[from..to]) == Some(2));
    let body = if memory_cards_mode {
        // Plan B: group memory pages by `##` sections into tactile quiet.md-style rounded cards.
        type BlockSpan = (usize, (usize, usize));
        struct MemorySection {
            heading: Option<BlockSpan>,
            blocks: Vec<BlockSpan>,
        }
        let mut sections: Vec<MemorySection> = Vec::new();
        for (i, &span) in all.iter().enumerate() {
            let words = &words_now[span.0..span.1];
            let is_editing = typing.is_some_and(|ed| ed.span == span);
            // Skip a redundant Memory / Shared memory heading that merely duplicates the modal
            // header.
            if i == 0 && !is_editing && level(words) == Some(1) {
                continue;
            }
            if level(words) == Some(2) {
                sections.push(MemorySection {
                    heading: Some((i, span)),
                    blocks: Vec::new(),
                });
            } else {
                if sections.is_empty() {
                    sections.push(MemorySection {
                        heading: None,
                        blocks: Vec::new(),
                    });
                }
                sections.last_mut().unwrap().blocks.push((i, span));
            }
        }
        let mut stack = col()
            .key("page-text")
            .w_full()
            .max_w(COLUMN)
            .self_center()
            .gap(12.0);
        for (sec_idx, MemorySection { heading, blocks }) in sections.into_iter().enumerate() {
            let mut card = col()
                .key(format!("memory-section-card-{sec_idx}"))
                .w_full()
                .radius(radius::MD)
                .fill(k.c.bg_base)
                .border(0.5, k.c.border_muted)
                .shadow(
                    1.0,
                    3.0,
                    Color::BLACK.alpha(if k.dark { 0.22 } else { 0.05 }),
                );
            if let Some((h_idx, h_span)) = heading {
                let head_row = row()
                    .w_full()
                    .px(16.0)
                    .py(10.0)
                    .gap(8.0)
                    .center_y()
                    .child(render_block(h_idx, h_span).grow(1.0).min_w(0.0));
                card = card.child(head_row);
                if !blocks.is_empty() {
                    card = card.child(crate::theme::hairline(k));
                }
            }
            if !blocks.is_empty() {
                let mut content = col().w_full().px(16.0).py(12.0);
                let mut below = 0.0;
                for (pos, (b_idx, b_span)) in blocks.into_iter().enumerate() {
                    let (above, after) = spacing(&words_now[b_span.0..b_span.1]);
                    if pos > 0 {
                        content = content.child(el().h(f32::max(below, above)));
                    }
                    below = after;
                    content = content.child(render_block(b_idx, b_span));
                }
                card = card.child(content);
            }
            stack = stack.child(card);
        }
        stack
    } else {
        // Elevated paper reading column, quiet.md-style: max 780pt wide, centred cleanly.
        let mut paper = col()
            .key("page-text")
            .w_full()
            .max_w(COLUMN)
            .self_center()
            .px(24.0)
            .py(20.0)
            .radius(radius::MD)
            .fill(k.c.bg_base)
            .border(0.5, k.c.border_muted);
        let mut below = 0.0;
        let mut seen_h2 = false;
        for (i, &span) in all.iter().enumerate() {
            let words = &words_now[span.0..span.1];
            let heading_lvl = level(words);
            let (above, after) = spacing(words);
            if i > 0 {
                let gap = f32::max(below, above);
                if heading_lvl == Some(2) && seen_h2 {
                    paper = paper
                        .child(el().h((gap * 0.55).max(10.0)))
                        .child(crate::theme::hairline(k))
                        .child(el().h((gap * 0.45).max(8.0)));
                } else {
                    paper = paper.child(el().h(gap));
                }
            }
            if heading_lvl == Some(2) {
                seen_h2 = true;
            }
            below = after;
            paper = paper.child(render_block(i, span));
        }
        // An empty page's Start writing… sits on the paper, where the words will go.
        if all.is_empty() && writable {
            paper = paper.child(
                text(tr("开始写…"))
                    .key("page-start")
                    .font(font(k, BODY, 400.0).lh(line(k, BODY_LINE)))
                    .color(k.c.text_faint)
                    .w_full()
                    // Where a block's words start once writing: past its rail, gap and padding.
                    .pl(16.5)
                    .py(4.0)
                    .preserve_focus_on_press(!composing)
                    .on_press(start.clone()),
            );
        }
        paper
    };
    // Below the last block: a press there writes at the end.
    let mut rest = col().key("page-end").w_full().grow(1.0).min_h(120.0);
    if writable {
        rest = rest
            .label(tr(if all.is_empty() {
                "开始写…"
            } else {
                "继续写"
            }))
            .preserve_focus_on_press(!composing)
            .on_press(start);
    }
    let min = rune::memo::layout_size("page-scroll").map_or(0.0, |size| size[1]);
    let document_scroll = scroll(
        col()
            .w_full()
            .min_h(min.max(0.0))
            .px(16.0)
            .py(16.0)
            .child(body)
            .child(rest),
    );
    let main_area = if show_toc {
        let active_toc = s.pages.get(path).and_then(|ed| ed.active_toc);
        row()
            .key("page-layout")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .h_full()
                    .min_h(0.0)
                    .child(document_scroll),
            )
            .child(
                el().w(0.5)
                    .h_full()
                    .fill(crate::theme::separator(k))
                    .a11y_hidden(),
            )
            .child(toc_sidebar(s, k, path, &toc_entries, active_toc))
    } else {
        document_scroll
    };
    let page = page.child(main_area);
    match typing.filter(|ed| ed.ask.is_none() && ed.block.anchor != ed.block.focus) {
        Some(ed) => {
            let mut extra = Vec::new();
            if s.ready
                && let Some((_, name)) = rewriter(s)
            {
                let at = path.to_owned();
                extra.push(
                    crate::view::selection_bar::item(
                        k,
                        "page-ask",
                        genmubot_client_core::i18n::t("让 {0} 改", &[&name]),
                        &crate::view::panels::icons::PENCIL,
                    )
                    .on_press(move |s: &mut State| start_ask(s, &at)),
                );
            }
            let at = path.to_owned();
            extra.push(
                crate::view::selection_bar::item(
                    k,
                    "page-comment",
                    tr("评论"),
                    &crate::view::icons::REPLY,
                )
                .on_press(move |s: &mut State| notes::open(s, &at)),
            );
            let name = path.rsplit('/').next().unwrap_or(path).to_owned();
            match crate::view::selection_bar::bar(s, k, ed.block.selected(), Some(name), extra) {
                Some(bar) => page.child(bar.anchored(
                    "page-field",
                    rune::Side::Bottom,
                    rune::Align::Start,
                    6.0,
                )),
                None => page,
            }
        }
        None => page,
    }
}

/// quiet.md's Craft theme (github.com/s1dashu/quiet-md, MIT): body 15 on 22, and room above and
/// below a block by its kind, the larger of two neighbours' winning.
const BODY: f32 = 15.0;
const BODY_LINE: f32 = 25.0;

/// A block's heading level, when it is one heading line.
fn level(words: &str) -> Option<usize> {
    let hashes = words.bytes().take_while(|b| *b == b'#').count();
    let one = (1..=6).contains(&hashes) && !words.contains('\n');
    (one && words[hashes..].starts_with(' ')).then_some(hashes)
}

/// Room above and below a block.
fn spacing(words: &str) -> (f32, f32) {
    match level(words) {
        Some(1) => (24.0, 12.0),
        Some(2) => (26.0, 10.0),
        Some(3) => (18.0, 8.0),
        Some(4) => (14.0, 8.0),
        Some(_) => (12.0, 8.0),
        None => (0.0, 10.0),
    }
}

/// What one step in is in this file: a tab, or as many spaces as its first indented line has.
fn indent(text: &str) -> String {
    let inner = text.lines().find_map(|line| {
        let inner = line.len() - line.trim_start_matches([' ', '\t']).len();
        (inner > 0 && inner < line.len()).then(|| &line[..inner])
    });
    match inner {
        Some(inner) if inner.starts_with('\t') => "\t".into(),
        Some(inner) => " ".repeat(inner.len().min(8)),
        None => "  ".into(),
    }
}

/// Code, settings or data: the whole file as written, in one field.
fn code(k: &Kit, path: &str, editor: Option<&Editor>, r: &Replica, words: &str) -> El {
    let body = match editor {
        Some(ed) => field(k, path, ed, r, 0),
        None => text(words.to_owned())
            .font(code_face(k))
            .color(k.c.text_base)
            .wrap_anywhere()
            .w_full(),
    };
    let mut card = crate::theme::card(k).w_full().grow(1.0).min_h(0.0);
    if editor.is_some_and(|ed| !ed.block.focused) {
        let path = path.to_owned();
        // A press below the last line writes at the end.
        card = card
            .on_press(move |s: &mut State| {
                if let Some(ed) = s.pages.get_mut(&path) {
                    enter(ed, (0, ed.edit.text.len()));
                }
            })
            .role("group");
    }
    col()
        .key("page-code")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(16.0)
        .py(12.0)
        .child(
            card.child(
                col()
                    .key("page-code-scroll")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(col().w_full().px(14.0).py(12.0).child(body)),
            ),
        )
}

fn code_face(k: &Kit) -> rune::TextStyle {
    font(k, 13.0, 400.0).mono().lh(line(k, 20.0))
}

/// The block being typed in: its Markdown as written, set at its heading's size.
fn field(k: &Kit, path: &str, ed: &Editor, r: &Replica, from: usize) -> El {
    let ink = k.c.text_base;
    let words = &ed.block.text;
    let face = match level(words).filter(|_| !ed.plain) {
        _ if ed.plain => code_face(k),
        Some(n) => {
            let (size, height, weight) = crate::view::markdown::PAGE_HEADINGS[(n - 1).min(2)];
            font(k, size, weight).lh(line(k, height))
        }
        None => font(k, BODY, 400.0).lh(line(k, BODY_LINE)),
    };
    let mut field = rune::text_input(&ed.block, face)
        .key("page-field")
        .w_full()
        .color(ink)
        .placeholder(tr("开始写…"), k.c.text_faint)
        .caret(ink, k.selection())
        .label(path.rsplit('/').next().unwrap_or(path).to_owned());
    // Others' selections in this block.
    let to = from + words.len();
    for (client, peer) in &r.peers {
        let Some((anchor, head)) = r.place(&peer.cursor) else {
            continue;
        };
        let (lo, hi) = (anchor.min(head), anchor.max(head));
        if from <= lo && hi <= to && lo < hi {
            field = field.text_highlight(TextHighlight::new(
                lo - from..hi - from,
                tone(client).alpha(0.28),
            ));
        }
    }
    let path = path.to_owned();
    let (edit_path, change_path, submit_path, key_path, paste_path) =
        (path.clone(), path.clone(), path.clone(), path.clone(), path);
    let paste_doc = r.doc.guid();
    field
        .on_edit(move |s: &mut State| &mut s.pages.entry(edit_path.clone()).or_default().block)
        .on_input_change(move |s: &mut State, _| {
            with(s, &change_path, sync);
        })
        // Return goes on to the next block, a list going on; nothing is sent.
        .on_submit(move |s: &mut State, _| newline(s, &submit_path))
        .on_input_paste(move |s: &mut State, content, _| paste(s, &paste_path, &paste_doc, content))
        .on_input_key(move |s: &mut State, event, _| {
            if s.pages
                .get(&key_path)
                .is_some_and(|ed| ed.block.preedit().is_some())
            {
                return false;
            }
            if event.is_command('z') {
                undo(s, &key_path, event.mods.shift);
                return true;
            }
            across(s, &key_path, &event.key, event.mods.shift)
        })
}

/// Typing in the block of `path` that has `words` in it, the caret after them.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn scene_typing(s: &mut State, path: &str, words: &str) {
    if let Some(ed) = s.pages.get_mut(path)
        && let Some(at) = ed.edit.text.find(words).map(|at| at + words.len())
    {
        select(ed, at, at);
    }
}

/// Typing in the block `focus` is in, `anchor` to `focus` of the page's words selected there.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn select(ed: &mut Editor, anchor: usize, focus: usize) {
    enter(ed, span_at(&ed.edit.text, focus));
    ed.edit.set_selection(anchor, focus);
    reblock(ed);
}

/// A page open with two other people in it, for the `space-page` scenes: their carets are at
/// the bytes after `carets`' words (a selection when two are given).
/// Someone else in a page scene: client id, name, and the words their caret follows.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) type ScenePeer<'a> = (&'a str, &'a str, &'a [&'a str]);

pub(super) fn header_tools(s: &State, k: &Kit, path: &str, size: f32) -> Vec<El> {
    if collab::plain(path) {
        return Vec::new();
    }
    let mut tools = Vec::new();
    let editor = s.pages.get(path).filter(|ed| ed.base.is_some());
    if let Some(link) = super::document(s, path) {
        let shared = link.shared.lock().unwrap();
        if let Some(r) = shared.replica.as_ref() {
            let writable = r.writable && !shared.gone;
            let words_now: std::borrow::Cow<'_, str> = match editor {
                Some(ed) => std::borrow::Cow::Borrowed(&ed.edit.text),
                None => std::borrow::Cow::Owned(r.text()),
            };
            if !words_now.trim().is_empty() {
                let copy_key = format!("page-copy:{path}");
                let copied = s.copied(&copy_key);
                let content_copy = words_now.into_owned();
                let label = if copied {
                    tr("已复制")
                } else {
                    tr("复制")
                };
                let glyph = if copied {
                    &crate::view::icons::CHECK
                } else {
                    &crate::view::icons::COPY
                };
                tools.push(
                    crate::view::icon_key::icon_key_tx(
                        "page-copy",
                        label.clone(),
                        glyph,
                        size,
                        k,
                        crate::view::icon_key::Look::default(),
                        move |s: &mut State, tx: &mut rune::Tx| {
                            tx.copy(content_copy.clone());
                            s.mark_copied(&copy_key);
                            tx.wake_after(std::time::Duration::from_secs(2));
                        },
                    )
                    .help(label),
                );
            }
            if let Some(ed) = editor
                && let Some(toggle) = notes::toggle_sized(k, path, ed, writable, size)
            {
                tools.push(crate::view::conversation::goes_on_typing(s, toggle));
            }
        }
    }
    if let Some(scope) = memory_scope(path) {
        let history_open = s.pages.get(path).is_some_and(|ed| ed.history_open);
        let history_path = path.to_owned();
        let history_scope = scope.scope;
        tools.push(
            crate::view::icon_key::icon_key(
                "memory-history-toggle",
                tr("历史版本"),
                &super::HISTORY,
                size,
                k,
                if history_open {
                    crate::view::icon_key::Look::secondary()
                } else {
                    crate::view::icon_key::Look::default()
                },
                move |s: &mut State| {
                    let ed = s.pages.entry(history_path.clone()).or_default();
                    ed.history_open = !ed.history_open;
                    if ed.history_open {
                        s.dispatch(Action::ReadPanel(memory_history_path(&history_scope)));
                    }
                },
            )
            .help(tr("历史版本")),
        );
    }
    tools
}

#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn scene(s: &mut State, path: &str, text: &str, peers: &[ScenePeer]) {
    let doc = collab::load(Kind::Page, text).expect("a page");
    let mut replica = Replica::join(&serde_json::json!({
        "generation": "scene", "kind": "page", "writable": true, "seq": 0, "peers": [],
        "state": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, collab::state(&doc)),
    }))
    .expect("a page");
    let at = |words: &str| text.find(words).map_or(0, |i| i + words.len());
    for (client, name, carets) in peers {
        let (anchor, head) = match carets {
            [one] => (at(one), at(one)),
            [from, to, ..] => (at(from), at(to)),
            [] => (0, 0),
        };
        let cursor = replica.caret(anchor, head);
        let peer = collab::live::Peer {
            name: (*name).to_owned(),
            cursor,
        };
        replica.peers.insert((*client).to_owned(), peer);
    }
    let link = super::Link::detached(path, replica);
    s.documents
        .insert(path.to_owned(), std::sync::Arc::new(link));
    poll(s);
    let name = path.rsplit('/').next().unwrap_or(path);
    s.space.shown = Some(serde_json::json!({"path": path, "name": name, "kind": "page"}));
    s.panel = Some(super::CARD.into());
}

/// The `space-page-ask` scene: `words` selected and the Bot's `said` waiting to be accepted.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn scene_ask(s: &mut State, path: &str, words: &str, said: &str) {
    let Some(ed) = s.pages.get_mut(path) else {
        return;
    };
    let Some(from) = ed.edit.text.find(words) else {
        return;
    };
    ed.edit.set_selection(from, from + words.len());
    ed.ask = Some(Ask {
        from,
        to: from + words.len(),
        original: words.to_owned(),
        edit: TextEdit::new("写具体一点"),
        said: Some(Ok(said.to_owned())),
        ..Ask::default()
    });
}

/// The `space-page-changed` scene: `who` changed the page since it read `earlier`.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn scene_changed(s: &mut State, path: &str, who: &[&str], earlier: &str) {
    if let Some(link) = s.documents.get(path)
        && let Some(replica) = link.shared.lock().unwrap().replica.as_mut()
    {
        replica.changed = Some(serde_json::json!({"who": who, "then": "1"}));
        let baseline = ReadBaseline::of(replica).expect("a scene with a read marker");
        s.pages.entry(path.to_owned()).or_default().earlier =
            Some((baseline, Ok(earlier.to_owned())));
    }
}

pub(crate) mod notes;
#[cfg(test)]
mod tests;
