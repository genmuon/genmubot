//! Desktop shelf and panel placement; native content remains in the existing restricted slots.
use super::*;
use layout::Placement;

const SLOP: f32 = 6.0;
const NEEDS_BESIDE: f32 = 600.0;

pub(super) struct Carry {
    id: String,
    preview: Option<windows::Preview>,
    moved: bool,
    /// Where a shelf sort would put it: a 2pt accent line between two keys.
    sort: Option<[f32; 4]>,
    start: [f32; 2],
    /// How far the pointer has carried it, in layout points: the piece follows the pointer.
    shift: [f32; 2],
    over: Option<Drop>,
    session: Option<u32>,
    owner: Option<String>,
}

pub(super) fn preview_id<'a>(s: &'a State, key: Option<&str>) -> Option<&'a String> {
    let carry = s.island_dock.carry.as_ref()?;
    (carry.session == s.backend_session && carry.preview.as_ref()?.follows(key?))
        .then_some(&carry.id)
}

#[derive(PartialEq)]
enum Drop {
    Place {
        to: String,
        side: Placement,
        marker: [f32; 4],
    },
    Edit {
        marker: [f32; 4],
    },
}

pub(super) fn contains([x, y, w, h]: [f32; 4], [px, py]: [f32; 2]) -> bool {
    (x..=x + w).contains(&px) && (y..=y + h).contains(&py)
}

fn stripe([x, y, w, h]: [f32; 4], side: Placement) -> [f32; 4] {
    match side {
        Placement::Top => [x, y - 2.0, w, 4.0],
        Placement::Bottom => [x, y + h - 2.0, w, 4.0],
        Placement::Left => [x - 2.0, y, 4.0, h],
        Placement::Right => [x + w - 2.0, y, 4.0, h],
    }
}

fn dockable(s: &State, id: &str) -> bool {
    matches!(id, BOT | SPACE) || island(s, id).is_some_and(super::dockable)
}

fn target(s: &State, from: &str, point: [f32; 2]) -> Option<Drop> {
    let space = s.island_dock.space.get();
    if !dockable(s, from) {
        return None;
    }
    let columns = columns(s);
    let lanes = positioned(s, &columns);
    let right = space.panel.left + width(s);
    let remaining = columns
        .iter()
        .filter(|column| column.iter().any(|id| *id != from))
        .count();
    let across = space.beside > 0 && remaining < 2 && space.width - right >= NEEDS_BESIDE;
    let drop = |pane: &Pane<'_>, side| {
        (pane.id != from).then(|| Drop::Place {
            to: pane.id.into(),
            side,
            marker: stripe(
                [
                    pane.box_.left,
                    pane.box_.top,
                    pane.box_.width(),
                    pane.height(space),
                ],
                side,
            ),
        })
    };
    for lane in &lanes {
        for pane in lane {
            let rect = [
                pane.box_.left,
                pane.box_.top,
                pane.box_.width(),
                pane.height(space),
            ];
            if pane.id == from || !contains(rect, point) {
                continue;
            }
            let along = (point[0] - rect[0]) / rect[2];
            let side = if across && along < 0.25 {
                Placement::Left
            } else if across && along > 0.75 {
                Placement::Right
            } else if point[1] < rect[1] + rect[3] / 2.0 {
                Placement::Top
            } else {
                Placement::Bottom
            };
            return drop(pane, side);
        }
        if let Some(last) = lane.last()
            && contains(
                [
                    last.box_.left,
                    space.height - last.box_.bottom,
                    last.box_.width(),
                    (last.box_.bottom - PANEL_FLOOR).max(0.0),
                ],
                point,
            )
        {
            return drop(last, Placement::Bottom);
        }
    }
    if across
        && lanes.len() == 1
        && contains(
            [
                right,
                space.panel.top,
                240.0,
                space.height - space.panel.top - PANEL_FLOOR,
            ],
            point,
        )
    {
        return drop(lanes.first()?.first()?, Placement::Right);
    }
    let chat = chat_rect(s);
    let app = island(s, from)
        .filter(|item| !super::super::connector_widget::read_only(item))
        .and_then(super::super::connector_widget::kind)
        .is_some();
    if (edit_owner(s, from).is_some() || app) && over_chat(s, point) {
        return Some(Drop::Edit { marker: chat });
    }
    None
}

