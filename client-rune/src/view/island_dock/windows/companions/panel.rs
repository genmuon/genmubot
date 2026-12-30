//! The small window edits each Bot's own draft and approval state without
//! switching the workbench's active conversation or hijacking its composer.
use super::*;
use crate::model::{Action, AttachmentScope, SendOrigin};
use crate::view::{
    composer_attachments, context_menu,
    icon_key::{self, Look, icon_key_tx},
    icons, list_row, parts, timeline, working,
};
use std::path::PathBuf;

mod hint;
mod reply;
pub(super) use hint::{announce, hover};
pub(crate) use reply::ReplyRead;

pub(crate) const REQUEST_PREFIX: &str = "desktop-bot:";

// Compact avatar diameter inside the 32pt popup header and 36pt switch rows.
const HEADER_AVATAR: f32 = 24.0;
const CHAT_WIDTH: f32 = 356.0;
const MENU_WIDTH: f32 = 246.0;
const TAIL: f32 = 13.0;
// Header, row gap and the two 10pt insets around the content.
const CHROME: f32 = 32.0 + 6.0 + 20.0;
const INPUT_GAP: f32 = 6.0;
const MIN_HEIGHT: f32 = CHROME + INPUT_GAP + 36.0 + 4.0;
const MAX_HEIGHT: f32 = 384.0;

pub(super) struct RollbackDraft {
    scope: AttachmentScope,
    text: String,
    attachments: Vec<Value>,
    repositories: Vec<String>,
    references: crate::composition::References,
    sent_cursor: u64,
}

pub(super) struct Open {
    pub(super) window: Window,
    pub(super) id: String,
    page: Page,
    scheme: rune::ColorScheme,
    pub(super) edit: rune::TextEdit,
    bubble: Bubble,
    pub(super) pending: Vec<Input>,
    pub(super) error: Option<String>,
    focus_seen: bool,
    voice_on_mount: bool,
    request_key: Option<String>,
    reply_task: Option<String>,
    reply_cursor: u64,
    answer: Option<String>,
    retry_reply: Option<ReplyRead>,
    content_height: f32,
    composer_height: f32,
}

enum Page {
    Hint(hint::Hint),
    Menu,
    Switch,
    Ask(AttachmentScope),
    Review { id: String, hash: String },
}

pub(super) enum Input {
    Words(String),
    Files(Vec<PathBuf>),
    Image(Vec<u8>),
    Source(chat_drop::Item),
}

pub(super) fn decision<'a>(s: &'a State, id: &str) -> Option<&'a Value> {
    if s.waiting_retry.is_some() || !s.ready {
        return None;
    }
    s.waiting.iter().find(|a| {
        sidebar::action_pending(a)
            && sidebar::waiting_home(a) == id
            && a.str_nonempty("id").is_some()
            && a.str_nonempty("bot_id").is_some()
            && a.str_nonempty("payload_hash").is_some()
            && a["connector"] != "question"
    })
}

impl Desktop {
    pub(crate) fn reviewing(&self, id: &str, hash: &str) -> bool {
        self.panel.as_ref().is_some_and(
            |p| matches!(&p.page, Page::Review{id:shown,hash:seen} if shown==id && seen==hash),
        )
    }
}

impl Open {
    pub(super) fn pending(&self) -> bool {
        !self.pending.is_empty() || self.request_key.is_some() || matches!(self.page, Page::Hint(_))
    }

    pub(super) fn announces(&self, id: &str) -> bool {
        self.id == id && matches!(&self.page, Page::Hint(h) if h.reminder())
    }

    pub(super) fn composing(&self) -> bool {
        matches!(self.page, Page::Ask(_))
    }

    fn current(&self, s: &State) -> bool {
        s.island_dock.companions.faces.contains_key(&self.id)
            && !self.window.0.is_closed()
            && bot(s, &self.id).is_some()
            && match &self.page {
                Page::Hint(h) => h.valid(s, &self.id),
                Page::Ask(scope) => {
                    s.bot_attachment_scope(&self.id).as_ref() == Some(scope)
                        && conversation::bot_accepts_attachments(s, &self.id)
                }
                Page::Review { id, hash } => decision(s, &self.id)
                    .is_some_and(|a| a["id"] == *id && a["payload_hash"] == *hash),
                _ => true,
            }
    }
}

fn current<'a>(s: &'a State, tx: &Tx) -> Option<&'a Open> {
    s.island_dock
        .companions
        .panel
        .as_ref()
        .filter(|p| Some(p.window.0.key()) == tx.window_key() && p.current(s))
}

fn close(s: &mut State, tx: &mut Tx) {
    if s.island_dock
        .companions
        .panel
        .as_ref()
        .is_some_and(|p| Some(p.window.0.key()) == tx.window_key())
    {
        s.island_dock.companions.panel = None;
    }
}

pub(super) fn full(s: &mut State, id: &str) {
    if bot(s, id).is_none() {
        return;
    }
    let ask_scope = s
        .island_dock
        .companions
        .panel
        .as_ref()
        .filter(|p| p.id == id && p.current(s))
        .and_then(|p| match &p.page {
            Page::Ask(scope) => Some(scope.clone()),
            _ => None,
        });
    s.island_dock.companions.panel = None;
    if let Some(scope) = ask_scope {
        sidebar::reveal_chat(s);
        if s.attachment_scope().as_ref() != Some(&scope) {
            s.select_bot_in(id.to_owned(), scope.thread);
        }
    } else {
        sidebar::open_row(s, id);
    }
    crate::desktop::return_to_window();
}

struct Bubble {
    above: bool,
    tip: f32,
    left: bool,
    max_height: f32,
}

