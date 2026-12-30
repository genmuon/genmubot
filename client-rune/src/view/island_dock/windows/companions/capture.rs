//! One explicit, cancellable selection. Native coordinates are points on Mac
//! and physical desktop pixels on Windows, including negative screen origins.
use super::*;
use crate::{desktop::region, model::AttachmentScope};
use std::sync::mpsc::{self, Receiver, TryRecvError};

type Rect = [f32; 4];
const LIMIT: Duration = Duration::from_secs(90);
const MIN: f32 = 4.0;
// Companion avatar diameter following the crosshair cursor during screen region selection.
const MARKER_AVATAR: f32 = 34.0;

pub(super) struct Selection {
    id: String,
    origin: Option<AttachmentScope>,
    session: Option<u32>,
    source: Option<Rect>,
    pointer: Option<usize>,
    marker: rune::Live<[f32; 2]>,
    surfaces: Vec<(Window, Screen)>,
    candidates: Vec<Rect>,
    highlight: Option<Rect>,
    started: Instant,
    result: Option<Receiver<Option<Vec<u8>>>>,
}

#[derive(Clone, Copy)]
struct Screen {
    bounds: Rect,
    work: Rect,
    unit: f32,
}

impl Screen {
    fn clip_within(self, [l, t, width, height]: Rect, [x, y, w, h]: Rect) -> Option<Rect> {
        let [ox, oy, ..] = self.bounds;
        let left = x.max(l);
        let top = y.max(t);
        let w = (x + w).min(l + width) - left;
        let h = (y + h).min(t + height) - top;
        (w >= MIN * self.unit && h >= MIN * self.unit).then_some([
            (left - ox) / self.unit,
            (top - oy) / self.unit,
            w / self.unit,
            h / self.unit,
        ])
    }

    fn clip(self, rect: Rect) -> Option<Rect> {
        self.clip_within(self.bounds, rect)
    }

