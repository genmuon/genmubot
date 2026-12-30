//! Snap on release. Work area and parked faces are sampled once here.
use super::*;

const REACH: f32 = 24.;
const GAP: f32 = 6.;

pub(super) fn displays_signature(displays: &[rune::Display]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for d in displays {
        d.primary.hash(&mut h);
        d.position.hash(&mut h);
        d.size.hash(&mut h);
        d.work_area().hash(&mut h);
        d.scale.to_bits().hash(&mut h);
    }
    h.finish()
}

pub(super) fn display_at(displays: &[rune::Display], (x, y): (f32, f32)) -> Option<&rune::Display> {
    displays.iter().find(|d| {
        let [l, t, w, h] = d.native_bounds();
        (l..l + w).contains(&f64::from(x)) && (t..t + h).contains(&f64::from(y))
    })
}

pub(super) fn outer_sides(
    displays: &[rune::Display],
    d: &rune::Display,
    (px, py): (f32, f32),
) -> [bool; 4] {
    let b @ [l, t, w, h] = d.native_bounds();
    let exposed = |probe| {
        !displays
            .iter()
            .any(|o| o.native_bounds() != b && display_at(std::slice::from_ref(o), probe).is_some())
    };
    [
        exposed((l as f32 - 2., py)),
        exposed(((l + w) as f32 + 2., py)),
        exposed((px, t as f32 - 2.)),
        exposed((px, (t + h) as f32 + 2.)),
    ]
}

pub(super) fn work(d: &rune::Display) -> [f32; 4] {
    let (pos, sz) = d.work_area();
    desktop_rect(pos, sz, d.scale)
}

pub(super) fn rect(f: Frame) -> [f32; 4] {
    desktop_rect(f.position, f.size, f.scale)
}

pub(super) fn center_of(f: Frame) -> (f32, f32) {
    let [x, y, w, h] = rect(f);
    (x + w * 0.5, y + h * 0.5)
}

#[cfg(test)]
fn closest(area: [f32; 4], point: (f32, f32), scale: f64, previous: Option<Side>) -> Option<Side> {
    closest_outer(area, point, scale, previous, [true; 4])
}

pub(super) fn closest_outer(
    [x, y, w, h]: [f32; 4],
    (px, py): (f32, f32),
    scale: f64,
    prev: Option<Side>,
    outer: [bool; 4],
) -> Option<Side> {
    [
        (Side::Left, px - x, outer[0]),
        (Side::Right, x + w - px, outer[1]),
        (Side::Top, py - y, outer[2]),
        (Side::Bottom, y + h - py, outer[3]),
    ]
    .into_iter()
    .filter(|&(_, _, ok)| ok)
    .min_by(|a, b| a.1.total_cmp(&b.1))
    .filter(|&(side, dist, _)| {
        dist <= (if Some(side) == prev {
            ISLAND + GAP
        } else {
            REACH
        }) * unit(scale)
    })
    .map(|(side, _, _)| side)
}

pub(super) fn occupied(s: &State, except: &str) -> Vec<[f32; 4]> {
    let mut slots = Vec::new();
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    slots.extend(crate::desktop::edge::occupied());
    slots.extend(
        s.island_dock
            .windows
            .iter()
            .filter(|(id, w)| id.as_str() != except && w.side.is_some())
            .filter_map(|(_, w)| w.compact.map(rect)),
    );
    slots
}

fn slot(
    area: [f32; 4],
    scale: f64,
    side: Side,
    point: (f32, f32),
    occupied: &[[f32; 4]],
) -> Option<Frame> {
    slot_for(area, scale, side, point, occupied, ISLAND)
}