// Measure in the avatar's display coordinates. Reserve space for the tail
// first, then grow away from the face without crossing a menu bar or taskbar.
fn anchor(p: WindowPlacement, size: (f32, f32)) -> (WindowPlacement, Bubble) {
    let scale = p.scale.max(1.0);
    let px = |n| px_i32(n, scale);
    let (cx, cy) = (
        p.content_position.0 + p.content_size.0 as i32 / 2,
        p.content_position.1 + p.content_size.1 as i32 / 2,
    );
    let bounds = p.work_area.or(p.display);
    let gap = px(20.0);
    let (left, above, width, max_height) = if let Some(((x, y), (w, h))) = bounds {
        let up = cy - y - gap;
        let down = h as i32 - (cy - y) - gap;
        let above = up >= px(size.1.max(252.0) + TAIL) || up >= down;
        let room = (if above { up } else { down }) as f64 / scale;
        (
            cx - x < w as i32 / 2,
            above,
            px(size.0).min(w as i32),
            (room as f32)
                .floor()
                .clamp(MIN_HEIGHT + TAIL, MAX_HEIGHT + TAIL),
        )
    } else {
        (false, true, px(size.0), MAX_HEIGHT + TAIL)
    };
    let height = px((size.1 + TAIL).min(max_height));
    let pos = (
        if left {
            cx + px(22.0)
        } else {
            cx - px(22.0) - width
        },
        if above { cy - gap - height } else { cy + gap },
    );
    let content_size = (width as u32, height as u32);
    let position = bounds.map_or(pos, |(o, a)| fit(pos, content_size, o, a));
    let at = WindowPlacement {
        position,
        content_position: position,
        content_size,
        scale,
        display: p.display,
        work_area: p.work_area,
        ..Default::default()
    };
    let tip = ((cx - position.0) as f64 / scale) as f32;
    let width = at.logical_content_size().0;
    let tip = if left {
        tip.clamp(6.0, (width - 46.0).max(6.0))
    } else {
        tip.clamp(46.0, (width - 6.0).max(46.0))
    };
    (
        at,
        Bubble {
            above,
            tip,
            left,
            max_height,
        },
    )
}

impl Bubble {
    fn wrap(&self, s: &State, k: &Kit, card: El) -> El {
        let color = theme::sheet(s, k);
        let point = |x: f32, y: f32| {
            [
                if self.left { x } else { 38.0 - x },
                if self.above { y } else { TAIL - y },
            ]
        };
        let path = rune::Path::new()
            .move_to(point(12.0, 0.0))
            .cubic_to(point(11.0, 5.0), point(7.0, 10.0), point(1.0, 11.0))
            .cubic_to(point(0.0, 11.0), point(0.0, TAIL), point(2.0, TAIL))
            .cubic_to(point(16.0, TAIL), point(24.0, 8.0), point(32.0, 0.0))
            .close();
        let tail = el()
            .w_full()
            .h(TAIL)
            .min_h(TAIL)
            .inert()
            .a11y_hidden()
            .child(
                rune::canvas(rune::Shape::new().fill_path(&path, color))
                    .size(38.0, TAIL)
                    .absolute(if self.left { self.tip } else { self.tip - 38.0 }, 0.0),
            );
        // Only the rectangle gets native frost. Match the opaque tail just
        // across its base (x = 12..32), leaving the other edges untouched.
        let join = theme::native_glass(s).then(|| {
            let center = self.tip + if self.left { 22. } else { -22. };
            let reach = 28.;
            el().absolute(center - reach, 0.)
                .w(2. * reach)
                .h_full()
                .inert()
                .a11y_hidden()
                .radial_gradient(
                    [0.5, if self.above { 1. } else { 0. }],
                    [reach, TAIL * 1.5],
                    [(0., color), (0.4, color), (1., color.alpha(0.))],
                )
        });
        let body = col().w_full().h_full().children(join).child(card);
        let radius = theme::glass_radius(s);
        // Popover lets the window shadow follow the entire silhouette without a second rim.
        let card = theme::compact_surface(body, s, k, radius, rune::SystemMaterial::Popover)
            .radius(radius)
            .w_full()
            .min_h(0.0)
            .grow(1.0);
        let bubble = col().w_full().h_full();
        if self.above {
            bubble.child(card).child(tail)
        } else {
            bubble.child(tail).child(card)
        }
    }
}

fn initial_draft(s: &State, page: &Page) -> rune::TextEdit {
    let Page::Ask(scope) = page else {
        return rune::TextEdit::new("");
    };
    let text = if s.attachment_scope().as_ref() == Some(scope) {
        s.composer.text.clone()
    } else {
        s.drafts.get(&scope.key).cloned().unwrap_or_default()
    };
    rune::TextEdit::new(text)
}

fn record_edit(s: &mut State) {
    let Some((scope, text)) = s
        .island_dock
        .companions
        .panel
        .as_ref()
        .and_then(|p| match &p.page {
            Page::Ask(scope) => Some((scope.clone(), p.edit.text.clone())),
            _ => None,
        })
    else {
        return;
    };
    s.drafts.insert(scope.key.clone(), text.clone());
    if s.attachment_scope().as_ref() == Some(&scope)
        && s.composer.preedit().is_none()
        && s.composer.text != text
    {
        s.composer = rune::TextEdit::new(text);
    }
}