pub(super) fn bind(s: &State, element: El, id: &str, shelf: bool) -> El {
    if s.island_dock.space.get().narrow {
        return element;
    }
    let measured = id.to_owned();
    let id = id.to_owned();
    let zoom = crate::theme::zoom(s);
    // A bookmark keeps the plain arrow; only a panel's header shows it can be picked up.
    let element = if shelf {
        element
    } else {
        element.cursor(rune::Cursor::Grab)
    };
    element
        .on_drawn_layout_tx(move |s: &mut State, rect, tx| {
            if preview_id(s, tx.window_key()).is_none() {
                s.island_dock.drag_rects.insert(measured.clone(), rect);
            }
            tx.live_only();
        })
        .on_drag(move |s: &mut State, drag, tx| {
            if drag.phase == Phase::Down {
                s.island_dock.dropped = None;
                if let Some(rect) = s.island_dock.drag_rects.get(&id) {
                    s.island_dock.carry = Some(Carry {
                        id: id.clone(),
                        preview: None,
                        moved: false,
                        sort: None,
                        start: [rect[0] + drag.start_x * zoom, rect[1] + drag.start_y * zoom],
                        shift: [0.0, 0.0],
                        over: None,
                        session: s.backend_session,
                        owner: edit_owner(s, &id).map(str::to_owned),
                    });
                    tx.instant();
                }
                return;
            }
            let Some(mut carry) = s.island_dock.carry.take() else {
                return;
            };
            if carry.session != s.backend_session || carry.id != id || drag.cancelled() {
                tx.instant();
                return;
            }
            let moved = drag.dx.hypot(drag.dy) >= SLOP;
            // A maximized window may fill the display. Accept the last few
            // points at the edge too, without previewing a conflicting dock drop.
            let [x, y] = drag.window_point();
            let space = s.island_dock.space.get();
            let detach = moved
                && (x < SLOP
                    || y < SLOP
                    || x >= space.width * zoom - SLOP
                    || y >= space.height * zoom - SLOP)
                && windows::allowed(s, &id);
            let offset = ((drag.y - drag.start_y) / STEP).round() as isize;
            let sorting =
                !detach && shelf && offset != 0 && (-12.0..=drag.w + 12.0).contains(&drag.x);
            carry.moved = moved;
            carry.shift = [drag.dx / zoom, drag.dy / zoom];
            carry.sort = (moved && sorting)
                .then(|| sort_to(s, &id, offset))
                .flatten()
                .and_then(|(to, after)| {
                    let [x, y, w, h] = s.island_dock.drag_rects.get(&to)?.map(|v| v / zoom);
                    Some([x, if after { y + h + 2.0 } else { y - 4.0 }, w, 2.0])
                });
            let over = if moved && !sorting && !detach {
                let point = [
                    (carry.start[0] + drag.dx) / zoom,
                    (carry.start[1] + drag.dy) / zoom,
                ];
                target(s, &id, point)
            } else {
                None
            };
            let mut only_position = false;
            if moved
                && !sorting
                && windows::allowed(s, &id)
                && !detached(s, &id)
                && let Some(point) = drag.screen_point()
            {
                if let Some(preview) = &mut carry.preview {
                    preview.follow(point, tx.scale());
                    only_position = carry.over == over;
                } else if drag.phase == Phase::Move || detach {
                    carry.preview = Some(windows::Preview::begin(s, &id, carry.start, point, tx));
                }
            } else {
                carry.preview = None;
            }
            carry.over = over;
            if drag.phase == Phase::Move {
                s.island_dock.carry = Some(carry);
                // The native surface moved. Only a changed drop marker requires layout.
                if only_position {
                    tx.live_only();
                } else {
                    tx.instant();
                }
                return;
            }
            // Let go: the piece glides from under the pointer into its new place (or back home),
            // and the panes it displaced slide aside, instead of everything snapping.
            tx.animated();
            if moved {
                s.island_dock.dropped = Some(id.clone());
            }
            if detach {
                windows::tear_off(s, &id, carry.preview, tx);
            } else if moved && sorting {
                move_bookmark(s, &id, offset);
            } else if let Some(destination) = carry.over {
                match destination {
                    Drop::Place { to, side, .. } => {
                        let dock = &mut s.island_dock;
                        dock.layout.place(&id, &to, side, dock.space.get());
                    }
                    // An app's own widget is not a Bot's to change: what it shows is quoted.
                    Drop::Edit { .. }
                        if carry.session == s.backend_session
                            && s.panel.is_none()
                            && island(s, &id)
                                .and_then(super::super::connector_widget::kind)
                                .is_some() =>
                    {
                        super::super::connector_widget::quote(s, &id)
                    }
                    Drop::Edit { .. }
                        if carry.session == s.backend_session
                            && carry.owner.as_deref() == edit_owner(s, &id)
                            && s.panel.is_none() =>
                    {
                        begin_edit(s, &id)
                    }
                    Drop::Edit { .. } => {}
                }
            }
        })
}

