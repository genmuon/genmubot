//! Snap only on release. The work area and any other parked faces are sampled
//! once here, never during pointer motion or a normal widget render.
use super::*;

const REACH: f32 = 24.;
const GAP: f32 = 6.;

fn in_bounds([left, top, width, height]: [f64; 4], (x, y): (f32, f32)) -> bool {
    (left..left + width).contains(&f64::from(x)) && (top..top + height).contains(&f64::from(y))
}

pub(super) fn display_at(displays: &[rune::Display], point: (f32, f32)) -> Option<&rune::Display> {
    displays
        .iter()
        .find(|d| in_bounds(d.native_bounds(), point))
}

fn outer_sides(displays: &[rune::Display], d: &rune::Display, (px, py): (f32, f32)) -> [bool; 4] {
    let bounds @ [left, top, width, height] = d.native_bounds();
    let exposed = |probe: (f32, f32)| {
        !displays
            .iter()
            .any(|other| other.native_bounds() != bounds && in_bounds(other.native_bounds(), probe))
    };
    [
        exposed((left as f32 - 2., py)),
        exposed(((left + width) as f32 + 2., py)),
        exposed((px, top as f32 - 2.)),
        exposed((px, (top + height) as f32 + 2.)),
    ]
}

fn unit(scale: f64) -> f32 {
    if cfg!(target_os = "macos") {
        1.
    } else {
        scale as f32
    }
}

fn work(d: &rune::Display) -> [f32; 4] {
    let ((x, y), (w, h)) = d.work_area();
    let (left, top) = desktop_point((x, y), d.scale as f32);
    let (width, height) = desktop_point((w as i32, h as i32), d.scale as f32);
    [left, top, width, height]
}

fn rect(f: Frame) -> [f32; 4] {
    let (x, y) = desktop_point(f.position, f.scale as f32);
    let (w, h) = desktop_point((f.size.0 as i32, f.size.1 as i32), f.scale as f32);
    [x, y, w, h]
}

#[cfg(test)]
fn closest(area: [f32; 4], point: (f32, f32), scale: f64, previous: Option<Side>) -> Option<Side> {
    closest_outer(area, point, scale, previous, [true; 4])
}

fn closest_outer(
    [x, y, w, h]: [f32; 4],
    point: (f32, f32),
    scale: f64,
    previous: Option<Side>,
    outer: [bool; 4],
) -> Option<Side> {
    let (px, py) = point;
    [
        (Side::Left, px - x, outer[0]),
        (Side::Right, x + w - px, outer[1]),
        (Side::Top, py - y, outer[2]),
        (Side::Bottom, y + h - py, outer[3]),
    ]
    .into_iter()
    .filter(|&(_, _, allowed)| allowed)
    .min_by(|a, b| a.1.total_cmp(&b.1))
    .filter(|&(side, distance, _)| {
        // A parked icon's center is slightly farther from the edge than the
        // initial hit zone. Allow sliding it along the edge by its center.
        let reach = if Some(side) == previous {
            ISLAND + GAP
        } else {
            REACH
        };
        distance <= reach * unit(scale)
    })
    .map(|(side, _, _)| side)
}

fn occupied(s: &State, except: &str) -> Vec<[f32; 4]> {
    let mut slots = Vec::new();
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    slots.extend(crate::desktop::edge::occupied());
    for (id, w) in &s.island_dock.windows {
        if id != except
            && w.side.is_some()
            && let Some(f) = w.compact
        {
            slots.push(rect(f));
        }
    }
    slots
}

// Work in desktop coordinates along the edge. The nearest free position
// is either the desired one or just before/after another parked rectangle.
// Testing both axes also prevents icons at perpendicular edges colliding.
fn slot(
    [x, y, w, h]: [f32; 4],
    scale: f64,
    side: Side,
    point: (f32, f32),
    occupied: &[[f32; 4]],
) -> Option<Frame> {
    let size = (f64::from(ISLAND) * scale).round() as u32;
    let icon = size as f32 * unit(scale) / scale as f32;
    let gap = GAP * unit(scale);
    let vertical = matches!(side, Side::Left | Side::Right);
    let (a, b, len, depth, center) = if vertical {
        (y, x, h, w, point.1)
    } else {
        (x, y, w, h, point.0)
    };
    let min = a + gap;
    let max = a + len - icon - gap;
    if min > max || depth < icon + gap * 2. {
        return None;
    }
    let desired = (center - icon * 0.5).clamp(min, max);
    let across = if matches!(side, Side::Left | Side::Top) {
        b + gap
    } else {
        b + depth - icon - gap
    };
    let mut blocked = Vec::new();
    for &[left, top, width, height] in occupied {
        let (start, other, length, span) = if vertical {
            (top, left, height, width)
        } else {
            (left, top, width, height)
        };
        if other < across + icon + gap && other + span + gap > across {
            blocked.push((start - icon - gap, start + length + gap));
        }
    }
    let along = std::iter::once(desired)
        .chain(blocked.iter().flat_map(|&(lo, hi)| [lo, hi]))
        .filter(|&n| (min..=max).contains(&n) && !blocked.iter().any(|&(lo, hi)| lo < n && n < hi))
        .min_by(|a, b| {
            (a - desired)
                .abs()
                .total_cmp(&(b - desired).abs())
                .then(a.total_cmp(b))
        })?;
    let pixel = |n: f32| (n * scale as f32 / unit(scale)).round() as i32;
    let position = if vertical {
        (pixel(across), pixel(along))
    } else {
        (pixel(along), pixel(across))
    };
    Some(Frame {
        position,
        size: (size, size),
        scale,
    })
}

