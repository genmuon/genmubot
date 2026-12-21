//! A transient, non-activating neighbour of a parked icon. Only the visible glass
//! occupies desktop space, so a collapsed title cannot intercept the next click.
use super::super::popout;
use super::windows::Side;
use super::*;
use crate::theme::{self, radius};
use rune::{Tx, WindowPlacement};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

const CAP: f32 = 38.;
const ROW: f32 = 44.;
const LEAVE: Duration = Duration::from_millis(160);

pub(super) struct Peek {
    id: String,
    handle: rune::WindowHandle,
    deadline: Option<Instant>,
    leave: Option<Instant>,
    icon: bool,
    card: bool,
    rows: usize,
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
            let k = crate::theme::with_system(s, false);
            let width = (rune::text::measure(&entry.name, &[], font(&k, 13., 600.), None)
                .0
                .ceil()
                + 54.)
                .clamp(90., 256.);
            let Some(f) = frame(s, &id, (width, CAP)) else {
                return;
            };
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let key = format!("edge-peek-{}", NEXT.fetch_add(1, Ordering::Relaxed));
            let options = popout::frameless()
                .always_on_top(true)
                .resizable(false)
                .macos(|m| m.corner_radius(radius::LG));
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

    if !windows::allowed(s, &p.id)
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
    let Some(f) = frame(s, &id, (264., CAP + ROW * n as f32 + 6.)) else {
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
    let k = crate::theme::with_system(s, cx.system_dark());
    let id = p.id.clone();
    card(s, &k, &id, p.rows > 0)
        .on_hover_change(|s: &mut State, inside, tx| {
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
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if s.island_dock
                .edge_peek
                .as_ref()
                .is_some_and(|p| p.id == id && Some(p.handle.key()) == tx.window_key())
            {
                dismiss(s);
                show(s, &id);
                tx.animated();
            }
        })
}

fn card(s: &State, k: &Kit, id: &str, expanded: bool) -> El {
    let Some(entry) = pane_bookmark(s, id) else {
        return el();
    };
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
    let mut body = col()
        .grow(1.)
        .min_w(0.)
        .px(12.)
        .clip_rounded(radius::LG)
        .child(
            row()
                .h(CAP)
                .min_w(0.)
                .center_y()
                .gap(8.)
                .child(bookmark_mark(s, k, &entry, 17.))
                .child(caption(entry.name)),
        );
    if expanded {
        let mut rows = glance::edge_rows(s, id);
        if rows.is_empty() {
            rows.push((tr("打开"), String::new(), String::new()))
        }
        let mut list = col().key("edge-preview-rows").w_full().min_w(0.);
        for (title, detail, end) in rows {
            list = list.child(
                col().h(ROW).child(theme::hairline(k)).child(
                    row()
                        .grow(1.)
                        .min_w(0.)
                        .center_y()
                        .gap(6.)
                        .child(
                            col()
                                .min_w(0.)
                                .grow(1.)
                                .child(caption(title))
                                .children((!detail.is_empty()).then(|| sub(detail))),
                        )
                        .children((!end.is_empty()).then(|| sub(end).max_w(72.))),
                ),
            );
        }

        body = body.child(list);
    }
    theme::compact_surface(
        body.w_full().h_full().hover(theme::hover_fill(k)),
        s,
        k,
        radius::LG,
    )
    .key("edge-preview")
    .w_full()
    .h_full()
    .role("button")
    .label(tr("打开"))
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
}