    fn hover(self, windows: &[Rect], x: f32, y: f32) -> Option<Rect> {
        windows
            .iter()
            .filter_map(|&r| self.clip_within(self.work, r))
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

    fn target(
        self,
        windows: &[Rect],
        start: (f32, f32),
        end: (f32, f32),
        data: &mut f32,
        source: Option<Rect>,
    ) -> Option<Rect> {
        // Keep the gesture's intent even when a drag shrinks or a second press is held.
        if (end.0 - start.0).abs().max((end.1 - start.1).abs()) >= MIN {
            *data = 1.;
        }
        if *data > 0. {
            return self.rect(start, end);
        }
        if source.is_some_and(|r| {
            gesture::contains_open(
                r,
                [
                    self.bounds[0] + start.0 * self.unit,
                    self.bounds[1] + start.1 * self.unit,
                ],
            )
        }) {
            *data = -1.;
        }
        if *data < 0. {
            return None;
        }
        let initial = self.hover(windows, start.0, start.1)?;
        self.hover(windows, end.0, end.1).filter(|r| *r == initial)
    }

    fn marker(self, x: f32, y: f32) -> [f32; 2] {
        let axis = |p: f32, span: f32| {
            let end = (span / self.unit - 36.).max(0.);
            (if p + 14. <= end { p + 14. } else { p - 50. }).clamp(0., end)
        };
        [axis(x, self.bounds[2]), axis(y, self.bounds[3])]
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
    let desk = &s.island_dock.companions;
    if !supports(s)
        || bot(s, id).is_none()
        || !desk.faces.contains_key(id)
        || desk.capture.is_some()
        || desk.panel.as_ref().is_some_and(|p| !p.pending.is_empty())
    {
        return;
    }
    if !conversation::bot_accepts_attachments(s, id) {
        panel::full(s, id);
        return;
    }
    if !s.fixture && !region::permit() {
        error(s, id, tx, "请允许屏幕录制后重试");
        return;
    }
    let displays = rune::displays();
    if displays.is_empty() {
        if !s.fixture {
            error(s, id, tx, "未能截取选区");
        }
        return;
    }
    begin(s, id, tx, &displays);
}

pub(in super::super) fn begin(s: &mut State, id: &str, tx: &mut Tx, displays: &[rune::Display]) {
    // Pointing at another Bot must not switch the workbench, fetch that
    // conversation or disturb the current draft before a selection succeeds.
    let origin = s.bot_attachment_scope(id);
    for w in s.island_dock.windows.values() {
        if w.mode == Mode::Island
            && let Some(h) = &w.handle
            && !h.is_closed()
        {
            h.hide_now();
        }
    }
    let desk = &mut s.island_dock.companions;
    let source = desk
        .panel
        .as_ref()
        .filter(|p| Some(p.window.0.key()) == tx.window_key())
        .map(|p| &p.window)
        .or_else(|| desk.faces.get(id).map(|f| &f.window))
        .and_then(|w| w.0.placement())
        .map(|p| desktop_rect(p.content_position, p.content_size, p.scale));
    if let Some(p) = &desk.panel {
        p.window.0.hide_now();
        if !p.composing() {
            desk.panel = None;
        }
    }
    for face in desk.faces.values_mut() {
        face.hovered = false;
        face.animation.pointer(None, false);
        face.window.0.hide_now();
    }
    let candidates = if s.fixture {
        Vec::new()
    } else {
        region::windows()
    };
    let mut surfaces = Vec::new();
    let active_display = source
        .and_then(|[x, y, w, h]| {
            let center = (x + w * 0.5, y + h * 0.5);
            displays.iter().position(|d| {
                let [l, t, dw, dh] = d.native_bounds();
                (l..l + dw).contains(&f64::from(center.0))
                    && (t..t + dh).contains(&f64::from(center.1))
            })
        })
        .or_else(|| displays.iter().position(|d| d.primary))
        .unwrap_or(0);
    for (i, d) in displays.iter().enumerate() {
        let (position, content_size) = (d.position, d.size);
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
            bounds: desktop_rect(position, content_size, d.scale),
            work: snap::work(d),
            unit: unit(d.scale),
        };
        let spec = rune::SharedWindowSpec::new(key(), tr("选择窗口"), size, view)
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
        let spec = if i == active_display {
            spec
        } else {
            spec.open_inactive()
        };
        surfaces.push((Window(tx.open_shared_window(spec)), screen));
    }
    desk.capture = Some(Selection {
        id: id.to_owned(),
        origin,
        session: s.backend_session,
        source,
        pointer: None,
        marker: rune::Live::new([0.0, 0.0]),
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
    fn screen(&self, key: Option<&str>) -> Option<(usize, Screen)> {
        self.surfaces
            .iter()
            .enumerate()
            .find_map(|(i, (w, screen))| (key == Some(w.0.key())).then_some((i, *screen)))
    }

    fn point(&mut self, index: usize, point: [f32; 2], area: Option<Rect>, tx: &mut Tx) {
        self.marker.set(point);
        if self.pointer == Some(index) && self.highlight == area {
            tx.live_only();
        } else {
            self.pointer = Some(index);
            self.highlight = area;
            tx.instant();
        }
    }

    fn valid(&self, s: &State) -> bool {
        supports(s)
            && s.backend_session == self.session
            && s.island_dock.companions.faces.contains_key(&self.id)
            && s.bot_attachment_scope(&self.id) == self.origin
            && conversation::bot_accepts_attachments(s, &self.id)
            && bot(s, &self.id).is_some()
    }
}

fn finish(s: &mut State, restore: bool) -> Option<String> {
    let desk = &mut s.island_dock.companions;
    let pick = desk.capture.take()?;
    for face in desk.faces.values() {
        face.window.0.show();
    }
    if restore {
        if let Some(p) = &desk.panel {
            p.window.0.show();
        }
    } else {
        desk.panel = None;
    }
    for w in s.island_dock.windows.values() {
        if w.mode == Mode::Island
            && let Some(h) = &w.handle
            && !h.is_closed()
        {
            h.show();
        }
    }
    Some(pick.id)
}

fn cancel(s: &mut State, tx: &mut Tx) {
    if let Some(pick) = &s.island_dock.companions.capture
        && pick.screen(tx.window_key()).is_some()
    {
        finish(s, pick.valid(s));
    }
}

pub(super) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let Some(pick) = &s.island_dock.companions.capture else {
        return false;
    };
    if !pick.valid(s) || pick.started.elapsed() >= LIMIT {
        finish(s, pick.valid(s));
        return true;
    }
    let Some(rx) = &pick.result else {
        if pick.surfaces.is_empty() || pick.surfaces.iter().any(|(w, _)| w.0.is_closed()) {
            finish(s, true);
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
    if let Some(id) = finish(s, true) {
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
    let Some((index, screen)) = pick.screen(tx.window_key()) else {
        return;
    };
    if !pick.valid(s) {
        finish(s, false);
        return;
    }
    let Some(pick) = &mut s.island_dock.companions.capture else {
        return;
    };
    let source = (pick.started.elapsed() < Duration::from_millis(320))
        .then_some(pick.source.unwrap_or(screen.bounds));
    let area = screen.target(
        &pick.candidates,
        (d.start_x, d.start_y),
        (d.x, d.y),
        &mut d.data,
        source,
    );
    if d.phase != Phase::Up {
        pick.point(index, screen.marker(d.x, d.y), area, tx);
        return;
    }
    let Some(area) = area else {
        pick.point(index, screen.marker(d.x, d.y), None, tx);
        return;
    };
    let target = screen.native(area);
    // Rune's synchronous hide waits for the desktop compositor, avoiding both
    // a captured overlay and an arbitrary, racy delay before reading pixels.
    for (w, _) in pick.surfaces.drain(..) {
        w.0.hide_now();
    }
    // A scene must never ask for permission, enumerate real windows or
    // read screen pixels. Pointing alone does none of those reads.
    if s.fixture {
        finish(s, true);
        return;
    }
    if !region::permit() {
        if let Some(id) = finish(s, true) {
            error(s, &id, tx, "请允许屏幕录制后重试");
        }
        return;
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
    theme::observe(s, cx);
    let Some(pick) = &s.island_dock.companions.capture else {
        return el();
    };
    let Some((index, screen)) = pick.screen(cx.window_key()) else {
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
            let Some((index, screen)) = pick.screen(tx.window_key()) else {
                return;
            };
            let area = screen.hover(&pick.candidates, p.window_x, p.window_y);
            pick.point(index, screen.marker(p.window_x, p.window_y), area, tx);
        });
    let dim = rune::Color::BLACK.alpha(0.24);
    if pick.pointer != Some(index) {
        return surface.fill(dim);
    }
    let k = theme::with_system_unscaled(s, cx.system_dark());
    if let Some([x, y, a, b]) = pick.highlight {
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
        surface = surface.child(
            el().key("desktop-region-target")
                .absolute(x, y)
                .size(a, b)
                .border(2., k.c.text_accent)
                .inert(),
        );
    } else {
        surface = surface.fill(dim);
    }
    if let Some(b) = bot(s, &pick.id) {
        surface = surface.child(
            el().key("desktop-region-marker")
                .absolute(0.0, 0.0)
                .size(36.0, 36.0)
                .center()
                .live_offset(&pick.marker)
                .inert()
                .a11y_hidden()
                .child(crate::art::avatar(s, b, MARKER_AVATAR, k.dark)),
        );
    }
    surface
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_picks_the_frontmost_visible_part_and_excludes_the_taskbar() {
        let screen = Screen {
            bounds: [-1920.0, 0.0, 1920.0, 1080.0],
            work: [-1920.0, 30.0, 1920.0, 1050.0],
            unit: 1.25,
        };
        let windows = [
            [-220.0, -60.0, 400.0, 210.0],
            [-1920.0, 0.0, 1920.0, 1080.0],
        ];
        let top = screen.hover(&windows, 1450.0, 30.0).unwrap();
        assert_eq!(screen.native(top), [-220, 30, 220, 120]);
        let lower = screen.hover(&windows, 10.0, 40.0).unwrap();
        assert_eq!(screen.native(lower), [-1920, 30, 1920, 1050]);
        assert_eq!(screen.hover(&windows, 10.0, 10.0), None);
        assert_eq!(screen.hover(&windows, 1536.0, 90.0), None);
    }

    #[test]
    fn a_collapsed_drag_or_cross_window_click_never_captures_a_window() {
        let screen = Screen {
            bounds: [0.0, 0.0, 900.0, 600.0],
            work: [0.0, 0.0, 900.0, 600.0],
            unit: 1.0,
        };
        let windows = [[0.0, 0.0, 400.0, 600.0], [400.0, 0.0, 500.0, 600.0]];
        let start = (120.0, 120.0);
        let mut data = 0.0;
        assert_eq!(
            screen.target(&windows, start, (500.0, 450.0), &mut data, None),
            Some([120.0, 120.0, 380.0, 330.0])
        );
        assert_eq!(
            screen.target(&windows, start, (122.0, 121.0), &mut data, None),
            None
        );
        let mut next = 0.0;
        assert_eq!(
            screen.target(&windows, (399.0, 50.0), (401.0, 50.0), &mut next, None),
            None
        );
        assert_eq!(
            screen.target(&windows, start, (122.0, 121.0), &mut next, None),
            Some(windows[0])
        );
    }

    #[test]
    fn a_second_press_on_the_hidden_editor_only_allows_a_deliberate_drag() {
        let screen = Screen {
            bounds: [-900.0, 0.0, 900.0, 600.0],
            work: [-900.0, 0.0, 900.0, 600.0],
            unit: 1.5,
        };
        let windows = [screen.bounds];
        let editor = [-750.0, 150.0, 300.0, 150.0];
        let start = (120.0, 120.0);
        let mut data = 0.0;
        assert_eq!(
            screen.target(&windows, start, start, &mut data, Some(editor)),
            None
        );
        assert_eq!(screen.target(&windows, start, start, &mut data, None), None);
        assert_eq!(
            screen.target(&windows, start, (180.0, 170.0), &mut data, Some(editor)),
            Some([120.0, 120.0, 60.0, 50.0])
        );
    }

    #[test]
    fn marker_follows_inside_the_active_display_and_flips_at_the_edge() {
        let s = Screen {
            bounds: [-1600.0, -900.0, 1600.0, 900.0],
            work: [-1600.0, -900.0, 1600.0, 900.0],
            unit: 2.0,
        };
        assert_eq!(s.marker(50.0, 20.0), [64.0, 34.0]);
        assert_eq!(s.marker(799.0, 449.0), [749.0, 399.0]);
        assert_eq!(s.marker(-100.0, 550.0), [0.0, 414.0]);
    }

    #[test]
    fn manual_drag_clips_to_its_display_and_rounds_both_edges() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let screen = Screen {
                bounds: [-1600.0, -900.0, 1600.0, 900.0],
                work: [-1600.0, -860.0, 1600.0, 860.0],
                unit: scale,
            };
            let (a, b) = ((255.25, 174.0), (21.0, 10.25));
            let r = screen.rect(a, b).unwrap();
            assert_eq!(Some(r), screen.rect(b, a));
            let [x, y, w, h] = screen.native(r);
            assert_eq!(x + w, -1600 + (a.0 * scale).round() as i32);
            assert_eq!(y + h, -900 + (a.1 * scale).round() as i32);
            assert_eq!(
                screen.native(screen.rect((-47.0, -82.0), (2500.0, 1500.0)).unwrap()),
                [-1600, -900, 1600, 900]
            );
            assert_eq!(screen.rect((30.0, 40.0), (31.0, 98.0)), None);
        }
    }
}