pub(super) fn park(s: &mut State, id: &str, point: (f32, f32), tx: &mut Tx) -> bool {
    if id == USAGE && super::super::park_usage_edge(s, point, tx) {
        return true;
    }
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
    let outer = outer_sides(displays, d, point);
    let Some(side) = closest_outer(area, point, d.scale, snapped(s, id), outer) else {
        return false;
    };
    let Some(frame) = slot(area, d.scale, side, point, &occupied(s, id)) else {
        return false;
    };
    let Some(entry) = s.island_dock.windows.get_mut(id) else {
        return false;
    };
    entry.compact = Some(frame);
    entry.side = Some(side);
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
    s.island_dock.layouts_revision = s.island_dock.layouts_revision.wrapping_add(1);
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
        s.island_dock.layouts_revision = s.island_dock.layouts_revision.wrapping_add(1);
        tx.animated();
    }
}

pub(super) fn revalidate_compact(s: &mut State, id: &str) {
    let displays = rune::displays();
    if displays.is_empty() {
        return;
    }
    let Some(f) = s
        .island_dock
        .windows
        .get(id)
        .and_then(|w| w.compact)
        .filter(|f| f.validated().is_some())
    else {
        return;
    };
    let [x, y, w, h] = rect(f);
    let center = (x + w * 0.5, y + h * 0.5);
    if display_at(&displays, center).is_some() {
        return;
    }
    let side = s.island_dock.windows.get(id).and_then(|w| w.side);
    if let Some(side) = side {
        let host = s
            .island_dock
            .windows
            .get(id)
            .and_then(|w| w.handle.as_ref())
            .and_then(rune::WindowHandle::display);
        let fallback = host
            .as_ref()
            .or_else(|| displays.iter().find(|d| d.primary))
            .or_else(|| displays.first());
        let next = fallback.and_then(|d| slot(work(d), d.scale, side, center, &occupied(s, id)));
        if let Some(entry) = s.island_dock.windows.get_mut(id) {
            if let Some(dest) = next {
                entry.compact = Some(dest);
            } else {
                entry.side = None;
                entry.compact = None;
            }
        }
    } else if let Some(entry) = s.island_dock.windows.get_mut(id) {
        entry.compact = None;
    }
}

// The strip can arrive after widget restoration or move over an icon.
// A cheap comparison avoids monitor/position queries on ordinary ticks.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn strip_moved(s: &mut State) -> bool {
    let next = crate::desktop::edge::occupied();
    if s.island_dock.strip_rect == next {
        return false;
    }
    s.island_dock.strip_rect = next;
    let Some([left, top, width, height]) = next else {
        return false;
    };
    if !s.island_dock.windows.values().any(|w| w.side.is_some()) {
        return false;
    }
    let displays = rune::displays();
    let mut moved = false;
    let mut slots = occupied(s, "");
    for w in s.island_dock.windows.values_mut() {
        let (Some(side), Some(frame)) = (w.side, w.compact) else {
            continue;
        };
        let [x, y, size, _] = rect(frame);
        let gap = GAP * unit(frame.scale);
        if x + size + gap <= left
            || y + size + gap <= top
            || x >= left + width + gap
            || y >= top + height + gap
        {
            continue;
        }
        let point = (x + size * 0.5, y + size * 0.5);
        let Some(d) = display_at(&displays, point) else {
            continue;
        };
        let Some(index) = slots.iter().position(|r| *r == rect(frame)) else {
            continue;
        };
        slots.swap_remove(index);
        let dest = slot(work(d), d.scale, side, point, &slots).unwrap_or(frame);
        slots.push(rect(dest));
        if frame.position != dest.position {
            moved = true;
            w.compact = Some(dest);
            if w.mode == Mode::Icon
                && let Some(handle) = &w.handle
            {
                let [dx, dy, ..] = rect(dest);
                move_window(handle, dx, dy);
            }
        }
    }
    if moved {
        super::super::edge_peek::dismiss(s);
        s.island_dock.layouts_revision = s.island_dock.layouts_revision.wrapping_add(1);
    }
    moved
}

