//! Transient, non-activating neighbour of a parked icon.
use super::super::popout;
use super::windows::Side;
use super::*;
use crate::theme;
use rune::{Tx, WindowPlacement};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

const CAP: f32 = 36.;
const ROW: f32 = 44.;
const LEAVE: Duration = Duration::from_millis(160);

fn metrics(s: &State) -> (f32, f32, f32) {
    let f = (s.font_size / 14.).max(1.);
    ((CAP * f).ceil(), (ROW * f).ceil(), f)
}

pub(super) struct Peek {
    id: String,
    handle: rune::WindowHandle,
    deadline: Option<Instant>,
    leave: Option<Instant>,
    icon: bool,
    card: bool,
    rows: usize,
    corner: f32,
}

impl Drop for Peek {
    fn drop(&mut self) {
        self.handle.close();
    }
}

pub(super) fn dismiss(s: &mut State) {
    s.island_dock.edge_peek = None;
}

pub(super) fn place(src: WindowPlacement, side: Side, (w, h): (f32, f32)) -> WindowPlacement {
    let scale = src.scale.max(1.);
    let px = |len: f32| (f64::from(len) * scale).round() as i32;
    let ((x, y), (iw, ih)) = (
        src.content_position,
        (src.content_size.0 as i32, src.content_size.1 as i32),
    );
    let (mut w, mut h, gap) = (px(w), px(h), px(4.));
    let mut pos = match side {
        Side::Left => (x + iw + gap, y + (ih - h) / 2),
        Side::Right => (x - w - gap, y + (ih - h) / 2),
        Side::Top => (x + (iw - w) / 2, y + ih + gap),
        Side::Bottom => (x + (iw - w) / 2, y - h - gap),
    };
    if let Some((origin, area)) = src.work_area.or(src.display) {
        (w, h) = (w.min(area.0 as i32), h.min(area.1 as i32));
        pos = popout::fit(pos, (w as u32, h as u32), origin, area);
    }
    WindowPlacement {
        position: pos,
        content_position: pos,
        content_size: (w as u32, h as u32),
        scale,
        display: src.display,
        work_area: src.work_area,
        ..Default::default()
    }
}

fn frame(s: &State, id: &str, size: (f32, f32)) -> Option<WindowPlacement> {
    let w = s.island_dock.window(id)?;
    (!w.is_closed() && !w.is_concealed() && w.is_minimized() != Some(true))
        .then(|| {
            Some(place(
                windows::edge_placement(s, id)?,
                windows::snapped(s, id)?,
                size,
            ))
        })
        .flatten()
}

fn contact(p: &mut Peek, tx: &mut Tx) {
    p.leave = if p.card || p.icon {
        None
    } else {
        tx.wake_after(LEAVE);
        Some(Instant::now() + LEAVE)
    };
}

pub(super) fn bind(face: El, id: &str) -> El {
    let id = id.to_owned();
    face.hover_delays(TAB_DWELL, Duration::ZERO)
        .on_hover_change(move |s: &mut State, inside, tx| {
            if let Some(p) = s.island_dock.edge_peek.as_mut().filter(|p| p.id == id) {
                p.icon = inside;
                return contact(p, tx);
            }
            if !inside || tx.pressing() || !windows::allowed(s, &id) {
                return;
            }
            let Some(entry) = pane_bookmark(s, &id) else {
                return;
            };
            let k = crate::theme::with_system_unscaled(s, false);
            let (cap, _, f) = metrics(s);
            let width = (measure_width(s, &entry.name, font(&k, 13., 600.)).ceil() + 54.)
                .clamp(90., (256. * f).ceil());
            let Some(f) = frame(s, &id, (width, cap)) else {
                return;
            };
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let key = format!("edge-peek-{}", NEXT.fetch_add(1, Ordering::Relaxed));
            let corner = theme::glass_radius(s);
            let options = popout::frameless()
                .always_on_top(true)
                .resizable(false)
                .macos(|m| m.corner_radius(corner).corner_curve_circular());
            let spec = popout::shared_window(key, tr("速览"), f.logical_content_size(), view)
                .window_placement(f)
                .options(options)
                .open_inactive();
            dismiss(s);
            s.island_dock.edge_peek = Some(Peek {
                id: id.clone(),
                handle: tx.open_shared_window(spec),
                deadline: Some(Instant::now() + PREVIEW_DWELL),
                leave: None,
                icon: true,
                card: false,
                rows: 0,
                corner,
            });
            tx.wake_after(PREVIEW_DWELL);
        })
}

pub(super) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    poll_at(s, tx, Instant::now())
}

