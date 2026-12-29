//! One explicit, cancellable selection. Native coordinates are points on Mac
//! and physical desktop pixels on Windows, including negative screen origins.
use super::*;
use crate::{desktop::region, model::AttachmentScope};
use std::sync::mpsc::{self, Receiver, TryRecvError};

type Rect = [f32; 4];
const LIMIT: Duration = Duration::from_secs(90);
const MIN: f32 = 4.;

pub(super) struct Selection {
    scope: AttachmentScope,
    surfaces: Vec<(Window, Screen)>,
    candidates: Vec<Rect>,
    highlight: Option<(String, Rect)>,
    started: Instant,
    result: Option<Receiver<Option<Vec<u8>>>>,
}

#[derive(Clone, Copy)]
struct Screen {
    bounds: Rect,
    unit: f32,
}

impl Screen {
    fn clip(self, [x, y, w, h]: Rect) -> Option<Rect> {
        let [l, t, width, height] = self.bounds;
        let left = x.max(l);
        let top = y.max(t);
        let w = (x + w).min(l + width) - left;
        let h = (y + h).min(t + height) - top;
        (w >= MIN * self.unit && h >= MIN * self.unit).then_some([
            (left - l) / self.unit,
            (top - t) / self.unit,
            w / self.unit,
            h / self.unit,
        ])
    }

    fn hover(self, windows: &[Rect], x: f32, y: f32) -> Option<Rect> {
        windows
            .iter()
            .filter_map(|&r| self.clip(r))
            .find(|&[l, t, w, h]| x >= l && x < l + w && y >= t && y < t + h)
    }

    fn rect(self, (x, y): (f32, f32), (end_x, end_y): (f32, f32)) -> Option<Rect> {
        let [l, t, ..] = self.bounds;
        self.clip([
            l + x.min(end_x) * self.unit,
            t + y.min(end_y) * self.unit,
            (end_x - x).abs() * self.unit,
            (end_y - y).abs() * self.unit,
        ])
    }

    fn native(self, [x, y, w, h]: Rect) -> [i32; 4] {
        let [l, t, ..] = self.bounds;
        let px = |n: f32| (n * self.unit).round() as i32;
        [
            l.round() as i32 + px(x),
            t.round() as i32 + px(y),
            px(x + w) - px(x),
            px(y + h) - px(y),
        ]
    }
}

fn error(s: &mut State, id: &str, tx: &mut Tx, msg: &str) {
    if panel::ask(s, id, tx)
        && let Some(p) = &mut s.island_dock.companions.panel
    {
        p.error = Some(tr(msg));
    }
}

pub(super) fn start(s: &mut State, id: &str, tx: &mut Tx) {
    if s.island_dock
        .companions
        .panel
        .as_ref()
        .is_some_and(|p| !p.pending.is_empty())
    {
        return;
    }
    let Some(scope) = panel::prepare(s, id) else {
        return;
    };
    // No permission prompt, enumeration or screen access for a synthetic scene.
    if s.fixture {
        return;
    }
    if !region::permit() {
        error(s, id, tx, "请允许屏幕录制后重试");
        return;
    }
    let displays = rune::displays();
    if displays.is_empty() {
        error(s, id, tx, "未能截取选区");
        return;
    }
    let desk = &mut s.island_dock.companions;
    if let Some(p) = desk.panel.take() {
        p.window.0.hide_now();
    }
    for face in desk.faces.values() {
        face.window.0.hide_now();
    }
    let candidates = region::windows();
    let mut surfaces = Vec::new();
    let primary = displays.iter().position(|d| d.primary).unwrap_or(0);
    for (i, d) in displays.iter().enumerate() {
        let (position, content_size) = d.work_area();
        if content_size.0 == 0 || content_size.1 == 0 {
            continue;
        }
        let placement = WindowPlacement {
            position,
            content_position: position,
            content_size,
            scale: d.scale,
            ..Default::default()
        };
        let size = placement.logical_content_size();
        let screen = Screen {
            bounds: snap::work(d),
            unit: unit(d.scale),
        };
        let spec = rune::SharedWindowSpec::new(key(), tr("圈选提问"), size, view)
            .options(options(size))
            .window_placement(placement)
            .on_key(|s: &mut State, e, tx| {
                if e.key == rune::Key::Escape {
                    cancel(s, tx);
                    true
                } else {
                    false
                }
            })
            .on_close(cancel);
        let spec = if i == primary {
            spec
        } else {
            spec.open_inactive()
        };
        surfaces.push((Window(tx.open_shared_window(spec)), screen));
    }
    desk.capture = Some(Selection {
        scope,
        surfaces,
        candidates,
        highlight: None,
        started: Instant::now(),
        result: None,
    });
    tx.instant();
    tx.wake_after(LIMIT);
}