fn open(s: &mut State, id: &str, page: Page, tx: &mut Tx) {
    let desk = &s.island_dock.companions;
    let Some(face) = desk.faces.get(id) else {
        return;
    };
    let Some(p) = face.window.0.placement().or_else(|| {
        let mut p = desk.settings.places.get(id)?.frame.validated()?;
        p.content_position = p.position;
        Some(p)
    }) else {
        return;
    };
    let size = match &page {
        Page::Hint(h) => {
            let Some(b) = bot(s, id) else { return };
            h.size(s, b)
        }
        Page::Ask(_) => (CHAT_WIDTH, MIN_HEIGHT),
        Page::Review { .. } => (382.0, 236.0),
        Page::Menu => {
            let extra = u8::from(can_switch(s)) + u8::from(needs_review(s, id));
            (MENU_WIDTH, CHROME + 32.0 * f32::from(6 + extra) + 1.0)
        }
        Page::Switch => (
            MENU_WIDTH,
            CHROME + 36.0 * (s.bots.iter().filter(|b| eligible(b)).count().clamp(1, 6) as f32),
        ),
    };
    let (at, bubble) = anchor(p, size);
    let size = at.logical_content_size();
    let scheme = theme::color_scheme(s);
    let edit = initial_draft(s, &page);
    let request_key = desk.rollbacks.iter().find_map(|(key, rb)| {
        matches!(&page, Page::Ask(scope) if scope == &rb.scope).then(|| key.clone())
    });
    let spec = popout::shared_window(key(), tr("桌面 Bot"), size, view)
        .color_scheme(scheme)
        .window_placement(at)
        .options(
            options(size)
                .min_size((size.0, size.1.min(MIN_HEIGHT + TAIL)))
                .max_size((size.0, bubble.max_height))
                .macos(|m| m.shadow(true)),
        )
        .on_focus(|s: &mut State, focus, tx| {
            // An inactive notification precedes the first focus gain on
            // some window managers. Only an actual blur dismisses a menu.
            let Some(p) = s
                .island_dock
                .companions
                .panel
                .as_mut()
                .filter(|p| Some(p.window.0.key()) == tx.window_key())
            else {
                return;
            };
            if focus {
                p.focus_seen = true;
            } else if p.focus_seen && !matches!(p.page, Page::Ask(_) | Page::Hint(_)) {
                close(s, tx);
            }
        })
        .on_key(|s: &mut State, e, tx| {
            let preedit = s
                .island_dock
                .companions
                .panel
                .as_ref()
                .is_some_and(|p| p.edit.preedit().is_some());
            if e.key == rune::Key::Escape && !preedit {
                if current(s, tx).is_some_and(|p| matches!(p.page, Page::Switch)) {
                    back(s, tx);
                } else {
                    close(s, tx);
                }
                true
            } else {
                crate::view::zoom_key(s, e, tx)
            }
        })
        .on_close(close)
        .open_inactive();
    #[cfg(target_os = "macos")]
    let spec = spec.on_created(crate::desktop::window_size::prepare_widget);
    s.island_dock.companions.panel = Some(Open {
        window: Window(tx.open_shared_window(spec)),
        id: id.to_owned(),
        page,
        scheme,
        edit,
        bubble,
        pending: vec![],
        error: None,
        focus_seen: false,
        voice_on_mount: false,
        request_key,
        reply_task: None,
        content_height: 0.0,
        composer_height: 0.0,
        reply_cursor: 0,
        answer: None,
        retry_reply: None,
    });
}

pub(super) fn menu(s: &mut State, id: &str, tx: &mut Tx) {
    open(s, id, Page::Menu, tx);
}

fn back(s: &mut State, tx: &mut Tx) {
    if let Some(id) = current(s, tx).map(|p| p.id.clone()) {
        menu(s, &id, tx);
    }
}

fn needs_review(s: &State, id: &str) -> bool {
    bot(s, id).is_some_and(|b| face::status(s, b) == face::Status::Waiting)
}

pub(super) fn review(s: &mut State, id: &str, tx: &mut Tx) {
    if let Some(a) = decision(s, id) {
        let page = Page::Review {
            id: a["id"].as_str().unwrap().into(),
            hash: a["payload_hash"].as_str().unwrap().into(),
        };
        open(s, id, page, tx);
    } else {
        full(s, id);
    }
}

pub(super) fn prepare(s: &mut State, id: &str) -> Option<AttachmentScope> {
    if !supports(s)
        || bot(s, id).is_none()
        || !s.island_dock.companions.faces.contains_key(id)
        || s.island_dock.companions.capture.is_some()
    {
        return None;
    }
    if !conversation::bot_accepts_attachments(s, id) {
        full(s, id);
        return None;
    }
    let scope = s.bot_attachment_scope(id)?;
    s.ensure_drafts_loaded(scope.clone());
    Some(scope)
}

pub(super) fn ask(s: &mut State, id: &str, tx: &mut Tx) -> bool {
    let Some(scope) = prepare(s, id) else {
        return false;
    };
    if let Some(p) = &s.island_dock.companions.panel
        && p.id == id
        && matches!(p.page, Page::Ask(_))
        && p.current(s)
    {
        p.window.0.focus();
    } else {
        open(s, id, Page::Ask(scope), tx);
    }
    s.island_dock
        .companions
        .panel
        .as_ref()
        .is_some_and(|p| p.id == id && p.current(s))
}

pub(super) fn receive(s: &mut State, id: &str, tx: &mut Tx, input: Input) {
    if let Some(face) = s.island_dock.companions.faces.get_mut(id) {
        face.dropping = false;
    }
    if !ask(s, id, tx) {
        return;
    }
    if let Some(p) = &mut s.island_dock.companions.panel {
        p.error = None;
        p.pending.push(input);
    }
    poll(s, tx);
}

fn take_rollback(s: &mut State, key: &str) -> Option<RollbackDraft> {
    let rb = s.island_dock.companions.rollbacks.remove(key)?;
    (s.backend_session.or(s.fixture.then_some(0)) == Some(rb.scope.session)).then_some(rb)
}

/// Pair a mini-composer turn with its own server receipt. A second tab or
/// teammate may receive a reply in the same Bot at the same time.
pub(crate) fn accepted(s: &mut State, key: &str, task: Option<String>) -> bool {
    let Some(rb) = take_rollback(s, key) else {
        return false;
    };
    if let Some(p) = &mut s.island_dock.companions.panel
        && p.request_key.as_deref() == Some(key)
    {
        p.reply_task = task;
        p.reply_cursor = rb.sent_cursor;
        p.request_key = None;
    }
    true
}