pub(super) fn poll_at(s: &mut State, tx: &mut Tx, now: Instant) -> bool {
    let Some(p) = s.island_dock.edge_peek.as_ref() else {
        return false;
    };
    if p.corner != theme::glass_radius(s)
        || !windows::allowed(s, &p.id)
        || windows::snapped(s, &p.id).is_none()
        || p.handle.is_closed()
        || p.leave.is_some_and(|at| at <= now)
    {
        dismiss(s);
        return true;
    }
    if let Some(at) = p.leave.or(p.deadline.filter(|at| *at > now)) {
        tx.wake_after(at.saturating_duration_since(now));
        return false;
    }
    let (id, first, old) = (p.id.clone(), p.deadline.is_some(), p.rows);
    if first {
        glance::warm(s, &id);
    }
    let n = glance::cached_rows(s, &id, 3).len().max(1);
    if old == n {
        if let Some(p) = s.island_dock.edge_peek.as_mut() {
            p.deadline = None;
        }
        return false;
    }
    let (cap, row_h, f) = metrics(s);
    let Some(f) = frame(
        s,
        &id,
        (
            (264. * f).ceil(),
            cap + row_h * n as f32 + glance::row_inset(s),
        ),
    ) else {
        dismiss(s);
        return true;
    };
    let Some(p) = s.island_dock.edge_peek.as_mut() else {
        return false;
    };
    (p.rows, p.deadline) = (n, None);
    let (w, h) = f.logical_content_size();
    p.handle.set_frame(
        [
            f.position.0 as f32 / f.scale as f32,
            f.position.1 as f32 / f.scale as f32,
            w,
            h,
        ],
        (!s.motion.reduced_motion()).then(|| Spring::from_motion(0.24, 0.)),
    );
    tx.animated();
    true
}

fn view(s: &State, cx: &mut rune::Cx<State>) -> El {
    let Some(p) = s
        .island_dock
        .edge_peek
        .as_ref()
        .filter(|p| Some(p.handle.key()) == cx.window_key() && windows::allowed(s, &p.id))
    else {
        return el();
    };
    crate::theme::observe(s, cx);
    let k = crate::theme::with_system_unscaled(s, cx.system_dark());
    card(s, &k, &p.id.clone(), p.rows > 0).on_hover_change(|s: &mut State, inside, tx| {
        if let Some(p) = s
            .island_dock
            .edge_peek
            .as_mut()
            .filter(|p| Some(p.handle.key()) == tx.window_key())
        {
            p.card = inside;
            contact(p, tx);
        }
    })
}

fn on_peek(s: &mut State, tx: &mut Tx, id: &str, act: impl FnOnce(&mut State)) {
    if s.island_dock
        .edge_peek
        .as_ref()
        .is_some_and(|p| p.id == id && Some(p.handle.key()) == tx.window_key())
    {
        dismiss(s);
        act(s);
        tx.animated();
    }
}