impl Selection {
    fn screen(&self, key: Option<&str>) -> Option<Screen> {
        self.surfaces
            .iter()
            .find_map(|(w, screen)| (key == Some(w.0.key())).then_some(*screen))
    }

    fn valid(&self, s: &State) -> bool {
        s.island_dock.companions.faces.contains_key(&self.scope.bot)
            && s.attachment_scope().as_ref() == Some(&self.scope)
            && conversation::accepts_attachments(s)
            && !s.editing_current_turn()
            && bot(s, &self.scope.bot).is_some()
    }
}

fn finish(s: &mut State, tx: &mut Tx, restore: bool) -> Option<String> {
    let desk = &mut s.island_dock.companions;
    let pick = desk.capture.take()?;
    for face in desk.faces.values() {
        face.window.0.show();
    }
    let id = pick.scope.bot;
    if restore {
        panel::ask(s, &id, tx);
    }
    Some(id)
}

fn cancel(s: &mut State, tx: &mut Tx) {
    if let Some(pick) = &s.island_dock.companions.capture
        && pick.screen(tx.window_key()).is_some()
    {
        let valid = pick.valid(s);
        finish(s, tx, valid);
    }
}

pub(super) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let Some(pick) = &s.island_dock.companions.capture else {
        return false;
    };
    if !pick.valid(s) || pick.started.elapsed() >= LIMIT {
        finish(s, tx, false);
        return true;
    }
    let Some(rx) = &pick.result else {
        if pick.surfaces.is_empty() || pick.surfaces.iter().any(|(w, _)| w.0.is_closed()) {
            finish(s, tx, true);
            return true;
        }
        tx.wake_after(LIMIT.saturating_sub(pick.started.elapsed()));
        return false;
    };
    let image = match rx.try_recv() {
        Ok(image) => image,
        Err(TryRecvError::Empty) => {
            tx.wake_after(Duration::from_millis(24));
            return false;
        }
        Err(TryRecvError::Disconnected) => None,
    };
    if let Some(id) = finish(s, tx, false) {
        if let Some(bytes) = image {
            panel::receive(s, &id, tx, panel::Input::Image(bytes))
        } else {
            error(s, &id, tx, "未能截取选区")
        }
    }
    true
}