pub(super) fn slot_for(
    [x, y, w, h]: [f32; 4],
    scale: f64,
    side: Side,
    point: (f32, f32),
    occupied: &[[f32; 4]],
    diameter: f32,
) -> Option<Frame> {
    let size = (f64::from(diameter) * scale).round() as u32;
    let (u, s) = (unit(scale), scale as f32);
    let (icon, gap) = (size as f32 * u / s, GAP * u);
    // Round spacing between neighbours once. The monitor inset is rounded
    // with its origin, which can land on a half pixel at 125% scaling.
    let spacing = (GAP * s).round() * u / s;
    let vert = matches!(side, Side::Left | Side::Right);
    let (a, b, len, depth, center) = if vert {
        (y, x, h, w, point.1)
    } else {
        (x, y, w, h, point.0)
    };
    let (min, max) = (a + gap, a + len - icon - gap);
    if min > max || depth < icon + gap * 2. {
        return None;
    }
    let desired = (center - icon * 0.5).clamp(min, max);
    let across = if matches!(side, Side::Left | Side::Top) {
        b + gap
    } else {
        b + depth - icon - gap
    };
    let blocked: Vec<_> = occupied
        .iter()
        .filter_map(|&[l, t, ow, oh]| {
            let (st, ot, ln, sp) = if vert { (t, l, oh, ow) } else { (l, t, ow, oh) };
            (ot < across + icon + gap && ot + sp + gap > across)
                .then_some((st - icon - spacing, st + ln + spacing))
        })
        .collect();
    let along = std::iter::once(desired)
        .chain(blocked.iter().flat_map(|&(lo, hi)| [lo, hi]))
        .filter(|&n| (min..=max).contains(&n) && !blocked.iter().any(|&(lo, hi)| lo < n && n < hi))
        .min_by(|a, b| {
            (a - desired)
                .abs()
                .total_cmp(&(b - desired).abs())
                .then(a.total_cmp(b))
        })?;
    let px = |n: f32| (n * s / u).round() as i32;
    let position = if vert {
        (px(across), px(along))
    } else {
        (px(along), px(across))
    };
    Some(Frame {
        position,
        size: (size, size),
        scale,
    })
}

pub(super) fn park(s: &mut State, id: &str, point: (f32, f32), tx: &mut Tx) -> bool {
    park_on(s, id, point, &rune::displays(), tx)
}

pub(super) fn park_on(
    s: &mut State,
    id: &str,
    point: (f32, f32),
    displays: &[rune::Display],
    tx: &mut Tx,
) -> bool {
    let Some(d) = display_at(displays, point) else {
        return false;
    };
    let area = work(d);
    let Some(side) = closest_outer(
        area,
        point,
        d.scale,
        snapped(s, id),
        outer_sides(displays, d, point),
    ) else {
        return false;
    };
    let mut taken = occupied(s, id);
    taken.extend(s.island_dock.companions.occupied(""));
    let Some(frame) = slot(area, d.scale, side, point, &taken) else {
        return false;
    };
    let Some(entry) = s.island_dock.windows.get_mut(id) else {
        return false;
    };
    (entry.compact, entry.side) = (Some(frame), Some(side));
    if entry.mode == Mode::Icon
        && let Some(w) = &entry.handle
    {
        let [x, y, ..] = rect(frame);
        w.set_always_on_top(true);
        move_window(w, x, y);
    } else {
        entry.mode = Mode::Icon;
        spawn(s, id, tx);
    }
    tx.animated();
    true
}

pub(super) fn release(s: &mut State, id: &str, tx: &mut Tx) {
    if let Some(entry) = s.island_dock.windows.get_mut(id)
        && entry.side.take().is_some()
    {
        if entry.mode == Mode::Full {
            entry.compact = None;
        } else if let Some(w) = &entry.handle {
            w.set_always_on_top(false);
            if let Some(p) = w.placement() {
                entry.compact = Some(Frame::from(p));
            }
        }
        tx.animated();
    }
}

fn repack_parked(
    s: &mut State,
    displays: &[rune::Display],
    fallback: Option<&rune::Display>,
    only_id: Option<&str>,
    overlap: Option<[f32; 4]>,
    clear_missing: bool,
    restoring: bool,
) -> bool {
    let ids: Vec<_> = match only_id {
        Some(id) => vec![id.to_owned()],
        None => s.island_dock.windows.keys().cloned().collect(),
    };
    let mut moved = false;
    let mut slots = if restoring {
        Vec::new()
    } else {
        occupied(s, "")
    };
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if restoring {
        slots.extend(crate::desktop::edge::occupied());
    }
    slots.extend(s.island_dock.companions.occupied(""));
    for id in ids {
        let ok = !restoring || allowed(s, &id);
        let (side, frame, host) = {
            let Some(w) = s.island_dock.windows.get_mut(&id) else {
                continue;
            };
            let side = if restoring { w.side.take() } else { w.side };
            let (Some(side), Some(frame)) = (side, w.compact) else {
                continue;
            };
            if restoring && (w.mode == Mode::Island || frame.validated().is_none() || !ok) {
                continue;
            }
            (
                side,
                frame,
                only_id.and_then(|_| w.handle.as_ref()?.display()),
            )
        };
        let r = rect(frame);
        if let Some([l, t, sw, sh]) = overlap {
            let gap = GAP * unit(frame.scale);
            if r[0] + r[2] + gap <= l
                || r[1] + r[2] + gap <= t
                || r[0] >= l + sw + gap
                || r[1] >= t + sh + gap
            {
                continue;
            }
        }
        if !restoring && let Some(i) = slots.iter().position(|v| *v == r) {
            slots.swap_remove(i);
        }
        let c = center_of(frame);
        let next = display_at(displays, c)
            .or(host.as_ref().or(fallback))
            .and_then(|d| slot(work(d), d.scale, side, c, &slots));
        if let Some(dest) = next {
            slots.push(rect(dest));
            if let Some(w) = s.island_dock.windows.get_mut(&id)
                && (restoring || clear_missing || frame.position != dest.position)
            {
                moved |= frame.position != dest.position;
                w.compact = Some(dest);
                if restoring {
                    w.side = Some(side);
                }
                if overlap.is_some()
                    && w.mode == Mode::Icon
                    && let Some(h) = &w.handle
                {
                    let [dx, dy, ..] = rect(dest);
                    move_window(h, dx, dy);
                }
            }
        } else if clear_missing && let Some(w) = s.island_dock.windows.get_mut(&id) {
            (w.compact, w.side) = (None, None);
        } else if !restoring {
            slots.push(r);
        }
    }
    moved
}