pub(crate) fn failed(s: &mut State, key: &str, message: &str) {
    let Some(rb) = take_rollback(s, key) else {
        return;
    };
    let conv = crate::composition::Conversation::new(&rb.scope.bot, rb.scope.thread.as_deref());
    s.restore_turn_edit_media(&rb.scope.key, rb.attachments, rb.repositories);
    s.lend_references(&conv, rb.references);
    s.restore_sent_text(rb.scope.key, &rb.text);
    if let Some(p) = &mut s.island_dock.companions.panel
        && p.request_key.as_deref() == Some(key)
    {
        p.request_key = None;
        p.error = Some(genmubot_client_core::i18n::t_server(message));
    }
}

pub(super) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let Some(p) = &s.island_dock.companions.panel else {
        return false;
    };
    if !p.current(s) || matches!(&p.page, Page::Hint(h) if h.expired(tx)) {
        s.island_dock.companions.panel = None;
        return true;
    }
    let mut changed = false;
    let scheme = theme::color_scheme(s);
    if p.scheme != scheme {
        let p = s.island_dock.companions.panel.as_mut().unwrap();
        p.scheme = scheme;
        p.window.0.set_color_scheme(scheme);
        changed = true;
    }
    changed |= reply::poll(s);
    // Keep the quick-chat input synced if the same conversation was edited in the workbench.
    let active_scope = s.attachment_scope();
    let active_text = (s.composer.preedit().is_none()).then(|| s.composer.text.clone());
    if let Some(p) = s.island_dock.companions.panel.as_mut()
        && let Page::Ask(scope) = &p.page
        && p.edit.preedit().is_none()
    {
        if active_scope.as_ref() == Some(scope) {
            if let Some(text) = active_text
                && p.edit.text != text
            {
                p.edit = rune::TextEdit::new(text);
                changed = true;
            }
        } else if let Some(saved) = s.drafts.get(&scope.key)
            && p.edit.text != *saved
        {
            p.edit = rune::TextEdit::new(saved.clone());
            changed = true;
        }
    }
    let Some(scope) = s
        .island_dock
        .companions
        .panel
        .as_ref()
        .filter(|p| !p.pending.is_empty())
        .and_then(|p| match &p.page {
            Page::Ask(scope) => Some(scope.clone()),
            _ => None,
        })
    else {
        return changed;
    };
    s.ensure_drafts_loaded(scope.clone());
    let ready = s.attachments_ready_for(&scope.key);
    let pending = std::mem::take(&mut s.island_dock.companions.panel.as_mut().unwrap().pending);
    let mut waiting = Vec::new();
    for input in pending {
        match input {
            Input::Words(words) => {
                if protect(s, Some(&words)) {
                    return true;
                }
                if let Some(p) = &mut s.island_dock.companions.panel {
                    if !p.edit.text.is_empty() {
                        p.edit.insert("\n");
                    }
                    p.edit.insert(&words);
                }
                record_edit(s);
                if protect(s, None) {
                    return true;
                }
            }
            Input::Source(item @ chat_drop::Item::Card { .. }) => item.add_to(s, &scope),
            other if !ready => {
                waiting.push(other);
                continue;
            }
            Input::Files(paths) => s.queue_files_for(scope.clone(), paths),
            Input::Image(bytes) => {
                s.queue_bytes_for(scope.clone(), format!("{}.png", tr("截图")), bytes)
            }
            Input::Source(item) => item.add_to(s, &scope),
        }
        changed = true;
    }
    if let Some(p) = &mut s.island_dock.companions.panel {
        p.pending = waiting;
    }
    changed
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    theme::observe(s, cx);
    let Some(p) = s
        .island_dock
        .companions
        .panel
        .as_ref()
        .filter(|p| Some(p.window.0.key()) == cx.window_key() && p.current(s))
    else {
        return el();
    };
    let Some(b) = bot(s, &p.id) else { return el() };
    // This popup can redraw while the main window is closed.
    s.characters.begin_view();
    crate::art::sharpness(s, cx.env().scale);
    let k = &theme::with_system_unscaled(s, cx.system_dark());
    let wk = cx.window_key();
    let (width, height) = cx.window_size();
    let size = [width, height];
    // The native glass and tail remain anchored. Only the content moves.
    const SETTLE: rune::Beat =
        rune::Beat::new(0.22).easing(rune::Easing::cubic(0.2, 0.76, 0.22, 1.0));
    const UP: &[rune::Beat] = &[
        rune::Beat::new(0.0).translate(0.0, 5.0).opacity(0.65),
        SETTLE,
    ];
    const DOWN: &[rune::Beat] = &[
        rune::Beat::new(0.0).translate(0.0, -5.0).opacity(0.65),
        SETTLE,
    ];
    let wrap = |card| {
        let card = reveal_seq(s, true, card, if p.bubble.above { UP } else { DOWN });
        p.bubble
            .wrap(s, k, card)
            .children(context_menu::text_layer(s, k, size, 1.0, [0.0, 0.0], wk))
            .children(icon_key::name_layer(s, k, size, 1.0, [0.0, 0.0], wk))
    };
    let name = b.str_nonempty("name").unwrap_or("Bot");
    let body = match &p.page {
        Page::Ask(scope) => editor(s, p, b, scope, name, k),
        Page::Review { .. } => parts::dialog_scroll(
            k,
            scroll().child(fit_content(
                col().w_full().children(
                    decision(s, b["id"].as_str().unwrap_or_default())
                        .map(|a| timeline::waiting_card(s, a, None, k)),
                ),
                false,
            )),
        ),
        Page::Menu => parts::dialog_scroll(k, actions(s, b["id"].as_str().unwrap_or_default(), k)),
        Page::Hint(h) => return wrap(hint::body(b, h, k)),
        Page::Switch => parts::dialog_scroll(k, picker(s, b, k)),
    };
    let body = match p.page {
        Page::Menu => body.role("menu").label(name).focus_group(),
        Page::Switch => body.role("menu").label(tr("切换 Bot")).focus_group(),
        _ => body,
    };
    let panel =
        content(s, b, matches!(p.page, Page::Switch), body, k).on_mount(|_: &mut State, tx| {
            // Activate on the first visible frame. Opening an always-on-top menu
            // during the initiating press can otherwise return focus to the face.
            tx.after_presented(|s: &mut State, _, tx| {
                if let Some(p) = current(s, tx) {
                    p.window.0.focus();
                }
            });
        });
    sidebar::guard_decisions(s, cx, wrap(panel))
}

