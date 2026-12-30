//! A transparent, inactive face until the user presses or drops on it.
use super::*;
use crate::model::BotStatus;
use crate::view::{icons, working};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Status {
    Calm,
    Working,
    Waiting,
    Failed,
}

pub(super) fn status(s: &State, b: &Value) -> Status {
    let id = b["id"].as_str().unwrap_or_default();
    if panel::decision(s, id).is_some() {
        return Status::Waiting;
    }
    match sidebar::bot_status(b) {
        Some(BotStatus::Waiting) => Status::Waiting,
        Some(BotStatus::Failed) => Status::Failed,
        Some(BotStatus::Working) => Status::Working,
        None if s.thinking.iter().any(|(_, owner, _)| owner == id) => Status::Working,
        None => Status::Calm,
    }
}

const COMPLETE: Duration = Duration::from_millis(1600);
// Companion avatar diameter inside the 80pt floating desktop tile.
const FACE_AVATAR: f32 = 54.0;
// Corner status badge diameter on the 80pt floating desktop tile.
const STATUS_BADGE: f32 = 22.0;

pub(super) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let now = Instant::now();
    let mut changed = false;
    let mut speak = None;
    for b in &s.bots {
        let Some(id) = b.str_nonempty("id") else {
            continue;
        };
        if !s.island_dock.companions.faces.contains_key(id) {
            continue;
        }
        let next = status(s, b);
        let face = s.island_dock.companions.faces.get_mut(id).unwrap();
        // Always consume transitions, even while another panel is open or
        // reminders are muted. Re-enabling never replays older activity.
        let (asks, answered) = face.activity.observe(b);
        if (asks || answered)
            && !face.dropping
            && !face.window.0.is_concealed()
            && face.window.0.is_minimized() != Some(true)
            && !s.island_dock.companions.settings.quiet.contains(id)
            && !(s.selected.as_deref() == Some(id) && crate::desktop::chat_focused())
            && (asks || speak.is_none())
        {
            speak = Some(id);
        }
        if face.last != next {
            face.arrived = (face.last == Status::Working && next == Status::Calm).then_some(now);
            face.last = next;
            changed = true;
        }
        if let Some(at) = face.arrived {
            if let Some(left) = (at + COMPLETE).checked_duration_since(now) {
                tx.wake_after(left);
            } else {
                face.arrived = None;
                changed = true;
            }
        }
    }
    if let Some(id) = speak.map(str::to_owned) {
        changed |= panel::announce(s, &id, tx);
    }
    changed
}

pub(in super::super) fn tick(s: &mut State, time: f64, tx: &mut Tx) -> bool {
    let desk = &s.island_dock.companions;
    let Some(face) = desk.key(tx.window_key()).and_then(|id| desk.faces.get(id)) else {
        return false;
    };
    let visible = !face.window.0.is_concealed() && face.window.0.is_minimized() != Some(true);
    let active =
        crate::desktop::focused() || face.hovered || face.dropping || face.arrived.is_some();
    face.animation.poll_with_focus(time, visible, active, tx)
}

fn mark(k: &Kit, icon: &'static rune::Icon, alert: bool) -> El {
    let ink = if alert {
        k.c.danger.fg
    } else {
        k.c.text_accent
    };
    el().key("desktop-status")
        .size(STATUS_BADGE, STATUS_BADGE)
        .center()
        .radius(radius::PILL)
        .fill(theme::face_fill(k).alpha(1.0))
        .border(1.0, ink.alpha(0.18))
        .child(rune::icon(icon, 14.0).color(ink))
        .transition(crate::view::motion::mark_enter())
        .absolute(SIZE - 25.0, 3.0)
}