pub(super) fn revalidate_compact(s: &mut State, id: &str) {
    let displays = rune::displays();
    let Some(f) = s
        .island_dock
        .windows
        .get(id)
        .and_then(|w| w.compact)
        .filter(|f| !displays.is_empty() && f.validated().is_some())
    else {
        return;
    };
    if display_at(&displays, center_of(f)).is_some() {
        return;
    }
    if s.island_dock.windows.get(id).and_then(|w| w.side).is_some() {
        let primary = displays
            .iter()
            .find(|d| d.primary)
            .or_else(|| displays.first());
        repack_parked(s, &displays, primary, Some(id), None, true, false);
    } else if let Some(w) = s.island_dock.windows.get_mut(id) {
        w.compact = None;
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn strip_moved(s: &mut State) -> bool {
    let next = crate::desktop::edge::occupied();
    let displays = rune::displays();
    let sig = (!displays.is_empty()).then(|| displays_signature(&displays));
    let strip_changed = s.island_dock.strip_rect != next;
    let displays_changed = sig.is_some() && s.island_dock.displays_sig != sig;
    if !strip_changed && !displays_changed {
        return false;
    }
    s.island_dock.strip_rect = next;
    s.island_dock.displays_sig = sig;
    if !s.island_dock.windows.values().any(|w| w.side.is_some()) {
        return false;
    }
    let moved = if displays_changed {
        let primary = displays
            .iter()
            .find(|d| d.primary)
            .or_else(|| displays.first());
        repack_parked(s, &displays, primary, None, None, false, false)
    } else if let Some(strip) = next {
        repack_parked(s, &displays, None, None, Some(strip), false, false)
    } else {
        false
    };
    if moved {
        if displays_changed {
            for w in s.island_dock.windows.values() {
                if w.mode == Mode::Icon
                    && w.side.is_some()
                    && let (Some(frame), Some(h)) = (w.compact, w.handle.as_ref())
                {
                    let [dx, dy, ..] = rect(frame);
                    move_window(h, dx, dy);
                }
            }
        }
        super::super::edge_peek::dismiss(s);
    }
    moved
}

pub(super) fn restore(s: &mut State) {
    if !s.island_dock.windows.values().any(|w| w.side.is_some()) {
        return;
    }
    let displays = rune::displays();
    if let Some(primary) = displays
        .iter()
        .find(|d| d.primary)
        .or_else(|| displays.first())
    {
        repack_parked(s, &displays, Some(primary), None, None, false, true);
    }
}

fn full_at(at: (i32, i32), scale: f64, (origin, area): ((i32, i32), (u32, u32))) -> Frame {
    let (w, h) = Mode::Full.size();
    let size = (px_u32(w, scale).min(area.0), px_u32(h, scale).min(area.1));
    Frame {
        position: fit(at, size, origin, area),
        size,
        scale,
    }
}

pub(super) fn fit_beside(s: &mut State, id: &str, main: Option<WindowPlacement>) {
    let Some((main, (origin, area))) = main.and_then(|p| Some((p, p.work_area?))) else {
        return;
    };
    let px = |n: f32| (f64::from(n) * main.scale).round() as i32;
    let end = |pos: (i32, i32), sz: (u32, u32)| pos.0 + sz.0 as i32;
    let step = px(ISLAND * crate::theme::zoom(s).max(1.));
    let ((left, top), right) = (
        main.content_position,
        end(main.content_position, main.content_size),
    );
    let (x, inward) = if end(origin, area) - right > left - origin.0 {
        (right + px(GAP), -step)
    } else {
        (left - px(GAP + Mode::Full.size().0), step)
    };
    let mut frame = full_at((x, top), main.scale, (origin, area));
    let last = origin.1 + (area.1 - frame.size.1) as i32;
    let others: Vec<_> = s
        .island_dock
        .windows
        .values()
        .filter_map(WidgetWindow::placement)
        .collect();
    while others.iter().any(|p| {
        let (below, l, r) = (
            p.position.1 - frame.position.1,
            frame.position.0 - p.position.0,
            end(p.position, p.content_size) - end(frame.position, frame.size),
        );
        (r.abs() < step || l.max(r) < step) && below > -step && below < frame.size.1 as i32
    }) {
        let mut next = (frame.position.0, frame.position.1 + step);
        if next.1 > last {
            next = (next.0 + inward, origin.1);
        }
        if fit(next, frame.size, origin, area) != next {
            break;
        }
        frame.position = next;
    }
    s.island_dock
        .windows
        .entry(id.to_owned())
        .or_default()
        .frame
        .get_or_insert(frame);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_edges_use_the_work_area_and_the_destination_scale() {
        for scale in [1., 1.25, 1.5, 2.] {
            let unit = unit(scale);
            let area = [-1280., 30., 1280., 890.];
            let icon = ISLAND * unit;
            let gap = GAP * unit;
            let near = |a: f32, b: f32| assert!((a - b).abs() <= 0.51, "{a} vs {b}");
            for (p, side) in [
                ((-1279., 440.), Side::Left),
                ((-1., 440.), Side::Right),
                ((-680., 0.), Side::Top),
                ((-680., 955.), Side::Bottom),
            ] {
                assert_eq!(closest(area, p, scale, None), Some(side));
                let frame = slot(area, scale, side, p, &[]).unwrap();
                let [x, y, w, h] = rect(frame);
                near(w, icon);
                near(h, icon);
                match side {
                    Side::Left => near(x, -1280. + gap),
                    Side::Right => near(x + w, -gap),
                    Side::Top => near(y, 30. + gap),
                    Side::Bottom => near(y + h, 920. - gap),
                }
                assert_eq!(
                    closest(area, (x + w / 2., y + h / 2.), scale, Some(side)),
                    Some(side)
                );
                assert_eq!(closest(area, (-640., 480.), scale, Some(side)), None);
            }
        }
    }

    #[test]
    fn icons_avoid_the_strip_perpendicular_corners_and_each_other() {
        let area = [0., 0., 1000., 500.];
        let mut used = vec![[960., 120., 40., 200.]];
        for (side, point) in [
            (Side::Top, (999., 0.)),
            (Side::Right, (999., 7.)),
            (Side::Right, (999., 208.)),
            (Side::Bottom, (998., 499.)),
        ] {
            let f = slot(area, 1., side, point, &used).unwrap();
            let [x, y, w, h] = rect(f);
            assert!(x >= GAP && x + w <= area[2] - GAP && y >= GAP && y + h <= area[3] - GAP);
            for &[left, top, width, height] in &used {
                assert!(
                    x + w + GAP <= left
                        || left + width + GAP <= x
                        || y + h + GAP <= top
                        || top + height + GAP <= y
                );
            }
            used.push([x, y, w, h]);
        }
        assert!(slot(area, 1., Side::Right, (999., 80.), &[area]).is_none());
    }

    #[test]
    fn internal_multi_monitor_seams_do_not_snap_while_exposed_outer_edges_still_do() {
        // Left display [0, 0, 1920, 1440] abutting a shorter right display [1920, 0, 1920, 1080].
        let left_area = [0., 0., 1920., 1440.];
        // At y = 500, the right edge of the left display abuts the right display (outer[1] == false).
        assert_eq!(
            closest_outer(
                left_area,
                (1918., 500.),
                1.,
                None,
                [true, false, true, true]
            ),
            None
        );
        // At y = 1300 (below the right display's 1080 bottom), the right edge is an exposed bezel.
        assert_eq!(
            closest_outer(left_area, (1918., 1300.), 1., None, [true; 4]),
            Some(Side::Right)
        );
        // Top, bottom, and outer left edges remain active even when the right edge is shared.
        assert_eq!(
            closest_outer(left_area, (2., 500.), 1., None, [true, false, true, true]),
            Some(Side::Left)
        );
        assert_eq!(
            closest_outer(
                left_area,
                (960., 1438.),
                1.,
                None,
                [true, false, true, true]
            ),
            Some(Side::Bottom)
        );
    }
}
