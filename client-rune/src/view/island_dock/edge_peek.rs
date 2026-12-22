//! A transient, non-activating neighbour of a parked icon. Only the visible glass
//! occupies desktop space, so a collapsed title cannot intercept the next click.
use super::super::popout;
use super::windows::Side;
use super::*;
use crate::theme::{self, radius};
use rune::{Tx, WindowPlacement};
use std::rc::Rc;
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

fn place(src: WindowPlacement, side: Side, (w, h): (f32, f32)) -> WindowPlacement {
    let scale = src.scale.max(1.);
    let pixels = |len: f32| (f64::from(len) * scale).round() as i32;
    let (x, y) = src.content_position;
    let (iw, ih) = (src.content_size.0 as i32, src.content_size.1 as i32);
    let (mut w, mut h) = (pixels(w), pixels(h));
    let gap = pixels(4.);
    let mut pos = match side {
        Side::Left => (x + iw + gap, y + (ih - h) / 2),
        Side::Right => (x - w - gap, y + (ih - h) / 2),
        Side::Top => (x + (iw - w) / 2, y + ih + gap),
        Side::Bottom => (x + (iw - w) / 2, y - h - gap),
    };
    if let Some(((l, t), (aw, ah))) = src.work_area.or(src.display) {
        w = w.min(aw as i32);
        h = h.min(ah as i32);
        pos.0 = pos.0.clamp(l, l + aw as i32 - w);
        pos.1 = pos.1.clamp(t, t + ah as i32 - h);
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
    let window = s.island_dock.window(id)?;
    if window.is_closed() || window.is_concealed() || window.is_minimized() == Some(true) {
        return None;
    }
    Some(place(
        windows::edge_placement(s, id)?,
        windows::snapped(s, id)?,
        size,
    ))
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
                contact(p, tx);
                return;
            }
            if !inside || tx.pressing() || !windows::allowed(s, &id) {
                return;
            }
            let Some(entry) = pane_bookmark(s, &id) else {
                return;
            };
            let k = crate::theme::with_system_unscaled(s, false);
            let (cap, _, f) = metrics(s);
            let width = (rune::text::measure(&entry.name, &[], font(&k, 13., 600.), None)
                .0
                .ceil()
                + 54.)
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

    // The native mask is fixed when the transient window opens.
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
    let id = p.id.clone();
    let first = p.deadline.is_some();
    let old = p.rows;
    if first {
        glance::warm_edge(s, &id);
    }
    let n = glance::edge_rows(s, &id).len().max(1);
    if old == n {
        return false;
    }
    let (cap, row_h, f) = metrics(s);
    let height = cap + row_h * n as f32 + glance::row_inset(s);
    let Some(f) = frame(s, &id, ((264. * f).ceil(), height)) else {
        dismiss(s);
        return true;
    };
    let Some(p) = s.island_dock.edge_peek.as_mut() else {
        return false;
    };
    p.rows = n;
    p.deadline = None;
    let (w, h) = f.logical_content_size();
    let (x, y) = (
        f.position.0 as f32 / f.scale as f32,
        f.position.1 as f32 / f.scale as f32,
    );
    p.handle.set_frame(
        [x, y, w, h],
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
    let id = p.id.clone();
    card(s, &k, &id, p.rows > 0).on_hover_change(|s: &mut State, inside, tx| {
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

fn card(s: &State, k: &Kit, id: &str, expanded: bool) -> El {
    let Some(entry) = pane_bookmark(s, id) else {
        return el();
    };
    let (cap, row_h, f) = metrics(s);
    let end_max = (116. * f).ceil();
    let caption = |value: String| {
        text(value)
            .font(font(k, 13., 600.))
            .color(k.c.text_base)
            .max_lines(1)
            .truncate()
            .min_w(0.)
    };
    let sub = |value: String| {
        text(value)
            .font(font(k, 12., 400.))
            .color(k.c.text_muted)
            .max_lines(1)
            .truncate()
            .min_w(0.)
    };
    let pane_id = id.to_owned();
    let header_label = entry.name.clone();
    let corner = theme::glass_radius(s);
    let header = theme::focus_ring(
        k,
        row()
            .key("edge-preview-header")
            .role("button")
            .label(header_label)
            .focusable(true)
            .h(cap)
            .w_full()
            .min_w(0.)
            .px(12.)
            .center_y()
            .gap(8.)
            .hover(theme::hover_fill(k))
            .press(k.c.pressed)
            .child(bookmark_mark(s, k, &entry, 16.))
            .child(caption(entry.name))
            .on_press(move |s: &mut State, tx: &mut Tx| {
                if s.island_dock
                    .edge_peek
                    .as_ref()
                    .is_some_and(|p| p.id == pane_id && Some(p.handle.key()) == tx.window_key())
                {
                    dismiss(s);
                    show(s, &pane_id);
                    tx.animated();
                }
            }),
        corner,
    );
    let mut body = col().grow(1.).min_w(0.).child(header);
    if expanded {
        let mut rows = glance::edge_rows(s, id);
        if rows.is_empty() {
            rows.push(glance::EdgeRow::open_pane(tr("打开")));
        }
        let inset = glance::row_inset(s);
        // Let the hover fill move with the corners while the text stays under the caption.
        let pad = 12. - inset;
        let mut list = col()
            .key("edge-preview-rows")
            .w_full()
            .min_w(0.)
            .px(inset)
            .pb(inset);
        for (index, item) in rows.into_iter().enumerate() {
            let item = Rc::new(item);
            let target = item.clone();
            let pane_id = id.to_owned();
            let label = if item.detail.is_empty() {
                item.title.clone()
            } else {
                format!("{} · {}", item.title, item.detail)
            };
            list = list.child(
                col()
                    .h(row_h)
                    .w_full()
                    .min_w(0.)
                    .child(el().px(pad).child(theme::hairline(k)))
                    .child(theme::focus_ring(
                        k,
                        row()
                            .key(format!("edge-preview-row-{index}"))
                            .role("button")
                            .label(label)
                            .focusable(true)
                            .grow(1.)
                            .min_w(0.)
                            .px(pad)
                            .center_y()
                            .gap(6.)
                            .hover(theme::hover_fill(k))
                            .press(k.c.pressed)
                            .child(
                                col()
                                    .min_w(0.)
                                    .grow(1.)
                                    .child(caption(item.title.clone()))
                                    .children(
                                        (!item.detail.is_empty()).then(|| sub(item.detail.clone())),
                                    ),
                            )
                            .children((!item.end.is_empty()).then(|| {
                                text(item.end.clone())
                                    .font(font(k, 12., 400.))
                                    .color(k.c.text_muted)
                                    .max_w(end_max)
                                    .max_lines(1)
                                    .truncate()
                            }))
                            .on_press(move |s: &mut State, tx: &mut Tx| {
                                if s.island_dock.edge_peek.as_ref().is_some_and(|p| {
                                    p.id == pane_id && Some(p.handle.key()) == tx.window_key()
                                }) {
                                    dismiss(s);
                                    target.open(s, &pane_id);
                                    tx.animated();
                                }
                            }),
                        radius::MD,
                    )),
            );
        }

        body = body.child(list);
    }
    theme::compact_surface(body.w_full().h_full(), s, k, corner)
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
        let rows = glance::edge_rows(&s, BOT);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title, "Alpha");
        assert_eq!(rows[1].title, "Beta");

        let unscaled = crate::theme::with_system_unscaled(&s, false);
        let zoomed = crate::theme::with_system(&s, false);
        assert!((unscaled.ty.ui.size - 13.).abs() < 0.01);
        assert!(unscaled.ty.ui.size > zoomed.ty.ui.size);

        rows[1].open(&mut s, BOT);
        assert_eq!(s.selected.as_deref(), Some("beta"));
    }
}
