//! A pane in its own native window keeps the same workbench, widget VM and connector cache.
use super::*;
use crate::theme::{ISLAND, island_surface};
use rune::{SharedWindowSpec, Tx, WindowPlacement};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub(super) const SUPPORTED: bool = cfg!(any(
    target_os = "macos",
    target_os = "windows",
    target_os = "linux"
));

pub(super) fn allowed(s: &State, id: &str) -> bool {
    SUPPORTED && s.ready && visible_pane(s, id) && !super::super::quota::frozen(s, id)
}

// Only the local navigation snapshot knows about desktop windows. Never serialize
// native keys, widget content or a second copy of the workbench layout.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct WidgetWindow {
    #[serde(skip)]
    handle: Option<rune::WindowHandle>,
    #[serde(default)]
    mode: Mode,
    frame: Option<Frame>,
    compact: Option<Frame>,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Full,
    Icon,
    Island,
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
    pub(super) fn compact(&self) -> bool {
        self.mode != Mode::Full
    }

    fn placement(&self) -> Option<WindowPlacement> {
        if !self.compact() {
            return self.frame?.placement();
        }
        // Keep the right edge by the minimize button, even when the island changes width.
        let f = self.compact.or(self.frame)?;
        let mut p = f.validated()?;
        let (w, h) = self.mode.size();
        let size = (
            (w as f64 * f.scale).round() as u32,
            (h as f64 * f.scale).round() as u32,
        );
        p.position.0 += f.size.0 as i32 - size.0 as i32;
        p.content_size = size;
        // Fit a new icon or a widening island. A saved icon may live on a different
        // display from the full window, so don't pull it back to the latter's screen.
        if (self.compact.is_none() || self.mode == Mode::Island)
            && let Some(display) = self.handle.as_ref().and_then(|w| w.display())
        {
            let (origin, area) = display.work_area();
            p.position = fit(p.position, size, origin, area);
        }
        Some(p)
    }
}