fn indicator(s: &State, k: &Kit, id: &str, status: Status, drop: bool, done: bool) -> Option<El> {
    if drop {
        return Some(mark(k, &icons::PLUS, false));
    }
    if s.island_dock
        .companions
        .panel
        .as_ref()
        .is_some_and(|p| p.announces(id))
    {
        return None;
    }
    match status {
        Status::Waiting => Some(mark(k, &crate::view::panels::icons::SHIELD_CHECK, false)),
        Status::Failed => Some(mark(k, &icons::CIRCLE_ALERT, true)),
        Status::Working => {
            let tool = s
                .thinking
                .iter()
                .find(|(_, owner, _)| owner == id)
                .and_then(|(_, _, step)| step.split(':').next())
                .filter(|kind| !kind.is_empty());
            Some(match tool {
                Some(tool) => mark(k, working::tool_icon(tool), false),
                None => crate::view::parts::thinking_dots(k, false, s.motion.reduced_motion())
                    .absolute((SIZE - 28.) / 2., SIZE - 19.),
            })
        }
        Status::Calm => done.then(|| mark(k, &icons::CHECK, false)),
    }
}

pub(super) fn preview(s: &State, b: &Value, dark: bool) -> El {
    el().size(SIZE, SIZE)
        .center()
        .child(crate::art::desktop_avatar(
            s,
            b,
            FACE_AVATAR,
            dark,
            false,
            false,
            false,
        ))
        .inert()
        .a11y_hidden()
}

pub(super) fn view(s: &State, cx: &mut Cx<State>) -> El {
    theme::observe(s, cx);
    let desk = &s.island_dock.companions;
    if let Some(d) = &desk.drag
        && Some(d.window.0.key()) == cx.window_key()
        && let Some(b) = bot(s, &d.id)
    {
        let dark = theme::with_system_unscaled(s, cx.system_dark()).dark;
        return preview(s, b, dark)
            .key("desktop-drag")
            .on_mount(|_: &mut State, tx| {
                present_preview(tx, |s, key| {
                    let Some(d) = &mut s.island_dock.companions.drag else {
                        return false;
                    };
                    if d.window.0.key() != key || d.window.0.is_closed() {
                        return false;
                    }
                    d.shown = true;
                    true
                });
            });
    }
    let Some(id) = desk.key(cx.window_key()) else {
        return el();
    };
    let Some(b) = bot(s, id) else { return el() };
    let face = &desk.faces[id];
    let receiving = face.dropping || desk.over.as_deref() == Some(id);
    let k = theme::with_system_unscaled(s, cx.system_dark());
    face.animation
        .observe(s.motion.reduced_motion(), true, [SIZE, SIZE]);
    let avatar = crate::art::desktop_avatar(
        s,
        b,
        FACE_AVATAR,
        k.dark,
        face.last == Status::Waiting,
        face.last == Status::Working,
        receiving || face.arrived.is_some(),
    );
    let avatar = if s.motion.reduced_motion() {
        avatar
    } else {
        avatar
            .scale(if receiving {
                1.12
            } else if face.hovered {
                1.06
            } else {
                1.
            })
            .animated_changes()
    };
    let name = b.str_nonempty("name").unwrap_or("Bot");
    let body = el()
        .size(SIZE, SIZE)
        .center()
        .key("desktop-face")
        .label(format!("{}, {}", name, tr("桌面 Bot")))
        .role("button")
        .focusable(true)
        .focus_halo(&k, radius::PILL)
        .cursor(rune::Cursor::Grab)
        .child(avatar)
        .children(indicator(
            s,
            &k,
            id,
            face.last,
            receiving,
            face.arrived.is_some(),
        ))
        .on_pointer_move_local(|s: &mut State, p, tx| {
            let desk = &s.island_dock.companions;
            if let Some(anim) = desk
                .key(tx.window_key())
                .and_then(|key| desk.animation(key))
            {
                anim.pointer(Some([p.window_x, p.window_y]), tx.pressing());
                tx.wake_after(Duration::ZERO);
            }
            tx.live_only();
        })
        .hover_delays(Duration::from_millis(380), Duration::ZERO)
        .on_hover_change(|s: &mut State, inside, tx| {
            if let Some(face) = current_mut(s, tx) {
                face.hovered = inside;
                if !inside {
                    face.animation.pointer(None, false);
                }
                panel::hover(s, inside, tx);
                tx.animated();
            }
        })
        .on_drag(drag)
        .on_press(|s: &mut State, tx: &mut Tx| {
            if let Some(id) = current(s, tx)
                && (!s.island_dock.companions.faces[&id].moved || tx.press_point().is_none())
            {
                if panel::decision(s, &id).is_some() {
                    panel::review(s, &id, tx);
                } else if bot(s, &id)
                    .is_some_and(|b| matches!(status(s, b), Status::Waiting | Status::Failed))
                {
                    panel::full(s, &id);
                } else {
                    panel::ask(s, &id, tx);
                }
            }
        })
        .on_secondary_press(|s: &mut State, _, tx| {
            if let Some(id) = current(s, tx) {
                panel::menu(s, &id, tx);
            }
        })
        .on_drop_hover(|s: &mut State, over, tx| {
            if let Some(face) = current_mut(s, tx) {
                face.dropping = over;
                tx.animated();
            }
        });
    drops(body, id)
}

