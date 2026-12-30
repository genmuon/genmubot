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

mod hint;
pub(super) use hint::{announce, hover};

pub(super) struct Open {
    pub(super) window: Window,
    pub(super) id: String,
    page: Page,
    scheme: rune::ColorScheme,
    bubble: Bubble,
    pub(super) pending: Vec<Input>,
    pub(super) error: Option<String>,
    focus_seen: bool,
    voice_on_mount: bool,
    awaiting_receipt: bool,
    reply_task: Option<String>,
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
        !self.pending.is_empty() || matches!(self.page, Page::Hint(_))
    }

    pub(super) fn announces(&self, id: &str) -> bool {
        self.id == id && matches!(&self.page,Page::Hint(h) if h.reminder())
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

const TAIL: f32 = 13.;
const MIN_HEIGHT: f32 = 134.;
const MAX_HEIGHT: f32 = 364.;

struct Bubble {
    above: bool,
    tip: f32,
    left: bool,
    max_height: f32,
}

// Measure in the avatar's display coordinates. Reserve space for the tail
// first, then grow away from the face without crossing a menu bar or taskbar.
fn anchor(p: WindowPlacement, size: (f32, f32)) -> (WindowPlacement, Bubble) {
    let scale = p.scale.max(1.);
    let px = |n| px_i32(n, scale);
    let (cx, cy) = (
        p.content_position.0 + p.content_size.0 as i32 / 2,
        p.content_position.1 + p.content_size.1 as i32 / 2,
    );
    let bounds = p.work_area.or(p.display);
    let gap = px(20.);
    let (left, above, width, max_height) = if let Some(((x, y), (w, h))) = bounds {
        let up = cy - y - gap;
        let down = h as i32 - (cy - y) - gap;
        let above = up >= px(size.1.max(252.) + TAIL) || up >= down;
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
            cx + px(22.)
        } else {
            cx - px(22.) - width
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
        tip.clamp(6., (width - 46.).max(6.))
    } else {
        tip.clamp(46., (width - 6.).max(46.))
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
                if self.left { x } else { 38. - x },
                if self.above { y } else { TAIL - y },
            ]
        };
        let path = rune::Path::new()
            .move_to(point(12., 0.))
            .cubic_to(point(11., 5.), point(7., 10.), point(1., 11.))
            .cubic_to(point(0., 11.), point(0., TAIL), point(2., TAIL))
            .cubic_to(point(16., TAIL), point(24., 8.), point(32., 0.))
            .close();
        let tail = el()
            .w_full()
            .h(TAIL)
            .min_h(TAIL)
            .inert()
            .a11y_hidden()
            .child(
                rune::canvas(rune::Shape::new().fill_path(&path, color))
                    .size(38., TAIL)
                    .absolute(if self.left { self.tip } else { self.tip - 38. }, 0.),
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
        // Popover lets the window shadow follow the entire silhouette.
        let card = theme::compact_surface(body, s, k, radius, rune::SystemMaterial::Popover)
            .radius(radius)
            .w_full()
            .min_h(0.)
            .grow(1.);
        let bubble = col().w_full().h_full();
        if self.above {
            bubble.child(card).child(tail)
        } else {
            bubble.child(tail).child(card)
        }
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
            h.size(b)
        }
        Page::Ask(_) => (356., MIN_HEIGHT),
        Page::Review { .. } => (382., 236.),
        Page::Menu => {
            let extra = u8::from(can_switch(s)) + u8::from(needs_review(s, id));
            (238., 226. + 33. * f32::from(extra))
        }
        Page::Switch => (
            246.,
            58. + 38. * (s.bots.iter().filter(|b| eligible(b)).count().clamp(1, 6) as f32),
        ),
    };
    let (at, bubble) = anchor(p, size);
    let size = at.logical_content_size();
    let scheme = theme::color_scheme(s);
    let spec = rune::SharedWindowSpec::new(key(), tr("桌面 Bot"), size, view)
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
            if e.key == rune::Key::Escape && s.composer.preedit().is_none() {
                if current(s, tx).is_some_and(|p| matches!(p.page, Page::Switch)) {
                    back(s, tx);
                } else {
                    close(s, tx);
                }
                true
            } else {
                false
            }
        })
        .on_close(close)
        .open_inactive();
    s.island_dock.companions.panel = Some(Open {
        window: Window(tx.open_shared_window(spec)),
        id: id.to_owned(),
        page,
        scheme,
        bubble,
        pending: vec![],
        error: None,
        focus_seen: false,
        voice_on_mount: false,
        awaiting_receipt: false,
        reply_task: None,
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

fn review(s: &mut State, id: &str, tx: &mut Tx) {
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

pub(super) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let Some(p) = &s.island_dock.companions.panel else {
        return false;
    };
    if !p.current(s) || matches!(&p.page, Page::Hint(h) if h.expired(tx)) {
        s.island_dock.companions.panel = None;
        return true;
    }
    if p.awaiting_receipt && s.pending_send.is_none() && !s.long_send_active() {
        let p = s.island_dock.companions.panel.as_mut().unwrap();
        p.awaiting_receipt = false;
        p.error = Some(tr("发送失败"));
        return true;
    }
    let scheme = theme::color_scheme(s);
    if p.pending.is_empty() && p.scheme == scheme {
        return false;
    }
    let ready = s.attachments_ready();
    let Some(p) = &mut s.island_dock.companions.panel else {
        return false;
    };
    let mut changed = p.scheme != scheme;
    if changed {
        p.window.0.set_color_scheme(scheme);
        p.scheme = scheme;
    }
    let mut waiting = Vec::new();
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
    theme::observe(s, cx);
    let k = &theme::with_system_unscaled(s, cx.system_dark());
    // The native glass and tail remain anchored. Only the content moves.
    const SETTLE: rune::Beat =
        rune::Beat::new(0.22).easing(rune::Easing::cubic(0.2, 0.76, 0.22, 1.));
    const UP: &[rune::Beat] = &[rune::Beat::new(0.).translate(0., 5.).opacity(0.65), SETTLE];
    const DOWN: &[rune::Beat] = &[rune::Beat::new(0.).translate(0., -5.).opacity(0.65), SETTLE];
    let wrap = |card| {
        let card = reveal_seq(s, true, card, if p.bubble.above { UP } else { DOWN });
        p.bubble.wrap(s, k, card)
    };
    let name = b.str_nonempty("name").unwrap_or("Bot");
    let body = match &p.page {
        Page::Ask(scope) => editor(s, scope, name, k),
        Page::Review { .. } => scroll().child(fit_content(
            col().w_full().children(
                decision(s, b["id"].as_str().unwrap_or_default())
                    .map(|a| timeline::waiting_card(s, a, None, k)),
            ),
            58.,
        )),
        Page::Menu => actions(s, b["id"].as_str().unwrap_or_default(), k),
        Page::Hint(h) => return wrap(hint::body(b, h, k)),
        Page::Switch => picker(s, b, k),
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
                28.,
                k,
                Look::inline(),
                back,
            ),
            tr("切换 Bot"),
        )
    } else {
        (crate::art::avatar(s, b, 27., k.dark), name.to_owned())
    };
    let head = row()
        .w_full()
        .min_h(32.)
        .gap(6.)
        .center_y()
        .child(start)
        .child(
            text(title)
                .min_w(0.)
                .grow(1.)
                .max_lines(1)
                .font(font(k, 14., 600.))
                .color(k.c.text_base),
        )
        .children((!switching).then(|| {
            icon_key_tx(
                "desktop-open",
                tr("打开对话"),
                &icons::MAXIMIZE2,
                28.,
                k,
                Look::inline(),
                move |s, _| full(s, &id),
            )
        }))
        .child(icon_key_tx(
            "desktop-close",
            tr("关闭"),
            &icons::X,
            28.,
            k,
            Look::inline(),
            close,
        ));
    col()
        .key("desktop-panel")
        .role("dialog")
        .label(name)
        .w_full()
        .h_full()
        .px(10.)
        .py(10.)
        .gap(6.)
        .child(head)
        .child(body)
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

fn actions(s: &State, id: &str, k: &Kit) -> El {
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
        }))
        .child(toggle)
        .children([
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
        let height = (height + chrome + TAIL)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_tails_point_to_the_face_and_leave_room_to_grow() {
        for scale in [1., 1.25, 2.] {
            let px = |n| px_i32(n, scale);
            let (x, y) = (px(-1380.), px(-450.));
            let (w, h) = (px(1360.), px(740.));
            for (dx, dy) in [
                (0., 0.),
                (1280., 0.),
                (0., 660.),
                (1280., 660.),
                (460., 260.),
            ] {
                let p = WindowPlacement {
                    content_position: (x + px(dx), y + px(dy)),
                    content_size: (px(SIZE) as u32, px(SIZE) as u32),
                    scale,
                    work_area: Some(((x, y), (w as u32, h as u32))),
                    ..Default::default()
                };
                let (at, bubble) = anchor(p, (356., MIN_HEIGHT));
                let (left, top) = at.position;
                let (width, height) = at.content_size;
                assert_eq!(bubble.above, dy > 0.);
                assert!(left >= x && left + width as i32 <= x + w);
                let tip_y = if bubble.above {
                    top + height as i32
                } else {
                    top
                };
                let (cx, cy) = (
                    p.content_position.0 + px(SIZE / 2.),
                    p.content_position.1 + px(SIZE / 2.),
                );
                assert!(((left + px(bubble.tip) - cx).abs() - px(28.)).abs() <= 1);
                assert_eq!(tip_y, cy + if bubble.above { -px(20.) } else { px(20.) });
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