fn fit(
    (x, y): (i32, i32),
    (w, h): (u32, u32),
    (left, top): (i32, i32),
    (width, height): (u32, u32),
) -> (i32, i32) {
    (
        x.clamp(left, left.saturating_add_unsigned(width.saturating_sub(w))),
        y.clamp(top, top.saturating_add_unsigned(height.saturating_sub(h))),
    )
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Frame {
    position: (i32, i32),
    size: (u32, u32),
    scale: f64,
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

    fn placement(self) -> Option<WindowPlacement> {
        self.validated().filter(|p| {
            let (w, h) = p.logical_content_size();
            w >= 280.0 && h >= 240.0
        })
    }
}

impl DockState {
    pub(super) fn window(&self, id: &str) -> Option<&rune::WindowHandle> {
        self.windows.get(id)?.handle.as_ref()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn has_live_window(&self) -> bool {
        self.windows
            .values()
            .any(|w| w.handle.as_ref().is_some_and(|h| !h.is_closed()))
    }

    pub(crate) fn has_mail_window(&self, islands: &[Value]) -> bool {
        !self.windows.is_empty()
            && islands.iter().any(|item| {
                item["kind"] == "mail"
                    && item["id"]
                        .as_str()
                        .is_some_and(|id| self.window(id).is_some())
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
            .filter_map(|(id, value)| {
                Some((id.clone(), serde_json::from_value(value.clone()).ok()?))
            })
            .collect();
        self.restore_pending = !self.windows.is_empty();
    }

    pub(super) fn remove_window(&mut self, id: &str) {
        if let Some(entry) = self.windows.remove(id) {
            self.layouts_revision = self.layouts_revision.wrapping_add(1);
            if let Some(handle) = entry.handle
                && !handle.is_closed()
            {
                handle.close();
            }
        }
    }

    pub(super) fn close_windows(&mut self) {
        self.restore_pending = false;
        self.expand_pending = None;
        self.placement_due = None;
        for (_, entry) in std::mem::take(&mut self.windows) {
            if let Some(window) = entry.handle {
                window.close();
            }
        }
    }
}

impl Drop for DockState {
    fn drop(&mut self) {
        self.close_windows();
    }
}

pub(super) fn sync(s: &mut State) {
    let gone = s
        .island_dock
        .windows
        .iter()
        .filter(|(id, entry)| {
            entry
                .handle
                .as_ref()
                .is_some_and(|window| window.is_closed() || (s.ready && !allowed(s, id)))
        })
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    for id in gone {
        s.island_dock.remove_window(&id);
    }
}

/// The main window may never be shown on a login launch. Wait for the live
/// workbench, not a preview or the previous account's list.
pub(crate) fn poll_windows(s: &mut State, tx: &mut Tx) -> bool {
    if let Some(at) = s.island_dock.placement_due {
        if let Some(left) = at.checked_duration_since(Instant::now()) {
            tx.wake_after(left);
        } else {
            s.island_dock.placement_due = None;
            s.island_dock.layouts_revision = s.island_dock.layouts_revision.wrapping_add(1);
        }
    }
    if let Some(key) = s.island_dock.expand_pending.take()
        && let Some(id) = current(s, Some(&key)).cloned()
    {
        change_mode(s, &id, Mode::Full, tx);
        return true;
    }
    if !s.island_dock.restore_pending || !s.ready || !s.bots_loaded || s.snapshot_preview {
        return false;
    }
    for id in s.island_dock.windows.keys().cloned().collect::<Vec<_>>() {
        if allowed(s, &id) {
            spawn(s, &id, None, tx);
        } else {
            s.island_dock.remove_window(&id);
        }
    }
    s.island_dock.restore_pending = false;
    super::sync(s);
    true
}

pub(super) fn open(s: &mut State, id: &str, tx: &mut Tx) {
    tear_off(s, id, None, tx);
}

pub(super) fn tear_off(s: &mut State, id: &str, pointer: Option<(i32, i32)>, tx: &mut Tx) {
    if !allowed(s, id) {
        return;
    }
    if let Some(window) = s.island_dock.window(id).filter(|w| !w.is_closed()) {
        if s.island_dock.windows[id].compact() {
            change_mode(s, id, Mode::Full, tx);
        } else {
            tx.focus_window(window.key());
        }
        return;
    }
    if narrow(s) {
        return;
    }
    spawn(s, id, pointer, tx);
    s.island_dock.layouts_revision = s.island_dock.layouts_revision.wrapping_add(1);
    super::sync(s);
}

fn spawn(s: &mut State, id: &str, pointer: Option<(i32, i32)>, tx: &mut Tx) {
    if id == BOT {
        super::super::bot_pulls::dismiss(s);
    }
    let title = pane_bookmark(s, id)
        .map(|item| item.name)
        .filter(|name| !name.contains('@'))
        .unwrap_or_else(|| tr("挂件"));
    // Never reuse an old window key, even if the next workbench has a pane with the same ID.
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let key = format!("widget-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let entry = s.island_dock.windows.entry(id.to_owned()).or_default();
    let size = entry.mode.size();
    let mut options = rune::WindowOptions::default();
    if entry.compact() {
        // Only the small surface is a window. Do not leave an invisible full-size hit area.
        options = options
            .borderless(true)
            .transparent(true)
            .resizable(false)
            .min_size(size)
            .max_size(size);
    } else {
        options = options.min_size((280.0, 240.0));
    }
    let mut spec = SharedWindowSpec::new(key, title, size, view)
        .on_placement(placed)
        .on_close(|s: &mut State, tx| {
            if !rune::quitting()
                && let Some(id) = current(s, tx.window_key()).cloned()
            {
                dock(s, &id);
            }
        });
    if entry.compact() {
        spec = spec.macos_window(rune::MacWindowOptions::default().accepts_first_mouse(true));
    }
    if s.island_dock.restore_pending {
        spec = spec.open_inactive();
    }
    if let Some((x, y)) = pointer {
        let scale = crate::desktop::main_placement().map_or(1.0, |p| p.scale);
        #[cfg(target_os = "macos")]
        {
            spec = spec.logical_position((x as f64 / scale - 160., y as f64 / scale - 40.));
        }
        #[cfg(not(target_os = "macos"))]
        {
            options = options.position((
                x.saturating_sub((160.0 * scale) as i32),
                y.saturating_sub((40.0 * scale) as i32),
            ));
        }
    } else if let Some(p) = entry.placement() {
        spec = spec.window_placement(p);
    }
    let next = tx.open_shared_window(spec.options(options));
    if let Some(previous) = entry.handle.replace(next) {
        // The retired window's close callback cannot dock its replacement.
        previous.close();
    }
}

fn change_mode(s: &mut State, id: &str, mode: Mode, tx: &mut Tx) {
    if !allowed(s, id) {
        return;
    }
    let Some(entry) = s.island_dock.windows.get_mut(id) else {
        return;
    };
    if entry.mode == mode {
        return;
    }
    // Install the new content and native bounds together. Resizing a transparent shared
    // surface in place can leave the old viewport drawn and hit-tested until the next focus.
    entry.mode = mode;
    spawn(s, id, None, tx);
    s.island_dock.layouts_revision = s.island_dock.layouts_revision.wrapping_add(1);
}

pub(in crate::view) fn shrink_key(k: &Kit, key: impl Into<String>) -> El {
    super::super::icon_key::round_icon_key_tx(
        key,
        tr("最小化"),
        &icons::MINIMIZE2,
        28.0,
        k,
        Default::default(),
        |s, tx| {
            if let Some(id) = current(s, tx.window_key()).cloned() {
                change_mode(s, &id, Mode::Icon, tx);
            }
        },
    )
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
        && let Some(entry) = s.island_dock.windows.values_mut().find(|entry| {
            entry
                .handle
                .as_ref()
                .is_some_and(|h| Some(h.key()) == tx.window_key())
        })
    {
        let frame = Frame {
            position: p.position,
            size: p.content_size,
            scale: p.scale,
        };
        if entry.compact() {
            if frame.validated().is_none() {
                return false;
            }
            entry.compact = Some(frame);
        } else {
            if frame.placement().is_none() {
                return false;
            }
            entry.frame = Some(frame);
        }
        // Keep motion off the preference writer. Explicit quit still saves the latest frame.
        let delay = Duration::from_millis(350);
        s.island_dock.placement_due = Some(Instant::now() + delay);
        tx.wake_after(delay);
    }
    false
}

fn dock(s: &mut State, id: &str) {
    if id == BOT {
        super::super::bot_pulls::dismiss(s);
    }
    s.island_dock.remove_window(id);
    if allowed(s, id) {
        s.island_dock.collapsed = false;
        reveal(s, id);
    }
    if !s.fixture {
        crate::desktop::return_to_window();
    }
}

// macOS expresses both endpoints in the pixels of their respective displays.
// Compare in desktop points there. Windows and X11 share a physical pixel grid.
fn desktop_point((x, y): (i32, i32), scale: f32) -> (f32, f32) {
    let unit = if cfg!(target_os = "macos") {
        scale
    } else {
        1.0
    };
    (x as f32 / unit, y as f32 / unit)
}

fn inside(p: WindowPlacement, point: (f32, f32)) -> bool {
    let (x, y) = desktop_point(p.content_position, p.scale as f32);
    let (w, h) = desktop_point(
        (p.content_size.0 as i32, p.content_size.1 as i32),
        p.scale as f32,
    );
    (x..x + w).contains(&point.0) && (y..y + h).contains(&point.1)
}

fn move_window(w: &rune::WindowHandle, x: f32, y: f32) {
    #[cfg(target_os = "macos")]
    w.set_logical_position((x as f64, y as f64));
    #[cfg(not(target_os = "macos"))]
    w.set_position((x as i32, y as i32));
}

/// Keep native title-bar movement available for arranging overlapping windows.
/// Dragging the widget's own header back onto the workbench docks it.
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
                .and_then(|entry| entry.handle.as_ref())
                .filter(|w| Some(w.key()) == tx.window_key())
            else {
                return;
            };
            if drag.phase != Phase::Up {
                tx.live_only();
            }
            let Some(point) = drag.screen_point() else {
                if drag.phase == Phase::Down {
                    tx.drag_window();
                }
                return;
            };
            let (x, y) = desktop_point(point, tx.scale());
            if drag.phase == Phase::Down {
                if let Some(p) = w.placement() {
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
            if drag.cancelled() {
                if drag.data == 2.0 {
                    move_window(w, ox, oy);
                }
                return;
            }
            let (dx, dy) = (x - px, y - py);
            if drag.data == 1.0 && dx.hypot(dy) < 6.0 {
                return;
            }
            if drag.data != 2.0 {
                s.island_dock.dropped = Some(id.clone());
                drag.data = 2.0;
            }
            if drag.phase == Phase::Up
                && crate::desktop::main_placement().is_some_and(|p| inside(p, (x, y)))
            {
                tx.animated();
                dock(s, &id);
            } else {
                move_window(w, ox + dx, oy + dy);
            }
        })
}

fn view(s: &State, cx: &mut rune::Cx<State>) -> El {
    let Some(id) = current(s, cx.window_key()).filter(|id| allowed(s, id)) else {
        return el();
    };
    let k = crate::theme::with_system(s, cx.system_dark());
    let entry = &s.island_dock.windows[id];
    if entry.compact() {
        return compact_view(s, &k, id, entry.mode);
    }
    let title_bar = cfg!(target_os = "macos") && cx.titlebar_inset() > 0.0;
    let top = if title_bar {
        super::super::TRAFFIC_LIGHT_BOTTOM + 8.0
    } else {
        0.0
    };
    let window = col()
        .key("widget-window")
        .w_full()
        .h_full()
        .fill(k.c.page)
        // Keep the system buttons and drag strip separate from every widget's own header.
        .children(title_bar.then(|| row().key("widget-titlebar").w_full().h(top).window_drag()));
    if id == BOT {
        let (width, height) = cx.window_size();
        let zoom = crate::theme::zoom(s);
        let view = [width / zoom, (height - top).max(0.0) / zoom];
        s.characters.begin_view();
        crate::art::sharpness(s, cx.env().scale * zoom);
        let mut list = col()
            .absolute(0.0, top)
            .size(view[0], view[1])
            .origin(0.0, 0.0)
            .scale(zoom)
            .child(super::super::sidebar(s, &k, false, view[0]))
            .children(
                super::super::bot_pulls::peek(s, &k).map(|peek| peek.anchored_in("bot-panel")),
            );
        if s.bot_carried.is_some() {
            list = list.children(
                super::super::mail::drag_chip(s, &k, view[0].min(220.0))
                    .into_iter()
                    .flatten(),
            );
        }
        return window.child(list);
    }
    window
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(widget_pane(s, &k, id)),
        )
        .children(super::super::widget::overlays_for(s, &k, Some(id)))
}

fn compact_view(s: &State, k: &Kit, id: &str, mode: Mode) -> El {
    let Some(item) = pane_bookmark(s, id) else {
        return el();
    };
    let folded = mode == Mode::Icon;
    let label = genmubot_client_core::i18n::t(
        if folded {
            "以灵动岛显示 {0}"
        } else {
            "打开挂件 {0}"
        },
        &[&item.name],
    );
    let face = row()
        .key("widget-face")
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .hover_group()
        .hover(crate::theme::hover_fill(k))
        .press(k.c.pressed)
        .radius(ISLAND / 2.0)
        .center_y()
        .h(ISLAND)
        .grow(1.0)
        .min_w(0.0)
        .child(
            el().size(ISLAND, ISLAND)
                .center()
                .child(bookmark_mark(s, k, &item, 22.0)),
        )
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if let Some(id) = current(s, tx.window_key()).cloned()
                && !gesture::ends_drag(s, &id, tx)
            {
                change_mode(s, &id, if folded { Mode::Island } else { Mode::Full }, tx);
            }
        });
    let mut face = crate::theme::focus_ring(k, face, ISLAND / 2.0);
    let mut line = row().center_y().size(mode.size().0, ISLAND);
    if folded {
        if id == BOT
            && let Some(dot) = super::super::sidebar::news_dot(s, k)
        {
            face = face.child(dot.absolute(ISLAND - 13.0, 6.0));
        }
        line = line.child(movable(face, id));
    } else {
        let face = face
            .child(
                text(item.name)
                    .font(font(k, 14.0, 600.0))
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )
            .children(
                item.team
                    .and_then(|item| super::super::connector_widget::team_mark(item, k)),
            )
            .children(shelf_badge(s, id, k, true))
            .pr(6.0);
        line = line
            .child(movable(face, id))
            .child(shrink_key(k, "widget-shrink"))
            .pr(8.0);
    }
    // The native window casts the outer shadow. Do not cut a second shadow into a square.
    col()
        .clip_rounded(ISLAND / 2.0)
        .child(island_surface(line, s, k))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec, Env};
    use serde_json::json;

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
            .headless_runtime(size, Env::new(false, 1.0));
        rt.frame(0.0);
        rt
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
                window.update(|s, _| dock(s, "item"));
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
    fn a_bot_pull_preview_fits_the_smallest_desktop_list_at_both_zooms() {
        for zoom in [80.0, 130.0] {
            let mut rt = runtime();
            rt.update(|s, tx| {
                crate::fixtures::pulls(s);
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
                w.frame(0.0);
                w.settle_all();
                w.frame(0.0);
                let ([_, top, _, _], _) = w.presented("bot-panel").unwrap();
                for key in [
                    "bot-pulls-peek",
                    "bot-pulls-header-fixture-work",
                    "bot-pull-org/genmubot-128",
                ] {
                    let (bounds @ [x, y, width, height], _) = w.presented(key).unwrap();
                    assert!(
                        x >= 0.0 && y >= top && x + width <= size.0 && y + height <= size.1,
                        "{zoom}% {key} {bounds:?}"
                    );
                }
            })
            .unwrap();
            rt.frame(0.0);
            assert!(rt.find("bot-pulls-peek").is_none());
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
                assert!(w.find(&format!("island-refresh-{id}")).is_some());
                assert_eq!(
                    w.find(&format!("island-repositories-{id}")).is_some(),
                    id == personal
                );
                assert!(w.find("bot-panel-header").is_none());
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
    fn desktop_bot_rows_route_only_visible_work_and_keep_menus_on_the_workbench() {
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
                let (x, y) = w.find(&format!("bot-{id}")).unwrap();
                w.secondary_down(x, y);
                w.secondary_up(x, y);
                w.frame(0.0);
                assert_eq!(w.state.menu_at, None);
                assert_eq!(w.state.panel.is_some(), id == "home");
            }
        })
        .unwrap();
        rt.frame(0.0);
        assert!(rt.find("bot-menu-pin").is_some());
        rt.state.panel = None;
        rt.with_window(&key, |w| press(w, "new-bot")).unwrap();
        rt.frame(0.0);
        assert!(rt.find("bot-add-new").is_some());
        rt.state.panel = None;
        rt.with_window(&key, |w| press(w, "sidebar-search"))
            .unwrap();
        assert_eq!(rt.state.panel.as_deref(), Some("search"));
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
            ("widget-face", Mode::Island),
            ("widget-face", Mode::Full),
        ] {
            let key = rt.shared_window_keys()[0].to_owned();
            rt.with_window(&key, |w| press(w, button)).unwrap();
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
            ("widget-face", Mode::Island),
            ("widget-shrink", Mode::Icon),
            ("widget-face", Mode::Island),
            ("widget-face", Mode::Full),
            ("island-minimize-item", Mode::Icon),
            ("island-bookmark-item", Mode::Full),
        ] {
            if button == "island-bookmark-item" {
                press(&mut rt, button);
                rt.update(|s, tx| assert!(poll_windows(s, tx)));
            } else {
                let key = rt.shared_window_keys()[0].to_owned();
                rt.with_window(&key, |w| press(w, button)).unwrap();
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
            rt.with_window(&key, |w| {
                w.frame(0.0);
                assert_eq!(w.find("widget-item").is_some(), mode == Mode::Full);
                assert_eq!(w.find("widget-face").is_some(), mode != Mode::Full);
                if mode != Mode::Full {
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
            assert!(w.accessibility_action("widget-face", rune::accesskit::Action::Click, None));
            w.frame(0.0);
        })
        .unwrap();
        rt.frame(0.0);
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
}