fn content(s: &State, b: &Value, switching: bool, body: El, k: &Kit) -> El {
    let name = b.str_nonempty("name").unwrap_or("Bot");
    let id = b["id"].as_str().unwrap_or_default().to_owned();
    let (start, title) = if switching {
        (
            icon_key_tx(
                "desktop-back",
                tr("返回"),
                &icons::ARROW_LEFT,
                28.0,
                k,
                Look::default(),
                back,
            ),
            tr("切换 Bot"),
        )
    } else {
        (
            crate::art::avatar(s, b, HEADER_AVATAR, k.dark),
            name.to_owned(),
        )
    };
    let head = row()
        .w_full()
        .min_h(32.0)
        .gap(6.0)
        .center_y()
        .child(start)
        .child(
            text(title)
                .min_w(0.0)
                .grow(1.0)
                .max_lines(1)
                .font(font(k, 14.0, 600.0))
                .color(k.c.text_base),
        )
        .children((!switching).then(|| {
            icon_key_tx(
                "desktop-open",
                tr("打开对话"),
                &icons::MAXIMIZE2,
                28.0,
                k,
                Look::default(),
                move |s, _| full(s, &id),
            )
        }))
        .child(icon_key_tx(
            "desktop-close",
            tr("关闭"),
            &icons::X,
            28.0,
            k,
            Look::default(),
            close,
        ));
    col()
        .key("desktop-panel")
        .role("dialog")
        .label(name)
        .w_full()
        .h_full()
        .px(10.0)
        .py(10.0)
        .gap(6.0)
        .child(head)
        .child(body)
}