/// While carried, the piece rides on the pointer above everything else.
pub(super) fn lift(s: &State, id: &str, bounds: Option<PanelBox>, element: El) -> El {
    let Some(carry) = s
        .island_dock
        .carry
        .as_ref()
        .filter(|carry| carry.moved && carry.id == id)
    else {
        return element;
    };
    if carry.preview.as_ref().is_some_and(windows::Preview::live) {
        // Keep the original hit target mounted to retain pointer capture.
        return element.opacity(0.0).cursor(rune::Cursor::Grabbing);
    }
    let [mut x, mut y] = carry.shift;
    // Wayland controls global placement. Hold the intact pane at the edge
    // while the real pointer continues to decide the drop.
    if let Some(pane) = bounds {
        let area = s.island_dock.space.get();
        x = x.clamp(-pane.left, (area.width - pane.right).max(-pane.left));
        y = y.clamp(-pane.top, pane.bottom.max(-pane.top));
    }
    element
        .offset(x, y)
        .offset_motion(rune::Anim::INSTANT)
        .raise()
        // See-through enough to show the drop marker it passes over.
        .opacity(0.9)
        .cursor(rune::Cursor::Grabbing)
}

/// A keyboard or accessibility press never belongs to an earlier pointer drag.
pub(super) fn ends_drag(s: &mut State, id: &str, tx: &rune::Tx) -> bool {
    tx.press_point().is_some()
        && (carried(s, id) || s.island_dock.dropped.take().as_deref() == Some(id))
}

/// Whether this bookmark is being carried by the pointer.
pub(super) fn carried(s: &State, id: &str) -> bool {
    s.island_dock
        .carry
        .as_ref()
        .is_some_and(|carry| carry.moved && carry.id == id)
}

pub(super) fn indicator(s: &State, k: &Kit) -> Option<El> {
    let carry = s.island_dock.carry.as_ref()?;
    if let Some([x, y, width, height]) = carry.sort {
        return Some(
            el().key("dock-sort-indicator")
                .absolute(x, y)
                .size(width, height)
                .radius(crate::theme::radius::XS)
                .fill(k.c.bg_accent)
                .a11y_hidden(),
        );
    }
    let destination = carry.over.as_ref()?;
    let (marker, editing) = match destination {
        Drop::Place { marker, .. } => (*marker, false),
        Drop::Edit { marker } => (*marker, true),
    };
    let [x, y, width, height] = marker;
    let indicator = el()
        .key("dock-drop-indicator")
        .absolute(x, y)
        .size(width, height)
        .radius(crate::theme::radius::XS)
        .a11y_hidden();
    Some(if editing {
        indicator
            .fill(k.c.bg_accent.alpha(0.06))
            // Dragged over: a 2pt accent outline.
            .border(2.0, k.c.bg_accent)
    } else {
        indicator.fill(k.c.bg_accent)
    })
}
