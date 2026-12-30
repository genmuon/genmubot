//! A pane in its own native window keeps the same workbench, widget VM and connector cache.
use super::super::popout::{self, fit};
use super::*;
use crate::theme::{ISLAND, island_surface};
use rune::{Tx, WindowPlacement};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub(crate) mod companions;
mod snap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

pub(super) fn snapped(s: &State, id: &str) -> Option<Side> {
    let w = s.island_dock.windows.get(id)?;
    w.side.filter(|_| w.mode == Mode::Icon)
}

pub(super) fn edge_placement(s: &State, id: &str) -> Option<WindowPlacement> {
    let w = s.island_dock.windows.get(id)?;
    w.handle.as_ref()?.placement().or_else(|| {
        snapped(s, id)?;
        let mut p = w.placement()?;
        p.content_position = p.position;
        Some(p)
    })
}

pub(super) const SUPPORTED: bool = cfg!(any(
    target_os = "macos",
    target_os = "windows",
    target_os = "linux"
));

pub(super) fn allowed(s: &State, id: &str) -> bool {
    SUPPORTED && s.ready && visible_pane(s, id)
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct WidgetWindow {
    #[serde(skip)]
    handle: Option<rune::WindowHandle>,
    #[serde(default)]
    mode: Mode,
    frame: Option<Frame>,
    compact: Option<Frame>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    side: Option<Side>,
    #[serde(skip)]
    tear: Option<([f32; 2], (f32, f32))>,
    #[serde(skip)]
    growth: Option<rune::Live<f32>>,
    #[serde(skip)]
    live: Live,
    #[serde(skip)]
    icon_press: Option<(Instant, [f32; 2])>,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Full,
    Icon,
    Island,
}

const FULL_MIN: (f32, f32) = (280., 240.);

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Live {
    #[default]
    Static,
    Idle,
    Working,
    Meeting(i64),
}

impl Live {
    fn for_pane(s: &State, id: &str) -> Self {
        if matches!(id, BOT | COLLAB) {
            let active = if id == BOT {
                sidebar::live_attention(s)
            } else {
                sidebar::collaboration_live_attention(s)
            };
            return if active { Self::Working } else { Self::Idle };
        }
        match island(s, id).and_then(|p| p["kind"].as_str()) {
            Some(kind @ ("calendar" | "team-calendar")) => {
                announced_meeting(s, kind, chrono::Utc::now())
                    .map_or(Self::Idle, |(m, _)| Self::Meeting(m))
            }
            _ => Self::Static,
        }
    }
}

impl Mode {
    fn size(self) -> (f32, f32) {
        match self {
            Self::Full => (420.0, 640.0),
            Self::Icon => (ISLAND, ISLAND),
            Self::Island => (224.0, ISLAND),
        }
    }
}

impl WidgetWindow {
    pub(in crate::view) fn is_island(&self) -> bool {
        self.mode == Mode::Island
    }
    pub(super) fn compact(&self) -> bool {
        self.mode != Mode::Full
    }

    fn display_mode(&self) -> Mode {
        if self.mode == Mode::Island && self.live == Live::Idle {
            Mode::Icon
        } else {
            self.mode
        }
    }

    fn placement(&self) -> Option<WindowPlacement> {
        if !self.compact() {
            return self.frame?.placement();
        }
        if self.mode == Mode::Icon && self.side.is_some() {
            return self.compact?.validated();
        }
        self.compact
            .and_then(Frame::validated)
            .or_else(|| self.frame?.validated())
            .map(|p| self.anchored(p, self.display_mode()))
    }

    fn anchored(&self, mut p: WindowPlacement, mode: Mode) -> WindowPlacement {
        let right = p.position.0 + p.content_size.0 as i32;
        let work = self
            .handle
            .as_ref()
            .and_then(|w| w.display())
            .map(|d| d.work_area())
            .or(p.work_area);
        let (w, h) = mode.size();
        p.content_size = if mode == Mode::Full {
            let (w, h) = self
                .frame
                .and_then(Frame::placement)
                .map_or((w, h), |f| f.logical_content_size());
            let (_, (mw, mh)) = work.unwrap_or(((0, 0), (u32::MAX, u32::MAX)));
            let min_px = |n: f32| (f64::from(n) * p.scale).ceil() as u32;
            (
                px_u32(w, p.scale).min(mw).max(min_px(FULL_MIN.0)),
                px_u32(h, p.scale).min(mh).max(min_px(FULL_MIN.1)),
            )
        } else {
            (px_u32(w, p.scale), px_u32(h, p.scale))
        };
        p.position.0 = right - p.content_size.0 as i32;
        if let Some((origin, area)) = work {
            p.position = fit(p.position, p.content_size, origin, area);
        }
        p
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Frame {
    position: (i32, i32),
    size: (u32, u32),
    scale: f64,
}

impl From<WindowPlacement> for Frame {
    fn from(p: WindowPlacement) -> Self {
        Self {
            position: p.position,
            size: p.content_size,
            scale: p.scale,
        }
    }
}

impl Frame {
    fn validated(self) -> Option<WindowPlacement> {
        let p = WindowPlacement {
            position: self.position,
            content_size: self.size,
            scale: self.scale,
            ..Default::default()
        };
        let (w, h) = p.logical_content_size();
        ((0.25..=8.0).contains(&self.scale)
            && (1.0..=16384.0).contains(&w)
            && (1.0..=16384.0).contains(&h)
            && self.position.0.unsigned_abs() < 1_000_000
            && self.position.1.unsigned_abs() < 1_000_000)
            .then_some(p)
    }

    // Keep the same native window across a DPI boundary. The offset is in
    // points while the work area and the saved frame are in display pixels.
    fn fit_drop(
        &mut self,
        tear: Option<([f32; 2], (f32, f32))>,
        display: &rune::Display,
    ) -> Option<(f32, f32)> {
        let resized = ((self.scale - display.scale).abs() > 1e-3).then(|| {
            let size = (
                self.size.0 as f64 / self.scale,
                self.size.1 as f64 / self.scale,
            );
            self.scale = display.scale;
            self.size = (
                (size.0 * self.scale).ceil() as u32,
                (size.1 * self.scale).ceil() as u32,
            );
            (size.0 as f32, size.1 as f32)
        });
        if let Some((grab, pointer)) = tear {
            self.position = grabbed_origin(pointer, grab, self.scale);
        }
        let (origin, area) = display.work_area();
        self.position = fit(self.position, self.size, origin, area);
        resized
    }

    fn placement(self) -> Option<WindowPlacement> {
        self.validated().filter(|p| {
            let (w, h) = p.logical_content_size();
            w >= FULL_MIN.0 && h >= FULL_MIN.1
        })
    }
}

impl DockState {
    pub(in crate::view) fn by_key(&self, key: &str) -> Option<&rune::WindowHandle> {
        self.windows
            .values()
            .filter_map(|e| e.handle.as_ref())
            .find(|w| w.key() == key && !w.is_closed())
    }

    pub(super) fn window(&self, id: &str) -> Option<&rune::WindowHandle> {
        self.windows.get(id)?.handle.as_ref()
    }

    #[cfg(any(target_os = "linux", feature = "fixtures"))]
    pub(crate) fn has_live_window(&self) -> bool {
        self.companions.live()
            || self
                .windows
                .values()
                .any(|w| w.handle.as_ref().is_some_and(|h| !h.is_closed()))
    }

    pub(crate) fn has_mail_window(&self, islands: &[Value]) -> bool {
        !self.windows.is_empty()
            && islands.iter().any(|i| {
                i["kind"] == "mail" && i["id"].as_str().is_some_and(|id| self.window(id).is_some())
            })
    }

    pub(crate) fn restore_windows(&mut self, saved: &Value) {
        if !SUPPORTED || !self.windows.is_empty() {
            return;
        }
        self.windows = saved
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(id, v)| Some((id.clone(), serde_json::from_value(v.clone()).ok()?)))
            .collect();
        self.restore_pending = !self.windows.is_empty();
    }

    pub(super) fn close_windows(&mut self) {
        (
            self.restore_pending,
            self.expand_pending,
            self.placement_due,
            self.carry,
        ) = (false, None, None, None);
        self.windows.clear();
    }
}

impl Drop for WidgetWindow {
    fn drop(&mut self) {
        if let Some(h) = &self.handle
            && !h.is_closed()
        {
            h.close();
        }
    }
}

pub(super) fn remove(s: &mut State, id: &str) {
    if snapped(s, id).is_some() {
        super::edge_peek::dismiss(s);
    }
    if let Some(w) = s.island_dock.window(id).cloned() {
        popout::dismiss_window_menu(s, Some(w.key()));
    }
    s.island_dock.windows.remove(id);
}

pub(super) fn sync(s: &mut State) {
    let gone: Vec<_> = s
        .island_dock
        .windows
        .iter()
        .filter(|(id, e)| {
            e.handle
                .as_ref()
                .is_some_and(|w| w.is_closed() || (s.ready && !allowed(s, id)))
        })
        .map(|(id, _)| id.clone())
        .collect();
    for id in gone {
        remove(s, &id);
    }
}

fn refresh_islands(s: &mut State, tx: &mut Tx) -> bool {
    if s.island_dock.carry.is_some() || s.island_dock.windows.is_empty() {
        return false;
    }
    // Meetings start by the wall clock, which keeps going while the computer sleeps.
    let (now, utc) = (std::time::SystemTime::now(), chrono::Utc::now());
    let (mut cals, mut active) = (Vec::new(), Vec::new());
    let mut rev_changed = false;
    for (id, w) in &s.island_dock.windows {
        if w.mode != Mode::Island
            || w.live == Live::Static
            || w.handle.is_none()
            || !foreground(s, id, false)
            || !allowed(s, id)
        {
            continue;
        }
        let is_cal = !matches!(id.as_str(), BOT | COLLAB);
        if is_cal
            && let Some(kind @ ("calendar" | "team-calendar")) =
                island(s, id).and_then(|p| p["kind"].as_str())
            && !cals.iter().any(|&(k, _, _)| k == kind)
        {
            let path = connector_widget::calendar_week_path(s, kind, 0);
            let rev = s
                .panel_cache
                .contains_key(&path)
                .then(|| s.panel_cache.revision(&path));
            rev_changed |= s
                .island_dock
                .caches
                .borrow()
                .calendar
                .get(&path)
                .map(|(r, _)| *r)
                != Some(rev);
            cals.push((kind, path, rev));
        }
        active.push((id.clone(), w.live, is_cal));
    }
    let due = rev_changed || s.island_dock.calendar_due.is_none_or(|d| now >= d);
    let changes: Vec<_> = active
        .into_iter()
        .filter(|(_, _, cal)| !cal || due)
        .filter_map(|(id, old, _)| {
            let next = Live::for_pane(s, &id);
            (next != old).then_some((id, next))
        })
        .collect();
    if cals.is_empty() {
        s.island_dock.calendar_due = None;
        s.island_dock.caches.borrow_mut().calendar_wakes = false;
    } else if due {
        let mut wait: Option<Duration> = None;
        for (kind, path, rev) in cals {
            if rev.is_none() {
                cache_put(
                    &mut s.island_dock.caches.borrow_mut().calendar,
                    8,
                    path,
                    (None, Vec::new()),
                );
            } else if let Some(w) = next_calendar_boundary(s, kind, utc) {
                wait = Some(wait.map_or(w, |c| c.min(w)));
            }
        }
        let (due_at, wakes) = match wait {
            Some(w) => {
                tx.wake_at_wall_time(now + w);
                (now + w, true)
            }
            None => (now + Duration::from_secs(3600), false),
        };
        s.island_dock.calendar_due = Some(due_at);
        s.island_dock.caches.borrow_mut().calendar_wakes = wakes;
    } else if s.island_dock.caches.borrow().calendar_wakes
        && let Some(at) = s.island_dock.calendar_due
    {
        tx.wake_at_wall_time(at);
    }
    let changed = !changes.is_empty();
    for (id, live) in changes {
        if let Some(w) = s.island_dock.windows.get_mut(&id) {
            let old = w.display_mode();
            w.live = live;
            if old != w.display_mode() {
                spawn(s, &id, tx);
            }
        }
    }
    changed
}

pub(crate) fn poll_windows(s: &mut State, tx: &mut Tx) -> bool {
    let peek_changed =
        super::edge_peek::poll(s, tx) | super::forget_seen(s) | companions::poll(s, tx);
    if let Some(at) = s.island_dock.placement_due {
        if let Some(left) = at.checked_duration_since(Instant::now()) {
            tx.wake_after(left);
        } else {
            s.island_dock.placement_due = None;
        }
    }
    if let Some(key) = s.island_dock.expand_pending.take()
        && let Some(id) = current(s, Some(&key)).cloned()
    {
        change_mode(s, &id, Mode::Full, tx);
        return true;
    }
    if !s.ready || !s.bots_loaded || s.snapshot_preview {
        return peek_changed;
    }
    if !s.island_dock.restore_pending {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let peek_changed = snap::strip_moved(s) || peek_changed;
        return refresh_islands(s, tx) || peek_changed;
    }
    snap::restore(s);
    for id in s.island_dock.windows.keys().cloned().collect::<Vec<_>>() {
        if allowed(s, &id) {
            if id == USAGE {
                panels::usage::open_widget(s);
            }
            spawn(s, &id, tx);
        } else {
            remove(s, &id);
        }
    }
    s.island_dock.restore_pending = false;
    super::sync(s);
    true
}

pub(in crate::view) fn show_related(s: &mut State, id: &str, tx: &mut Tx) {
    if current(s, tx.window_key()).is_some() {
        open(s, id, tx);
    } else {
        super::show(s, id);
    }
}

pub(super) fn open(s: &mut State, id: &str, tx: &mut Tx) {
    tear_off(s, id, None, tx);
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn float_usage(s: &mut State, screen: (i32, i32), scale: f32, tx: &mut Tx) {
    let mut pv = Preview::begin(s, None, [0., 0.], screen, scale);
    if let Some(frame) = &mut pv.window.frame {
        snap::fit_new(frame, pv.point);
    }
    tear_off(s, USAGE, Some(pv), tx);
}

pub(super) fn tear_off(s: &mut State, id: &str, preview: Option<Preview>, tx: &mut Tx) {
    if !allowed(s, id) {
        return;
    }
    if let Some(w) = s.island_dock.window(id).filter(|w| !w.is_closed()) {
        if s.island_dock.windows[id].compact() {
            change_mode(s, id, Mode::Full, tx);
        } else {
            tx.focus_window(w.key());
        }
        return;
    }
    if narrow(s) && id != USAGE {
        return;
    }
    glance::dismiss_for(s, id);
    if id == USAGE {
        panels::usage::open_widget(s);
    }
    if id == BOT {
        super::super::bot_intro::dismiss(s);
    }
    if preview.is_none() && !cfg!(target_os = "linux") {
        snap::fit_beside(s, id, crate::desktop::main_placement());
    }
    let entry = s.island_dock.windows.entry(id.to_owned()).or_default();
    let point = preview.as_ref().map(|p| p.point);
    if let Some(pv) = preview {
        pv.expand();
        *entry = pv.window;
    }
    if !point.is_some_and(|pt| snap::park(s, id, pt, tx)) {
        activate(s, id, tx);
    }
    super::sync(s);
}

fn activate(s: &mut State, id: &str, tx: &mut Tx) {
    let Some(entry) = s.island_dock.windows.get_mut(id) else {
        return;
    };
    if let Some(w) = entry.handle.as_ref().filter(|w| !w.is_closed()) {
        if w.scale().is_none() {
            return;
        }
        let tear = entry.tear.take();
        if let Some(frame) = &mut entry.frame
            && let Some(d) = w.display()
        {
            let before = *frame;
            if let Some(size) = frame.fit_drop(tear, &d) {
                w.resize_instant(size);
            }
            // A quick release may arrive before the first native move.
            if tear.is_some() || before.position != frame.position {
                let [x, y, ..] = snap::rect(*frame);
                move_window(w, x, y);
            }
        }
        if w.set_click_through(false).is_ok() {
            w.set_always_on_top(false);
            tx.focus_window(w.key());
            return;
        }
    } else {
        entry.tear = None;
    }
    spawn(s, id, tx);
}

// Opening a native window only queues its creation. Keep the original image
// until the compositor displays the replacement, even on a slow first frame.
fn present_preview(tx: &mut Tx, shown: fn(&mut State, &str) -> bool) {
    let Some(key) = tx.window_key().map(str::to_owned) else {
        return;
    };
    tx.after_presented(move |s: &mut State, outcome, tx| {
        // A native surface may discard its initial drawable during a move.
        // A visible, still-owned window also completes the hand-off then.
        if (outcome.is_presented() || tx.window_visible()) && shown(s, &key) {
            tx.instant();
        } else {
            tx.live_only();
        }
    });
    tx.live_only();
}

const TAB_GRAB: f32 = 24.;

pub(super) struct Preview {
    pub(super) shown: bool,
    window: WidgetWindow,
    grab: [f32; 2],
    point: (f32, f32),
}

impl Preview {
    pub(super) fn begin(
        s: &State,
        pane: Option<&Pane<'_>>,
        start: [f32; 2],
        point: (i32, i32),
        scale: f32,
    ) -> Self {
        let zoom = theme::zoom(s);
        let (size, grab) = pane.map_or((Mode::Full.size(), [TAB_GRAB; 2]), |p| {
            (
                (
                    (p.box_.width() * zoom).max(FULL_MIN.0),
                    (p.height(s.island_dock.space.get()) * zoom).max(FULL_MIN.1),
                ),
                [start[0] - p.box_.left * zoom, start[1] - p.box_.top * zoom],
            )
        });
        let desktop = desktop_point(point, scale);
        let frame = Frame {
            position: grabbed_origin(desktop, grab, scale.into()),
            size: (
                (size.0 * scale).ceil() as u32,
                (size.1 * scale).ceil() as u32,
            ),
            scale: f64::from(scale),
        };
        Self {
            shown: false,
            window: WidgetWindow {
                growth: None,
                handle: None,
                frame: Some(frame),
                tear: Some((grab, desktop)),
                ..Default::default()
            },
            grab,
            point: desktop,
        }
    }

    pub(super) fn near_edge(
        &self,
        [x, y]: [f32; 2],
        [width, height]: [f32; 2],
        [dx, dy]: [f32; 2],
    ) -> bool {
        let (l, t) = (x - self.grab[0], y - self.grab[1]);
        let (w, h) = self
            .window
            .placement()
            .map_or_else(|| Mode::Full.size(), |p| p.logical_content_size());
        // Start a little ahead of the moving edge. A wider return band keeps
        // the same handle if the pointer crosses back and forth.
        let near = |gap: f32, travel: f32| {
            gap <= 0. || (travel >= gesture::SLOP && gap <= if self.live() { 56. } else { 36. })
        };
        near(l, -dx) || near(t, -dy) || near(width - l - w, dx) || near(height - t - h, dy)
    }

    pub(super) fn show(&mut self, s: &State, id: &str, shelf: bool, tx: &mut Tx) {
        self.shown = false;
        if shelf && !s.motion.reduced_motion() {
            self.window.growth = Some(rune::Live::new(0.16));
        }
        self.window.handle = Some(create(s, id, &self.window, true, tx));
    }

    pub(super) fn expand(&self) {
        if let Some(growth) = &self.window.growth {
            growth.set(1.);
        }
    }
    pub(super) fn follows(&self, key: &str) -> bool {
        self.window.handle.as_ref().is_some_and(|w| w.key() == key)
    }
    pub(super) fn live(&self) -> bool {
        self.window.handle.as_ref().is_some_and(|w| !w.is_closed())
    }

    pub(super) fn follow(&mut self, point: (i32, i32), scale: f32) {
        self.point = desktop_point(point, scale);
        self.window.tear = Some((self.grab, self.point));
        if let Some(f) = &mut self.window.frame {
            let pos = grabbed_origin(self.point, self.grab, f.scale);
            if f.position != pos {
                f.position = pos;
                if let Some(w) = &self.window.handle {
                    follow_pointer(w, self.point, self.grab, scale);
                }
            }
        }
    }
}

fn grabbed_origin(point: (f32, f32), grab: [f32; 2], scale: f64) -> (i32, i32) {
    let d = unit(scale);
    (
        px_i32(point.0 / d, scale).saturating_sub(px_i32(grab[0], scale)),
        px_i32(point.1 / d, scale).saturating_sub(px_i32(grab[1], scale)),
    )
}

fn follow_pointer(w: &rune::WindowHandle, point: (f32, f32), grab: [f32; 2], source_scale: f32) {
    let scale = w.scale().unwrap_or_else(|| source_scale.into());
    let (x, y) = desktop_point(grabbed_origin(point, grab, scale), scale as f32);
    move_window(w, x, y);
}

fn spawn(s: &mut State, id: &str, tx: &mut Tx) {
    let live = Live::for_pane(s, id);
    let Some(e) = s.island_dock.windows.get_mut(id) else {
        return;
    };
    e.live = live;
    let next = create(s, id, &s.island_dock.windows[id], false, tx);
    if let Some(e) = s.island_dock.windows.get_mut(id)
        && let Some(prev) = e.handle.replace(next)
        && !prev.is_closed()
    {
        prev.close();
    }
}

fn window_options(mode: Mode, preview: bool) -> rune::WindowOptions {
    let base = popout::frameless()
        .click_through(preview)
        .always_on_top(preview);
    if mode == Mode::Full {
        base.min_size(FULL_MIN)
    } else {
        base.macos(|m| {
            m.corner_radius(ISLAND / 2.0)
                .corner_curve_circular()
                .shadow(false)
        })
        .resizable(false)
        .min_size(mode.size())
        .max_size(mode.size())
    }
}

fn pane_preview(s: &State, cx: &mut Cx<State>) -> El {
    view(s, cx).on_mount(|s: &mut State, tx| {
        if let Some(id) = current(s, tx.window_key()).cloned() {
            activate(s, &id, tx);
        } else {
            present_preview(tx, gesture::presented);
        }
    })
}

fn create(
    s: &State,
    id: &str,
    entry: &WidgetWindow,
    preview: bool,
    tx: &mut Tx,
) -> rune::WindowHandle {
    let title = pane_bookmark(s, id)
        .map(|i| i.name)
        .filter(|n| !n.contains('@'))
        .unwrap_or_else(|| tr("挂件"));
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let key = format!("widget-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let placement = entry.placement();
    let mode = entry.display_mode();
    let size = placement
        .as_ref()
        .filter(|_| !entry.compact())
        .map_or_else(|| mode.size(), WindowPlacement::logical_content_size);
    let parked = entry.mode == Mode::Icon && entry.side.is_some();
    let options = window_options(mode, preview).always_on_top(preview || parked);
    let render = if preview { pane_preview } else { view };
    let mut spec = popout::shared_window(key, title, size, render)
        .on_placement(placed)
        .on_close_request(popout::close_widget)
        .on_close(|s: &mut State, tx| {
            if !rune::quitting()
                && let Some(id) = current(s, tx.window_key()).cloned()
            {
                dock(s, &id);
            }
        });
    if entry.mode == Mode::Full {
        spec = spec.compositor(crate::liquid::Liquid::default());
    }
    #[cfg(windows)]
    if entry.compact() {
        spec = spec.on_created(|w| crate::desktop::windows_chrome::round_widget(&w));
    }
    #[cfg(target_os = "macos")]
    {
        spec = spec.on_created(crate::desktop::window_size::prepare_widget);
    }
    if preview || parked || s.island_dock.restore_pending || entry.mode == Mode::Island {
        spec = spec.open_inactive();
    }
    if let Some(p) = placement {
        spec = spec.window_placement(p);
    }
    tx.open_shared_window(spec.options(options))
}

fn change_mode(s: &mut State, id: &str, mode: Mode, tx: &mut Tx) {
    if !allowed(s, id) {
        return;
    }
    super::edge_peek::dismiss(s);
    if mode != Mode::Full {
        snap::revalidate_compact(s, id);
    }
    let Some(e) = s.island_dock.windows.get_mut(id) else {
        return;
    };
    if e.mode == mode {
        return;
    }
    if mode == Mode::Island {
        e.side = None;
    }
    if mode == Mode::Full
        && let Some(parked) = e.compact.and_then(Frame::validated)
    {
        e.frame = Some(Frame::from(e.anchored(parked, mode)));
    }
    (e.mode, e.icon_press) = (mode, None);
    if mode == Mode::Full && id == USAGE {
        panels::usage::open_widget(s);
    }
    spawn(s, id, tx);
}

pub(super) fn dock_current(s: &mut State, tx: &mut Tx) {
    if let Some(id) = current(s, tx.window_key()).cloned() {
        dock(s, &id);
    }
}

pub(super) fn show_island(s: &mut State, tx: &mut Tx) {
    if let Some(id) = current(s, tx.window_key()).cloned() {
        panels::close(s);
        let next = if s
            .island_dock
            .windows
            .get(&id)
            .is_some_and(WidgetWindow::is_island)
        {
            Mode::Full
        } else {
            Mode::Island
        };
        change_mode(s, &id, next, tx);
    }
}

pub(super) fn shrink(s: &mut State, tx: &mut Tx) {
    if let Some(id) = current(s, tx.window_key()).cloned() {
        let w = s.island_dock.windows.get_mut(&id).unwrap();
        if let Some((until, [x, y])) = w.icon_press.take()
            && Instant::now() <= until
            && let Some(p) = tx.press_point()
        {
            let width = w
                .handle
                .as_ref()
                .and_then(|h| h.placement())
                .or_else(|| w.placement())
                .map_or(Mode::Full.size().0, |p| p.logical_content_size().0);
            if (width - p.window_x - x).hypot(p.window_y - y) < 10. {
                return;
            }
        }
        change_mode(s, &id, Mode::Icon, tx);
    }
}

fn current<'a>(s: &'a State, key: Option<&str>) -> Option<&'a String> {
    let key = key?;
    s.island_dock
        .windows
        .iter()
        .find_map(|(id, w)| (w.handle.as_ref()?.key() == key).then_some(id))
}

fn placed(s: &mut State, p: WindowPlacement, tx: &mut Tx) -> bool {
    if !p.minimized
        && !p.maximized
        && !p.full_screen
        && let Some(e) = s.island_dock.windows.values_mut().find(|e| {
            e.handle
                .as_ref()
                .is_some_and(|h| Some(h.key()) == tx.window_key())
        })
    {
        let frame = Frame::from(p);
        if e.compact() {
            if frame.validated().is_none() {
                return false;
            }
            #[cfg(windows)]
            if e.compact.is_none_or(|o| o.size != frame.size)
                && let Some(h) = &e.handle
            {
                crate::desktop::windows_chrome::round_widget(h);
            }
            if e.side.is_none() {
                e.compact = Some(frame);
            }
        } else {
            if frame.placement().is_none() {
                return false;
            }
            if e.side.is_none()
                && e.frame
                    .is_some_and(|o| o.position != frame.position || o.scale != frame.scale)
            {
                e.compact = None;
            }
            e.frame = Some(frame);
        }
        let delay = Duration::from_millis(350);
        s.island_dock.placement_due = Some(Instant::now() + delay);
        tx.wake_after(delay);
    }
    false
}

pub(super) fn dock(s: &mut State, id: &str) {
    if id == BOT {
        super::super::bot_intro::dismiss(s);
    }
    remove(s, id);
    if allowed(s, id) {
        if s.island_dock.collapsed && !narrow(s) {
            s.island_dock.layout.retain(|o| o == id);
        }
        if !narrow(s) || id != USAGE {
            reveal(s, id);
        }
    }
    if !s.fixture {
        crate::desktop::return_to_window();
    }
}

fn unit(scale: f64) -> f32 {
    if cfg!(target_os = "macos") {
        1.0
    } else {
        scale as f32
    }
}
fn px_i32(len: f32, scale: f64) -> i32 {
    (f64::from(len) * scale).round() as i32
}
fn px_u32(len: f32, scale: f64) -> u32 {
    (f64::from(len) * scale).round() as u32
}

pub(super) fn desktop_point((x, y): (i32, i32), scale: f32) -> (f32, f32) {
    let div = if cfg!(target_os = "macos") {
        scale
    } else {
        1.0
    };
    (x as f32 / div, y as f32 / div)
}

fn desktop_rect(pos: (i32, i32), size: (u32, u32), scale: f64) -> [f32; 4] {
    let ((x, y), (w, h)) = (
        desktop_point(pos, scale as f32),
        desktop_point((size.0 as i32, size.1 as i32), scale as f32),
    );
    [x, y, w, h]
}

fn inside(p: WindowPlacement, pt: (f32, f32)) -> bool {
    gesture::contains_open(
        desktop_rect(p.content_position, p.content_size, p.scale),
        [pt.0, pt.1],
    )
}

pub(super) fn dock_requested(
    s: &State,
    shift: bool,
    pt: (f32, f32),
    main: impl FnOnce() -> Option<WindowPlacement>,
) -> bool {
    if !shift && (narrow(s) || s.island_dock.collapsed || s.motion.anchor("island-shelf").is_none())
    {
        return false;
    }
    let Some(p) = main() else {
        return false;
    };
    (shift && inside(p, pt))
        || relative_point(p, pt, theme::zoom(s)).is_some_and(|wb| glance::over_rail(s, wb))
}

fn relative_point(p: WindowPlacement, pt: (f32, f32), zoom: f32) -> Option<[f32; 2]> {
    if !inside(p, pt) {
        return None;
    }
    let ((l, t), div) = (
        desktop_point(p.content_position, p.scale as f32),
        unit(p.scale) * zoom,
    );
    Some([(pt.0 - l) / div, (pt.1 - t) / div])
}

pub fn workbench_point(s: &State, drag: &rune::Drag, tx: &Tx) -> Option<[f32; 2]> {
    let Some(key) = tx.window_key().filter(|k| *k != "main") else {
        return Some(super::super::chat_drop::pointer(s, drag));
    };
    let source = s
        .popouts
        .window(key)
        .or_else(|| s.island_dock.by_key(key))?;
    let screen = drag.screen_point()?;
    let pt = desktop_point(screen, tx.scale());
    if inside(source.placement()?, pt) {
        return None;
    }
    let main = crate::desktop::main_window()?;
    let frame = main.placement()?;
    #[cfg(any(target_os = "macos", windows))]
    let exposed = |local| crate::desktop::receives_drop(&main, local, screen);
    #[cfg(not(any(target_os = "macos", windows)))]
    let exposed = |_| {
        !s.island_dock
            .windows
            .values()
            .filter_map(|w| w.handle.as_ref())
            .chain(s.popouts.open_windows())
            .any(|w| {
                w.key() != key
                    && !w.is_closed()
                    && !w.is_concealed()
                    && w.is_minimized() != Some(true)
                    && w.placement().is_some_and(|p| inside(p, pt))
            })
    };
    drop_point(frame, pt, theme::zoom(s), exposed)
}

fn drop_point(
    frame: WindowPlacement,
    pt: (f32, f32),
    zoom: f32,
    exposed: impl FnOnce([f32; 2]) -> bool,
) -> Option<[f32; 2]> {
    let local = relative_point(frame, pt, 1.)?;
    exposed(local).then(|| local.map(|v| v / zoom))
}

fn move_window(w: &rune::WindowHandle, x: f32, y: f32) {
    #[cfg(target_os = "macos")]
    w.set_logical_position((x as f64, y as f64));
    #[cfg(not(target_os = "macos"))]
    w.set_position((x as i32, y as i32));
}

pub(super) fn drag_header(header: El, id: &str) -> El {
    movable(
        header.on_double_press(|s: &mut State, tx: &mut Tx| {
            if let Some(id) = current(s, tx.window_key()).cloned() {
                dock(s, &id);
            }
        }),
        id,
    )
}

fn movable(header: El, id: &str) -> El {
    let id = id.to_owned();
    header
        .cursor(rune::Cursor::Grab)
        .on_drag(move |s: &mut State, drag, tx| {
            if drag.phase == Phase::Down {
                s.island_dock.dropped = None;
            }
            let Some(w) = s
                .island_dock
                .windows
                .get(&id)
                .and_then(|e| e.handle.as_ref())
                .filter(|w| Some(w.key()) == tx.window_key())
                .cloned()
            else {
                return;
            };
            if drag.phase != Phase::Up {
                tx.live_only();
            }
            if drag.cancelled() {
                if drag.data == 2.0 {
                    let [_, _, ox, oy] = drag.data_rect();
                    move_window(&w, ox, oy);
                }
                return;
            }
            let Some(pt) = drag.screen_point() else {
                if drag.phase == Phase::Down {
                    tx.drag_window();
                }
                return;
            };
            let (x, y) = desktop_point(pt, tx.scale());
            if drag.phase == Phase::Down {
                if let Some(p) = edge_placement(s, &id) {
                    let (ox, oy) = desktop_point(p.position, p.scale as f32);
                    drag.set_data_rect([x, y, ox, oy]);
                    drag.data = 1.0;
                }
                return;
            }
            let [px, py, ox, oy] = drag.data_rect();
            if drag.data == 0.0 {
                return;
            }
            let (dx, dy) = (x - px, y - py);
            if drag.data == 1.0 && dx.hypot(dy) < gesture::SLOP * unit(f64::from(tx.scale())) {
                return;
            }
            if drag.data != 2.0 {
                super::edge_peek::dismiss(s);
                s.island_dock.dropped = Some(id.clone());
                drag.data = 2.0;
            }
            if drag.phase == Phase::Up {
                if dock_requested(
                    s,
                    drag.press_mods().shift,
                    (x, y),
                    crate::desktop::main_placement,
                ) {
                    tx.animated();
                    dock(s, &id);
                    return;
                }
                if snap::park(s, &id, (x, y), tx) {
                    return;
                }
                snap::release(s, &id, tx);
            }
            move_window(&w, ox + dx, oy + dy);
        })
}

fn view(s: &State, cx: &mut rune::Cx<State>) -> El {
    let preview = gesture::preview(s, cx.window_key());
    let Some(id) = current(s, cx.window_key())
        .or_else(|| preview.map(|(id, _)| id))
        .filter(|id| allowed(s, id))
    else {
        return el();
    };
    theme::observe(s, cx);
    if let Some(e) = s.island_dock.windows.get(id).filter(|e| e.compact()) {
        return compact_view(
            s,
            &theme::with_system_unscaled(s, cx.system_dark()),
            id,
            e.display_mode(),
        );
    }
    let k = theme::with_system(s, cx.system_dark());
    super::super::lens::begin(s, cx.window_key());
    let window = sidebar::guard_decisions(
        s,
        cx,
        col().key("widget-window").w_full().h_full().hover_group(),
    );
    let ((w, h), zoom) = (cx.window_size(), theme::zoom(s));
    let size = [w / zoom, h / zoom];
    crate::art::sharpness(s, cx.env().scale * zoom);
    let mut canvas = theme::desktop_canvas(
        col()
            .absolute(0., 0.)
            .size(size[0], size[1])
            .origin(0., 0.)
            .scale(zoom),
        s,
        &k,
        size,
    )
    .radius(theme::corner(s, 5))
    .clip_rounded(theme::corner(s, 5));
    if matches!(id.as_str(), BOT | COLLAB) {
        s.characters.begin_view();
    }
    if id == BOT {
        canvas = canvas
            .child(super::super::sidebar(s, &k, false, size[0]))
            .children(
                super::super::bot_intro::peek(s, &k, size[1]).map(|p| p.anchored_in("bot-panel")),
            );
        if s.bot_carried.is_some() {
            canvas = canvas.children(super::super::mail::drag_chip(s, &k, size[0].min(220.)));
        }
    } else {
        canvas = canvas
            .child(col().w_full().grow(1.).min_h(0.).child(theme::surface(
                widget_pane(s, &k, id, size),
                s,
                &k,
                64,
            )))
            .children(super::super::widget::overlays_for(s, &k, Some(id)));
    }
    let wk = cx.window_key();
    if wk.is_some_and(|k| s.carry_window.as_deref() == Some(k)) {
        let cw = size[0].min(220.);
        canvas = canvas
            .children(
                super::super::widget::carried(s, &k, cw)
                    .into_iter()
                    .flatten(),
            )
            .children(
                (id != BOT || s.bot_carried.is_none())
                    .then(|| super::super::mail::drag_chip(s, &k, cw))
                    .into_iter()
                    .flatten(),
            )
            .children(glance::drag_chip(s, &k));
    }
    if popout::blocks_widget(s, wk) {
        return window.child(canvas.inert());
    }
    if popout::owns_menu(s, wk) {
        canvas = canvas.children(super::super::menu_layer(
            s,
            &k,
            size,
            zoom,
            [0., 0.],
            cx,
            false,
        ));
    }
    canvas = canvas
        .children(popout::widget_questions(
            s,
            &k,
            wk,
            size,
            cx.is_reduced_motion(),
        ))
        .children(popout::retry_layer(s, &k, wk))
        .children(super::super::lens::glass(s, &k, [0., 0.], zoom))
        .children(super::super::context_menu::text_layer(
            s,
            &k,
            size,
            zoom,
            [0., 0.],
            wk,
        ))
        .children(super::super::icon_key::name_layer(
            s,
            &k,
            size,
            zoom,
            [0., 0.],
            wk,
        ));
    let frame = popout::resizable(window.child(canvas));
    let entry = preview
        .map(|(_, p)| &p.window)
        .or_else(|| s.island_dock.windows.get(id));
    if let Some(growth) = entry.and_then(|e| e.growth.as_ref())
        && !cx.is_reduced_motion()
        && !s.motion.reduced_motion()
    {
        frame
            .origin(TAB_GRAB / w.max(1.), TAB_GRAB / h.max(1.))
            .live_scale(growth.smooth_with(crate::view::motion::CONTROL_SPRING))
    } else {
        frame
    }
}

fn compact_view(s: &State, k: &Kit, id: &str, mode: Mode) -> El {
    let Some(item) = pane_bookmark(s, id) else {
        return el();
    };
    let folded = mode == Mode::Icon;
    let name = if item.mail && (item.name == tr("邮箱") || item.name == tr("邮件")) {
        s.mail
            .boxes
            .get(id)
            .and_then(|m| m.status.as_ref()?.address.as_deref())
            .filter(|a| !a.is_empty())
            .unwrap_or(&item.name)
    } else {
        &item.name
    };
    let title = if id == USAGE && !folded {
        panels::usage::widget_rows(s)
            .into_iter()
            .next()
            .map(|(head, detail, end)| {
                let short = head.split('\u{2003}').next().unwrap_or(&head);
                if !end.is_empty() {
                    format!("{short}\u{2003}{end}")
                } else if !detail.is_empty() {
                    format!("{short}\u{2003}{detail}")
                } else {
                    head
                }
            })
            .unwrap_or_else(|| name.to_owned())
    } else {
        item.connector
            .filter(|k| !folded && matches!(*k, "calendar" | "team-calendar"))
            .and_then(|k| announced_meeting(s, k, chrono::Utc::now()))
            .map(meeting_line)
            .unwrap_or_else(|| name.to_owned())
    };
    let mut label = t("打开挂件 {0}", &[name]);
    if title != name {
        label = format!("{label}, {}", title.replace('\u{2003}', ", "));
    }
    let initial = folded
        .then(|| bookmark_initials(&glance::all(s)).remove(id))
        .flatten();
    let (mark, cue) = desktop_mark(s, k, &item, 22.0, initial);
    let face = row()
        .key("widget-face")
        .role("button")
        .label(label.clone())
        .focusable(true)
        .hover_group()
        .hover(theme::hover_fill(k))
        .press(k.c.pressed)
        .radius(ISLAND / 2.0)
        .focus_ring(1.5, -1.5, k.c.border_focus)
        .center_y()
        .h(ISLAND)
        .grow(1.0)
        .min_w(0.0)
        .child(
            el().size(ISLAND, ISLAND)
                .center()
                .child(mark)
                .children(cue.map(|c| c.absolute(ISLAND / 2.0, ISLAND / 2.0))),
        )
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if let Some(id) = current(s, tx.window_key()).cloned()
                && !gesture::ends_drag(s, &id, tx)
            {
                change_mode(s, &id, Mode::Full, tx);
                if folded && let Some(p) = tx.press_point() {
                    let until =
                        Instant::now() + Duration::from_secs_f64(tx.double_click_interval());
                    s.island_dock.windows.get_mut(&id).unwrap().icon_press =
                        Some((until, [ISLAND - p.window_x, p.window_y]));
                }
            }
        })
        .on_secondary_press(|s: &mut State, _, tx: &mut Tx| dock_current(s, tx));
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let face = if id == USAGE {
        super::usage_scroll(face)
    } else {
        face
    };
    let face = if snapped(s, id).is_some() {
        super::edge_peek::bind(face, id)
    } else if folded {
        face.help(label)
    } else {
        face
    };
    if folded {
        let notice = shelf_badge(s, id, k, BadgeStyle::Dot);
        return row()
            .key("widget-icon")
            .size(ISLAND, ISLAND)
            .radius(ISLAND / 2.0)
            .fill(theme::sheet(s, k))
            .child(movable(
                face.children(notice.map(|d| d.key("widget-notice").absolute(ISLAND - 13.0, 6.0))),
                id,
            ));
    }
    let face = face
        .w_full()
        .children(
            item.connector
                .and_then(|kind| connector_widget::team_icon(kind, k))
                .map(|i| i.mr(6.0)),
        )
        .children(shelf_badge(s, id, k, BadgeStyle::Island).map(|b| b.mr(6.0)))
        .child(
            grow_text(title.clone(), font(k, 14.0, 600.0), k.c.text_base)
                .key("widget-name")
                .help_when_truncated(title),
        )
        .pr(12.0);
    let act = |key, lbl, ic, f: fn(&mut State, &mut Tx)| {
        super::super::icon_key::round_icon_key_tx(key, tr(lbl), ic, 28.0, k, Default::default(), f)
    };
    let actions = row()
        .key("widget-island-actions")
        .pin(None, Some(8.0), Some(8.0), None)
        .gap(2.0)
        .center_y()
        .pl(6.0)
        .radius(ISLAND / 2.0)
        .fill(theme::sheet(s, k))
        .group_opacity(0.0, 1.0)
        .group_focus_within("widget-compact")
        .child(act(
            "widget-compact-dock",
            "放回侧边栏",
            &icons::LOG_OUT,
            dock_current,
        ))
        .child(act("widget-shrink", "最小化", &icons::MINIMIZE2, shrink));
    island_surface(
        row()
            .key("widget-island-pill")
            .hover_group()
            .center_y()
            .size(mode.size().0, ISLAND)
            .child(movable(face, id))
            .child(actions),
        s,
        k,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec, Env};
    use serde_json::json;

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    mod desktop_bots;

    fn state() -> State {
        let mut s = State {
            ready: true,
            fixture: true,
            islands: vec![json!({"id":"item","name":"Counter","version":"v1"})],
            ..State::default()
        };
        crate::view::widget::fixture_load(
            &mut s,
            "item",
            r#"widget({view:()=>text("Shared")})"#,
            json!({}),
        );
        s
    }
    fn runtime() -> rune::Runtime<State> {
        let size = (1180.0, 800.0);
        let mut rt = App::new(AppSpec::new("Workbench", size, state, crate::view::view))
            .in_window_popup_menus(true)
            .turn_scope_with_key(popout::enter, popout::leave)
            .headless_runtime(size, Env::new(false, 1.0));
        rt.frame(0.0);
        rt
    }

    fn opened(setup: impl FnOnce(&mut State), id: &str) -> (rune::Runtime<State>, String) {
        let mut rt = runtime();
        rt.update(|s, tx| {
            setup(s);
            open(s, id, tx);
        });
        rt.frame(0.);
        let key = rt.state.island_dock.window(id).unwrap().key().to_owned();
        (rt, key)
    }

    #[test]
    fn detached_widgets_leave_room_for_the_next_pane_and_dismiss_their_glance() {
        let (mut rt, _) = opened(
            |s| {
                s.islands
                    .push(json!({"id":"first","name":"First","version":"v1"}));
                s.islands
                    .push(json!({"id":"last","name":"Last","version":"v1"}));
                show(s, "first");
                show(s, "item");
                glance::hold(s, "item");
                assert!(glance::shown(s));
            },
            "item",
        );
        assert!(!glance::shown(&rt.state));
        show(&mut rt.state, "last");
        assert!(is_shown(&rt.state, "first"));
        assert!(is_shown(&rt.state, "last"));
        assert!(detached(&rt.state, "item"));
    }

    #[test]
    fn saved_mail_filter_brings_the_detached_mailbox_forward() {
        let (mut rt, _) = opened(crate::fixtures::mail_inbox, "fixture-mail");
        rt.update(|s, tx| change_mode(s, "fixture-mail", Mode::Icon, tx));
        rt.frame(0.);
        open_mail_at(
            &mut rt.state,
            "fixture-mail",
            Some(("INBOX".into(), crate::mail_operations::Filter::Unread)),
        );
        assert!(rt.state.island_dock.expand_pending.is_some());
    }

    #[test]
    fn double_clicking_the_icon_does_not_minimize_the_new_window() {
        let (mut rt, _) = opened(|_| {}, "item");
        rt.update(|s, tx| change_mode(s, "item", Mode::Icon, tx));
        rt.frame(0.);
        for button in ["widget-face", "island-minimize-item"] {
            let key = rt.shared_window_keys()[0].to_owned();
            rt.with_window(&key, |w| press(w, button)).unwrap();
            rt.frame(0.);
            assert_eq!(rt.state.island_dock.windows["item"].mode, Mode::Full);
        }
        let key = rt.shared_window_keys()[0].to_owned();
        rt.with_window(&key, |w| press(w, "island-minimize-item"))
            .unwrap();
        assert_eq!(rt.state.island_dock.windows["item"].mode, Mode::Icon);
    }

    #[test]
    fn narrow_widgets_tab_opens_the_first_widget_still_in_the_workbench() {
        let (mut rt, _) = opened(
            |s| {
                s.islands
                    .push(json!({"id":"other","name":"Other","version":"v1"}));
                s.island_dock.order = vec!["item".into(), "other".into()];
            },
            "item",
        );
        rt.set_viewport((390., 780.), 1.);
        rt.frame(0.);
        show_bots(&mut rt.state);
        show_widgets(&mut rt.state);
        assert!(is_shown(&rt.state, "other"));
        assert!(detached(&rt.state, "item"));
    }

    #[test]
    fn dropping_a_desktop_bookmark_on_a_pane_reclaims_its_window() {
        for width in [880., 1180.] {
            let (mut rt, _) = opened(|s| show(s, "item"), "item");
            rt.set_viewport((width, 800.), 1.);
            rt.frame(0.);
            rt.update(|s, _| show(s, BOT));
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let (x, y) = rt.find("island-bookmark-item").unwrap();
            rt.pointer_down(x, y);
            rt.frame(0.);
            rt.pointer_move(108., 150.);
            rt.frame(0.);
            assert!(rt.find("dock-drop-indicator").is_some());
            rt.pointer_up(108., 150.);
            rt.frame(0.);
            assert!(!detached(&rt.state, "item"));
            assert!(is_shown(&rt.state, "item"));
            assert!(rt.find("widget-item").is_some());
        }
    }

    #[test]
    fn sending_a_pane_to_the_desktop_by_keyboard_returns_focus_to_its_bookmark() {
        let mut rt = runtime();
        rt.set_full_keyboard_access(true);
        rt.update(|s, _| show(s, "item"));
        for control in ["island-more-item", "island-popout"] {
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            rt.update(move |_, tx| tx.focus(control, true));
            rt.frame(0.);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| { e.key.as_deref() == Some(control) && e.focused && e.focus_visible }),
                "{control}"
            );
            rt.key(rune::KeyEvent::from(rune::Key::Text(" ".into())));
        }
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        assert!(detached(&rt.state, "item"));
        assert!(rt.elements().iter().any(|e| {
            e.key.as_deref() == Some("island-bookmark-item") && e.focused && e.focus_visible
        }));
    }

    #[test]
    fn windows_popouts_skip_the_taskbar_without_changing_activation() {
        for options in [
            crate::app_spec::auxiliary_window(),
            popout::frameless(),
            window_options(Mode::Full, false),
            window_options(Mode::Full, true),
            window_options(Mode::Icon, false),
            window_options(Mode::Island, false),
        ] {
            let windows = options
                .extra
                .and_then(|extra| extra.windows)
                .unwrap_or_default();
            assert!(windows.skip_taskbar);
            assert!(!windows.tool_window && !windows.no_activate);
        }
    }

    #[test]
    fn desktop_modes_have_no_system_caption_or_permanent_topmost_flag() {
        for mode in [Mode::Full, Mode::Icon, Mode::Island] {
            let options = window_options(mode, false);
            assert!(options.borderless && options.transparent);
            assert_eq!(options.resizable, mode == Mode::Full);
            assert!(!options.click_through && !options.always_on_top);
        }
        let preview = window_options(Mode::Full, true);
        assert!(preview.borderless && preview.click_through && preview.always_on_top);
    }

    #[test]
    fn parking_an_island_keeps_one_widget_and_restores_the_icon_after_expansion() {
        let display = rune::Display {
            id: None,
            name: None,
            primary: false,
            position: (-1440, 0),
            size: (1440, 900),
            scale: 1.,
        };
        let (mut rt, _) = opened(|_| {}, "item");
        rt.update(|s, tx| change_mode(s, "item", Mode::Island, tx));
        rt.frame(0.);
        rt.update(|s, tx| {
            assert!(snap::park_on(s, "item", (-1440., 205.), &[display], tx));
        });
        rt.frame(0.);
        assert_eq!(rt.shared_window_keys().len(), 1);
        assert_eq!(snapped(&rt.state, "item"), Some(Side::Left));
        let saved = serde_json::to_value(&rt.state.island_dock.windows).unwrap();
        assert_eq!(saved["item"]["side"], "left");
        let parked = rt.state.island_dock.windows["item"].placement().unwrap();
        assert_eq!(parked.position, (-1434, 183));
        rt.update(|s, tx| change_mode(s, "item", Mode::Full, tx));
        rt.frame(0.);
        assert_eq!(snapped(&rt.state, "item"), None);
        rt.update(|s, tx| change_mode(s, "item", Mode::Icon, tx));
        rt.frame(0.);
        assert_eq!(snapped(&rt.state, "item"), Some(Side::Left));
        assert_eq!(
            rt.state.island_dock.windows["item"]
                .placement()
                .unwrap()
                .position,
            parked.position
        );
        rt.update(|s, tx| snap::release(s, "item", tx));
        assert_eq!(snapped(&rt.state, "item"), None);
        assert_eq!(rt.shared_window_keys().len(), 1);
        let mut next = state();
        next.island_dock.restore_windows(&saved);
        assert_eq!(snapped(&next, "item"), Some(Side::Left));
    }

    #[test]
    fn bookmark_drop_parks_and_hovers_in_a_separate_window() {
        // A scoped virtual desktop gives the real drop handler monitor geometry.
        rune::try_run_windows_with_args(
            Default::default(),
            ["--list-windows", "--scale", "1"].map(String::from),
            |_| {
                let mut rt = runtime();
                rt.set_window_pixels(Some((100, 80)));
                minimize(&mut rt.state, "item");
                rt.frame(0.);
                rt.settle_all();
                rt.frame(0.);
                let (x, y) = rt.find("island-bookmark-item").unwrap();
                rt.pointer_down(x, y);
                rt.pointer_move(-99., y);
                rt.frame(0.);
                rt.pointer_up(-99., y);
                rt.frame(0.);
                assert_eq!(snapped(&rt.state, "item"), Some(Side::Left));
                let icon = rt
                    .state
                    .island_dock
                    .window("item")
                    .unwrap()
                    .key()
                    .to_owned();
                let position = edge_placement(&rt.state, "item").unwrap().position;
                for drag in [false, true] {
                    rt.with_window(&icon, |w| {
                        w.set_window_pixels(Some(position));
                        w.frame(0.);
                        let (x, y) = w.find("widget-face").unwrap();
                        w.pointer_move(x, y);
                        w.frame(0.);
                        assert!(w.state.island_dock.edge_peek.is_none());
                        for _ in 0..15 {
                            w.frame(1. / 60.);
                        }
                    })
                    .unwrap();
                    rt.frame(0.);
                    let peek = rt
                        .shared_window_keys()
                        .into_iter()
                        .find(|key| key.starts_with("edge-peek-"))
                        .unwrap()
                        .to_owned();
                    assert_eq!(rt.shared_window_keys().len(), 2);
                    rt.with_window(&peek, |w| {
                        w.frame(0.);
                        assert!(w.presented("edge-preview-rows").is_none());
                        for on in [true, false] {
                            w.set_system_reduced_transparency(on);
                            w.frame(0.);
                            assert_eq!(crate::theme::system_opaque(&w.state), on);
                        }
                    })
                    .unwrap();
                    rt.update(|s, tx| {
                        assert!(edge_peek::poll_at(s, tx, Instant::now() + PREVIEW_DWELL));
                    });
                    rt.frame(0.);
                    rt.with_window(&peek, |w| {
                        w.frame(0.);
                        w.settle_all();
                        w.frame(0.);
                        assert!(w.presented("edge-preview-rows").is_some());
                    })
                    .unwrap();
                    rt.with_window(&icon, |w| {
                        let (x, y) = w.find("widget-face").unwrap();
                        if drag {
                            w.pointer_down(x, y);
                        }
                        w.pointer_move(150., y);
                        w.frame(0.);
                        if drag {
                            assert!(w.state.island_dock.edge_peek.is_none());
                            w.pointer_up(150., y);
                            w.frame(0.);
                        } else {
                            assert!(w.state.island_dock.edge_peek.is_some());
                            w.update(|s, tx| {
                                assert!(edge_peek::poll_at(
                                    s,
                                    tx,
                                    Instant::now() + Duration::from_secs(1)
                                ));
                            });
                        }
                    })
                    .unwrap();
                    rt.frame(0.);
                    assert!(rt.state.island_dock.edge_peek.is_none());
                    assert_eq!(rt.shared_window_keys(), [icon.as_str()]);
                    assert_eq!(snapped(&rt.state, "item"), (!drag).then_some(Side::Left));
                }
                Vec::<rune::AnyWindowSpec>::new()
            },
        )
        .unwrap();
    }

    #[test]
    fn external_drops_use_the_destination_scale_origin_and_zoom() {
        let frame = WindowPlacement {
            content_position: (-1600, 100),
            content_size: (1600, 1200),
            scale: 2.,
            ..Default::default()
        };
        let point = |xy| relative_point(frame, desktop_point(xy, 2.), 1.25);
        assert_eq!(point((-1350, 600)), Some([100., 200.]));
        assert_eq!(point((-1601, 600)), None);
        assert_eq!(point((0, 600)), None);
    }

    #[test]
    fn a_sibling_over_the_chat_blocks_the_drop_only_where_it_covers_the_workbench() {
        let main = WindowPlacement {
            content_position: (-1600, 100),
            content_size: (1600, 1200),
            scale: 2.,
            ..Default::default()
        };
        let drop_at = |xy| {
            drop_point(main, desktop_point(xy, 2.), 1.25, |[x, y]| {
                !(100.0..200.0).contains(&x) || !(200.0..300.0).contains(&y)
            })
        };
        assert_eq!(drop_at((-1350, 600)), None);
        assert_eq!(drop_at((-1200, 600)), Some([160., 200.]));
        assert_eq!(drop_at((0, 600)), None);
    }

    #[test]
    fn a_compositor_without_screen_coordinates_keeps_the_whole_pane_until_release() {
        let mut rt = runtime();
        rt.set_window_pixels(None);
        rt.settle_all();
        rt.frame(0.0);
        let ([x, y, _, h], _) = rt
            .presented("island-pane-item/content-dialog/content-header")
            .unwrap();
        rt.pointer_down(x + 45., y + h / 2.);
        rt.pointer_move(1190., 870.);
        rt.frame(0.0);
        let ([left, top, width, height], _) = rt.presented("island-pane-item").unwrap();
        assert!(
            left >= -1. && top >= -1. && left + width <= 1181. && top + height <= 801.,
            "pane {left} {top} {width} {height}"
        );
        assert!(rt.shared_window_keys().is_empty());
        rt.pointer_up(1190., 870.);
        rt.frame(0.0);
        assert!(detached(&rt.state, "item"));
        assert_eq!(rt.shared_window_keys().len(), 1);
    }

    #[test]
    fn a_drop_preserves_the_grab_offset_and_logical_size_across_scales() {
        for scale in [1., 1.25, 1.5, 2.] {
            let display = rune::Display {
                id: None,
                name: None,
                primary: false,
                position: (-2560, -320),
                size: (2560, 1600),
                scale,
            };
            let pointer = desktop_point((-1440, 240), scale as f32);
            let tear = Some(([84., 20.], pointer));
            let mut frame = Frame {
                position: (300, 100),
                size: (400, 540),
                scale: 1.,
            };
            let resized = frame.fit_drop(tear, &display);
            assert_eq!(resized, (scale != 1.).then_some((400., 540.)));
            let px = |n| px_i32(n, scale);
            assert_eq!(frame.position, (-1440 - px(84.), 240 - px(20.)));
            assert_eq!(frame.size, (px(400.) as u32, px(540.) as u32));
            assert_eq!(frame.fit_drop(tear, &display), None);
            let corner = desktop_point((-10, -311), scale as f32);
            frame.fit_drop(Some(([84., 20.], corner)), &display);
            assert_eq!(frame.position, (-px(400.), -320));
        }
    }

    #[test]
    fn a_fast_drop_keeps_the_first_window_even_before_its_native_mount() {
        for first_move in [false, true] {
            let mut rt = runtime();
            rt.set_window_pixels(Some((20, 30)));
            rt.settle_all();
            rt.frame(0.);
            let ([x, y, _, h], _) = rt
                .presented("island-pane-item/content-dialog/content-header")
                .unwrap();
            let y = y + h * 0.5;
            rt.pointer_down(x + 24., y);
            if first_move {
                rt.pointer_move(1160., y);
                rt.frame(0.);
                assert_eq!(rt.shared_window_keys().len(), 1);
            }
            let first = rt.shared_window_keys().first().map(|key| key.to_string());
            rt.pointer_up(1210., y);
            rt.frame(0.);
            let dock = &rt.state.island_dock;
            let key = dock.window("item").unwrap().key().to_owned();
            assert_eq!(rt.shared_window_keys(), [key.as_str()]);
            if let Some(first) = first {
                assert_eq!(key, first);
            }
            assert_eq!(
                dock.windows["item"].frame.unwrap().position.0,
                20 + 1210 - 24
            );
            assert!(dock.carry.is_none());
        }
    }

    #[test]
    fn moving_inside_the_workbench_does_not_create_a_desktop_window() {
        for zoom in [100., 130.] {
            let mut rt = runtime();
            rt.state.ui_size = zoom;
            rt.set_window_pixels(Some((-1400, 40)));
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let source = "island-pane-item/content-dialog/content-header";
            let ([x, y, _, h], _) = rt.presented(source).unwrap();
            let (x, y) = (x + 24., y + h * 0.5);
            let ([left, ..], _) = rt.presented("island-pane-item").unwrap();
            rt.check_live_only(false);
            rt.pointer_down(x, y);
            rt.frame(0.);
            let before = rt.stats.commits;
            for distance in [10., 30., 60., 24.] {
                rt.pointer_move(x + distance, y);
                rt.frame(0.);
                let ([moved, ..], _) = rt.presented("island-pane-item").unwrap();
                assert!(
                    (moved - left - distance).abs() < 1.,
                    "{left} {moved} {distance}"
                );
                assert!(rt.shared_window_keys().is_empty());
            }
            assert_eq!(
                rt.stats.commits - before,
                0,
                "the original surface should follow the pointer without another layout"
            );
            rt.pointer_up(x, y);
            rt.frame(0.);
            assert!(rt.shared_window_keys().is_empty());
            assert!(rt.state.island_dock.windows.is_empty());
        }
    }

    #[test]
    fn moving_a_resize_grip_only_updates_the_workbench() {
        let (mut rt, key) = opened(|_| {}, "item");
        rt.settle_all();
        rt.check_live_only(false);
        let commits = |w: &mut rune::Runtime<State>| {
            w.frame(0.);
            w.stats.commits
        };
        let (x, y) = rt.find("dock-resize-right").unwrap();
        rt.with_window(&key, commits).unwrap();
        rt.frame(0.);
        let before = rt.with_window(&key, commits).unwrap();
        rt.pointer_down(x, y);
        rt.frame(0.);
        assert_eq!(rt.with_window(&key, commits), Some(before), "on press");
        for dx in [8., 30., 60., 90.] {
            rt.pointer_move(x + dx, y);
            rt.frame(0.);
            assert_eq!(rt.with_window(&key, commits), Some(before), "after {dx}");
        }
        rt.pointer_up(x + 90., y);
        rt.frame(0.);
        assert_eq!(rt.with_window(&key, commits), Some(before), "after up");
        assert_eq!(
            rt.state.island_dock.panel.width(),
            super::super::OWNER_WIDTH + 90.
        );
        let (x, y) = rt.find("dock-resize-right").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_move(x + 250., y);
        rt.frame(0.);
        let before = rt.stats.commits;
        rt.pointer_move(x + 300., y);
        rt.frame(0.);
        assert_eq!(rt.stats.commits, before, "already at maximum width");
        rt.pointer_up(x + 300., y);
    }

    #[test]
    fn moving_drop_markers_does_not_rebuild_other_desktop_widgets() {
        let (mut rt, key) = opened(|_| {}, BOT);
        rt.set_window_pixels(Some((0, 0)));
        rt.settle_all();
        rt.frame(0.);
        let (x, y) = rt
            .find("island-pane-item/content-dialog/content-header")
            .unwrap();
        rt.pointer_down(x, y);
        rt.frame(0.);
        let commits = |w: &mut rune::Runtime<State>| {
            w.frame(0.);
            w.stats.commits
        };
        let before = rt.with_window(&key, commits).unwrap();
        for dx in [24., 500., 24.] {
            rt.pointer_move(x + dx, y);
            rt.frame(0.);
            assert_eq!(rt.with_window(&key, commits), Some(before));
        }
        rt.pointer_up(x, y);
        rt.frame(0.);
        assert_eq!(rt.shared_window_keys(), [key.as_str()]);
    }

    #[test]
    fn the_whole_pane_crosses_the_edge_before_release_without_committing_a_detach() {
        use super::super::layout::Placement::*;
        for (edge, drop_outside, zoom) in [
            (Left, false, 100.0),
            (Top, false, 130.0),
            (Bottom, false, 100.0),
            (Right, false, 100.0),
            (Right, true, 130.0),
        ] {
            let mut rt = runtime();
            rt.state.ui_size = zoom;
            rt.set_window_pixels(Some((-1250, 40)));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let source = "island-pane-item/content-dialog/content-header";
            let ([x, y, _, h], _) = rt.presented(source).unwrap();
            let (x, y) = (x + 45.0, y + h / 2.0);
            let ([left, top, width, height], _) = rt.presented("island-pane-item").unwrap();
            // Cross with the pane, while the pointer is still inside the workbench.
            let (dx, dy) = match edge {
                Left => (-left - 1., 0.),
                Top => (0., -top - 1.),
                Bottom => (0., 800. - top - height + 1.),
                Right => (1180. - left - width + 1., 0.),
            };
            rt.pointer_down(x, y);
            rt.pointer_move(x + dx, y + dy);
            rt.frame(0.0);
            assert_eq!(rt.shared_window_keys().len(), 1, "dragged by {dx}, {dy}");
            let key = rt.shared_window_keys()[0].to_owned();
            assert!(!detached(&rt.state, "item"));
            assert!(rt.state.island_dock.windows.is_empty());
            rt.with_window(&key, |w| {
                w.frame(0.0);
                assert!(w.find("widget-item").is_some());
            })
            .unwrap();
            let end = if drop_outside { 1250.0 } else { x };
            rt.pointer_move(end, y);
            rt.pointer_up(end, y);
            rt.frame(0.0);
            assert_eq!(detached(&rt.state, "item"), drop_outside);
            if drop_outside {
                assert_eq!(rt.state.island_dock.window("item").unwrap().key(), key);
                assert_eq!(rt.shared_window_keys(), [key.as_str()]);
                assert!(rt.find("widget-item").is_none());
                rt.with_window(&key, |w| {
                    w.frame(0.0);
                    assert!(w.find("widget-item").is_some());
                })
                .unwrap();
            } else {
                assert!(rt.shared_window_keys().is_empty());
                assert!(rt.find("widget-item").is_some());
            }
        }
    }

    #[test]
    fn a_pane_and_its_bookmark_do_not_drag_each_other() {
        let mut rt = runtime();
        rt.set_window_pixels(Some((600, 100)));
        rt.settle_all();
        rt.frame(0.);
        let pane = "island-pane-item/content-dialog/content-header";
        let tab = "island-bookmark-item";
        for (source, fixed) in [(pane, tab), (tab, pane)] {
            let original = rt.presented(fixed).unwrap().0;
            let (x, y) = rt.find(source).unwrap();
            rt.pointer_down(x, y);
            rt.frame(0.);
            rt.pointer_move(x + 80., y);
            rt.frame(0.);
            assert_eq!(rt.presented(fixed).unwrap().0, original);
            if source == tab {
                rt.pointer_move(-120., y);
                rt.frame(0.);
                let key = rt.shared_window_keys()[0].to_owned();
                rt.pointer_up(-120., y);
                rt.frame(0.);
                let widget = &rt.state.island_dock.windows["item"];
                assert_eq!(widget.handle.as_ref().unwrap().key(), key);
                assert_eq!(widget.frame.unwrap().position.0, 600 - 120 - 24);
            } else {
                rt.cancel_pointer();
                rt.frame(0.);
                assert!(rt.shared_window_keys().is_empty());
            }
        }
    }

    #[test]
    fn dragging_a_header_or_bookmark_out_and_docking_again_keeps_one_vm() {
        for (source, zoom, drop_x) in [
            (
                "island-pane-item/content-dialog/content-header",
                100.0,
                1220.0,
            ),
            ("island-bookmark-item", 130.0, 1220.0),
            (
                "island-pane-item/content-dialog/content-header",
                100.0,
                1178.0,
            ),
        ] {
            let mut rt = runtime();
            rt.state.ui_size = zoom;
            if source == "island-bookmark-item" {
                minimize(&mut rt.state, "item");
            }
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let run = crate::view::widget::run_scope(&rt.state, "item").unwrap();
            let ([left, top, w, h], _) = rt
                .presented(source)
                .unwrap_or_else(|| panic!("missing {source}"));
            let (x, y) = (left + 20.0_f32.min(w / 2.0), top + h / 2.0);
            rt.pointer_down(x, y);
            rt.pointer_move(drop_x, y);
            rt.frame(0.0);
            rt.pointer_up(drop_x, y);
            rt.frame(0.0);
            assert_eq!(rt.shared_window_keys().len(), 1, "{source}");
            assert!(rt.find("widget-item").is_none());
            let key = rt.shared_window_keys()[0].to_owned();
            rt.with_window(&key, |window| {
                window.frame(0.0);
                assert!(window.find("widget-item").is_some());
                assert!(window.find("island-edit-item").is_none());
                press(window, "island-more-item");
                assert!(window.find("island-ask").is_some());
                press(window, "widget-dock");
            })
            .unwrap();
            rt.frame(0.0);
            assert!(rt.state.island_dock.windows.is_empty());
            assert!(rt.find("widget-item").is_some());
            assert_eq!(crate::view::widget::run_scope(&rt.state, "item"), Some(run));
        }
    }

    fn press(rt: &mut rune::Runtime<State>, button: &str) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt
            .find(button)
            .unwrap_or_else(|| panic!("missing {button}"));
        let (width, height) = rt.viewport();
        assert!(x >= 0.0 && x < width && y >= 0.0 && y < height, "{button}");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    #[test]
    fn bots_can_leave_from_the_header_or_bookmark_and_return_as_one_list() {
        for (source, zoom) in [("bot-panel-header", 100.0), ("sidebar-restore", 130.0)] {
            let mut rt = runtime();
            rt.state.ui_size = zoom;
            rt.state.bots = vec![json!({"id":"first","name":"First","pinned":true})];
            if source == "sidebar-restore" {
                press(&mut rt, "sidebar-minimize");
            }
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let ([x, y, _, h], _) = rt.presented(source).unwrap();
            let y = y + h * 0.5;
            rt.pointer_down(x + 20.0, y);
            rt.pointer_move(1220.0, y);
            rt.frame(0.0);
            rt.pointer_up(1220.0, y);
            rt.frame(0.0);
            assert!(detached(&rt.state, BOT), "{source}");
            assert!(rt.find("bot-panel-header").is_none());
            press(&mut rt, "sidebar-restore");
            assert_eq!(rt.shared_window_keys().len(), 1);
            let key = rt.shared_window_keys()[0].to_owned();
            rt.with_window(&key, |w| {
                press(w, "bot-first");
                assert_eq!(w.state.selected.as_deref(), Some("first"));
                w.update(|s, _| dock(s, BOT));
            })
            .unwrap();
            rt.frame(0.0);
            assert!(rt.shared_window_keys().is_empty());
            assert!(rt.find("bot-first").is_some());
            assert!(rt.find("sidebar-restore").is_none());
        }
    }

    #[test]
    fn collaboration_list_detaches_and_reopens_its_own_rows_and_menus() {
        let mut rt = runtime();
        rt.state.bots = vec![
            json!({"id":"first","name":"First"}),
            json!({"id":"second","name":"Second"}),
            json!({"id":"project","name":"Project","room_mode":"commander",
                "members":["first","second"],"coordination":{"commander":"first"}}),
        ];
        show(&mut rt.state, COLLAB);
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let ([x, y, _, height], _) = rt.presented("rooms-header").unwrap();
        let y = y + height / 2.;
        rt.pointer_down(x + 20., y);
        rt.pointer_move(1220., y);
        rt.frame(0.);
        rt.pointer_up(1220., y);
        rt.frame(0.);
        assert!(detached(&rt.state, COLLAB) && !detached(&rt.state, BOT));
        assert!(rt.find("rooms-header").is_none());
        let key = rt.shared_window_keys()[0].to_owned();
        rt.with_window(&key, |w| {
            press(w, "bot-project");
            assert_eq!(w.state.selected.as_deref(), Some("project"));
            assert!(w.find("bot-first").is_none());
            let (x, y) = w.find("bot-project").unwrap();
            w.secondary_down(x, y);
            w.secondary_up(x, y);
            w.frame(0.);
            assert!(w.find("bot-menu-pin").is_some());
        })
        .unwrap();
        rt.frame(0.);
        assert!(rt.find("bot-menu-pin").is_none());
        rt.state.panel = None;
        for (button, mode) in [("rooms-minimize", Mode::Icon), ("widget-face", Mode::Full)] {
            let key = rt.shared_window_keys()[0].to_owned();
            rt.with_window(&key, |w| press(w, button)).unwrap();
            rt.frame(0.);
            assert_eq!(rt.state.island_dock.windows[COLLAB].mode, mode);
            assert_eq!(rt.shared_window_keys().len(), 1);
        }
        let key = rt.shared_window_keys()[0].to_owned();
        rt.with_window(&key, |w| {
            press(w, "island-more-collaboration");
            press(w, "widget-dock");
        })
        .unwrap();
        rt.frame(0.);
        assert!(rt.shared_window_keys().is_empty());
        assert!(rt.find("rooms-header").is_some() && rt.find("bot-project").is_some());
    }

    #[test]
    fn detached_collaboration_creation_belongs_to_its_list() {
        let (mut rt, key) = opened(
            |s| {
                s.bots = vec![
                    json!({"id":"first","name":"First","working":true}),
                    json!({"id":"second","name":"Second"}),
                    json!({"id":"room","name":"Work","room_mode":"commander",
                        "members":["first","second"]}),
                ];
            },
            COLLAB,
        );
        assert!(matches!(Live::for_pane(&rt.state, COLLAB), Live::Idle));
        rt.state.bots[2]["working"] = json!(true);
        assert!(matches!(Live::for_pane(&rt.state, COLLAB), Live::Working));
        rt.with_window(&key, |w| press(w, "rooms-new")).unwrap();
        rt.update(|s, tx| {
            popout::poll(s, 0., tx);
        });
        rt.frame(0.);
        assert_eq!(rt.state.panel.as_deref(), Some("room"));
        assert!(rt.state.popouts.child(Some(&key)).is_some());
        assert!(!rt.state.popouts.shades_main());
    }

    #[test]
    fn a_detached_list_reuses_faces_without_a_workbench_frame() {
        let mut rt = runtime();
        rt.update(|s, tx| {
            s.bots = vec![json!({"id":"bot1","name":"Project","avatar_shape":"shape_02"})];
            open(s, BOT, tx);
        });
        rt.frame(0.0);
        let key = rt.shared_window_keys()[0].to_owned();
        rt.with_window(&key, |w| {
            let face_path = |w: &rune::Runtime<State>| {
                w.elements()
                    .iter()
                    .find(|e| e.key.as_deref() == Some("character-head"))
                    .unwrap()
                    .path
                    .clone()
            };
            w.frame(0.0);
            let first = face_path(w);
            for unread in [true, false, true] {
                w.update(|s, _| s.bots[0]["unread"] = json!(unread));
                w.frame(0.0);
                assert_eq!(first, face_path(w));
            }
        })
        .unwrap();
    }

    #[test]
    fn the_smallest_detached_usage_widget_keeps_its_filters_and_window_keys_in_view() {
        for zoom in [80., 100., 130.] {
            let (mut rt, key) = opened(
                |s| {
                    crate::fixtures::usage(s);
                    s.ui_size = zoom;
                    s.usage.report["scanning"] = json!(true);
                },
                USAGE,
            );
            rt.with_window(&key, |w| {
                w.set_viewport((280., 600.), 1.);
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                let (x, y) = w.find("usage-page-storage").unwrap();
                w.pointer_move(x, y);
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                for (key, parent) in [
                    ("usage-page-storage", "usage-widget-header"),
                    ("usage-minimize", "usage-widget-header"),
                    ("usage-range-0", "usage-ranges"),
                    ("usage-export-csv", "usage-toolbar"),
                ] {
                    let [x, y, width, height] = w.presented(key).unwrap().0;
                    let [left, top, pw, ph] = w.presented(parent).unwrap().0;
                    assert!(
                        x >= left - 0.5
                            && y >= top - 0.5
                            && x + width <= left + pw + 0.5
                            && y + height <= top + ph + 0.5,
                        "{zoom}% {key} {:?} in {:?}",
                        w.presented(key),
                        w.presented(parent)
                    );
                }
            })
            .unwrap();
        }
    }

    #[test]
    fn a_bot_intro_fits_the_smallest_desktop_list_at_both_zooms() {
        for zoom in [80.0, 130.0] {
            let mut rt = runtime();
            rt.update(|s, tx| {
                crate::fixtures::bot_intro(s);
                s.bots.retain(|bot| bot["id"] == "fixture-work");
                s.ui_size = zoom;
                open(s, BOT, tx);
            });
            rt.frame(0.0);
            let key = rt.shared_window_keys()[0].to_owned();
            rt.with_window(&key, |w| {
                let size = (280.0, 240.0);
                w.set_viewport(size, 1.0);
                w.set_titlebar_inset(32.0);
                w.frame(0.0);
                w.settle_all();
                w.frame(0.0);
                let (x, y) = w.find("bot-avatar-fixture-work").unwrap();
                w.pointer_move(x, y);
                for _ in 0..32 {
                    w.frame(1.0 / 60.0);
                }
                w.settle_all();
                w.frame(0.0);
                let ([_, top, _, _], _) = w.presented("bot-panel").unwrap();
                for key in [
                    "bot-intro-peek",
                    "bot-intro-header-fixture-work",
                    "bot-intro-body-fixture-work",
                    "bot-intro-text",
                ] {
                    let (bounds @ [x, y, width, height], _) = w.presented(key).unwrap();
                    assert!(
                        x >= 0.0 && y >= top && x + width <= size.0 && y + height <= size.1,
                        "{zoom}% {key} {bounds:?}"
                    );
                }
                let (x, y) = w.find("bot-intro-body-fixture-work").unwrap();
                w.pointer_move(x, y);
                w.frame(0.);
                w.wheel(x, y, -400.);
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                let ([_, y, _, h], _) = w.presented("bot-intro-work-2").unwrap();
                let ([_, top, _, height], _) = w.presented("bot-intro-body-fixture-work").unwrap();
                assert!(
                    y >= top && y + h <= top + height + 0.5,
                    "{zoom}% last row {y} + {h}, body {top} + {height}"
                );
            })
            .unwrap();
            rt.frame(0.0);
            assert!(rt.find("bot-intro-peek").is_none());
        }
    }

    #[test]
    fn desktop_bots_and_both_github_widgets_keep_their_own_access_and_lifetime() {
        let mut rt = runtime();
        let personal = "fixture-github";
        let team = "team-github-shared";
        rt.update(|s, tx| {
            crate::fixtures::member_team_github_coexists(s);
            for id in [BOT, personal, team] {
                open(s, id, tx);
            }
        });
        rt.frame(0.0);
        assert_eq!(rt.shared_window_keys().len(), 3);
        for id in [personal, team] {
            let key = rt.state.island_dock.window(id).unwrap().key().to_owned();
            rt.with_window(&key, |w| {
                w.frame(0.0);
                assert!(w.find(&format!("island-refresh-{id}")).is_none());
                assert!(w.find(&format!("island-repositories-{id}")).is_none());
                press(w, &format!("island-more-{id}"));
                assert!(w.find(&format!("island-refresh-{id}")).is_some());
                assert!(w.find("widget-dock").is_some());
                assert_eq!(w.find("island-delete").is_some(), id == personal);
                assert!(w.find("widget-island").is_some());
                assert_eq!(
                    w.find(&format!("island-repositories-{id}")).is_some(),
                    id == personal
                );
                assert!(w.find("bot-panel-header").is_none());
                press(w, &format!("island-more-{id}"));
            })
            .unwrap();
        }
        rt.update(|s, _| {
            s.islands.retain(|item| item["id"] != team);
            super::sync(s);
        });
        rt.frame(0.0);
        assert!(!detached(&rt.state, team));
        assert!(detached(&rt.state, personal));
        assert!(detached(&rt.state, BOT));
        assert_eq!(rt.shared_window_keys().len(), 2);
    }

    #[test]
    fn one_pull_reader_follows_the_widget_that_selected_the_next_pull() {
        let mut rt = runtime();
        rt.update(|s, tx| {
            crate::fixtures::member_team_github_coexists(s);
            open(s, "fixture-github", tx);
            open(s, "team-github-shared", tx);
        });
        rt.frame(0.);
        for (id, repo) in [
            ("fixture-github", "org/genmubot"),
            ("team-github-shared", "team/wiki"),
            ("fixture-github", "org/genmubot"),
        ] {
            let widget = rt.state.island_dock.window(id).unwrap().key().to_owned();
            rt.with_window(&widget, |w| {
                w.update(|s, _| {
                    crate::view::connector_widget::pull::open(
                        s,
                        id,
                        &json!({"repo":repo, "number":21}),
                    );
                });
                w.frame(0.);
            })
            .unwrap();
            rt.frame(0.);
            let reader = rt.state.popouts.panel().expect("reader");
            assert_eq!(
                rt.state.popouts.child(Some(&widget)).unwrap().key(),
                reader.key()
            );
            assert_eq!(rt.shared_window_keys().len(), 3);
            assert!(rt.find("pull-card").is_none());
        }
    }

    fn painted_face(w: &rune::Runtime<State>, key: &str) -> Option<(f32, f32, [f32; 4])> {
        let [x, y, width, height] = w
            .presented(key)
            .unwrap_or_else(|| panic!("missing {key}"))
            .0;
        w.instances
            .iter()
            .find(|i| {
                i.params[1] != rune::render::KIND_GLYPH
                    && i.rect
                        .iter()
                        .zip([x, y, width, height])
                        .all(|(a, b)| (a - b).abs() < 0.5)
            })
            .map(|face| (width, height, face.radii))
    }

    #[test]
    fn bot_minimize_stays_painted_when_leaving_the_sidebar_and_after_restore() {
        let mut rt = runtime();
        let check = |rt: &mut rune::Runtime<State>, x, y| {
            rt.pointer_move(x, y);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let face = painted_face(rt, "sidebar-minimize").expect("visible minimize");
            assert_eq!(Some(face), painted_face(rt, "new-bot"));
            // A restored pane can move to the next column. Its controls stay together.
            let [add, top, width, _] = rt.presented("new-bot").unwrap().0;
            let [left, y, ..] = rt.presented("sidebar-minimize").unwrap().0;
            assert_eq!((left, y), (add + width + 2., top));
        };
        check(&mut rt, 900., 350.);
        check(&mut rt, 60., 60.);
        check(&mut rt, 900., 350.);
        press(&mut rt, "sidebar-minimize");
        assert!(rt.find("sidebar-minimize").is_none());
        press(&mut rt, "sidebar-restore");
        check(&mut rt, 900., 350.);
    }

    #[test]
    fn detached_header_actions_match_their_siblings_in_size_and_corner_radius() {
        use crate::{fixtures, view::space};
        for (setup, id, primaries, minimize) in [
            (
                fixtures::calendar_widget as fn(&mut State),
                "fixture-calendar",
                &[][..],
                "island-minimize-fixture-calendar",
            ),
            (
                fixtures::notion_widget,
                "fixture-notion",
                &[][..],
                "island-minimize-fixture-notion",
            ),
            (fixtures::shelf, USAGE, &[][..], "usage-minimize"),
            (
                fixtures::widgets,
                "fixture-widget",
                &[][..],
                "island-minimize-fixture-widget",
            ),
            (
                fixtures::github_widget,
                "fixture-github",
                &[][..],
                "island-minimize-fixture-github",
            ),
            (
                fixtures::mail_inbox,
                "fixture-mail",
                &["mail-write"][..],
                "mail-minimize",
            ),
            (
                |s| fixtures::space(s, "mine"),
                space::BOOKMARK,
                &["space-search", space::ADD][..],
                "space-minimize",
            ),
            (
                fixtures::bot_list,
                COLLAB,
                &["rooms-search", "rooms-new"][..],
                "rooms-minimize",
            ),
            (
                fixtures::bot_list,
                BOT,
                &["sidebar-search", "new-bot"][..],
                "sidebar-minimize",
            ),
        ] {
            let (mut rt, key) = opened(setup, id);
            rt.with_window(&key, |w| {
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                let more = format!("island-more-{id}");
                let expected = (28., 28., [crate::theme::radius::MD; 4]);
                assert!(w.find(&format!("island-dock-{id}")).is_none());
                assert!(w.find(&format!("island-chrome-{id}")).is_some());
                for &primary in primaries {
                    assert_eq!(painted_face(w, primary), Some(expected), "{id} {primary}");
                }
                assert_eq!(painted_face(w, minimize), Some(expected), "{id} at rest");
                assert_eq!(painted_face(w, &more), None, "{id} menu at rest");
                w.pointer_move(60., 60.);
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                let shape = |key: &str| {
                    painted_face(w, key).unwrap_or_else(|| panic!("missing face for {key}"))
                };
                if id == USAGE {
                    assert!(
                        w.find("usage-page-usage").is_some()
                            && w.find("usage-page-storage").is_some()
                    );
                }
                let mut chain: Vec<&str> = primaries.to_vec();
                chain.push(more.as_str());
                chain.push(minimize);
                let [mut x, y, ..] = w.presented(chain[0]).unwrap().0;
                assert_eq!(shape(chain[0]), expected, "{id} {}", chain[0]);
                for &button in &chain[1..] {
                    assert_eq!(shape(button), expected, "{id} {button}");
                    let [left, top, ..] = w.presented(button).unwrap().0;
                    assert_eq!((left - x, top), (expected.0 + 2., y), "{id}: {button}");
                    x = left;
                }
                for hidden in [
                    "widget-dock",
                    "mail-assistant",
                    "mail-refresh",
                    "space-recent",
                    "island-repositories-fixture-github",
                    "island-refresh-fixture-calendar",
                    "island-refresh-fixture-notion",
                    "island-refresh-fixture-widget",
                    "island-refresh-fixture-github",
                ] {
                    assert!(w.find(hidden).is_none(), "{id} {hidden}");
                }
                assert_eq!(w.find("new-bot").is_some(), id == BOT, "{id}");
                assert_eq!(w.find(space::ADD).is_some(), id == space::BOOKMARK, "{id}");
                press(w, &more);
                // Space, Notion and a Bot's own widget have no status for an island.
                let silent = matches!(id, space::BOOKMARK | "fixture-notion" | "fixture-widget");
                for (key, rows) in [("widget-dock", 1), ("widget-island", usize::from(!silent))] {
                    assert_eq!(
                        w.elements()
                            .iter()
                            .filter(|el| el.key.as_deref() == Some(key))
                            .count(),
                        rows,
                        "{id}: {key}"
                    );
                }
                for key in ["island-popout", "island-layouts", "island-collapse-all"] {
                    assert!(w.find(key).is_none(), "{id}: {key}");
                }
                match id {
                    BOT => assert!(w.find("bot-add-new").is_none()),
                    space::BOOKMARK => assert!(w.find("space-new-folder").is_none()),
                    "fixture-mail" => {
                        assert!(w.find("mail-assistant").is_some());
                        assert!(w.find("mail-refresh").is_some());
                    }
                    "fixture-github" => {
                        assert!(w.find("island-refresh-fixture-github").is_some());
                        assert!(w.find("island-repositories-fixture-github").is_some());
                    }
                    "fixture-widget" => {
                        assert!(w.find("island-refresh-fixture-widget").is_some());
                        assert!(w.find("island-ask").is_some());
                    }
                    "fixture-notion" | "fixture-calendar" => {
                        assert!(w.find(&format!("island-refresh-{id}")).is_some());
                        assert!(w.find("island-rename").is_some());
                    }
                    USAGE | COLLAB => assert!(w.find("island-rename").is_none()),
                    _ => unreachable!(),
                }
                press(w, "widget-dock");
            })
            .unwrap();
            rt.frame(0.);
            assert!(!detached(&rt.state, id));
            assert!(rt.state.island_dock.popup.is_none());
            assert!(rt.state.panel.is_none(), "{id}: {:?}", rt.state.panel);
        }
    }

    #[test]
    fn a_detached_mail_filter_lifts_locally_and_cancels_on_focus_loss() {
        let (mut rt, mail) = opened(crate::fixtures::mail_inbox, "fixture-mail");
        rt.with_window(&mail, |w| {
            w.window_focus(true);
            w.frame(0.);
            w.settle_all();
            w.frame(0.);
            let (x, y) = w.find("mail-filter-All").unwrap();
            w.pointer_down(x, y);
            w.frame(0.);
            w.settle_all();
            w.frame(0.);
            let wide = w.presented("tab-lens").unwrap().0[2];
            let (x, y) = w.find("mail-filter-Starred").unwrap();
            w.pointer_move(x, y);
            w.frame(0.);
            // The first dragged frame must already cover the intended drop target.
            let lens = w.presented("tab-lens").unwrap().0;
            assert!(lens[2] < wide);
            assert!((lens[0] + lens[2] * 0.5 - x).abs() < 2.);
        })
        .unwrap();
        rt.frame(0.);
        assert!(rt.presented("tab-lens").is_none());
        rt.with_window(&mail, |w| {
            w.window_focus(false);
            w.frame(0.);
            w.settle_all();
            w.frame(0.);
            assert!(w.state.lens.is_none());
            assert!(w.presented("tab-lens").is_none());
            assert_eq!(
                w.presented("selection-mail-filters").unwrap().0,
                w.presented("mail-filter-All").unwrap().0
            );
        })
        .unwrap();
    }

    #[test]
    fn closing_a_detached_search_or_menu_leaves_the_focus_on_its_key() {
        use crate::{fixtures, view::space};
        let (mut rt, key) = opened(|s| fixtures::space(s, "mine"), space::BOOKMARK);
        // The message box of the main window has the keyboard too: every window has its own focus.
        rt.update(|s, _| s.composer.focused = true);
        rt.frame(0.);
        rt.with_window(&key, |w| {
            for name in ["space-search", space::ADD] {
                press(w, name);
                if name == space::ADD {
                    w.key(rune::KeyEvent::from(rune::Key::Escape));
                    w.frame(0.);
                } else {
                    press(w, name);
                }
                let focused = w.elements().into_iter().find(|e| e.focused);
                assert_eq!(focused.unwrap().key.as_deref(), Some(name));
            }
        })
        .unwrap();
        assert!(rt.state.composer.focused);
    }

    #[test]
    fn desktop_more_keeps_the_mailbox_and_folder_that_opened_it() {
        use crate::{fixtures, mail_operations::MailAction, view::space};
        let (mut rt, mail) = opened(fixtures::mail_inbox, "fixture-mail");
        rt.with_window(&mail, |w| {
            press(w, "island-more-fixture-mail");
            w.state.mail.activate(Some("another-inbox".into()));
            press(w, "mail-refresh");
            assert!(matches!(
                w.state.mail.actions.back(),
                Some(MailAction::Refresh { scope, .. }) if scope.island == "fixture-mail"
            ));
            assert!(w.state.panel.is_none() && w.state.island_dock.popup.is_none());
        })
        .unwrap();

        for folder in ["", "mine"] {
            let (mut rt, space) = opened(|s| fixtures::space(s, folder), space::BOOKMARK);
            rt.with_window(&space, |w| {
                w.frame(0.);
                assert_eq!(w.find(space::ADD).is_some(), folder == "mine");
                assert!(w.find("space-recent").is_none());
                press(w, "island-more-space");
                assert!(w.find("widget-dock").is_some());
                press(w, "island-more-space");
                if folder.is_empty() {
                    press(w, "space-item-recent");
                    assert!(w.state.panel.is_none());
                } else {
                    press(w, space::ADD);
                    assert!(w.find("space-new-folder").is_some());
                    assert!(w.find("widget-dock").is_none());
                }
                assert!(w.state.island_dock.popup.is_none());
            })
            .unwrap();
        }
    }

    #[test]
    fn detached_panes_share_the_background_and_keep_menus_beside_their_controls() {
        let mut rt = runtime();
        rt.update(|s, tx| {
            crate::fixtures::github_widget(s);
            s.colour_theme = "#8494FF".into();
            open(s, "fixture-github", tx);
            open(s, BOT, tx);
        });
        rt.frame(0.);
        for (mode, zoom) in [
            ("flow", 100.),
            ("solid", 100.),
            ("clay", 130.),
            ("flow", 130.),
        ] {
            rt.update(|s, _| {
                s.glass_mode = mode.to_owned();
                s.ui_size = zoom;
            });
            rt.frame(0.);
            for id in [BOT, "fixture-github"] {
                let widget = rt.state.island_dock.window(id).unwrap().key().to_owned();
                rt.with_window(&widget, |w| {
                    w.frame(0.);
                    w.settle_all();
                    w.frame(0.);
                    let has = |key| w.elements().iter().any(|e| e.key.as_deref() == Some(key));
                    assert_eq!(has("aurora-0"), mode == "flow", "{id} {mode}");
                    assert!(has("page"));
                })
                .unwrap();
            }
            let widget = rt
                .state
                .island_dock
                .window("fixture-github")
                .unwrap()
                .key()
                .to_owned();
            for button in [
                "island-more-fixture-github",
                "island-repositories-fixture-github",
            ] {
                rt.with_window(&widget, |w| {
                    press(w, "island-more-fixture-github");
                    if button == "island-repositories-fixture-github" {
                        press(w, button);
                    }
                })
                .unwrap();
                rt.frame(0.);
                assert!(rt.find("menu-layer").is_none());
                rt.with_window(&widget, |w| {
                    w.settle_all();
                    w.frame(0.);
                    let rect = |key| {
                        w.elements()
                            .into_iter()
                            .find(|e| e.key.as_deref() == Some(key))
                            .unwrap()
                            .rect
                    };
                    let [x, y, width, _] = rect("workbench-menu");
                    let [bx, by, bw, bh] = rect("island-more-fixture-github");
                    assert!(x >= 0. && x + width <= w.viewport().0 + 1.);
                    assert!(
                        x < bx + bw && x + width > bx && (y - by - bh).abs() < 14.,
                        "{button}: {x} {y} vs {bx} {by}"
                    );
                    w.key(rune::KeyEvent {
                        key: rune::Key::Escape,
                        mods: Default::default(),
                    });
                    w.frame(0.);
                    assert!(w.state.panel.is_none());
                })
                .unwrap();
            }
        }
    }

    #[test]
    fn widget_and_card_windows_follow_the_systems_contrast_and_transparency_settings() {
        let (mut rt, widget) = opened(crate::fixtures::github_widget, "fixture-github");
        rt.update(|s, tx| {
            s.colour_theme = "#8494FF".into();
            s.panel = Some("appearance".into());
            popout::poll(s, 0., tx);
        });
        rt.frame(0.);
        let settings = rt.state.popouts.panel().unwrap().key().to_owned();
        for window in [widget, settings] {
            rt.with_window(&window, |w| {
                let shows_through = |w: &mut rune::Runtime<State>| {
                    w.frame(0.);
                    w.settle_all();
                    w.frame(0.);
                    let light = w
                        .elements()
                        .iter()
                        .any(|e| e.key.as_deref() == Some("aurora-0"));
                    let lens = w
                        .instances
                        .iter()
                        .any(|i| i.params[1] == rune::render::KIND_EFFECT);
                    light || lens
                };
                assert!(shows_through(w));
                w.set_system_increased_contrast(true);
                assert!(!shows_through(w));
                w.set_system_increased_contrast(false);
                assert!(shows_through(w));
                w.set_system_reduced_transparency(true);
                assert!(!shows_through(w));
                w.set_system_reduced_transparency(false);
                assert!(shows_through(w));
                assert_eq!(w.state.glass_mode, "flow");
            })
            .unwrap();
        }
    }

    #[test]
    fn detached_widget_dialogs_keep_the_open_card_and_its_draft() {
        let (mut rt, widget) = opened(crate::fixtures::github_widget, "fixture-github");
        rt.update(|s, tx| {
            s.panel = Some("appearance".into());
            s.edits
                .insert("custom-solid".into(), rune::TextEdit::new("#123456"));
            popout::poll(s, 0., tx);
        });
        rt.frame(0.);
        let settings = rt.state.popouts.panel().unwrap().key().to_owned();
        for (action, cancel) in [
            ("island-rename", "island-popup-close"),
            ("island-icon", "island-popup-close"),
            ("island-delete", "island-popup-close"),
        ] {
            rt.with_window(&widget, |w| {
                press(w, "island-more-fixture-github");
                w.settle_all();
                w.frame(0.);
                press(w, action);
            })
            .unwrap();
            rt.frame(0.);
            assert_eq!(rt.state.panel.as_deref(), Some("appearance"), "{action}");
            assert_eq!(rt.state.popouts.panel().unwrap().key(), settings);
            rt.with_window(&widget, |w| {
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                press(w, cancel);
            })
            .unwrap();
            rt.frame(0.);
            assert!(rt.state.island_dock.popup.is_none());
            assert_eq!(rt.state.edits["custom-solid"].text, "#123456");
            assert_eq!(rt.state.popouts.panel().unwrap().key(), settings);
        }
    }

    #[test]
    fn mailbox_questions_belong_to_the_detached_pane_beside_a_card() {
        let (mut rt, widget) = opened(crate::fixtures::mail_inbox, "fixture-mail");
        rt.update(|s, tx| {
            s.panel = Some("appearance".into());
            popout::poll(s, 0., tx);
        });
        rt.frame(0.);
        let card = rt.state.popouts.panel().unwrap().key().to_owned();
        for action in ["mail-assistant", "island-delete"] {
            rt.with_window(&widget, |w| {
                press(w, "island-more-fixture-mail");
                press(w, action);
            })
            .unwrap();
            rt.frame(0.);
            assert_eq!(rt.state.panel.as_deref(), Some("appearance"), "{action}");
            assert!(rt.find("mail-confirm-cancel").is_none());
            rt.with_window(&widget, |w| {
                press(w, "mail-confirm-cancel");
            })
            .unwrap();
            rt.frame(0.);
            assert!(!rt.state.mail.confirming());
            assert_eq!(rt.state.popouts.panel().unwrap().key(), card);
        }
    }

    #[test]
    fn widget_menus_preserve_an_open_settings_window_and_its_page() {
        let (mut rt, widget) = opened(crate::fixtures::github_widget, "fixture-github");
        rt.update(|s, tx| {
            s.panel = Some("appearance".into());
            s.glass_mode = "solid".into();
            s.edits
                .insert("custom-solid".into(), rune::TextEdit::new("#123456"));
            popout::poll(s, 0., tx);
        });
        rt.frame(0.);
        let settings = rt.state.popouts.panel().unwrap().key().to_owned();
        for button in [
            "island-more-fixture-github",
            "island-repositories-fixture-github",
        ] {
            rt.with_window(&widget, |w| {
                press(w, "island-more-fixture-github");
                if button == "island-repositories-fixture-github" {
                    press(w, button);
                }
                w.settle_all();
                w.frame(0.);
                assert!(w.find("workbench-menu").is_some());
            })
            .unwrap();
            rt.frame(0.);
            assert_eq!(rt.state.panel.as_deref(), Some("appearance"), "{button}");
            rt.with_window(&settings, |w| {
                w.frame(0.);
                assert!(w.find("settings-page-appearance").is_some());
                assert!(w.find("theme-grid").is_some());
                assert!(w.find("workbench-menu").is_none());
            })
            .unwrap();
            rt.with_window(&widget, |w| {
                w.key(rune::KeyEvent {
                    key: rune::Key::Escape,
                    mods: Default::default(),
                });
                w.frame(0.);
                assert!(w.find("workbench-menu").is_none());
            })
            .unwrap();
            rt.frame(0.);
            assert_eq!(rt.state.panel.as_deref(), Some("appearance"));
            assert_eq!(rt.state.edits["custom-solid"].text, "#123456");
            assert_eq!(rt.state.popouts.panel().unwrap().key(), settings);
        }
        rt.with_window(&widget, |w| press(w, "island-more-fixture-github"))
            .unwrap();
        remove(&mut rt.state, "fixture-github");
        rt.frame(0.);
        assert!(rt.state.island_dock.popup.is_none());
        assert_eq!(rt.state.panel.as_deref(), Some("appearance"));
        assert_eq!(rt.state.popouts.panel().unwrap().key(), settings);
    }

    #[test]
    fn a_card_in_its_own_window_does_not_hold_back_bookmark_previews() {
        for market in [false, true] {
            for own_window in [true, false] {
                let mut rt = runtime();
                rt.update(|s, tx| {
                    crate::fixtures::shelf(s);
                    if market {
                        crate::view::stage::open(s, crate::view::stage::MARKET);
                    } else {
                        s.panel = Some("appearance".into());
                    }
                    if own_window {
                        popout::poll(s, 0., tx);
                    }
                });
                rt.frame(0.);
                rt.settle_all();
                rt.frame(0.);
                let (x, y) = rt.find("island-bookmark-fixture-github").unwrap();
                rt.pointer_move(x, y);
                rt.frame(0.);
                for _ in 0..60 {
                    rt.frame(1. / 60.);
                }
                assert_eq!(
                    rt.find("widget-glance").is_some(),
                    own_window,
                    "market: {market}"
                );
                assert_eq!(glance::shown(&rt.state), own_window, "market: {market}");
                if own_window {
                    let window = rt.state.popouts.top().unwrap().key().to_owned();
                    rt.on_key = Some(crate::view::window_key);
                    rt.key(rune::KeyEvent {
                        key: rune::Key::Escape,
                        mods: Default::default(),
                    });
                    rt.frame(0.);
                    assert!(!glance::shown(&rt.state), "market: {market}");
                    assert_eq!(rt.state.popouts.top().unwrap().key(), window);
                }
            }
        }
    }

    #[test]
    fn previews_go_on_after_a_reply_ended_a_bookmarks_menu() {
        use crate::view::island_dock as dock;
        let ends: [fn(&mut State); 4] = [
            // A page that was asked for before takes its place, such as a new one in Space.
            |s| popout::show(s, "new-bot"),
            // The widget was deleted on another device.
            |s| {
                s.islands.retain(|item| item["id"] != "fixture-mail");
                dock::sync(s);
            },
            // A mailbox opens once it is signed in.
            |s| dock::open_mail(s, "fixture-mail"),
            // The connection was lost.
            dock::reset,
        ];
        for (case, end) in ends.into_iter().enumerate() {
            for card in [None, Some("appearance".to_owned())] {
                let mut rt = runtime();
                rt.update(|s, tx| {
                    crate::fixtures::shelf(s);
                    s.panel = card.clone();
                    popout::poll(s, 0., tx);
                });
                rt.frame(0.);
                rt.settle_all();
                rt.frame(0.);
                let (x, y) = rt.find("island-bookmark-fixture-mail").unwrap();
                rt.secondary_down(x, y);
                rt.secondary_up(x, y);
                rt.frame(0.);
                assert!(rt.find("workbench-menu").is_some());
                rt.update(|s, tx| {
                    // Replies arrive between turns, with the card's page back in place.
                    popout::leave(s, tx.window_key());
                    end(s);
                    popout::poll(s, 0., tx);
                    popout::enter(s, tx.window_key());
                });
                rt.frame(0.);
                assert!(rt.find("workbench-menu").is_none(), "{case}, {card:?}");
                assert!(!covers_content(&rt.state), "{case}, {card:?}");
                let (x, y) = rt.find("island-bookmark-fixture-github").unwrap();
                rt.pointer_move(x, y);
                for _ in 0..60 {
                    rt.frame(1. / 60.);
                }
                assert!(rt.find("widget-glance").is_some(), "{case}, {card:?}");
            }
        }
    }

    #[test]
    fn a_card_in_its_own_window_does_not_keep_a_widget_out_of_the_chat() {
        let mut rt = runtime();
        rt.update(|s, tx| {
            crate::fixtures::shelf(s);
            s.panel = Some("appearance".into());
            popout::poll(s, 0., tx);
        });
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let (x, y) = rt.find("island-bookmark-fixture-github").unwrap();
        let (chat_x, chat_y) = rt.find("composer").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_move(chat_x, chat_y);
        rt.frame(0.);
        assert!(rt.find("dock-drop-indicator").is_some());
        rt.pointer_up(chat_x, chat_y);
        rt.frame(0.);
        assert!(rt.state.selected_references().reply.is_some());
        assert_eq!(rt.state.panel.as_deref(), Some("appearance"));
    }

    #[test]
    fn removing_a_mailbox_beside_a_card_returns_the_keyboard_to_the_rail() {
        let mut rt = runtime();
        rt.set_full_keyboard_access(true);
        rt.update(|s, tx| {
            crate::fixtures::shelf(s);
            s.panel = Some("appearance".into());
            popout::poll(s, 0., tx);
        });
        rt.frame(0.);
        // Even with a desktop copy, deleting from the rail asks next to the trigger.
        rt.update(|s, tx| open(s, "fixture-mail", tx));
        rt.frame(0.);
        let (x, y) = rt.find("island-bookmark-fixture-mail").unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        press(&mut rt, "island-delete");
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        rt.update(|_, tx| tx.focus("mail-confirm-accept", true));
        rt.frame(0.);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.focused && e.key.as_deref() == Some("mail-confirm-accept"))
        );
        rt.key(rune::KeyEvent::from(rune::Key::Text(" ".into())));
        rt.frame(0.);
        assert!(
            rt.state.mail.actions.iter().any(|action| matches!(
                action,
                crate::mail_operations::MailAction::DeleteMailbox(_)
            ))
        );
        rt.update(|s, _| {
            s.mail.confirmation = None;
            s.islands.retain(|item| item["id"] != "fixture-mail");
            super::super::sync(s);
        });
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        assert_eq!(rt.state.panel.as_deref(), Some("appearance"));
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.focused && e.key.as_deref() == Some("island-add"))
        );
    }

    #[test]
    fn renaming_a_widget_grows_for_large_type_and_keeps_the_input_during_a_save() {
        let mut rt = runtime();
        rt.update(|s, tx| {
            s.ui_size = 80.;
            s.font_size = 18.;
            s.island_dock.popup = Some(Popup::Bookmark {
                id: "item".into(),
                from_header: false,
                session: s.backend_session,
                menu: Menu::Actions,
            });
            edit(s, "item", Menu::Rename);
            popout::poll(s, 0., tx);
        });
        rt.frame(0.);
        let window = rt.state.popouts.panel().unwrap().key().to_owned();
        rt.with_window(&window, |w| {
            w.frame(0.);
            w.settle_all();
            w.frame(0.);
            let size = w
                .host
                .window_frame
                .take()
                .and_then(|f| f.size)
                .expect("grow to fit");
            w.set_viewport(size, 1.);
            w.frame(0.);
            w.frame(0.);
            assert!(w.host.window_frame.is_none());
            let [_, y, _, h] = w.presented("island-popup-close").unwrap().0;
            assert!(y + h < w.presented("island-popup").unwrap().0[3]);
            press(w, "island-edit-input");
            w.update(|s, _| s.busy = true);
            w.frame(0.);
            w.ime(rune::Ime::Commit("abc".into()));
            w.frame(0.);
            assert!(w.state.island_dock.input.text.contains("abc"));
            w.key(rune::KeyEvent::from(rune::Key::Enter));
            w.frame(0.);
            assert!(w.state.island_dock.popup.is_some());
        })
        .unwrap();
    }

    #[test]
    fn the_rail_asks_in_the_workbench_beside_a_card_in_its_own_window() {
        use crate::mail_operations::Confirmation;
        fn right_click(rt: &mut rune::Runtime<State>, key: &str) {
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let (x, y) = rt.find(key).unwrap();
            rt.secondary_down(x, y);
            rt.secondary_up(x, y);
        }
        type Ask = fn(&mut rune::Runtime<State>);
        let ask: [(_, Ask, _); 5] = [
            (
                "island-popup",
                |rt| {
                    press(rt, "island-bookmark-fixture-mail");
                    press(rt, "glance-unlink-link-1");
                },
                "island-delete-confirm",
            ),
            ("island-popup", |rt| press(rt, "island-add"), "panel-close"),
            (
                "island-layout-popup",
                |rt| right_click(rt, "island-add"),
                "panel-close",
            ),
            (
                "island-popup",
                |rt| {
                    right_click(rt, "island-bookmark-fixture-github");
                    press(rt, "island-rename");
                },
                "island-popup-close",
            ),
            (
                "mail-confirmation",
                |rt| {
                    right_click(rt, "island-bookmark-fixture-mail");
                    rt.frame(0.);
                    rt.update(|s, _| {
                        // A row of the menu closes it and asks.
                        s.panel = None;
                        close_popup(s);
                        s.mail.activate(Some("fixture-mail".into()));
                        let scope = s.mail.scope();
                        s.mail.confirmation = scope.map(Confirmation::DeleteMailbox);
                    });
                },
                "mail-confirm-cancel",
            ),
        ];
        for (dialog, ask, answer) in ask {
            let mut rt = runtime();
            rt.update(|s, tx| {
                crate::fixtures::shelf(s);
                let folder = s.mail.boxes["fixture-mail"].folder.clone();
                s.island_dock.glance.restore(&json!({
                    "links": [{"id": "link-1", "target": {
                        "kind": "mail", "pane": "fixture-mail", "folder": folder, "filter": "Unread",
                    }}],
                    "stacks": ["mail"],
                }));
                let pull = json!({"repo": "example/studio", "number": 21});
                crate::view::connector_widget::pull::open(s, "fixture-github", &pull);
                let typed = rune::TextEdit::new("Typed in the card");
                s.edits.insert("pull-review-body".into(), typed);
                popout::poll(s, 0., tx);
            });
            let card = rt.state.popouts.panel().unwrap().key().to_owned();
            ask(&mut rt);
            rt.update(|s, tx| _ = popout::poll(s, 0., tx));
            rt.frame(0.);
            assert!(rt.presented(dialog).is_some(), "{answer}");
            let inside = rt.with_window(&card, |w| {
                w.frame(0.);
                w.presented(dialog).is_some()
            });
            assert_eq!(inside, Some(false), "{answer}");
            assert!(glance::link(&rt.state, "link-1").is_some());
            press(&mut rt, answer);
            rt.update(|s, tx| _ = popout::poll(s, 0., tx));
            assert!(rt.state.island_dock.popup.is_none(), "{answer}");
            let removed = glance::link(&rt.state, "link-1").is_none();
            assert_eq!(removed, answer == "island-delete-confirm");
            assert_eq!(rt.state.popouts.panel().unwrap().key(), card, "{answer}");
            assert_eq!(rt.state.edits["pull-review-body"].text, "Typed in the card");
        }
    }

    #[test]
    fn a_menu_beside_a_dialog_in_its_own_window_leaves_nothing_behind() {
        let mut rt = runtime();
        let poll = |rt: &mut rune::Runtime<State>| {
            rt.update(|s, tx| _ = popout::poll(s, 0., tx));
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
        };
        rt.update(|s, _| crate::fixtures::shelf(s));
        press(&mut rt, "island-add");
        poll(&mut rt);
        assert!(rt.state.popouts.panel().is_some());
        let (x, y) = rt.find("island-bookmark-fixture-github").unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        poll(&mut rt);
        assert!(rt.find("workbench-menu").is_some());
        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: Default::default(),
        });
        poll(&mut rt);
        assert!(rt.find("workbench-menu").is_none());
        assert_eq!(rt.state.panel, None);
        assert!(!covers_content(&rt.state));
    }

    #[test]
    fn native_close_cannot_redock_a_widget_under_a_menu_or_a_rename_dialog() {
        let id = "fixture-github";
        let (mut rt, widget) = opened(crate::fixtures::github_widget, id);
        rt.with_window(&widget, |w| {
            w.frame(0.);
            press(w, "island-more-fixture-github");
            w.settle_all();
            w.frame(0.);
            assert!(w.find("workbench-menu").is_some());
        })
        .unwrap();
        rt.request_close_window(&widget);
        rt.with_window(&widget, |w| {
            w.frame(0.);
            assert!(w.find("workbench-menu").is_none());
            press(w, "island-more-fixture-github");
            w.settle_all();
            w.frame(0.);
            press(w, "island-rename");
        })
        .unwrap();
        rt.frame(0.);
        let dialog = rt
            .state
            .popouts
            .child(Some(&widget))
            .expect("rename window")
            .key()
            .to_owned();
        rt.with_window(&dialog, |w| {
            w.frame(0.);
            assert!(w.find("island-popup").is_some());
        })
        .unwrap();
        rt.request_close_window(&widget);
        rt.frame(0.);
        assert!(detached(&rt.state, id));
        assert_eq!(rt.state.popouts.top().unwrap().key(), dialog);
        assert!(rt.find("island-popup").is_none());
        assert!(rt.find("workbench-menu").is_none());
    }

    #[test]
    fn right_clicking_a_widget_field_keeps_its_menu_in_that_window() {
        let (mut rt, widget) = opened(crate::fixtures::mail_inbox, "fixture-mail");
        rt.with_window(&widget, |w| {
            w.window_focus(true);
            w.frame(0.);
            let (x, y) = w.find("mail-search").unwrap();
            w.secondary_down(x, y);
            w.secondary_up(x, y);
            w.frame(0.);
            assert!(w.find("standard-text-menu").is_some());
        })
        .unwrap();
        rt.frame(0.);
        assert!(rt.find("standard-text-menu").is_none());
        assert!(rt.state.popouts.top().is_none());
        rt.request_close_window(&widget);
        rt.with_window(&widget, |w| {
            w.frame(0.);
            assert!(w.find("standard-text-menu").is_none());
            assert!(w.find("mail-search").is_some());
        })
        .unwrap();
        assert!(rt.state.island_dock.window("fixture-mail").is_some());
    }

    #[test]
    fn switching_between_a_bookmark_and_its_detached_header_moves_the_same_menu() {
        let id = "fixture-github";
        let (mut rt, widget) = opened(crate::fixtures::github_widget, id);
        rt.with_window(&widget, |w| w.frame(0.)).unwrap();
        rt.update(|s, _| super::super::open_menu(s, id, None));
        rt.frame(0.);
        assert!(rt.find("workbench-menu").is_some());
        rt.with_window(&widget, |w| {
            w.frame(0.);
            assert!(w.find("workbench-menu").is_none());
            w.update(|s, _| {
                super::super::open_header_menu(s, id);
                s.motion
                    .record_anchor("island-more-fixture-github", [800., 600., 28., 28.]);
            });
            w.settle_all();
            w.frame(0.);
            let [x, y, _, _] = w
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("workbench-menu"))
                .unwrap()
                .rect;
            assert!(x < w.viewport().0 && y < 60.);
            assert!(w.find("island-popout").is_none());
        })
        .unwrap();
        rt.frame(0.);
        assert!(rt.find("menu-layer").is_none());
        rt.update(|s, _| super::super::open_menu(s, id, None));
        rt.frame(0.);
        assert!(rt.find("workbench-menu").is_some());
        rt.window_focus(true);
        rt.window_focus(false);
        rt.frame(0.);
        assert!(rt.find("workbench-menu").is_none());
        assert!(rt.state.island_dock.window(id).is_some());
    }

    #[test]
    fn the_bookmark_of_a_desktop_widget_puts_it_back() {
        let id = "fixture-github";
        let (mut rt, _) = opened(crate::fixtures::github_widget, id);
        rt.update(|s, tx| {
            change_mode(s, id, Mode::Icon, tx);
            super::super::open_menu(s, id, None);
        });
        rt.frame(0.);
        assert!(rt.find("island-popout").is_none());
        press(&mut rt, "widget-dock");
        assert!(!detached(&rt.state, id));
        assert!(is_shown(&rt.state, id));
        assert!(rt.shared_window_keys().is_empty());
        assert!(rt.find("workbench-menu").is_none());
    }

    #[test]
    fn a_widget_that_leaves_for_the_desktop_leaves_no_open_tab() {
        let id = "fixture-github";
        let mut rt = runtime();
        rt.update(|s, _| crate::fixtures::shelf_github(s));
        press(&mut rt, "glance-expand-fixture-github");
        assert!(is_shown(&rt.state, id));
        assert!(rt.find("linked-tab").is_some());
        rt.update(|s, tx| open(s, id, tx));
        rt.frame(0.);
        assert!(detached(&rt.state, id));
        assert!(rt.find("linked-tab").is_none());
    }

    #[test]
    fn losing_a_widget_never_moves_its_open_menu_to_the_main_window() {
        let id = "fixture-github";
        let (mut rt, widget) = opened(crate::fixtures::github_widget, id);
        rt.with_window(&widget, |w| {
            w.frame(0.);
            press(w, "island-more-fixture-github");
            w.settle_all();
            w.frame(0.);
            assert!(w.find("workbench-menu").is_some());
        })
        .unwrap();
        rt.state.island_dock.window(id).unwrap().close();
        rt.frame(0.);
        sync(&mut rt.state);
        rt.frame(0.);
        assert!(rt.state.panel.is_none());
        assert!(rt.find("workbench-menu").is_none());
    }

    #[test]
    fn github_press_opens_one_independent_reader_without_a_workbench_frame() {
        let (mut rt, mut widget) = opened(crate::fixtures::github_widget, "fixture-github");
        let full = WindowPlacement {
            position: (100, 60),
            content_size: (600, 725),
            scale: 1.25,
            ..Default::default()
        };
        rt.with_window(&widget, |w| {
            w.update(|s, tx| {
                placed(s, full, tx);
            })
        })
        .unwrap();
        for button in ["island-minimize-fixture-github", "widget-face"] {
            rt.with_window(&widget, |w| press(w, button)).unwrap();
            rt.frame(0.);
            assert_eq!(rt.shared_window_keys().len(), 1);
            widget = rt.shared_window_keys()[0].to_owned();
        }
        rt.with_window(&widget, |w| {
            w.frame(0.0);
            w.settle_all();
            w.frame(0.0);
            assert_eq!(w.viewport(), full.logical_content_size());
            let [x, y, width, height] = w
                .elements()
                .into_iter()
                .find(|e| {
                    e.text
                        .as_deref()
                        .is_some_and(|t| t.starts_with("Tidy the example scripts"))
                })
                .expect("PR headline")
                .rect;
            let (x, y) = (x + width / 2., y + height / 2.);
            w.pointer_down(x, y);
            w.pointer_up(x, y);
            w.frame(0.0);
            assert_eq!(
                w.state.panel.as_deref(),
                Some(crate::view::connector_widget::pull::CARD)
            );
            assert!(w.find("pull-card").is_none());
        })
        .unwrap();
        let reader = rt
            .state
            .popouts
            .panel()
            .expect("reader window")
            .key()
            .to_owned();
        assert_eq!(
            rt.state
                .popouts
                .child(Some(&widget))
                .map(rune::WindowHandle::key),
            Some(reader.as_str())
        );
        rt.with_window(&reader, |w| {
            w.frame(0.0);
            assert!(w.find("pull-card").is_some());
            assert!(
                w.elements()
                    .iter()
                    .any(|e| e.text.as_deref().is_some_and(|t| t.contains("#30")))
            );
            w.secondary_down(230., 21.);
            w.secondary_up(230., 21.);
            w.frame(0.0);
            assert!(w.find("pull-card").is_some());
            assert!(w.find("menu-layer").is_some());
            w.key(rune::KeyEvent {
                key: rune::Key::Escape,
                mods: Default::default(),
            });
            w.frame(0.0);
            assert!(w.find("menu-layer").is_none());
            assert!(w.find("pull-card").is_some());
            w.window_focus(true);
            w.secondary_down(230., 21.);
            w.secondary_up(230., 21.);
            w.frame(0.);
            assert!(w.find("menu-layer").is_some());
            w.window_focus(false);
            w.frame(0.);
            assert!(w.find("menu-layer").is_none());
            assert!(w.find("pull-card").is_some());
        })
        .unwrap();
        rt.frame(0.0);
        assert!(rt.find("pull-card").is_none() && rt.find("modal-shade").is_none());
        rt.with_window(&reader, |w| press(w, "pull-card-close"))
            .unwrap();
        rt.frame(0.0);
        assert_eq!(rt.shared_window_keys(), [widget.as_str()]);
        assert!(rt.state.panel.is_none());
    }

    #[test]
    fn a_narrow_bot_widget_fits_the_entire_move_submenu() {
        for zoom in [100., 130.] {
            let (mut rt, key) = opened(
                |s| {
                    crate::fixtures::bot_list(s);
                    s.ui_size = zoom;
                },
                BOT,
            );
            rt.with_window(&key, |w| {
                w.set_viewport((280., 695.), 1.);
                w.frame(0.);
                w.settle_all();
                let (x, y) = w.find("bot-fixture-coder").unwrap();
                w.secondary_down(x, y);
                w.secondary_up(x, y);
                press(w, "bot-menu-move");
                w.settle_all();
                w.frame(0.);
                for key in ["workbench-submenu", "bot-group-name", "bot-group-create"] {
                    let [x, y, width, height] = w.presented(key).unwrap().0;
                    assert!(
                        x >= 0.
                            && y >= 0.
                            && width > 0.
                            && height > 0.
                            && x + width <= w.viewport().0
                            && y + height <= w.viewport().1,
                        "{key} zoom {zoom}: {x} {y} {width} {height}"
                    );
                }
                press(w, "bot-group-name");
                w.paste("Design");
                w.frame(0.);
                assert_eq!(w.state.bot_menu.group_name.text, "Design");
                press(w, "bot-group-create");
                assert_eq!(
                    w.state.bot_menu.pending_group.as_ref().unwrap().bot,
                    "fixture-coder"
                );
            })
            .unwrap();
        }
    }

    #[test]
    fn desktop_bot_rows_route_only_visible_work_and_keep_menus_in_the_list() {
        let mut rt = runtime();
        rt.update(|s, tx| {
            s.bots = vec![
                json!({"id":"home","name":"Home","main":true}),
                json!({"id":"team","name":"Team","team":{"role":"member","private":true}}),
            ];
            s.select_bot("home".into());
            s.composer = TextEdit::new("unfinished");
            open(s, BOT, tx);
        });
        rt.frame(0.0);
        let key = rt.shared_window_keys()[0].to_owned();
        rt.update(|s, _| {
            s.bots[1]["pending_actions"] = json!(1);
            s.waiting = vec![
                json!({"id":"hidden","bot_id":"team","thread":"other","can_decide":false}),
                json!({"id":"mine","bot_id":"team","thread":"review","connector":"question"}),
            ];
        });
        rt.with_window(&key, |w| {
            w.frame(0.0);
            assert!(w.find("waiting-tray-item-hidden").is_none());
            press(w, "waiting-tray-item-mine");
            assert_eq!(w.state.selected.as_deref(), Some("team"));
            assert_eq!(w.state.thread.as_deref(), Some("review"));
            press(w, "bot-home");
            assert_eq!(w.state.composer.text, "unfinished");
            for id in ["team", "home"] {
                crate::view::panels::close(&mut w.state);
                w.settle_all();
                w.frame(0.0);
                let (x, y) = w.find(&format!("bot-{id}")).unwrap();
                w.secondary_down(x, y);
                w.secondary_up(x, y);
                w.frame(0.0);
                w.settle_all();
                w.frame(0.0);
                assert_eq!(w.state.bot_menu.bot.as_deref(), Some(id));
                assert!(w.state.menu_at.is_some());
                assert!(w.find("bot-menu-pin").is_some());
                assert_eq!(w.find("bot-menu-rename").is_some(), id == "home");
                assert_eq!(w.state.panel.as_deref(), Some("bot-menu"));
            }
        })
        .unwrap();
        rt.frame(0.0);
        assert!(rt.find("bot-menu-pin").is_none());
        rt.state.panel = None;
        // Only Home is eligible for collaboration. Open the form in the workbench.
        rt.with_window(&key, |w| {
            press(w, "new-bot");
            assert!(w.find("bot-add-new").is_none());
        })
        .unwrap();
        rt.frame(0.0);
        assert_eq!(rt.state.panel.as_deref(), Some("new-bot"));
        assert!(popout::has_sheet(&rt.state));
        rt.update(|s, _| {
            crate::view::panels::close(s);
            s.bots.push(json!({"id":"local","name":"Local"}));
        });
        rt.with_window(&key, |w| {
            w.frame(0.0);
            press(w, "new-bot");
            assert!(w.find("bot-add-new").is_some());
        })
        .unwrap();
        rt.frame(0.0);
        assert!(rt.find("bot-add-new").is_none());
        assert!(!popout::has_sheet(&rt.state));
        assert!(rt.find("settings-modal").is_none());
        rt.state.panel = None;
        rt.with_window(&key, |w| press(w, "sidebar-search"))
            .unwrap();
        assert_eq!(rt.state.panel.as_deref(), Some("search"));
    }

    #[test]
    fn compact_focus_stays_visible() {
        let (mut rt, _) = opened(crate::fixtures::mail_inbox, "fixture-mail");
        for mode in [Mode::Island, Mode::Icon] {
            rt.update(|s, tx| change_mode(s, "fixture-mail", mode, tx));
            rt.frame(0.);
            let key = rt.shared_window_keys()[0].to_owned();
            rt.with_window(&key, |w| {
                w.window_focus(true);
                w.pointer_leave();
                w.frame(0.);
                let face = w.presented("widget-face").unwrap().0;
                for keyboard in [false, true] {
                    w.update(move |_, tx| tx.focus("widget-face", keyboard));
                    w.frame(0.);
                    w.settle_all();
                    w.frame(0.);
                    if mode == Mode::Island && keyboard {
                        assert!(painted_face(w, "widget-compact-dock").is_some());
                    }
                    let inside = w.instances.iter().any(|i| {
                        i.params[1] == rune::render::KIND_RECT
                            && i.rect == face
                            && i.border[3] > 0.
                            && i.fill == [0.; 4]
                    });
                    assert_eq!(inside, keyboard, "{mode:?}");
                }
            })
            .unwrap();
        }
    }

    #[test]
    fn a_mail_island_preserves_a_custom_name_and_leaves_room_for_the_count() {
        let name = "Customer support for the international store";
        let (mut rt, full) = opened(
            |s| {
                crate::fixtures::mail_inbox(s);
                s.islands[0]["name"] = name.into();
            },
            "fixture-mail",
        );
        rt.with_window(&full, |w| {
            press(w, "island-more-fixture-mail");
            press(w, "widget-island");
        })
        .unwrap();
        rt.frame(0.);
        let key = rt.shared_window_keys()[0].to_owned();
        rt.with_window(&key, |w| {
            w.frame(0.);
            let elements = w.elements();
            let part = |key: &str| {
                let mut elements = elements.iter();
                elements.find(|e| e.key.as_deref() == Some(key)).unwrap()
            };
            let label = part("widget-name");
            assert_eq!(label.text.as_deref(), Some(name));
            // Only the cut name needs a tooltip. Windows and Linux draw one over the count.
            assert_eq!(label.help.as_deref(), Some(name));
            assert!(part("widget-face").help.is_none());
            let badge = part("island-badge-fixture-mail").rect;
            let buttons = part("widget-island-actions").rect;
            assert!(badge[0] + badge[2] + 5.0 <= label.rect[0].min(buttons[0]));
            press(w, "island-badge-fixture-mail");
        })
        .unwrap();
        assert_eq!(
            rt.state.island_dock.windows["fixture-mail"].mode,
            Mode::Full
        );
    }

    #[test]
    fn a_list_s_island_keeps_its_count_ahead_of_the_words() {
        for (id, words, members) in [
            (BOT, "bots-working", json!(null)),
            (COLLAB, "rooms-working", json!(["a", "b"])),
        ] {
            let bot = json!({"id":"one","working":true,"pending_actions":2,"members":members});
            let (mut rt, _) = opened(|s| s.bots = vec![bot], id);
            rt.update(|s, tx| change_mode(s, id, Mode::Island, tx));
            rt.frame(0.);
            let key = rt.shared_window_keys()[0].to_owned();
            rt.with_window(&key, |w| {
                w.frame(0.);
                // In some languages the words alone reach the buttons.
                let words = w.presented(words).unwrap().0;
                let mut elements = w.elements().into_iter();
                let count = elements.find(|e| e.text.as_deref() == Some("2")).unwrap();
                assert!(count.rect[0] + count.rect[2] <= words[0], "{id}");
            })
            .unwrap();
        }
    }

    #[test]
    fn desktop_icons_carry_the_cue_of_their_bookmark() {
        let mut rt = runtime();
        let marks = [
            ("design", Some("D")),
            ("sales", Some("S")),
            ("one", Some("1")),
            ("two", Some("2")),
            ("hub", None),
        ];
        rt.update(|s, tx| {
            s.developer = true;
            s.islands = vec![
                json!({"id":"design","kind":"mail","name":"design@example.com"}),
                json!({"id":"sales","kind":"mail","name":"sales@example.com"}),
                json!({"id":"one","name":"Notes","version":"v1"}),
                json!({"id":"two","name":"Notes","version":"v1"}),
                json!({"id":"hub","kind":"github","name":"GitHub"}),
            ];
            for (id, _) in marks {
                open(s, id, tx);
                change_mode(s, id, Mode::Icon, tx);
            }
        });
        let cue = |rt: &rune::Runtime<State>, at: &str| {
            let mut elements = rt.elements().into_iter();
            elements.find(|e| e.path.contains(at)).and_then(|e| e.text)
        };
        for stacked in [false, true] {
            if stacked {
                // One bookmark stands for both mailboxes. Their icons are still two.
                rt.update(|s, _| glance::toggle_stack(s, "design"));
            }
            rt.frame(0.);
            for (id, mark) in marks {
                if !stacked {
                    let at = format!("island-bookmark-{id}/face/glyph/initial/");
                    assert_eq!(cue(&rt, &at).as_deref(), mark, "{id} on the rail");
                }
                let key = rt.state.island_dock.window(id).unwrap().key().to_owned();
                rt.with_window(&key, |w| {
                    w.frame(0.);
                    assert_eq!(cue(w, "/initial/").as_deref(), mark, "{id}");
                    if let Some(([x, y, side, _], _)) = w.presented("initial") {
                        let far = |at: f32| at + side * 0.5 - ISLAND * 0.5;
                        assert!(far(x).hypot(far(y)) + side * 0.5 <= ISLAND * 0.5);
                    }
                })
                .unwrap();
            }
        }
    }

    #[test]
    fn compact_mail_opens_in_one_press_and_shows_only_current_unread_status() {
        let (mut rt, full) = opened(crate::fixtures::mail_inbox, "fixture-mail");
        rt.with_window(&full, |w| press(w, "mail-minimize"))
            .unwrap();
        rt.frame(0.);
        let key = rt.shared_window_keys()[0].to_owned();
        rt.with_window(&key, |w| {
            w.frame(0.);
            assert!(w.find("widget-icon").is_some());
            assert!(w.find("widget-compact").is_none());
            assert!(w.find("widget-notice").is_some());
            w.update(|s, _| {
                s.mail.boxes.get_mut("fixture-mail").unwrap().pages.clear();
            });
            w.frame(0.);
            assert!(w.find("widget-notice").is_none());
            press(w, "widget-face");
        })
        .unwrap();
        rt.frame(0.);
        assert_eq!(
            rt.state.island_dock.windows["fixture-mail"].mode,
            Mode::Full
        );
        assert_eq!(rt.shared_window_keys().len(), 1);
    }

    #[test]
    fn a_widget_changed_while_folded_on_the_desktop_is_marked_until_it_unfolds() {
        let (mut rt, _) = opened(|_| {}, "item");
        let marked = |rt: &mut rune::Runtime<State>| {
            rt.update(|s, _| super::super::mark_saved(s, vec!["item".into()]));
            !rt.state.island_dock.fresh.is_empty()
        };
        assert!(!marked(&mut rt), "its own window shows it");
        rt.update(|s, tx| change_mode(s, "item", Mode::Icon, tx));
        rt.frame(0.);
        assert!(marked(&mut rt));
        press(&mut rt, "island-bookmark-item");
        rt.update(|s, tx| assert!(poll_windows(s, tx)));
        rt.frame(0.);
        rt.update(|s, tx| assert!(poll_windows(s, tx), "the rail must redraw"));
        assert!(rt.state.island_dock.fresh.is_empty());
    }

    #[test]
    fn the_live_bot_island_wakes_for_own_work_only_and_never_reopens_a_manual_icon() {
        let (mut rt, _) = opened(
            |s| {
                s.bots_loaded = true;
                s.bots = vec![json!({"id":"shared","team":{},"working":true})];
            },
            BOT,
        );
        rt.update(|s, tx| change_mode(s, BOT, Mode::Island, tx));
        rt.frame(0.);
        let shown = |s: &State| s.island_dock.windows[BOT].display_mode();
        assert_eq!(shown(&rt.state), Mode::Icon);
        assert_eq!(rt.state.island_dock.windows[BOT].mode, Mode::Island);
        rt.update(|s, tx| {
            s.running = true;
            assert!(poll_windows(s, tx))
        });
        rt.frame(0.);
        assert_eq!(shown(&rt.state), Mode::Island);
        rt.update(|s, tx| {
            s.running = false;
            assert!(poll_windows(s, tx))
        });
        rt.frame(0.);
        assert_eq!(shown(&rt.state), Mode::Icon);
        rt.update(|s, tx| {
            s.waiting = vec![json!({"id":"ask","bot_id":"shared","can_decide":true})];
            assert!(poll_windows(s, tx))
        });
        rt.frame(0.);
        assert_eq!(shown(&rt.state), Mode::Island);
        rt.update(|s, tx| {
            s.waiting.clear();
            assert!(poll_windows(s, tx))
        });
        rt.frame(0.);
        assert_eq!(shown(&rt.state), Mode::Icon);
        assert_eq!(rt.shared_window_keys().len(), 1);
        rt.update(|s, tx| change_mode(s, BOT, Mode::Icon, tx));
        rt.frame(0.);
        rt.update(|s, tx| {
            s.running = true;
            assert!(!poll_windows(s, tx))
        });
        assert_eq!(shown(&rt.state), Mode::Icon);
    }

    #[test]
    fn a_meeting_does_not_persist_or_switch_the_chosen_desktop_mode() {
        use crate::fixtures::StateExt;
        let id = "fixture-calendar";
        let (mut rt, _) = opened(
            |s| {
                crate::fixtures::shelf(s);
                s.bots_loaded = true;
            },
            id,
        );
        rt.update(|s, tx| change_mode(s, id, Mode::Island, tx));
        rt.frame(0.);
        let entry = &rt.state.island_dock.windows[id];
        assert!(matches!(entry.live, Live::Meeting(8)));
        assert_eq!(entry.display_mode(), Mode::Island);
        let value = serde_json::to_value(entry).unwrap();
        assert_eq!(value["mode"], "island");
        assert!(value.get("live").is_none());
        rt.update(|s, tx| {
            let key = super::super::super::connector_widget::calendar_week_path(s, "calendar", 0);
            s.put(&key, json!({"events":[]}));
            s.island_dock.calendar_due = None;
            assert!(poll_windows(s, tx));
        });
        rt.frame(0.);
        assert_eq!(rt.state.island_dock.windows[id].display_mode(), Mode::Icon);
        assert_eq!(rt.state.island_dock.windows[id].mode, Mode::Island);
    }

    #[test]
    fn a_calendar_island_names_the_next_event_before_the_ones_under_way() {
        use crate::fixtures::StateExt;
        let id = "fixture-calendar";
        let (mut rt, _) = opened(
            |s| {
                crate::fixtures::shelf(s);
                s.bots_loaded = true;
            },
            id,
        );
        rt.update(|s, tx| change_mode(s, id, Mode::Island, tx));
        rt.frame(0.);
        let key = rt.shared_window_keys()[0].to_owned();
        let now = chrono::Utc::now();
        let at = |minutes| (now + chrono::Duration::minutes(minutes)).to_rfc3339();
        let event =
            |title: &str, start, end| json!({"title":title,"start":at(start),"end":at(end)});
        let soon = |minutes| genmubot_client_core::i18n::t("{0} 分钟后", &[minutes]);
        let long = "Quarterly planning with everybody who has a say in it";
        let focus = event("Focus time", -120, 120);
        let standup = event("Standup", -5, 25);
        for (events, line) in [
            (
                vec![
                    focus.clone(),
                    event("Retro", 14, 30),
                    event(long, 7, 37),
                    event("Lunch", 16, 60),
                ],
                format!("{}\u{2003}{long}", soon("7")),
            ),
            (
                vec![standup.clone(), focus, event("Lunch", 16, 60)],
                format!("{}\u{2003}Focus time", tr("进行中")),
            ),
            // One gives way to the other without a change in the time that is shown.
            (vec![standup], format!("{}\u{2003}Standup", tr("进行中"))),
            // An invitation brings whatever text its sender put in.
            (
                vec![event("Release\nreview ", 3, 5)],
                format!("{}\u{2003}Release review", soon("3")),
            ),
            (vec![event(" ", 4, 5)], soon("4")),
        ] {
            rt.update(|s, tx| {
                s.put("/connector-widgets/calendar", json!({"events":events}));
                s.island_dock.calendar_due = None;
                assert!(poll_windows(s, tx));
            });
            rt.with_window(&key, |w| {
                w.frame(0.);
                let part = |key: &str| {
                    let mut elements = w.elements().into_iter();
                    elements.find(|e| e.key.as_deref() == Some(key)).unwrap()
                };
                let (name, face) = (part("widget-name"), part("widget-face"));
                assert_eq!(name.text.as_deref(), Some(line.as_str()));
                assert!(
                    face.label
                        .unwrap()
                        .ends_with(&line.replace('\u{2003}', ", "))
                );
                // The pill cuts a long title. Its tooltip has the rest.
                assert!(name.rect[0] + name.rect[2] <= Mode::Island.size().0);
                assert!(!line.contains(long) || name.help == Some(line));
            })
            .unwrap();
        }
    }

    #[test]
    fn desktop_bots_follow_live_status_without_duplicating_the_narrow_list() {
        let mut rt = runtime();
        rt.update(|s, tx| {
            s.bots = vec![json!({"id":"bot1","name":"Project","working":true})];
            open(s, BOT, tx);
        });
        rt.frame(0.0);
        rt.set_viewport((390.0, 780.0), 1.0);
        rt.frame(0.0);
        assert_eq!(shown_ids(&rt.state), ["item", BOT]);
        assert!(!on_bots_tab(&rt.state));
        rt.update(|s, _| minimize(s, "item"));
        rt.frame(0.0);
        assert!(on_bots_tab(&rt.state));
        assert!(rt.find("sidebar-restore").is_some());
        for (button, mode) in [
            ("sidebar-minimize", Mode::Icon),
            ("widget-face", Mode::Full),
            ("widget-island", Mode::Island),
            ("widget-face", Mode::Full),
        ] {
            let key = rt.shared_window_keys()[0].to_owned();
            rt.with_window(&key, |w| {
                if button == "widget-island" {
                    press(w, "island-more-bots");
                }
                press(w, button);
            })
            .unwrap();
            rt.frame(0.0);
            assert_eq!(rt.shared_window_keys().len(), 1);
            assert_eq!(rt.state.island_dock.windows[BOT].mode, mode);
            assert_eq!(shown_ids(&rt.state), [BOT]);
            assert!(rt.find("bot-panel-header").is_none());
            assert!(rt.find("tab-bots").is_some());
            let key = rt.shared_window_keys()[0].to_owned();
            rt.with_window(&key, |w| {
                w.frame(0.0);
                assert_eq!(w.find("bot-bot1").is_some(), mode == Mode::Full);
                if mode == Mode::Island {
                    assert!(w.find("bots-working").is_some());
                }
            })
            .unwrap();
            if mode == Mode::Island {
                rt.update(|s, _| {
                    s.bots[0] =
                        json!({"id":"bot1","name":"Project","unread":true,"pending_actions":2});
                });
                rt.with_window(&key, |w| {
                    w.frame(0.0);
                    assert!(w.find("bots-working").is_none());
                    assert!(w.elements().iter().any(|e| e.text.as_deref() == Some("2")));
                })
                .unwrap();
            }
            let saved = serde_json::to_value(&rt.state.island_dock.windows).unwrap();
            assert!(!saved.to_string().contains("Project"));
            let mut next = runtime();
            next.update(|s, tx| {
                s.bots_loaded = true;
                s.island_dock.restore_windows(&saved);
                assert!(poll_windows(s, tx));
            });
            next.frame(0.0);
            assert_eq!(next.shared_window_keys().len(), 1);
            assert_eq!(next.state.island_dock.windows[BOT].mode, mode);
            let restored = next.shared_window_keys()[0].to_owned();
            assert!(next.request_close_window(&restored));
            next.frame(0.0);
            assert!(next.find("bot-panel-header").is_some());
        }
    }

    #[test]
    fn a_compact_window_fits_the_work_area_at_both_edges() {
        let fit_island = |x, y| fit((x, y), (448, 88), (-3000, 80), (3000, 1800));
        assert_eq!(fit_island(-3310, 100), (-3000, 100));
        assert_eq!(fit_island(-440, 1800), (-448, 1792));
        assert_eq!(fit_island(-640, 10), (-640, 80));
        assert_eq!(fit_island(-600, 560), (-600, 560));
    }

    #[test]
    fn a_fractional_display_scale_keeps_the_minimum_widget_size_valid() {
        let mut w = WidgetWindow {
            growth: None,
            frame: Some(Frame {
                position: (40, 40),
                size: (280, 240),
                scale: 1.,
            }),
            mode: Mode::Icon,
            handle: None,
            ..Default::default()
        };
        let park = WindowPlacement {
            position: (-500, 50),
            content_size: (59, 59),
            scale: 4. / 3.,
            work_area: Some(((-1280, 20), (1280, 800))),
            ..Default::default()
        };
        let expanded = w.anchored(park, Mode::Full);
        assert!(Frame::from(expanded).placement().is_some());
        assert_eq!(expanded.position.0 + expanded.content_size.0 as i32, -441);
        w.frame.as_mut().unwrap().size = (1500, 900);
        let expanded = w.anchored(park, Mode::Full);
        assert_eq!(expanded.position, (-1280, 20));
        assert_eq!(expanded.content_size, (1280, 800));
    }

    #[test]
    fn moving_a_compact_widget_moves_its_expansion_to_the_same_display() {
        for (mode, scale) in [(Mode::Icon, 1.), (Mode::Island, 1.25), (Mode::Icon, 2.)] {
            let (mut rt, mut key) = opened(|_| {}, "item");
            let mut change = |p: WindowPlacement, next| {
                rt.with_window(&key, |w| {
                    w.update(|s, tx| {
                        placed(s, p, tx);
                        change_mode(s, "item", next, tx);
                    });
                })
                .unwrap();
                rt.frame(0.);
                assert_eq!(rt.shared_window_keys().len(), 1);
                key = rt.shared_window_keys()[0].to_owned();
                rt.state.island_dock.windows["item"].placement().unwrap()
            };
            let mut small = change(
                WindowPlacement {
                    position: (120, 90),
                    content_size: (1000, 960),
                    scale: 2.,
                    ..Default::default()
                },
                mode,
            );
            small.position = (-880, 145);
            small.scale = scale;
            small.content_size = (
                (mode.size().0 as f64 * scale) as u32,
                (mode.size().1 as f64 * scale) as u32,
            );
            let mut full = change(small, Mode::Full);
            assert_eq!(full.logical_content_size(), (500., 480.));
            assert_eq!(full.scale, scale);
            assert_eq!(full.position.1, small.position.1);
            assert_eq!(
                full.position.0 + full.content_size.0 as i32,
                small.position.0 + small.content_size.0 as i32
            );
            let again = change(full, mode);
            assert_eq!(again.position, small.position);
            full = change(again, Mode::Full);
            full.position = (120, 180);
            let moved = change(full, mode);
            assert_eq!(moved.position.1, 180);
            assert_eq!(
                moved.position.0 + moved.content_size.0 as i32,
                120 + full.content_size.0 as i32
            );
        }
    }

    #[test]
    fn a_widget_opened_without_a_drag_sits_beside_the_workbench_below_the_last_title() {
        let ((left, top), (width, height)) = ((-1440, 30), (1440, 870));
        let main = |x, w| WindowPlacement {
            position: (x, 60),
            content_position: (x, 60),
            content_size: (w, 800),
            scale: 1.,
            work_area: Some(((left, top), (width, height))),
            ..Default::default()
        };
        let end = |x: i32, w: u32| x + w as i32;
        // More room on the right, more on the left, and none beside a maximized window.
        for (x, w, zoom) in [(-1420, 900, 80.), (-920, 900, 100.), (left, width, 100.)] {
            let mut s = state();
            s.ui_size = zoom;
            let mut placed: Vec<Frame> = Vec::new();
            for n in 0..8 {
                let id = format!("widget-{n}");
                snap::fit_beside(&mut s, &id, Some(main(x, w)));
                let f = s.island_dock.windows[&id].frame.unwrap();
                let (fx, fy) = f.position;
                assert!(fx >= left && end(fx, f.size.0) <= end(left, width));
                assert!(fy >= top && end(fy, f.size.1) <= end(top, height));
                if n < 5 {
                    assert!(w == width || fx >= end(x, w) || end(fx, f.size.0) <= x);
                    // Folded, a widget is this high at any zoom.
                    assert!(placed.iter().all(|p| fy >= p.position.1 + ISLAND as i32));
                }
                assert!(placed.iter().all(|p| p.position != f.position));
                placed.push(f);
            }
        }
        // Opening it keeps the place, wherever the workbench is by now.
        let mut place = (0, 0);
        let (rt, _) = opened(
            |s| {
                snap::fit_beside(s, "item", Some(main(-1420, 900)));
                place = s.island_dock.windows["item"].frame.unwrap().position;
                snap::fit_beside(s, "item", Some(main(-920, 900)));
            },
            "item",
        );
        let shown = rt.state.island_dock.windows["item"].placement().unwrap();
        assert!(place.0 >= -520 && shown.position == place);
    }

    #[test]
    fn a_narrower_widget_does_not_vanish_behind_the_next_one() {
        let main = WindowPlacement {
            position: (20, 60),
            content_position: (20, 60),
            content_size: (900, 800),
            scale: 1.,
            work_area: Some(((0, 30), (1440, 870))),
            ..Default::default()
        };
        for mode in [Mode::Full, Mode::Icon] {
            let mut s = state();
            snap::fit_beside(&mut s, "first", Some(main));
            let first = s.island_dock.windows.get_mut("first").unwrap();
            first.frame.as_mut().unwrap().size.0 = 300;
            first.mode = mode;
            let top = first.placement().unwrap().position.1;
            snap::fit_beside(&mut s, "second", Some(main));
            let second = s.island_dock.windows["second"].frame.unwrap();
            assert!(second.position.1 >= top + ISLAND as i32);
        }
    }

    #[test]
    fn widgets_stay_on_a_screen_that_has_no_room_for_another_title() {
        let main = WindowPlacement {
            content_size: (500, 700),
            scale: 1.,
            work_area: Some(((0, 0), (500, 700))),
            ..Default::default()
        };
        let mut s = state();
        for n in 0..8 {
            let id = format!("widget-{n}");
            snap::fit_beside(&mut s, &id, Some(main));
            let f = s.island_dock.windows[&id].frame.unwrap();
            assert!((0..=500 - f.size.0 as i32).contains(&f.position.0));
            assert!((0..=700 - f.size.1 as i32).contains(&f.position.1));
        }
    }

    #[test]
    fn zoom_shortcuts_follow_the_workbench_without_stealing_chat_keys() {
        use rune::{Key, KeyEvent, Mods};
        let (mut rt, key) = opened(|s| s.composer = TextEdit::new("next"), "item");
        let cmd = |key| KeyEvent {
            key: Key::Command(key),
            mods: Mods::default(),
        };
        rt.with_window(&key, |w| {
            w.frame(0.);
            w.key(cmd('='));
            w.frame(0.);
            assert_eq!(w.state.ui_size, 105.);
            w.key(cmd('k'));
            assert!(w.state.panel.is_none());
        })
        .unwrap();
        let mut tx = Tx::default();
        let s = &mut rt.state;
        let send = |s: &mut State, key, tx: &mut Tx| super::super::super::window_key(s, &key, tx);
        let mut plus = cmd('+');
        plus.mods.shift = true;
        for _ in 0..10 {
            assert!(send(s, plus.clone(), &mut tx));
        }
        assert_eq!(s.ui_size, 130.);
        for _ in 0..12 {
            assert!(send(s, cmd('-'), &mut tx));
        }
        assert_eq!(s.ui_size, 80.);
        assert!(send(s, cmd('0'), &mut tx));
        assert_eq!(s.ui_size, 100.);
        assert!(!send(
            s,
            KeyEvent {
                key: Key::Text("=".into()),
                mods: Mods::default()
            },
            &mut tx
        ));
        s.composer
            .ime(&rune::Ime::Preedit("ni".into(), None, vec![]));
        assert!(!send(s, cmd('-'), &mut tx));
        assert_eq!(s.ui_size, 100.);
        assert_eq!(s.composer.text, "next");
    }

    #[test]
    fn desktop_forms_share_one_run_and_restore_the_expanded_frame() {
        let mut rt = runtime();
        let run = crate::view::widget::run_scope(&rt.state, "item").unwrap();
        rt.update(|s, tx| open(s, "item", tx));
        let full = WindowPlacement {
            position: (-1200, 100),
            content_size: (1000, 960),
            scale: 2.0,
            ..Default::default()
        };
        let key = rt.shared_window_keys()[0].to_owned();
        rt.with_window(&key, |w| {
            w.update(|s, tx| {
                placed(s, full, tx);
            })
        })
        .unwrap();
        for (button, mode) in [
            ("island-minimize-item", Mode::Icon),
            ("widget-face", Mode::Full),
            ("widget-island", Mode::Island),
            ("widget-shrink", Mode::Icon),
            ("widget-face", Mode::Full),
            ("widget-island", Mode::Island),
            ("widget-face", Mode::Full),
            ("island-minimize-item", Mode::Icon),
            ("island-bookmark-item", Mode::Full),
        ] {
            if button == "island-bookmark-item" {
                press(&mut rt, button);
                rt.update(|s, tx| assert!(poll_windows(s, tx)));
            } else {
                let key = rt.shared_window_keys()[0].to_owned();
                rt.with_window(&key, |w| {
                    if button == "widget-island" {
                        // A Bot's own widget has this form only from a saved state.
                        w.update(|s, tx| change_mode(s, "item", mode, tx));
                    } else {
                        press(w, button);
                    }
                })
                .unwrap();
            }
            rt.frame(0.0);
            assert_eq!(rt.shared_window_keys().len(), 1, "{button}");
            assert!(rt.find("widget-item").is_none());
            assert_eq!(
                crate::view::widget::run_scope(&rt.state, "item").as_ref(),
                Some(&run)
            );
            assert_eq!(
                super::super::showing_body(&rt.state, "item", false),
                mode == Mode::Full
            );
            let key = rt.shared_window_keys()[0].to_owned();
            assert_eq!(rt.state.island_dock.windows["item"].mode, mode, "{button}");
            assert!(rt.state.island_dock.popup.is_none(), "{button}");
            assert!(rt.state.panel.is_none(), "{button}");
            rt.with_window(&key, |w| {
                w.frame(0.0);
                assert_eq!(w.find("widget-item").is_some(), mode == Mode::Full);
                assert_eq!(w.find("widget-face").is_some(), mode != Mode::Full);
                if mode == Mode::Full {
                    assert_eq!(w.viewport(), full.logical_content_size(), "{button}");
                } else {
                    let p = w.state.island_dock.windows["item"].placement().unwrap();
                    assert_eq!(w.viewport(), mode.size());
                    assert_eq!(p.logical_content_size(), mode.size());
                    w.update(|s, tx| {
                        placed(s, p, tx);
                    });
                }
            })
            .unwrap();
            let saved = serde_json::to_value(&rt.state.island_dock.windows).unwrap();
            assert_eq!(saved["item"]["frame"]["size"], json!([1000, 960]));
            let mut next = runtime();
            next.update(|s, tx| {
                s.bots_loaded = true;
                s.island_dock.restore_windows(&saved);
                assert!(poll_windows(s, tx));
            });
            next.frame(0.0);
            assert_eq!(next.shared_window_keys().len(), 1);
            let entry = &next.state.island_dock.windows["item"];
            assert_eq!(entry.mode, mode);
            let p = entry.placement().unwrap();
            assert_eq!(p.position.0 + p.content_size.0 as i32, -200);
            if mode == Mode::Full {
                assert_eq!(p.content_size, full.content_size);
                let key = next.shared_window_keys()[0].to_owned();
                next.with_window(&key, |w| {
                    assert_eq!(w.viewport(), full.logical_content_size())
                })
                .unwrap();
            }
        }
    }

    #[test]
    fn a_drag_never_swallows_an_assistive_press_and_search_restores_the_right_widget() {
        let mut rt = runtime();
        rt.update(|s, tx| {
            s.islands[0]["name"] = Value::Null;
            open(s, "item", tx);
            open(s, SPACE, tx);
        });
        rt.frame(0.0);
        let window_key = |s: &State, id| s.island_dock.window(id).unwrap().key().to_owned();
        let key = window_key(&rt.state, "item");
        let space = window_key(&rt.state, SPACE);
        rt.with_window(&key, |w| press(w, "island-minimize-item"))
            .unwrap();
        rt.frame(0.0);
        rt.state.island_dock.dropped = Some("item".into());
        let key = window_key(&rt.state, "item");
        rt.with_window(&key, |w| {
            w.frame(0.0);
            assert!(w.accessibility_action("widget-face", rune::rune_a11y::Action::Click, None));
            w.frame(0.0);
        })
        .unwrap();
        rt.frame(0.0);
        assert_eq!(rt.state.island_dock.windows["item"].mode, Mode::Full);
        let key = window_key(&rt.state, "item");
        rt.with_window(&key, |w| {
            w.update(|s, tx| change_mode(s, "item", Mode::Island, tx))
        })
        .unwrap();
        rt.frame(0.);
        assert_eq!(rt.state.island_dock.windows["item"].mode, Mode::Island);
        rt.update(|s, tx| {
            show(s, "item");
            assert!(poll_windows(s, tx));
        });
        rt.frame(0.0);
        assert_eq!(rt.state.island_dock.windows["item"].mode, Mode::Full);
        assert_eq!(rt.shared_window_keys().len(), 2);
        assert_eq!(rt.state.island_dock.window(SPACE).unwrap().key(), space);
    }

    #[test]
    fn a_compact_widget_docks_on_close_and_never_restores_a_stale_window() {
        for mode in [Mode::Icon, Mode::Island] {
            let mut rt = runtime();
            rt.update(|s, tx| open(s, "item", tx));
            let key = rt.shared_window_keys()[0].to_owned();
            rt.with_window(&key, |w| w.update(|s, tx| change_mode(s, "item", mode, tx)))
                .unwrap();
            rt.frame(0.0);
            let new_key = rt.shared_window_keys()[0].to_owned();
            assert_ne!(key, new_key);
            assert!(rt.request_close_window(&new_key));
            rt.frame(0.0);
            assert!(rt.shared_window_keys().is_empty());
            assert!(rt.state.island_dock.windows.is_empty());
            assert!(rt.find("widget-item").is_some());
        }
    }

    #[test]
    fn overlapping_the_workbench_never_docks_an_ordinary_drag() {
        let mut rt = runtime();
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let main = || {
            Some(WindowPlacement {
                content_position: (-360, 100),
                content_size: (1180, 800),
                scale: 1.,
                ..Default::default()
            })
        };
        let idle = State::default();
        let point = (-220., 184.);
        assert!(!dock_requested(&idle, false, point, || panic!(
            "ordinary drag without an open rail queried the workbench"
        )));
        assert!(!dock_requested(&rt.state, false, point, main));
        assert!(!dock_requested(&rt.state, true, point, || None));
        assert!(!dock_requested(&rt.state, true, (850., 184.), main));
        assert!(dock_requested(&rt.state, true, point, main));
        let [rail_x, rail_y, rail_w, rail_h] = rt.presented("island-shelf").unwrap().0;
        let on_rail = (-360. + rail_x + rail_w * 0.5, 100. + rail_y + rail_h * 0.5);
        assert!(dock_requested(&rt.state, false, on_rail, main));
    }

    #[test]
    fn restore_waits_for_the_live_list_and_keeps_only_available_windows() {
        let mut rt = runtime();
        rt.update(|s, tx| open(s, "item", tx));
        rt.frame(0.0);
        let key = rt.shared_window_keys()[0].to_owned();
        let p = WindowPlacement {
            position: (-590, 180),
            content_position: (-590, 235),
            content_size: (860, 1240),
            scale: 2.0,
            ..Default::default()
        };
        assert!(inside(p, desktop_point((-590, 235), 2.0)));
        #[cfg(target_os = "macos")]
        assert!(inside(p, desktop_point((-295, 118), 1.0)));
        assert!(!inside(p, desktop_point((-590, 200), 2.0)));
        assert!(!inside(p, desktop_point((270, 300), 2.0)));
        rt.with_window(&key, |window| {
            window.update(|s, tx| {
                assert!(!placed(s, p, tx));
            })
        })
        .unwrap();
        let mut saved = serde_json::to_value(&rt.state.island_dock.windows).unwrap();
        assert_eq!(saved["item"]["frame"]["position"], json!([-590, 180]));
        assert!(!saved.to_string().contains(&key));
        saved["obsolete"] = saved["item"].clone();
        saved[BOT] = json!({"mode":"icon"});
        let mut next = runtime();
        next.update(|s, tx| {
            s.island_dock.restore_windows(&saved);
            assert!(!poll_windows(s, tx));
            s.bots_loaded = true;
            s.snapshot_preview = true;
            assert!(!poll_windows(s, tx));
            s.snapshot_preview = false;
            assert!(poll_windows(s, tx));
            assert!(!poll_windows(s, tx));
        });
        next.frame(0.0);
        assert_eq!(next.shared_window_keys().len(), 2);
        assert_eq!(next.state.island_dock.windows.len(), 2);
        assert!(!next.state.island_dock.windows.contains_key("obsolete"));
        assert!(detached(&next.state, BOT));
        assert_eq!(next.state.island_dock.windows[BOT].mode, Mode::Icon);
        assert!(detached(&next.state, "item"));
        assert_ne!(next.shared_window_keys()[0], key);
        super::super::reset(&mut next.state);
        next.frame(0.0);
        assert!(next.state.island_dock.windows.is_empty());
        assert!(next.shared_window_keys().is_empty());
    }

    #[test]
    fn reply_card_connector_popouts_are_owned_by_the_detached_answer() {
        for action in ["github", "reply", "switched"] {
            let id = "reply-reference";
            let (mut rt, key) = opened(
                |s| {
                    let props = if action == "github" {
                        crate::fixtures::member_team_github(s);
                        s.bots[0]["team"] = json!({"owner":"fixture"});
                        json!({"action":"github","repo":"team/wiki","number":21})
                    } else {
                        crate::fixtures::mail_inbox(s);
                        s.backend_session = s.mail.session;
                        let b = s.mail.boxes.get_mut("fixture-mail").unwrap();
                        b.status.as_mut().unwrap().bots = Some(vec!["fixture-main".into()]);
                        b.letter = Some(crate::mail_operations::Letter {
                            id: "42".into(),
                            reply_to: "test@example.invalid".into(),
                            ..Default::default()
                        });
                        json!({"action":"reply","mailbox":"fixture-mail","address":"hello@example.com","id":"42","folder":"INBOX","field":"note"})
                    };
                    let source = json!([
                        {"t":"input","p":{"key":"note","label":"Notes","value":"Draft"}},
                        {"t":"button","p":props}
                    ]);
                    s.replies.pins.push(json!({"kind":"reply","id":id,"name":"Reference","bot_id":"fixture-main","chat_id":"fixture-main","source":source.to_string()}));
                },
                id,
            );
            if action == "switched" {
                rt.update(|s, _| {
                    let b = s.mail.boxes.get_mut("fixture-mail").unwrap();
                    b.status.as_mut().unwrap().address = Some("other@example.invalid".into());
                    b.revision = b.revision.wrapping_add(1);
                    b.letter.as_mut().unwrap().reply_to = "other-sender@example.invalid".into();
                });
                rt.frame(0.);
            }
            rt.with_window(&key, |w| {
                w.frame(0.);
                let button = w
                    .elements()
                    .iter()
                    .find_map(|e| e.key.as_deref().filter(|k| k.starts_with("widget-button-")))
                    .unwrap()
                    .to_owned();
                press(w, &button);
            })
            .unwrap();
            rt.frame(0.);
            if action == "switched" {
                assert!(rt.state.mail.compose().is_none());
                assert!(rt.state.popouts.panel().is_none());
                continue;
            }
            let reader = rt
                .state
                .popouts
                .panel()
                .unwrap_or_else(|| panic!("missing {action} window"));
            assert_eq!(
                rt.state.popouts.child(Some(&key)).unwrap().key(),
                reader.key()
            );
            assert_eq!(rt.shared_window_keys().len(), 2);
            assert!(rt.find("pull-card").is_none() && rt.find("mail-card").is_none());
            if action == "reply" {
                assert_eq!(rt.state.mail.compose().unwrap().text.text, "Draft");
            }
        }
    }

    #[test]
    fn reply_card_keeps_its_local_state_in_all_desktop_modes_and_opens_a_live_sibling() {
        let id = "reply-local";
        let (mut rt, mut key) = opened(
            |s| {
                s.bots = vec![json!({"id":"author","name":"Test"})];
                s.selected = Some("author".into());
                s.islands[0]["bot_id"] = json!("author");
                let source = json!({"t":"card","p":{"title":"Snapshot"},"c":[
                    {"t":"check","p":{"key":"done","label":"Reviewed"}},
                    {"t":"text","p":{"value":"Confirmed","when":{"field":"done","eq":true}}},
                    {"t":"button","p":{"action":"widget","widget":"item"}}
                ]});
                s.replies.pins.push(json!({"id":id,"kind":"reply","name":"Snapshot","bot_id":"author","chat_id":"author","source":source.to_string()}));
            },
            id,
        );
        let run = crate::view::widget::run_scope(&rt.state, "item").unwrap();
        rt.with_window(&key, |w| {
            w.frame(0.);
            press(w, "island-more-reply-local");
            assert!(w.find("widget-dock").is_some());
            assert!(w.find("island-delete").is_some());
            assert!(w.find("island-ask").is_none());
            press(w, "island-more-reply-local");
            let action = w
                .elements()
                .iter()
                .find_map(|e| {
                    e.key
                        .as_deref()
                        .filter(|name| name.starts_with("widget-check-"))
                        .map(str::to_owned)
                })
                .unwrap();
            press(w, &action);
            assert!(
                w.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some("Confirmed"))
            );
        })
        .unwrap();
        for mode in [Mode::Island, Mode::Icon, Mode::Full] {
            rt.with_window(&key, |w| w.update(|s, tx| change_mode(s, id, mode, tx)))
                .unwrap();
            rt.frame(0.);
            assert_eq!(rt.shared_window_keys().len(), 1);
            key = rt.state.island_dock.window(id).unwrap().key().to_owned();
            rt.with_window(&key, |w| {
                w.frame(0.);
                assert_eq!(
                    w.elements()
                        .iter()
                        .any(|e| e.text.as_deref() == Some("Confirmed")),
                    mode == Mode::Full,
                    "{mode:?}"
                );
                assert_eq!(
                    w.find("widget-face").is_some(),
                    mode != Mode::Full,
                    "{mode:?}"
                );
            })
            .unwrap();
        }
        rt.with_window(&key, |w| {
            assert!(
                w.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some("Confirmed"))
            );
            let action = w
                .elements()
                .iter()
                .find_map(|e| {
                    e.key
                        .as_deref()
                        .filter(|name| name.starts_with("widget-button-"))
                        .map(str::to_owned)
                })
                .unwrap();
            press(w, &action);
        })
        .unwrap();
        rt.frame(0.);
        assert!(detached(&rt.state, "item"));
        assert!(detached(&rt.state, id));
        assert_eq!(rt.shared_window_keys().len(), 2);
        assert_eq!(crate::view::widget::run_scope(&rt.state, "item"), Some(run));
    }

    #[test]
    fn a_detached_widget_shares_one_run_and_closes_when_removed() {
        let mut rt = runtime();
        let run = crate::view::widget::run_scope(&rt.state, "item").unwrap();
        rt.update(|s, tx| open(s, "item", tx));
        rt.frame(0.0);
        let key = rt.shared_window_keys()[0].to_owned();
        assert!(rt.find("widget-item").is_none());
        assert_eq!(
            rt.with_window(&key, |w| {
                w.frame(0.0);
                w.find("widget-item").is_some()
            }),
            Some(true)
        );
        rt.update(|s, tx| open(s, "item", tx));
        rt.frame(0.0);
        assert_eq!(rt.shared_window_keys().len(), 1);
        assert_eq!(crate::view::widget::run_scope(&rt.state, "item"), Some(run));
        assert!(rt.request_close_window(&key));
        rt.frame(0.0);
        assert!(rt.find("widget-item").is_some());
        rt.update(|s, tx| open(s, "item", tx));
        rt.frame(0.0);
        rt.update(|s, _| {
            s.islands.clear();
            crate::view::island_dock::sync(s);
        });
        rt.frame(0.0);
        assert!(rt.state.island_dock.windows.is_empty());
        assert!(!is_shown(&rt.state, "item"));
    }

    #[test]
    fn header_menu_and_compact_actions_dock_without_leaving_menus_or_phantom_chips() {
        let (mut rt, key) = opened(crate::fixtures::mail_inbox, "fixture-mail");
        let mut row_key = String::new();
        rt.with_window(&key, |w| {
            w.frame(0.);
            row_key = w
                .elements()
                .iter()
                .find_map(|e| {
                    e.key
                        .as_deref()
                        .filter(|k| k.starts_with("mail-message-"))
                        .map(str::to_owned)
                })
                .unwrap();
            let (rx, ry) = w.find(&row_key).unwrap();
            w.pointer_down(rx, ry);
            w.pointer_move(rx + 24., ry + 8.);
            w.frame(0.016);
            assert_eq!(w.state.carry_window.as_deref(), Some(key.as_str()));
            assert!(w.find("mail-drag-chip").is_some());
        })
        .unwrap();
        rt.frame(0.);
        assert!(
            rt.find("mail-drag-chip").is_none(),
            "detached drag chip must not appear inside the main workbench while still in the widget"
        );
        rt.with_window(&key, |w| {
            let (rx, ry) = w.find(&row_key).unwrap();
            w.pointer_up(rx + 24., ry + 8.);
            w.frame(0.016);
            assert!(w.state.carry_window.is_none());
            press(w, "island-more-fixture-mail");
            press(w, "widget-dock");
        })
        .unwrap();
        rt.frame(0.);
        assert!(!detached(&rt.state, "fixture-mail"));
        assert!(is_shown(&rt.state, "fixture-mail"));

        rt.update(|s, tx| {
            open(s, "fixture-mail", tx);
            change_mode(s, "fixture-mail", Mode::Island, tx);
        });
        rt.frame(0.);
        let island_key = rt.shared_window_keys()[0].to_owned();
        rt.with_window(&island_key, |w| press(w, "widget-compact-dock"))
            .unwrap();
        rt.frame(0.);
        assert!(!detached(&rt.state, "fixture-mail"));

        rt.update(|s, tx| {
            open(s, "fixture-mail", tx);
            change_mode(s, "fixture-mail", Mode::Icon, tx);
        });
        rt.frame(0.);
        let icon_key = rt.shared_window_keys()[0].to_owned();
        rt.with_window(&icon_key, |w| {
            w.frame(0.);
            let (fx, fy) = w.find("widget-face").unwrap();
            w.secondary_down(fx, fy);
            w.secondary_up(fx, fy);
            w.frame(0.);
        })
        .unwrap();
        rt.frame(0.);
        assert!(!detached(&rt.state, "fixture-mail"));
        assert!(is_shown(&rt.state, "fixture-mail"));
    }

    #[test]
    fn narrow_redock_preserves_desktop_columns_and_saved_layouts_reclaim_detached_panes() {
        let mut rt = runtime();
        rt.update(|s, tx| {
            s.islands
                .push(json!({"id":"two","name":"Two","version":"v1"}));
            s.island_dock.layout.columns =
                vec![vec![BOT.into()], vec!["item".into(), "two".into()]];
            s.island_dock.layout.heights.insert("item".into(), 260.0);
            s.island_dock.popup = Some(Popup::Layouts);
            s.island_dock.input = rune::TextEdit::new("Dual");
            super::super::save_layout(s);
            super::super::close_popup(s);
            open(s, "item", tx);
            open(s, USAGE, tx);
        });
        rt.frame(0.0);
        // Shrink the main window to narrow phone width and redock both detached widgets.
        rt.set_viewport((420.0, 760.0), 1.0);
        rt.frame(0.0);
        rt.update(|s, _| {
            dock(s, USAGE);
            dock(s, "item");
        });
        assert!(is_shown(&rt.state, "item"));
        assert_eq!(rt.state.island_dock.layout.columns.len(), 2);
        assert_eq!(
            rt.state.island_dock.layout.heights.get("item"),
            Some(&260.0)
        );

        // Widen back to desktop, detach "two", then apply the saved layout and confirm "two" re-docks.
        rt.set_viewport((1180.0, 780.0), 1.0);
        rt.frame(0.0);
        rt.update(|s, tx| {
            open(s, "two", tx);
            assert!(detached(s, "two"));
            s.island_dock.popup = Some(Popup::Layouts);
            super::super::apply_layout(s, "Dual");
        });
        rt.frame(0.0);
        assert!(!detached(&rt.state, "two"));
        assert!(is_shown(&rt.state, "two"));
    }

    #[test]
    fn a_widget_taken_back_while_all_are_hidden_leaves_the_others_at_their_bookmarks() {
        // It left a place among the panes when it moved out, or just its bookmark.
        for placed in [true, false] {
            let mut rt = runtime();
            rt.update(|s, tx| {
                s.islands
                    .push(json!({"id":"two","name":"Two","version":"v1"}));
                show(s, "two");
                if placed {
                    show(s, "item");
                }
                open(s, "item", tx);
                super::super::collapse(s);
            });
            rt.frame(0.0);
            assert!(rt.find("island-bookmark-two").is_none());
            rt.update(|s, _| dock(s, "item"));
            rt.frame(0.0);
            assert_eq!(super::super::columns(&rt.state), [["item"]]);
            assert!(rt.find("island-bookmark-two").is_some());
        }
    }

    #[test]
    fn usage_dynamic_island_displays_lowest_quota_and_special_bookmarks_offer_popout() {
        let (mut rt, key) = opened(
            |s| {
                s.panel_cache.insert(
                    crate::model::USAGE_LIMITS.into(),
                    json!({"groups":[
                        {"id":"codex","provider":"codex","name":"Codex","rows":[{"label":"Weekly","left":18}]}
                    ]}),
                );
            },
            USAGE,
        );
        rt.update(|s, tx| change_mode(s, USAGE, Mode::Island, tx));
        rt.frame(0.0);
        let island_key = rt.state.island_dock.window(USAGE).unwrap().key().to_owned();
        assert_ne!(island_key, key);
        rt.with_window(&island_key, |w| {
            w.frame(0.0);
            let expected = format!(
                "Codex\u{2003}{}",
                genmubot_client_core::i18n::t("剩 {0}%", &["18"])
            );
            assert!(
                w.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some(expected.as_str()))
            );
            assert!(w.elements().iter().any(|e| {
                e.key.as_deref() == Some("widget-face")
                    && e.label
                        .as_deref()
                        .is_some_and(|name| name.contains(&expected.replace('\u{2003}', ", ")))
            }));
        })
        .unwrap();

        // Built-in rail bookmarks open context menus with "Open in new window".
        rt.update(|s, _| {
            super::super::minimize(s, BOT);
            for id in [SPACE, BOT, COLLAB] {
                super::super::open_menu(s, id, None);
                assert!(super::super::bookmark_menu(s).is_some(), "{id}");
            }
        });
    }
}