fn scroll() -> El {
    col()
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .grow(1.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
}

fn can_switch(s: &State) -> bool {
    s.bots.iter().filter(|b| eligible(b)).nth(1).is_some()
}

fn actions(s: &State, id: &str, k: &Kit) -> El {
    let action = |key: &'static str,
                  title: &'static str,
                  icon: &'static rune::Icon,
                  run: fn(&mut State, &str, &mut Tx)| {
        list_row::pressable(k, false)
            .key(key)
            .label(tr(title))
            .min_h(32.0)
            .child(rune::icon(icon, 16.0).color(k.c.icon_base))
            .child(
                text(tr(title))
                    .max_lines(1)
                    .min_w(0.0)
                    .grow(1.0)
                    .font(font(k, 13.0, 500.0))
                    .color(k.c.text_base),
            )
            .on_press(move |s: &mut State, tx: &mut Tx| {
                if let Some(id) = current(s, tx).map(|p| p.id.clone()) {
                    run(s, &id, tx);
                }
            })
    };
    let active = !s.island_dock.companions.settings.quiet.contains(id);
    let toggle = action(
        "desktop-announce",
        "主动提醒",
        &icons::BELL,
        |s, id, _| {
            let quiet = &mut s.island_dock.companions.settings.quiet;
            if !quiet.remove(id) {
                quiet.insert(id.to_owned());
            }
        },
    )
    .role("switch")
    .checked(active)
    .child(theme::switch_track(active, false, k));
    scroll()
        .children(needs_review(s, id).then(|| {
            action(
                "desktop-review",
                "需要你",
                &panels::icons::SHIELD_CHECK,
                review,
            )
        }))
        .child(action(
            "desktop-chat",
            "发送消息",
            &panels::icons::PENCIL,
            |s, id, tx| {
                ask(s, id, tx);
            },
        ))
        .child(action(
            "desktop-capture",
            "圈选提问",
            &icons::SELECT_AREA,
            |s, id, tx| {
                capture::start(s, id, tx);
            },
        ))
        .child(action(
            "desktop-dictate",
            "语音输入",
            &icons::MIC,
            |s, id, tx| {
                if ask(s, id, tx)
                    && let Some(p) = &mut s.island_dock.companions.panel
                {
                    // Focus the new input before starting dictation.
                    p.voice_on_mount = true;
                }
            },
        ))
        .child(theme::hairline(k))
        .children(can_switch(s).then(|| {
            action(
                "desktop-switch",
                "切换 Bot",
                &panels::icons::ARROWS_LEFT_RIGHT,
                |s, id, tx| open(s, id, Page::Switch, tx),
            )
            .child(crate::view::disclosure_chevron(k, false))
        }))
        .child(toggle)
        .children([
            action("desktop-settings", "设置", &icons::GEAR, |s, _, tx| {
                close(s, tx);
                popout::request_settings(s);
            }),
            action(
                "desktop-hide",
                "隐藏",
                &crate::view::panels::icons::EYE_OFF,
                |s, id, tx| {
                    close(s, tx);
                    hide(s, id);
                },
            ),
        ])
}

fn picker(s: &State, b: &Value, k: &Kit) -> El {
    scroll().children(s.bots.iter().filter(|b| eligible(b)).map(|item| {
        let name = item.str_nonempty("name").unwrap_or("Bot");
        let id = item["id"].as_str().unwrap_or_default().to_owned();
        let yes = b["id"] == item["id"];
        list_row::pressable(k, yes)
            .key(format!("desktop-switch-{id}"))
            .role("menuitemradio")
            .checked(yes)
            .label(name)
            .min_h(36.0)
            .child(crate::art::avatar(s, item, HEADER_AVATAR, k.dark))
            .child(
                text(name)
                    .min_w(0.0)
                    .grow(1.0)
                    .max_lines(1)
                    .color(k.c.text_base)
                    .font(font(k, 13.0, 500.0)),
            )
            .children(yes.then(|| rune::icon(&icons::CHECK, 16.0).color(k.c.text_accent)))
            .on_press(move |s: &mut State, tx: &mut Tx| {
                let Some(prev) = current(s, tx).map(|p| p.id.clone()) else {
                    return;
                };
                close(s, tx);
                if id == prev || bot(s, &id).is_none() {
                    return;
                }
                let mut ids = chosen(s);
                if ids.contains(&id) {
                    ask(s, &id, tx);
                    return;
                }
                ids.retain(|a| *a != prev);
                ids.push(id.clone());
                let places = &mut s.island_dock.companions.settings.places;
                if let Some(at) = places.remove(&prev) {
                    places.insert(id.clone(), at);
                }
                choose(s, ids);
            })
    }))
}

fn voice(s: &mut State, tx: &mut Tx) {
    if s.fixture || !current(s, tx).is_some_and(|p| matches!(p.page, Page::Ask(_))) {
        return;
    }
    tx.focus("desktop-input", false);
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    crate::desktop::speech::listen();
}

fn can_send(s: &State, scope: &AttachmentScope, p: &Open) -> bool {
    let active_same = s.attachment_scope().as_ref() == Some(scope);
    s.ready
        && !s.busy
        && !s.onboarding.active()
        && !s.local_execution_unavailable()
        && p.request_key.is_none()
        && p.pending.is_empty()
        && p.edit.preedit().is_none()
        && s.attachments_ready_for(&scope.key)
        && !s.attachment_busy_for(&scope.key)
        && !s.actions.iter().any(|a| matches!(a, Action::Send { .. }))
        && !(active_same && (s.chat_loading || s.long_send_active() || s.pending_send.is_some()))
        && !s.send_waits_for_computer(&scope.bot)
        && !s.node_model_unavailable(&scope.bot)
        && s.send_model_status(&scope.bot, scope.thread.as_deref().unwrap_or_default())
            .is_none()
        && (!p.edit.text.trim().is_empty()
            || !s.attachments_for(&scope.key).is_empty()
            || !s.repositories_for(&scope.key).is_empty())
}

fn send(s: &mut State, tx: &mut Tx) {
    let Some(scope) = current(s, tx).and_then(|p| match &p.page {
        Page::Ask(scope) if can_send(s, scope, p) => Some(scope.clone()),
        _ => None,
    }) else {
        return;
    };
    if protect(s, None) {
        return;
    }
    let draft_text = s
        .island_dock
        .companions
        .panel
        .as_ref()
        .map(|p| p.edit.text.clone())
        .unwrap_or_default();
    let attachment_ids = s
        .attachments_for(&scope.key)
        .iter()
        .filter_map(|file| file["id"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    let links: Vec<String> = s
        .repositories_for(&scope.key)
        .iter()
        .map(|repo| format!("https://github.com/{repo}"))
        .collect();
    let wire_text = match (draft_text.trim().is_empty(), links.is_empty()) {
        (_, true) => draft_text.clone(),
        (true, false) => links.join("\n"),
        (false, false) => format!("{draft_text}\n\n{}", links.join("\n")),
    };
    if crate::composition::too_long(&wire_text) {
        full(s, &scope.bot);
        s.queue_send();
        return;
    }
    let comp_scope =
        crate::composition::Scope::new(scope.session, scope.bot.clone(), scope.thread.as_deref());
    let saved_refs = s.references_for(&scope.bot, scope.thread.as_deref());
    let mut snapshot = match s
        .composition
        .capture(comp_scope.clone(), &wire_text, &attachment_ids)
    {
        Ok(snapshot) => snapshot,
        Err(error) => {
            if let Some(p) = &mut s.island_dock.companions.panel {
                p.error = Some(error);
            }
            return;
        }
    };
    if s.plan_mode
        .get(&comp_scope.conversation.key())
        .copied()
        .unwrap_or(false)
    {
        snapshot.mode = Some("plan".into());
    }
    s.composition.sent(&snapshot);
    let saved_attachments = s.draft_attachments.remove(&scope.key).unwrap_or_default();
    let saved_repos = s.draft_repositories.remove(&scope.key).unwrap_or_default();
    s.drafts.remove(&scope.key);
    if s.attachment_scope().as_ref() == Some(&scope) {
        s.composer = rune::TextEdit::new("");
    }
    let req_key = format!(
        "{REQUEST_PREFIX}{}",
        genmubot_client_core::Api::request_id()
    );
    let sent_cursor = bot(s, &scope.bot)
        .and_then(|b| b["unread_cursor"].as_u64())
        .unwrap_or(0);
    if let Some(p) = &mut s.island_dock.companions.panel {
        p.edit = rune::TextEdit::new("");
        p.error = None;
        p.request_key = Some(req_key.clone());
        p.reply_task = None;
        p.answer = None;
        p.retry_reply = None;
    }
    s.island_dock.companions.rollbacks.insert(
        req_key.clone(),
        RollbackDraft {
            sent_cursor,
            scope: scope.clone(),
            text: draft_text,
            attachments: saved_attachments,
            repositories: saved_repos,
            references: saved_refs,
        },
    );
    s.actions.push(Action::Send {
        origin: SendOrigin::Widget,
        session: scope.session,
        bot: scope.bot,
        thread: scope.thread,
        key: req_key,
        sent: wire_text,
        attachment_ids,
        snapshot,
    });
}

fn active_task<'a>(s: &'a State, p: &Open) -> Option<&'a str> {
    let Page::Ask(scope) = &p.page else {
        return None;
    };
    let mut running = s
        .thinking
        .iter()
        .filter(|(id, owner, _)| owner == &scope.bot && !id.is_empty());
    if let Some(task) = p.reply_task.as_deref()
        && let Some((id, _, _)) = running.clone().find(|(id, _, _)| id == task)
    {
        return Some(id);
    }
    // The Bot-wide working flag cannot tell us which task or tab to stop.
    if s.attachment_scope().as_ref() != Some(scope) {
        return None;
    }
    let (id, _, _) = running.next()?;
    running.next().is_none().then_some(id.as_str())
}

fn progress(s: &State, p: &Open, b: &Value, k: &Kit) -> Option<El> {
    let id = b["id"].as_str().unwrap_or_default();
    let task = active_task(s, p);
    let working_now =
        p.request_key.is_some() || task.is_some() || face::status(s, b) == face::Status::Working;
    if !working_now {
        return None;
    }
    let tool = s
        .thinking
        .iter()
        .find(|(tid, owner, _)| owner == id && task == Some(tid.as_str()))
        .and_then(|(_, _, step)| step.split(':').next())
        .filter(|kind| !kind.is_empty());
    let badge = match tool {
        Some(tool) => rune::icon(working::tool_icon(tool), 14.0).color(k.c.text_accent),
        None => crate::view::parts::thinking_dots(k, false, s.motion.reduced_motion()),
    };
    Some(
        row()
            .key("desktop-working")
            .w_full()
            .min_h(24.0)
            .gap(6.0)
            .center_y()
            .child(badge)
            .child(
                text(tr("正在处理"))
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_muted)
                    .max_lines(1)
                    .min_w(0.0)
                    .grow(1.0),
            ),
    )
}