fn select(s: &mut State, d: &mut rune::Drag, tx: &mut Tx) {
    if d.cancelled() {
        cancel(s, tx);
        return;
    }
    let Some(pick) = &s.island_dock.companions.capture else {
        return;
    };
    let Some(screen) = pick.screen(tx.window_key()) else {
        return;
    };
    if !pick.valid(s) {
        finish(s, tx, false);
        return;
    }
    let Some(pick) = &mut s.island_dock.companions.capture else {
        return;
    };
    let area = if d.dx.abs().max(d.dy.abs()) < MIN {
        screen.hover(&pick.candidates, d.x, d.y)
    } else {
        screen.rect((d.start_x, d.start_y), (d.x, d.y))
    };
    pick.highlight = area.map(|r| (tx.window_key().unwrap_or_default().into(), r));
    if d.phase != Phase::Up {
        tx.instant();
        return;
    }
    let Some(area) = area else { return };
    let target = screen.native(area);
    // Rune's synchronous hide waits for the desktop compositor, avoiding both
    // a captured overlay and an arbitrary, racy delay before reading pixels.
    for (w, _) in pick.surfaces.drain(..) {
        w.0.hide_now();
    }
    let (writer, reader) = mpsc::channel();
    pick.result = Some(reader);
    let _ = std::thread::Builder::new()
        .name("selection".into())
        .spawn(move || {
            let _ = writer.send(region::read(target));
        });
    tx.wake_after(Duration::ZERO);
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let Some(pick) = &s.island_dock.companions.capture else {
        return el();
    };
    let Some(screen) = pick.screen(cx.window_key()) else {
        return el();
    };
    let [_, _, w, h] = screen.bounds;
    let (w, h) = (w / screen.unit, h / screen.unit);
    let mut surface = el()
        .key("desktop-region-surface")
        .size(w, h)
        .fill(rune::Color::BLACK.alpha(0.01))
        .cursor(rune::Cursor::Crosshair)
        .on_secondary_press(|s: &mut State, _, tx| cancel(s, tx))
        .on_drag(select)
        .on_pointer_move_local(|s: &mut State, p, tx| {
            if tx.pressing() {
                return;
            }
            let Some(pick) = &mut s.island_dock.companions.capture else {
                return;
            };
            let Some(screen) = pick.screen(tx.window_key()) else {
                return;
            };
            let next = screen
                .hover(&pick.candidates, p.window_x, p.window_y)
                .map(|r| (tx.window_key().unwrap_or_default().into(), r));
            if pick.highlight != next {
                pick.highlight = next;
                tx.instant();
            } else {
                tx.live_only();
            }
        });
    let dim = rune::Color::BLACK.alpha(0.24);
    if let Some((name, [x, y, a, b])) = pick.highlight.clone()
        && Some(name.as_str()) == cx.window_key()
    {
        let k = theme::with_system_unscaled(s, cx.system_dark());
        for [l, t, width, height] in [
            [0., 0., w, y],
            [0., y + b, w, h - y - b],
            [0., y, x, b],
            [x + a, y, w - x - a, b],
        ] {
            if width > 0. && height > 0. {
                surface = surface.child(el().absolute(l, t).size(width, height).fill(dim));
            }
        }
        surface.child(el().absolute(x, y).size(a, b).border(2., k.c.text_accent))
    } else {
        surface.fill(dim)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_picks_the_frontmost_visible_part_and_excludes_the_taskbar() {
        let screen = Screen {
            bounds: [-1920., 30., 1920., 1050.],
            unit: 1.25,
        };
        let windows = [[-220., -60., 400., 210.], [-1920., 0., 1920., 1080.]];
        let top = screen.hover(&windows, 1450., 5.).unwrap();
        assert_eq!(screen.native(top), [-220, 30, 220, 120]);
        let lower = screen.hover(&windows, 10., 20.).unwrap();
        assert_eq!(screen.native(lower), [-1920, 30, 1920, 1050]);
        assert_eq!(screen.hover(&windows, 1536., 90.), None);
    }

    #[test]
    fn manual_drag_clips_to_its_display_and_rounds_both_edges() {
        for scale in [1., 1.25, 1.5, 2.] {
            let screen = Screen {
                bounds: [-1600., -900., 1600., 900.],
                unit: scale,
            };
            let (a, b) = ((255.25, 174.), (21., 10.25));
            let r = screen.rect(a, b).unwrap();
            assert_eq!(Some(r), screen.rect(b, a));
            let [x, y, w, h] = screen.native(r);
            assert_eq!(x + w, -1600 + (a.0 * scale).round() as i32);
            assert_eq!(y + h, -900 + (a.1 * scale).round() as i32);
            assert_eq!(
                screen.native(screen.rect((-47., -82.), (2500., 1500.)).unwrap()),
                [-1600, -900, 1600, 900]
            );
            assert_eq!(screen.rect((30., 40.), (31., 98.)), None);
        }
    }
}
