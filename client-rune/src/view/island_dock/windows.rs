//! A pane in its own native window keeps the same workbench, widget VM and connector cache.
use super::*;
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
    SUPPORTED && s.ready && id != BOT && visible_pane(s, id) && !super::super::quota::frozen(s, id)
}

// Only the local navigation snapshot knows about desktop windows. Never serialize
// native keys, widget content or a second copy of the workbench layout.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct WidgetWindow {
    #[serde(skip)]
    handle: Option<rune::WindowHandle>,
    frame: Option<Frame>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Frame {
    position: (i32, i32),
    size: (u32, u32),
    scale: f64,
}

impl Frame {
    fn placement(self) -> Option<WindowPlacement> {
        let p = WindowPlacement {
            position: self.position,
            content_size: self.size,
            scale: self.scale,
            ..Default::default()
        };
        let (w, h) = p.logical_content_size();
        ((0.25..=8.0).contains(&self.scale)
            && (280.0..=16384.0).contains(&w)
            && (240.0..=16384.0).contains(&h)
            && self.position.0.unsigned_abs() < 1_000_000
            && self.position.1.unsigned_abs() < 1_000_000)
            .then_some(p)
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
    if !allowed(s, id) || narrow(s) {
        return;
    }
    if let Some(window) = s.island_dock.window(id).filter(|w| !w.is_closed()) {
        tx.focus_window(window.key());
        return;
    }
    spawn(s, id, pointer, tx);
    s.island_dock.layouts_revision = s.island_dock.layouts_revision.wrapping_add(1);
    super::sync(s);
}

fn spawn(s: &mut State, id: &str, pointer: Option<(i32, i32)>, tx: &mut Tx) {
    let title = if id == SPACE {
        tr("资料空间")
    } else {
        island(s, id)
            .and_then(super::super::connector_widget::name)
            .filter(|name| !name.contains('@'))
            .unwrap_or_else(|| tr("挂件"))
    };
    // Never reuse an old window key, even if the next workbench has a pane with the same ID.
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let key = format!("widget-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let mut spec = SharedWindowSpec::new(key, title, (420.0, 640.0), view)
        .min_size((280.0, 240.0))
        .on_placement(placed)
        .on_close(|s: &mut State, tx| {
            if !rune::quitting()
                && let Some(id) = current(s, tx.window_key()).cloned()
            {
                dock(s, &id);
            }
        });
    if s.island_dock.restore_pending {
        spec = spec.open_inactive();
    }
    let entry = s.island_dock.windows.entry(id.to_owned()).or_default();
    if let Some((x, y)) = pointer {
        let scale = crate::desktop::main_placement().map_or(1.0, |p| p.scale);
        #[cfg(target_os = "macos")]
        {
            spec = spec.logical_position((x as f64 / scale - 160., y as f64 / scale - 40.));
        }
        #[cfg(not(target_os = "macos"))]
        {
            spec = spec.options(rune::WindowOptions::default().position((
                x.saturating_sub((160.0 * scale) as i32),
                y.saturating_sub((40.0 * scale) as i32),
            )));
        }
    } else if let Some(p) = entry.frame.and_then(Frame::placement) {
        spec = spec.window_placement(p);
    }
    entry.handle = Some(tx.open_shared_window(spec));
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
        entry.frame = Some(Frame {
            position: p.position,
            size: p.content_size,
            scale: p.scale,
        });
        // Keep motion off the preference writer. Explicit quit still saves the latest frame.
        let delay = Duration::from_millis(350);
        s.island_dock.placement_due = Some(Instant::now() + delay);
        tx.wake_after(delay);
    }
    false
}

fn dock(s: &mut State, id: &str) {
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
    let id = id.to_owned();
    header
        .cursor(rune::Cursor::Grab)
        .on_double_press(|s: &mut State, tx: &mut Tx| {
            if let Some(id) = current(s, tx.window_key()).cloned() {
                dock(s, &id);
            }
        })
        .on_drag(move |s: &mut State, drag, tx| {
            let Some(w) = s
                .island_dock
                .window(&id)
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
            drag.data = 2.0;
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
    col()
        .key("widget-window")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(widget_pane(s, &k, id))
        .children(super::super::widget::overlays_for(s, &k, Some(id)))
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
        saved[BOT] = json!({});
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
        assert_eq!(next.shared_window_keys().len(), 1);
        assert_eq!(next.state.island_dock.windows.len(), 1);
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