fn answer(p: &Open, k: &Kit) -> Option<El> {
    let raw = p.answer.as_deref()?;
    let content = genmubot_widget::reply::readable(raw);
    if content.trim().is_empty() {
        return None;
    }
    Some(
        col()
            .key("desktop-answer")
            .w_full()
            .gap(6.0)
            .py(2.0)
            .child(
                text(content.into_owned())
                    .font(font(k, 14.0, 400.0).lh(line(k, 20.0)))
                    .color(k.c.text_base)
                    .wrap_anywhere()
                    .key("desktop-answer-text")
                    .selectable(true),
            )
            .child(theme::hairline(k)),
    )
}

// Lay out the actual content at its natural height inside a bounded scroll
// area. Font scale, multiline drafts and translated approvals all fit.
fn fit_content(body: El, composer: bool) -> El {
    body.on_layout_tx(move |s: &mut State, [.., height], tx| {
        if current(s, tx).is_none() {
            return;
        }
        let p = s.island_dock.companions.panel.as_mut().unwrap();
        if composer {
            p.composer_height = height + INPUT_GAP;
        } else {
            p.content_height = height;
        }
        let Some(frame) = p.window.0.placement() else {
            return;
        };
        let (w, h) = frame.logical_content_size();
        let height = (p.content_height + p.composer_height + CHROME + TAIL)
            .ceil()
            .clamp(MIN_HEIGHT + TAIL, p.bubble.max_height);
        if (height - h).abs() > 1.0 {
            if p.bubble.above {
                tx.set_resize_anchor(rune::ResizeAnchor::BottomLeft);
            }
            tx.resize_window_instant((w, height));
        }
        tx.live_only();
    })
}

// Keep standalone credentials in the existing masked vault form in the main
// window; inline secrets mixed with prose stay blocked locally inside the bubble.
fn protect(s: &mut State, paste: Option<&str>) -> bool {
    let Some((id, scope, current_text, preedit)) = s
        .island_dock
        .companions
        .panel
        .as_ref()
        .and_then(|p| match &p.page {
            Page::Ask(scope) => Some((
                p.id.clone(),
                scope.clone(),
                p.edit.text.clone(),
                p.edit.preedit().is_some(),
            )),
            _ => None,
        })
    else {
        return false;
    };
    let candidate = match paste {
        Some(value) => value,
        None if preedit => return false,
        None => current_text.as_str(),
    };
    if crate::composition::vault_command(candidate).is_some()
        || crate::composition::chat_secrets::standalone(candidate).is_some()
    {
        if paste.is_none() {
            s.drafts.remove(&scope.key);
            if s.attachment_scope().as_ref() == Some(&scope) {
                s.composer = rune::TextEdit::new("");
            }
        }
        if s.selected.as_deref() != Some(id.as_str()) {
            s.select_bot_in(id, scope.thread);
        }
        let _ = crate::composition::capture_vault_entry(s, candidate);
        s.island_dock.companions.panel = None;
        if !s.fixture {
            crate::desktop::return_to_window();
        }
        return true;
    }
    if crate::composition::protected_chat_text(candidate) {
        if let Some(p) = &mut s.island_dock.companions.panel {
            if paste.is_none() {
                p.edit = rune::TextEdit::new("");
            }
            p.error = Some(crate::composition::protected_chat_notice());
        }
        if paste.is_none() {
            s.drafts.remove(&scope.key);
            if s.attachment_scope().as_ref() == Some(&scope) {
                s.composer = rune::TextEdit::new("");
            }
        }
        return true;
    }
    false
}