fn card(s: &State, k: &Kit, id: &str, expanded: bool) -> El {
    let Some(entry) = pane_bookmark(s, id) else {
        return el();
    };
    let ((cap, row_h, f), pane_id, corner) =
        (metrics(s), id.to_owned(), crate::theme::corner(s, 128));
    let header = theme::focus_ring(
        k,
        flex_row("edge-preview-header", 8.)
            .role("button")
            .label(entry.name.clone())
            .focusable(true)
            .h(cap)
            .px(12.)
            .hover(theme::hover_fill(k))
            .press(k.c.pressed)
            .child(bookmark_mark(s, k, &entry, 16.))
            .child(clipped(entry.name.clone(), font(k, 13., 600.), k.c.text_base).max_lines(1))
            .on_press(move |s: &mut State, tx: &mut Tx| {
                on_peek(s, tx, &pane_id, |s| show(s, &pane_id))
            }),
        corner,
    );
    let header = if expanded {
        header.corners([corner, corner, 0.0, 0.0])
    } else {
        header
    };
    let mut body = col().grow(1.).min_w(0.).child(header);
    if expanded {
        body = body.child(theme::hairline(k));
        let rows = glance::cached_rows(s, id, 3);
        let inset = corner - crate::theme::radius::MD;
        let pad = 12. - inset;
        let mut list = col()
            .key("edge-preview-rows")
            .w_full()
            .min_w(0.)
            .px(inset)
            .pb(inset);
        if rows.is_empty() {
            list = list.child(glance::empty_body(s, k, &entry).h(row_h - 1.));
        }
        let rows_len = rows.len();
        for (index, item) in rows.iter().enumerate() {
            let (target, pane_id) = (Arc::new(item.clone()), id.to_owned());
            let bottom_gap = if index + 1 < rows_len { 2.0 } else { 0.0 };
            let row_btn = glance::preview_row(
                k,
                format!("edge-preview-row-{index}"),
                item,
                (true, pad, (116. * f).ceil()),
                move |s, tx| on_peek(s, tx, &pane_id, |s| target.visit(s, &pane_id)),
                move |el| el.mt(2.0).mb(bottom_gap),
            );
            let slot = if index == 0 {
                col().h(row_h - 1.0).w_full().min_w(0.).child(row_btn)
            } else {
                col()
                    .h(row_h)
                    .w_full()
                    .min_w(0.)
                    .child(el().px(pad).child(theme::hairline(k)))
                    .child(row_btn)
            };
            list = list.child(slot);
        }
        body = body.child(list);
    }
    theme::compact_surface(
        body.w_full().h_full(),
        s,
        k,
        corner,
        rune::SystemMaterial::Glass,
    )
    .key("edge-preview")
    .w_full()
    .h_full()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peeks_open_inward_and_fit_negative_work_areas_at_display_scale() {
        for side in [Side::Left, Side::Right, Side::Top, Side::Bottom] {
            let src = WindowPlacement {
                content_position: match side {
                    Side::Left | Side::Top => (-1500, -320),
                    _ => (-80, 400),
                },
                content_size: (80, 80),
                scale: 2.,
                work_area: Some(((-1500, -320), (1500, 800))),
                ..Default::default()
            };
            for size in [(90., CAP), (264., CAP + 3. * ROW + 6.)] {
                let p = place(src, side, size);
                let (x, y) = p.position;
                let (w, h) = (p.content_size.0 as i32, p.content_size.1 as i32);
                assert!(x >= -1500 && y >= -320 && x + w <= 0 && y + h <= 480);
                assert!(match side {
                    Side::Left => x >= -1420,
                    Side::Top => y >= -240,
                    Side::Right => x + w <= -80,
                    Side::Bottom => y + h <= 400,
                });
            }
        }
    }

    #[test]
    fn edge_peek_status() {
        for (data, status) in [
            (None, "glance-loading"),
            (Some(serde_json::json!({})), "glance-empty"),
            (
                Some(serde_json::json!({"error":"offline"})),
                "glance-failed",
            ),
        ] {
            let mut s = State {
                fixture: true,
                ready: true,
                ..State::default()
            };
            if let Some(data) = data {
                s.panel_cache.insert(s.edge_limits(), data);
            }
            let mut rt = rune::Runtime::new(
                s,
                |s, _| card(s, &theme::with_system_unscaled(s, false), USAGE, true),
                (264., 90.),
                rune::Env::default(),
            );
            rt.frame(0.);
            assert!(rt.find("edge-preview-header").is_some());
            assert!(rt.find(status).is_some(), "{status}");
            assert!(rt.find("edge-preview-row-0").is_none());
        }
    }

    #[test]
    fn edge_preview_filters_hidden_bots_keeps_unzoomed_type_and_opens_clicked_row() {
        let mut s = State {
            fixture: true,
            ready: true,
            ui_size: 130.,
            bots: vec![
                serde_json::json!({"id": "hidden-cat", "name": "Secret Cat", "hidden": true}),
                serde_json::json!({"id": "alpha", "name": "Alpha"}),
                serde_json::json!({"id": "beta", "name": "Beta"}),
            ],
            ..State::default()
        };
        let rows = glance::cached_rows(&s, BOT, 3);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title, "Alpha");
        assert_eq!(rows[1].title, "Beta");

        let unscaled = crate::theme::with_system_unscaled(&s, false);
        let zoomed = crate::theme::with_system(&s, false);
        assert!((unscaled.ty.ui.size - 13.).abs() < 0.01);
        assert!(unscaled.ty.ui.size > zoomed.ty.ui.size);

        rows[1].visit(&mut s, BOT);
        assert_eq!(s.selected.as_deref(), Some("beta"));
    }

    #[test]
    fn edge_peek_and_glance_cache_rows_by_source_revision_and_invalidate_on_update() {
        let mut s = State {
            fixture: true,
            ready: true,
            backend_session: Some(1),
            islands: vec![serde_json::json!({"id": "not", "kind": "notion", "name": "Notion"})],
            ..State::default()
        };
        let path = super::super::connector_widget::paths(&s, "notion")[0].clone();
        s.panel_cache.insert(
            path.clone(),
            serde_json::json!({
                "pages": [
                    {"id": "p1", "title": "Roadmap", "url": "https://www.notion.so/p1"},
                    {"id": "p2", "title": "Spec", "url": "https://www.notion.so/p2"}
                ]
            }),
        );
        let first = glance::cached_rows(&s, "not", 3);
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].title, "Roadmap");
        assert_eq!(s.island_dock.caches.borrow().rows.builds, 1);

        for _ in 0..5 {
            let again = glance::cached_rows(&s, "not", 3);
            assert!(Arc::ptr_eq(&first, &again));
        }
        assert_eq!(s.island_dock.caches.borrow().rows.builds, 1);

        s.panel_cache.insert(
            path,
            serde_json::json!({
                "pages": [
                    {"id": "p3", "title": "Launch", "url": "https://www.notion.so/p3"}
                ]
            }),
        );
        let updated = glance::cached_rows(&s, "not", 3);
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].title, "Launch");
        assert_eq!(s.island_dock.caches.borrow().rows.builds, 2);
    }
}
