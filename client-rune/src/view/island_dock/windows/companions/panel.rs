//! The small window uses the same conversation draft and approval controls as
//! the workbench. Never infer a destination from whichever chat is active now.
use super::*;
use crate::model::AttachmentScope;
use crate::view::{
    composer_attachments,
    icon_key::{Look, icon_key_tx},
    icons, list_row, timeline,
};
use std::path::PathBuf;

pub(super) struct Open {
    pub(super) window: Window,
    id: String,
    page: Page,
    pub(super) pending: Vec<Input>,
    pub(super) error: Option<String>,
    voice_on_mount: bool,
    awaiting_receipt: bool,
    reply_task: Option<String>,
}

enum Page {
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
    fn current(&self, s: &State) -> bool {
        s.island_dock.companions.faces.contains_key(&self.id)
            && !self.window.0.is_closed()
            && bot(s, &self.id).is_some()
            && match &self.page {
                Page::Ask(scope) => {
                    s.attachment_scope().as_ref() == Some(scope)
                        && !s.editing_current_turn()
                        && conversation::accepts_attachments(s)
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
    let keep_thread = s
        .island_dock
        .companions
        .panel
        .as_ref()
        .is_some_and(|p| p.id == id && matches!(p.page, Page::Ask(_)) && p.current(s));
    s.island_dock.companions.panel = None;
    if keep_thread {
        sidebar::reveal_chat(s);
    } else {
        sidebar::open_row(s, id);
    }
    crate::desktop::return_to_window();
}

fn anchor(p: WindowPlacement, size: (f32, f32)) -> WindowPlacement {
    // Use whichever side has room. Clamping along the other axis keeps every
    // control accessible beside the menu bar, dock and taskbar.
    let ((x, y), (w, h)) = p.work_area.or(p.display).unwrap_or_default();
    let (l, t) = p.content_position;
    let (cw, ch) = p.content_size;
    let pw = px_i32(size.0, p.scale);
    let side = if l - x >= pw + 8 {
        Side::Right
    } else if x + w as i32 - l - cw as i32 >= pw + 8 {
        Side::Left
    } else if t - y >= y + h as i32 - t - ch as i32 {
        Side::Bottom
    } else {
        Side::Top
    };
    edge_peek::place(p, side, size)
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
    let size = match page {
        Page::Ask(_) => (356., 134.),
        Page::Review { .. } => (382., 236.),
        Page::Menu => (222., if can_switch(s) { 228. } else { 195. }),
        Page::Switch => (
            246.,
            64. + 38. * (s.bots.iter().filter(|b| eligible(b)).count().clamp(1, 6) as f32),
        ),
    };
    let at = anchor(p, size);
    let size = at.logical_content_size();
    let spec = rune::SharedWindowSpec::new(key(), tr("桌面 Bot"), size, view)
        .window_placement(at)
        .options(
            options(size)
                .min_size((size.0, 122.))
                .max_size((size.0, 364.))
                .macos(|m| {
                    m.shadow(true)
                        .corner_radius(theme::glass_radius(s))
                        .corner_curve_circular()
                }),
        )
        .on_focus(|s: &mut State, focus, tx| {
            if !focus && current(s, tx).is_some_and(|p| !matches!(p.page, Page::Ask(_))) {
                close(s, tx);
            }
        })
        .on_key(|s: &mut State, e, tx| {
            if e.key == rune::Key::Escape && s.composer.preedit().is_none() {
                close(s, tx);
                true
            } else {
                false
            }
        })
        .on_close(close);
    s.island_dock.companions.panel = Some(Open {
        window: Window(tx.open_shared_window(spec)),
        id: id.to_owned(),
        page,
        pending: vec![],
        error: None,
        voice_on_mount: false,
        awaiting_receipt: false,
        reply_task: None,
    });
}

pub(super) fn menu(s: &mut State, id: &str, tx: &mut Tx) {
    open(s, id, Page::Menu, tx);
}

pub(super) fn press(s: &mut State, id: &str, tx: &mut Tx) {
    let pending = decision(s, id);
    if s.island_dock
        .companions
        .panel
        .as_ref()
        .is_some_and(|p| p.id == id && (pending.is_none() || matches!(p.page, Page::Review { .. })))
    {
        s.island_dock.companions.panel = None;
    } else if let Some(a) = pending {
        let page = Page::Review {
            id: a["id"].as_str().unwrap().into(),
            hash: a["payload_hash"].as_str().unwrap().into(),
        };
        open(s, id, page, tx);
    } else if bot(s, id).is_some_and(|b| {
        matches!(
            sidebar::bot_status(b),
            Some(crate::model::BotStatus::Failed | crate::model::BotStatus::Waiting)
        )
    }) {
        full(s, id);
    } else {
        ask(s, id, tx);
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
    if s.selected.as_deref() != Some(id) {
        s.select_bot(id.to_owned());
    }
    if !conversation::accepts_attachments(s) || s.editing_current_turn() {
        full(s, id);
        return None;
    }
    s.attachment_scope().filter(|sc| sc.bot == id)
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

/// Pair a mini-composer turn with its own server receipt. A second tab or
/// teammate may receive a reply in the same Bot at the same time.
pub(crate) fn accepted(s: &mut State, key: &str, task: String) {
    if let Some(p) = &mut s.island_dock.companions.panel
        && p.awaiting_receipt
        && matches!(&p.page,Page::Ask(scope) if scope.key == key)
    {
        p.reply_task = Some(task);
        p.awaiting_receipt = false;
    }
}

pub(super) fn poll(s: &mut State, _tx: &mut Tx) -> bool {
    let Some(p) = &s.island_dock.companions.panel else {
        return false;
    };
    if !p.current(s) {
        s.island_dock.companions.panel = None;
        return true;
    }
    if p.awaiting_receipt && s.pending_send.is_none() && !s.long_send_active() {
        let p = s.island_dock.companions.panel.as_mut().unwrap();
        p.awaiting_receipt = false;
        p.error = Some(tr("发送失败"));
        return true;
    }
    if p.pending.is_empty() {
        return false;
    }
    let ready = s.attachments_ready();
    let Some(p) = &mut s.island_dock.companions.panel else {
        return false;
    };
    let mut waiting = Vec::new();
    let mut changed = false;
    for input in std::mem::take(&mut p.pending) {
        match input {
            Input::Words(words) => {
                if protect(s, Some(&words)) {
                    return true;
                }
                if !s.composer.text.is_empty() {
                    s.composer.insert("\n");
                }
                s.composer.insert(&words);
                s.composer_edited();
                if protect(s, None) {
                    return true;
                }
            }
            Input::Source(item @ chat_drop::Item::Card { .. }) => item.add(s),
            other if !ready => {
                waiting.push(other);
                continue;
            }
            Input::Files(paths) => s.queue_files(paths),
            Input::Image(bytes) => s.queue_bytes(format!("{}.png", tr("截图")), bytes),
            Input::Source(item) => item.add(s),
        }
        changed = true;
    }
    if let Some(p) = &mut s.island_dock.companions.panel {
        p.pending = waiting;
    }
    changed
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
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
    let k = &theme::with_system_unscaled(s, cx.system_dark());
    let card = content(s, b, &p.page, k);
    sidebar::guard_decisions(s, cx, card)
}

fn content(s: &State, b: &Value, page: &Page, k: &Kit) -> El {
    let name = b.str_nonempty("name").unwrap_or("Bot");
    let id = b["id"].as_str().unwrap_or_default().to_owned();
    let head = row()
        .w_full()
        .min_h(32.)
        .gap(6.)
        .center_y()
        .child(crate::art::avatar(s, b, 27., k.dark))
        .child(
            text(name)
                .min_w(0.)
                .grow(1.)
                .max_lines(1)
                .font(font(k, 14., 600.))
                .color(k.c.text_base),
        )
        .child(icon_key_tx(
            "desktop-open",
            tr("打开对话"),
            &icons::MAXIMIZE2,
            28.,
            k,
            Look::inline(),
            move |s, _| full(s, &id),
        ))
        .child(icon_key_tx(
            "desktop-close",
            tr("关闭"),
            &icons::X,
            28.,
            k,
            Look::inline(),
            close,
        ));
    let body = match page {
        Page::Ask(scope) => editor(s, scope, name, k),
        Page::Review { .. } => scroll().child(fit_content(
            col().w_full().children(
                decision(s, b["id"].as_str().unwrap_or_default())
                    .map(|a| timeline::waiting_card(s, a, None, k)),
            ),
            58.,
        )),
        Page::Menu => actions(s, k),
        Page::Switch => picker(s, b, k),
    };
    let card = col()
        .key("desktop-panel")
        .role("dialog")
        .label(name)
        .w_full()
        .h_full()
        .px(10.)
        .py(10.)
        .gap(6.)
        .child(head)
        .child(body);
    theme::compact_surface(card, s, k, theme::glass_radius(s))
}

fn scroll() -> El {
    col()
        .w_full()
        .min_w(0.)
        .min_h(0.)
        .grow(1.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
}

fn can_switch(s: &State) -> bool {
    s.bots.iter().filter(|b| eligible(b)).nth(1).is_some()
}

fn actions(s: &State, k: &Kit) -> El {
    let action = |key: &'static str,
                  title: &'static str,
                  icon: &'static rune::Icon,
                  run: fn(&mut State, &str, &mut Tx)| {
        list_row::pressable(k, false)
            .key(key)
            .label(tr(title))
            .min_h(33.)
            .child(rune::icon(icon, 16.).color(k.c.icon_base))
            .child(
                text(tr(title))
                    .max_lines(1)
                    .min_w(0.)
                    .grow(1.)
                    .font(font(k, 13., 500.))
                    .color(k.c.text_base),
            )
            .on_press(move |s: &mut State, tx: &mut Tx| {
                if let Some(id) = current(s, tx).map(|p| p.id.clone()) {
                    run(s, &id, tx);
                }
            })
    };
    scroll()
        .children(can_switch(s).then(|| {
            action(
                "desktop-switch",
                "切换 Bot",
                &crate::view::panels::icons::ARROWS_LEFT_RIGHT,
                |s, id, tx| open(s, id, Page::Switch, tx),
            )
        }))
        .children([
            action(
                "desktop-region",
                "圈选提问",
                &icons::SELECT_AREA,
                capture::start,
            ),
            action(
                "desktop-dictate",
                "语音输入",
                &icons::MIC,
                |s, id, tx| {
                    if ask(s, id, tx) {
                        // The new input must be the key view before system dictation starts.
                        if let Some(p) = &mut s.island_dock.companions.panel {
                            p.voice_on_mount = true;
                        }
                    }
                },
            ),
            action("desktop-settings", "设置", &icons::GEAR, |s, _, tx| {
                close(s, tx);
                crate::desktop::return_to_window();
                panels::open(s, "settings", Some("/settings"));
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
            .label(name)
            .min_h(38.)
            .child(crate::art::avatar(s, item, 25., k.dark))
            .child(
                text(name)
                    .min_w(0.)
                    .grow(1.)
                    .max_lines(1)
                    .color(k.c.text_base)
                    .font(font(k, 13., 500.)),
            )
            .children(yes.then(|| rune::icon(&icons::CHECK, 15.).color(k.c.text_accent)))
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

fn send(s: &mut State, tx: &mut Tx) {
    if let Some(p) = current(s, tx)
        && matches!(p.page, Page::Ask(_))
        && p.pending.is_empty()
        && conversation::composer_send_enabled(s)
        && s.composer.preedit().is_none()
    {
        s.queue_send();
        if s.pending_send.is_some()
            && let Some(p) = &mut s.island_dock.companions.panel
        {
            p.error = None;
            p.awaiting_receipt = true;
            p.reply_task = None;
        }
    }
}

fn answer(s: &State, k: &Kit) -> Option<El> {
    let p = s.island_dock.companions.panel.as_ref()?;
    let task = p.reply_task.as_deref()?;
    let reply = s.messages.iter().rev().find(|m| {
        m["role"] == "assistant" && m["task_id"] == task && m.str_nonempty("text").is_some()
    })?;
    let content = genmubot_widget::reply::readable(reply["text"].as_str()?);
    Some(
        col()
            .key("desktop-answer")
            .w_full()
            .gap(7.)
            .py(3.)
            .child(
                text(content.into_owned())
                    .font(font(k, 14., 400.).lh(line(k, 20.)))
                    .color(k.c.text_base)
                    .wrap_anywhere()
                    .max_lines(5)
                    .selectable(true),
            )
            .child(theme::hairline(k)),
    )
}

// Lay out the actual content at its natural height inside a bounded scroll
// area. Font scale, multiline drafts and translated approvals all fit.
fn fit_content(body: El, chrome: f32) -> El {
    body.on_layout_tx(move |s: &mut State, [.., height], tx| {
        let Some(p) = current(s, tx) else { return };
        let Some(frame) = p.window.0.placement() else {
            return;
        };
        let (w, h) = frame.logical_content_size();
        let height = (height + chrome).ceil().clamp(134., 364.);
        if (height - h).abs() > 1.0 {
            tx.resize_window_instant((w, height));
        }
        tx.live_only();
    })
}

// Keep credentials in the existing masked form; it belongs to the main
// window and must never be obscured by the floating composer.
fn protect(s: &mut State, paste: Option<&str>) -> bool {
    let captured = match paste {
        Some(value) => crate::composition::capture_vault_entry(s, value),
        None => crate::composition::capture_vault_draft(s),
    };
    if captured {
        s.island_dock.companions.panel = None;
        if !s.fixture {
            crate::desktop::return_to_window();
        }
    }
    captured
}

fn editor(s: &State, scope: &AttachmentScope, name: &str, k: &Kit) -> El {
    let label = t("给 {0} 发消息", &[name]);
    let input = conversation::chat_text_input(
        k,
        &s.composer,
        font(k, 14., 400.).lh(line(k, 20.)),
        "desktop-input",
        label.clone(),
    )
    .placeholder(label, k.c.text_muted)
    .disabled(s.long_send_active())
    .on_mount(|s: &mut State, tx| {
        tx.focus("desktop-input", false);
        if let Some(p) = &mut s.island_dock.companions.panel
            && p.voice_on_mount
        {
            p.voice_on_mount = false;
            voice(s, tx);
        }
    })
    .on_edit(|s: &mut State| &mut s.composer)
    .on_input_change(|s: &mut State, _| {
        s.composer_edited();
        protect(s, None);
    })
    .on_input_paste(|s: &mut State, content, _| {
        protect(s, Some(content.text())) || composer_attachments::paste(s, content)
    })
    .on_input_key(|s: &mut State, e, tx| {
        if s.composer.preedit().is_some() || e.key != rune::Key::Enter {
            return false;
        }
        if conversation::submits_on_enter(s, e) {
            send(s, tx)
        } else {
            s.composer.insert("\n");
            s.composer_edited();
        }
        true
    });
    let refs = s.selected_references();
    let mut top = col()
        .w_full()
        .gap(4.)
        .children(answer(s, k))
        .children(
            refs.reply
                .as_ref()
                .filter(|r| r.card.is_none())
                .map(|q| timeline::message_quote(s, q, name, true, k)),
        )
        .child(conversation::mentions::chips(s, k))
        .child(composer_attachments::chips(
            s,
            k,
            refs.reply.as_ref().filter(|r| r.card.is_some()),
        ));
    let panel = s.island_dock.companions.panel.as_ref();
    if let Some(error) = panel.and_then(|p| p.error.as_deref()) {
        top = top.child(
            text(error)
                .font(font(k, 12., 400.))
                .color(k.c.danger.fg)
                .wrap_anywhere(),
        );
    }
    let ok = conversation::composer_send_enabled(s) && panel.is_none_or(|p| p.pending.is_empty());
    let controls = row()
        .w_full()
        .center_y()
        .gap(5.)
        .child(icon_key_tx(
            "desktop-select",
            tr("圈选提问"),
            &icons::SELECT_AREA,
            28.,
            k,
            Look::inline(),
            |s, tx| {
                if let Some(id) = current(s, tx).map(|p| p.id.clone()) {
                    capture::start(s, &id, tx);
                }
            },
        ))
        .child(el().grow(1.))
        .child(icon_key_tx(
            "desktop-mic",
            tr("语音输入"),
            &icons::MIC,
            28.,
            k,
            Look::inline(),
            voice,
        ))
        .child(icon_key_tx(
            "desktop-send",
            tr("发送"),
            &icons::ARROW_UP_SEND,
            28.,
            k,
            Look::accent().disabled(!ok),
            send,
        ));
    let form = theme::card(k)
        .min_h(0.)
        .grow(1.)
        .px(10.)
        .py(7.)
        .gap(4.)
        .child(scroll().child(fit_content(top.child(rune::auto_grow(input, 1, 5)), 104.)))
        .child(controls);
    face::drops(form, &scope.bot)
}