fn editor(s: &State, p: &Open, b: &Value, scope: &AttachmentScope, name: &str, k: &Kit) -> El {
    let label = t("给 {0} 发消息", &[name]);
    let busy = p.request_key.is_some()
        || (s.attachment_scope().as_ref() == Some(scope) && s.long_send_active());
    // Same compact placeholder as the workbench. Leave the accessible label
    // intact. Deduct the panel and field insets, the three keys and their gaps.
    let input_font = font(k, 14.0, 400.0).lh(line(k, 20.0));
    let room = CHAT_WIDTH - 20. - 12. - 3. * 28. - 8.;
    let placeholder = if label.len() > 512
        || label.contains(['\r', '\n'])
        || rune::text::measure(&label, &[], input_font, None).0 > room - 2.
    {
        tr("发送消息")
    } else {
        label.clone()
    };
    let paste_scope = scope.clone();
    let input = conversation::chat_text_input(k, &p.edit, input_font, "desktop-input", label)
        .placeholder(placeholder, k.c.text_muted)
        .disabled(busy)
        .on_mount(|s: &mut State, tx| {
            tx.focus("desktop-input", false);
            if let Some(p) = &mut s.island_dock.companions.panel
                && p.voice_on_mount
            {
                p.voice_on_mount = false;
                voice(s, tx);
            }
        })
        .on_edit(|s: &mut State| &mut s.island_dock.companions.panel.as_mut().unwrap().edit)
        .on_input_change(|s: &mut State, _| {
            record_edit(s);
            protect(s, None);
        })
        .on_input_paste(move |s: &mut State, content, _| {
            protect(s, Some(content.text()))
                || composer_attachments::paste_for(s, &paste_scope, content)
        })
        .on_input_key(|s: &mut State, e, tx| {
            let preedit = s
                .island_dock
                .companions
                .panel
                .as_ref()
                .is_some_and(|p| p.edit.preedit().is_some());
            if preedit || e.key != rune::Key::Enter {
                return false;
            }
            if conversation::submits_on_enter(s, e) {
                send(s, tx);
            } else {
                if let Some(p) = &mut s.island_dock.companions.panel {
                    p.edit.insert("\n");
                }
                record_edit(s);
            }
            true
        });
    let conv = crate::composition::Conversation::new(&scope.bot, scope.thread.as_deref());
    let refs = s.references_for(&scope.bot, scope.thread.as_deref());
    let mut top = col()
        .w_full()
        .gap(4.0)
        .children(answer(p, k))
        .children(reply::failure(s, p, k))
        .children(progress(s, p, b, k))
        .children(
            refs.reply
                .as_ref()
                .filter(|r| r.card.is_none())
                .map(|q| timeline::message_quote_in(s, q, name, true, Some(conv.clone()), k)),
        )
        .child(conversation::mentions::chips_for(s, conv, k))
        .child(composer_attachments::chips_for(
            s,
            scope,
            &p.edit.text,
            false,
            k,
            refs.reply.as_ref().filter(|r| r.card.is_some()),
        ));
    if let Some(error) = p.error.as_deref() {
        top = top.child(
            text(error)
                .font(font(k, 12.0, 400.0))
                .color(k.c.danger.fg)
                .wrap_anywhere(),
        );
    }
    let stop_task = active_task(s, p).map(str::to_owned);
    let ok = can_send(s, scope, p);
    let mut controls = row()
        .center_y()
        .gap(2.0)
        .self_end()
        .child(icon_key_tx(
            "desktop-select",
            tr("圈选提问"),
            &icons::SELECT_AREA,
            28.0,
            k,
            Look::inline(),
            |s, tx| {
                if let Some(id) = current(s, tx).map(|p| p.id.clone()) {
                    capture::start(s, &id, tx);
                }
            },
        ))
        .child(icon_key_tx(
            "desktop-mic",
            tr("语音输入"),
            &icons::MIC,
            28.0,
            k,
            Look::inline(),
            voice,
        ));
    if let Some(task) = stop_task.filter(|_| !ok) {
        controls = controls.child(
            conversation::send_key(k, "desktop-stop", "停止", 28., true, s.ready, false).on_press(
                move |s: &mut State, tx: &mut Tx| {
                    if s.ready
                        && current(s, tx).and_then(|p| active_task(s, p)) == Some(task.as_str())
                    {
                        s.dispatch(Action::Stop(task.clone()));
                    }
                },
            ),
        );
    } else {
        controls = controls.child(
            conversation::send_key(k, "desktop-send", "发送", 28., false, ok, false).on_press(send),
        );
    }
    let field = theme::well_state(
        k,
        row()
            .key("desktop-composer")
            .w_full()
            .center_y()
            .gap(4.0)
            .child(rune::auto_grow(input, 1, 5).w(0.0).min_w(0.0).grow(1.0))
            .child(controls),
        theme::Field::new(p.edit.focused).disabled(busy),
    )
    .pl(8.0)
    .pr(4.0)
    .py(4.0);
    let form = col()
        .w_full()
        .min_h(0.0)
        .grow(1.0)
        .gap(INPUT_GAP)
        .child(parts::dialog_scroll(
            k,
            scroll()
                .key("desktop-replies")
                .min_h(4.0)
                .child(fit_content(top, false)),
        ))
        .child(fit_content(field, true));
    face::drops(form, &scope.bot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_tails_point_to_the_face_and_leave_room_to_grow() {
        for scale in [1.0, 1.25, 2.0] {
            let px = |n| px_i32(n, scale);
            let (x, y) = (px(-1380.0), px(-450.0));
            let (w, h) = (px(1360.0), px(740.0));
            for (dx, dy) in [
                (0.0, 0.0),
                (1280.0, 0.0),
                (0.0, 660.0),
                (1280.0, 660.0),
                (460.0, 260.0),
            ] {
                let p = WindowPlacement {
                    content_position: (x + px(dx), y + px(dy)),
                    content_size: (px(SIZE) as u32, px(SIZE) as u32),
                    scale,
                    work_area: Some(((x, y), (w as u32, h as u32))),
                    ..Default::default()
                };
                let (at, bubble) = anchor(p, (356.0, MIN_HEIGHT));
                let (left, top) = at.position;
                let (width, height) = at.content_size;
                assert_eq!(bubble.above, dy > 0.0);
                assert!(left >= x && left + width as i32 <= x + w);
                let tip_y = if bubble.above {
                    top + height as i32
                } else {
                    top
                };
                let (cx, cy) = (
                    p.content_position.0 + px(SIZE / 2.0),
                    p.content_position.1 + px(SIZE / 2.0),
                );
                assert!(((left + px(bubble.tip) - cx).abs() - px(28.0)).abs() <= 1);
                assert_eq!(tip_y, cy + if bubble.above { -px(20.0) } else { px(20.0) });
                let grown = px(bubble.max_height);
                if bubble.above {
                    assert!(tip_y - grown >= y);
                } else {
                    assert!(tip_y + grown <= y + h);
                }
            }
        }
    }
}