pub(super) fn restore(s: &mut State) {
    if !s.island_dock.windows.values().any(|w| w.side.is_some()) {
        return;
    }
    let displays = rune::displays();
    let Some(primary) = displays
        .iter()
        .find(|d| d.primary)
        .or_else(|| displays.first())
    else {
        return;
    };
    let mut saved = Vec::new();
    for (id, w) in &mut s.island_dock.windows {
        if let Some(side) = w.side.take()
            && w.mode != Mode::Island
            && let Some(f) = w.compact.filter(|f| f.validated().is_some())
        {
            saved.push((id.clone(), side, f));
        }
    }
    for (id, side, f) in saved {
        if !allowed(s, &id) {
            continue;
        }
        let [x, y, w, h] = rect(f);
        let point = (x + w * 0.5, y + h * 0.5);
        let d = display_at(&displays, point).unwrap_or(primary);
        if let Some(frame) = slot(work(d), d.scale, side, point, &occupied(s, &id))
            && let Some(entry) = s.island_dock.windows.get_mut(&id)
        {
            entry.compact = Some(frame);
            entry.side = Some(side);
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn fit_new(frame: &mut Frame, point: (f32, f32)) {
    let displays = rune::displays();
    let Some(d) = display_at(&displays, point) else {
        return;
    };
    let pixel = |n: f32| (n * d.scale as f32).round() as i32;
    let origin = (
        pixel(point.0 / unit(d.scale) - 24.),
        pixel(point.1 / unit(d.scale) - 24.),
    );
    *frame = full_at(origin, d.scale, d.work_area());
}

fn full_at(at: (i32, i32), scale: f64, (origin, area): ((i32, i32), (u32, u32))) -> Frame {
    let pixel = |n: f32| (f64::from(n) * scale).round() as u32;
    let (w, h) = Mode::Full.size();
    let size = (pixel(w).min(area.0), pixel(h).min(area.1));
    Frame {
        position: fit(at, size, origin, area),
        size,
        scale,
    }
}

/// Beside the main window, where its screen has more room, and a step below the widgets
/// already there, so that their titles stay in view. A widget that has a place keeps it.
pub(super) fn fit_beside(s: &mut State, id: &str, main: Option<WindowPlacement>) {
    let Some((main, (origin, area))) = main.and_then(|p| Some((p, p.work_area?))) else {
        return;
    };
    let pixel = |n: f32| (f64::from(n) * main.scale).round() as i32;
    let end = |position: (i32, i32), size: (u32, u32)| position.0 + size.0 as i32;
    // Titles follow the zoom, folded widgets do not.
    let step = pixel(ISLAND * crate::theme::zoom(s).max(1.));
    let (left, top) = main.content_position;
    let right = end(main.content_position, main.content_size);
    // Equal room goes to the left. The chat is on the right.
    let (x, inward) = if end(origin, area) - right > left - origin.0 {
        (right + pixel(GAP), -step)
    } else {
        (left - pixel(GAP + Mode::Full.size().0), step)
    };
    let mut frame = full_at((x, top), main.scale, (origin, area));
    let last = origin.1 + (area.1 - frame.size.1) as i32;
    let others = s
        .island_dock
        .windows
        .values()
        .filter_map(WidgetWindow::placement)
        .collect::<Vec<_>>();
    // Every form keeps its top right corner, so the right edges tell who shares a column.
    // Elsewhere a title is covered if less than a step of it shows on either side.
    let covers_a_title = |f: Frame| {
        others.iter().any(|p| {
            let below = p.position.1 - f.position.1;
            let left = f.position.0 - p.position.0;
            let right = end(p.position, p.content_size) - end(f.position, f.size);
            (right.abs() < step || left.max(right) < step)
                && below > -step
                && below < f.size.1 as i32
        })
    };
    while covers_a_title(frame) {
        let mut next = (frame.position.0, frame.position.1 + step);
        if next.1 > last {
            next = (next.0 + inward, origin.1);
        }
        // Known limit: on a screen full of titles, further widgets share the last place.
        if fit(next, frame.size, origin, area) != next {
            break;
        }
        frame.position = next;
    }
    let entry = s.island_dock.windows.entry(id.to_owned()).or_default();
    entry.frame.get_or_insert(frame);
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