fn current(s: &State, tx: &Tx) -> Option<String> {
    s.island_dock
        .companions
        .key(tx.window_key())
        .map(str::to_owned)
}

fn current_mut<'a>(s: &'a mut State, tx: &Tx) -> Option<&'a mut Face> {
    let id = current(s, tx)?;
    s.island_dock.companions.faces.get_mut(&id)
}

pub(super) fn drops(body: El, id: &str) -> El {
    let target = id.to_owned();
    let words = target.clone();
    body.on_drop_files(move |s: &mut State, files, tx| {
        if !files.is_empty() {
            panel::receive(s, &target, tx, panel::Input::Files(files.to_vec()));
        }
    })
    .on_drop_text(move |s: &mut State, text, tx| {
        if !text.trim().is_empty() {
            panel::receive(s, &words, tx, panel::Input::Words(text.into()));
        }
    })
}

fn drag(s: &mut State, d: &mut rune::Drag, tx: &mut Tx) {
    let Some(id) = current(s, tx) else { return };
    let desk = &mut s.island_dock.companions;
    let Some(face) = desk.faces.get_mut(&id) else {
        return;
    };
    let w = &face.window.0;
    if d.cancelled() {
        if face.moved {
            let [_, _, x, y] = d.data_rect();
            move_window(w, x, y);
        }
        return;
    }
    let Some(screen) = d.screen_point() else {
        return;
    };
    let (x, y) = desktop_point(screen, tx.scale());
    if d.phase == Phase::Down {
        face.moved = false;
        if let Some(p) = w.placement() {
            let (ox, oy) = desktop_point(p.position, p.scale as f32);
            d.set_data_rect([x, y, ox, oy]);
            d.data = 1.;
        }
        return;
    }
    if d.data == 0. {
        return;
    }
    let [px, py, ox, oy] = d.data_rect();
    let (dx, dy) = (x - px, y - py);
    let scale = f64::from(tx.scale());
    if !face.moved && dx.hypot(dy) < gesture::SLOP * unit(scale) {
        return;
    }
    face.moved = true;
    desk.panel = None;
    if d.phase == Phase::Up {
        if dock_to_workbench((x, y), screen) {
            hide(s, &id);
            tx.instant();
            return;
        }
        let half = SIZE * 0.5 * unit(scale);
        let center = (ox + dx + half, oy + dy + half);
        let screens = rune::displays();
        let snap = snap::display_at(&screens, (x, y)).and_then(|display| {
            snap::closest_outer(
                snap::work(display),
                (x, y),
                display.scale,
                None,
                snap::outer_sides(&screens, display, (x, y)),
            )
        });
        place(
            s,
            &id,
            Some(if snap.is_some() { (x, y) } else { center }),
            &screens,
        );
        tx.instant();
    } else {
        move_window(w, ox + dx, oy + dy);
        tx.live_only();
    }
}
