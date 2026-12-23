//! Desktop shelf and panel placement; native content remains in the existing restricted slots.
use super::*;
use layout::Placement;

pub(super) const SLOP: f32 = 6.0;
const NEEDS_BESIDE: f32 = 600.0;

pub(super) struct Carry {
    id: String,
    /// A saved bookmark or a stack is no pane of its own: it moves alone and stays on the rail.
    stays: bool,
    preview: Option<windows::Preview>,
    pub(super) moved: bool,
    /// Where a shelf sort would put it: a 2pt accent line between two keys.
    sort: Option<[f32; 4]>,
    start: [f32; 2],
    /// How far the pointer has carried it, in layout points: the piece follows the pointer.
    shift: rune::Live<[f32; 2]>,
    opacity: rune::Live<f32>,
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
    /// An app's own widget is not a Bot's to change: what it shows is quoted.
    Quote {
        marker: [f32; 4],
    },
    Edit {
        marker: [f32; 4],
    },
    /// Back on the rail, an open pane goes away.
    Rail {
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
    matches!(id, BOT | COLLAB | SPACE | USAGE) || island(s, id).is_some_and(super::dockable)
}

fn target(s: &State, carry: &Carry, point: [f32; 2], lanes: &[Vec<Pane<'_>>]) -> Option<Drop> {
    let from = carry.id.as_str();
    let space = s.island_dock.space.get();
    // The new-column target extends past the rail, under floating cards.
    if !dockable(s, from) || super::super::stage::covers(s, point) {
        return None;
    }
    if glance::over_rail(s, point) && lanes.iter().flatten().any(|pane| pane.id == from) {
        let marker = s.motion.anchor("island-shelf")?;
        return (!s.mail.busy_for(from)).then(|| Drop::Rail {
            marker: marker.map(|v| v / crate::theme::zoom(s)),
        });
    }
    let right = lanes
        .last()
        .and_then(|lane| lane.last())
        .map_or(space.panel.left, |p| p.box_.right);
    let remaining = lanes
        .iter()
        .filter(|column| column.iter().any(|p| p.id != from))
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
    for lane in lanes {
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
    let [x, y, w, h] = chat_target(s, point, right)?;
    let marker = [x + RAIL, y, w - RAIL, h];
    // Nothing would take the drop under a card or without a connection.
    if s.panel.is_some() && super::super::popout::covers_main(s)
        || s.backend_session.is_none() && !s.fixture
    {
        return None;
    }
    let widget = island(s, from)?;
    let archived = super::super::conversation::archived(s);
    if let Some(kind) = super::super::connector_widget::kind(widget) {
        let chat = s.selected.is_some() || s.bots.iter().any(|bot| bot["main"] == true);
        return (chat
            && !archived
            && !super::super::connector_widget::read_only(widget)
            && super::super::connector_widget::quotable(s, kind))
        .then_some(Drop::Quote { marker });
    }
    let owner = edit_owner(s, from)?;
    // Another Bot's own chat opens in place of the archived one.
    (carry.owner.as_deref() == Some(owner) && !(archived && s.selected.as_deref() == Some(owner)))
        .then_some(Drop::Edit { marker })
}

pub(super) fn bind(s: &State, element: El, id: &str, shelf: bool) -> El {
    bind_source(s, element, id, shelf, None)
}

pub(in crate::view) fn answer_handle(
    s: &State,
    element: El,
    id: &str,
    pin: Option<std::sync::Arc<Value>>,
) -> El {
    bind_source(s, element, id, false, pin)
}

fn bind_source(
    s: &State,
    element: El,
    id: &str,
    shelf: bool,
    pin: Option<std::sync::Arc<Value>>,
) -> El {
    if s.island_dock.space.get().narrow {
        return element;
    }
    let id = id.to_owned();
    let zoom = crate::theme::zoom(s);
    // Only the bookmark sort marker needs another row's drawn bounds.
    let element = if shelf {
        let measured = id.clone();
        element.on_drawn_layout_tx(move |s: &mut State, rect, tx| {
            s.island_dock.drag_rects.insert(measured.clone(), rect);
            tx.live_only();
        })
    } else {
        element
    };
    element
        .cursor(if shelf {
            rune::Cursor::Default
        } else {
            rune::Cursor::Grab
        })
        .on_drag(move |s: &mut State, drag, tx| {
            if drag.phase == Phase::Down {
                s.replies.preview = None;
                s.island_dock.dropped = None;
                drag.set_data_xy([drag.start_x, drag.w]);
                s.island_dock.carry = Some(Carry {
                    id: id.clone(),
                    stays: glance::link(s, &id).is_some()
                        || shelf && glance::group(s, &id).is_some(),
                    preview: None,
                    moved: false,
                    sort: None,
                    start: drag.window_point(),
                    shift: rune::Live::new([0.0, 0.0]),
                    opacity: rune::Live::new(1.0),
                    over: None,
                    session: s.backend_session,
                    owner: edit_owner(s, &id).map(str::to_owned),
                });
                tx.local_only();
                tx.instant();
                return;
            }
            let Some(mut carry) = s.island_dock.carry.take() else {
                return;
            };
            if carry.session != s.backend_session || carry.id != id || drag.cancelled() {
                s.replies.preview = None;
                tx.instant();
                return;
            }
            let moved = drag.dx.hypot(drag.dy) >= SLOP;
            if !moved && !carry.moved && drag.phase == Phase::Move {
                s.island_dock.carry = Some(carry);
                tx.live_only();
                return;
            }
            if moved
                && !carry.moved
                && let Some(pin) = &pin
            {
                s.replies.preview = Some(pin.clone());
            }
            if shelf && moved && !carry.moved {
                // A lifted bookmark leaves the row whose hover would have closed this.
                glance::escape(s);
            }
            let can_detach = moved && !carry.stays && windows::allowed(s, &id);
            // A maximized window may fill the display. Accept the last few
            // points at the edge too, without previewing a conflicting dock drop.
            let [x, y] = drag.window_point();
            let space = s.island_dock.space.get();
            let viewport = [space.width * zoom, space.height * zoom];
            let at_edge = |margin: f32| {
                x < margin || y < margin || x >= viewport[0] - margin || y >= viewport[1] - margin
            };
            let detach = can_detach && at_edge(SLOP);
            // The lifted tab moves under the pointer. Its local coordinates
            // change each frame, but travel from the original press does not.
            let [start_x, width] = drag.data_xy();
            let offset = (drag.dy / (zoom * STEP)).round() as isize;
            // A return to the original slot cancels a drop. The rail sits over
            // the right-hand dock target, which would otherwise open the widget.
            let on_rail =
                !detach && shelf && (-12.0..=width + 12.0).contains(&(start_x + drag.dx / zoom));
            let sorting = on_rail && offset != 0;
            let sort =
                sorting
                    .then(|| sort_to(s, &id, offset))
                    .flatten()
                    .and_then(|(to, after)| {
                        let [x, y, w, h] = s.island_dock.drag_rects.get(&to)?.map(|v| v / zoom);
                        Some([x, if after { y + h + 2.0 } else { y - 4.0 }, w, 2.0])
                    });
            // Measure once for both the drop target and the initial grab offset.
            let lanes = if moved && !on_rail && !carry.stays && (!detach || carry.preview.is_none())
            {
                positioned(s, &columns(s))
            } else {
                Vec::new()
            };
            let pane = lanes.iter().flatten().find(|p| p.id == id);
            let preview_point = drag
                .screen_point()
                .filter(|_| can_detach && !on_rail && !detached(s, &id));
            // For a closed bookmark or reply pin, showing a window commits the
            // same drop on release. An open pane can cross the edge ahead of its pointer.
            let detach =
                detach || (pane.is_none() && preview_point.is_some() && at_edge(28.0 * zoom));
            let over = if moved && !on_rail && !detach && !carry.stays {
                target(s, &carry, [x / zoom, y / zoom], &lanes)
            } else {
                None
            };
            let only_position = carry.over == over && carry.sort == sort && (!shelf || carry.moved);
            carry.moved |= moved;
            carry.sort = sort;
            if let Some(point) = preview_point {
                let wants_preview = if pane.is_some() {
                    detach
                        || carry
                            .preview
                            .as_ref()
                            .is_some_and(|p| p.reaches_edge([x, y], viewport))
                        || windows::Preview::begin(s, pane, carry.start, point, tx.scale())
                            .reaches_edge([x, y], viewport)
                } else {
                    detach
                };
                if wants_preview {
                    let preview = carry.preview.get_or_insert_with(|| {
                        windows::Preview::begin(s, pane, carry.start, point, tx.scale())
                    });
                    preview.follow(point, tx.scale());
                    if !preview.live() && drag.phase == Phase::Move {
                        preview.show(s, &id, tx);
                    }
                } else {
                    carry.preview = None;
                }
            } else {
                carry.preview = None;
            }
            carry.over = over;
            if drag.phase == Phase::Move {
                let [mut dx, mut dy] = [drag.dx / zoom, drag.dy / zoom];
                // Wayland controls global placement. Keep the pane intact at the
                // edge while the actual pointer continues to decide the drop.
                if carry.preview.is_none()
                    && let Some(p) = pane
                {
                    let b = p.box_;
                    dx = dx.clamp(-b.left, (space.width - b.right).max(-b.left));
                    dy = dy.clamp(-b.top, b.bottom.max(-b.top));
                }
                carry.shift.set([dx, dy]);
                carry.opacity.set(
                    if carry.preview.as_ref().is_some_and(windows::Preview::live) {
                        0.
                    } else {
                        0.9
                    },
                );
                s.island_dock.carry = Some(carry);
                // Neither a live offset nor a native move requires rebuilding the workbench.
                if only_position {
                    tx.live_only();
                } else {
                    // The marker and the lifted pane belong to the workbench.
                    tx.local_only();
                    tx.instant();
                }
                return;
            }
            // Let go: the piece glides from under the pointer into its new place (or back home),
            // and the panes it displaced slide aside, instead of everything snapping.
            tx.animated();
            if carry.moved {
                s.island_dock.dropped = Some(id.clone());
            }
            if !shelf {
                s.island_dock.glance.pressed = Some((drag.window_point(), tx.clock()));
            }
            if let Some(pin) = s.replies.preview.take()
                && (detach || matches!(carry.over, Some(Drop::Place { .. })))
                && !super::super::widget::answers::pin_card(s, &pin)
            {
                return;
            }
            if detach {
                windows::tear_off(s, &id, carry.preview, tx);
            } else if moved && sorting {
                move_bookmark(s, &id, offset);
            } else if let Some(destination) = carry.over {
                match destination {
                    Drop::Place { to, side, .. } => {
                        super::free_hidden_slots(s);
                        let dock = &mut s.island_dock;
                        if dock.layout.place(&id, &to, side, dock.space.get())
                            && dock.windows.contains_key(&id)
                        {
                            windows::dock(s, &id);
                        }
                    }
                    Drop::Quote { .. } => super::super::connector_widget::quote(s, &id),
                    Drop::Edit { .. } => begin_edit(s, &id),
                    Drop::Rail { .. } => glance::put_away(s, &id),
                }
            }
        })
}

/// While carried, the piece rides on the pointer above everything else.
pub(super) fn lift(s: &State, id: &str, shelf: bool, element: El) -> El {
    let carry = s.island_dock.carry.as_ref();
    let Some(carry) = carry.filter(|carry| carry.id == id && (shelf || !carry.stays)) else {
        return element;
    };
    // Bind once on press. Keep pointer capture on the original header even
    // when the native preview takes over and this surface becomes invisible.
    element
        .live_offset(&carry.shift)
        .live_opacity(&carry.opacity)
        .raise()
        .cursor(rune::Cursor::Grabbing)
}

/// A keyboard or accessibility press never belongs to an earlier pointer drag.
pub(in crate::view) fn ends_drag(s: &mut State, id: &str, tx: &rune::Tx) -> bool {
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
    let (marker, words) = match destination {
        Drop::Place { marker, .. } | Drop::Rail { marker } => (*marker, None),
        Drop::Quote { marker } => (*marker, Some(tr("引用到对话"))),
        Drop::Edit { marker } => {
            let mut words = tr("让 AI 改");
            // The drop opens the chat of the widget's own Bot.
            if s.selected != carry.owner
                && let Some(bot) = s
                    .bots
                    .iter()
                    .find(|bot| bot["id"].as_str() == carry.owner.as_deref())
            {
                words += &format!("\u{2003}{}", bot["name"].as_str().unwrap_or_default());
            }
            (*marker, Some(words))
        }
    };
    let [x, y, width, height] = marker;
    let indicator = el()
        .key("dock-drop-indicator")
        .absolute(x, y)
        .size(width, height)
        .radius(crate::theme::radius::XS)
        .a11y_hidden();
    Some(if let Drop::Place { .. } = destination {
        indicator.fill(k.c.bg_accent)
    } else {
        indicator
            .fill(k.c.bg_accent.alpha(0.06))
            // Dragged over: a 2pt accent outline, also around the pane under the pointer.
            .border(2.0, k.c.bg_accent)
            .raise()
            // At the top. The pane hangs from the pointer, often in a window of its own,
            // and would cover the middle.
            .justify_center()
            .items_start()
            .pt(12.0)
            .children(words.map(|words| {
                super::super::conversation::drop_hint(k, words)
                    .max_w(width - 24.0)
                    .border(1.0, k.c.bg_accent)
            }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn releasing_a_bookmark_in_its_edge_preview_keeps_the_window() {
        let size = (1440., 860.);
        for zoom in [80., 100., 130.] {
            let mut rt = rune::App::new(rune::AppSpec::new(
                "Dock",
                size,
                || State {
                    ready: true,
                    fixture: true,
                    backend_session: Some(4),
                    islands: vec![json!({"id":"one","name":"Calendar","version":"v1"})],
                    ..State::default()
                },
                crate::view::view,
            ))
            .headless_runtime(size, rune::Env::new(false, 2.));
            rt.state.ui_size = zoom;
            rt.set_window_pixels(Some((-1200, 40)));
            rt.frame(0.);
            rt.settle_all();
            let (x, y) = rt.find("island-bookmark-one").unwrap();
            rt.pointer_down(x, y);
            rt.frame(0.);
            let edge = size.0 - 28. * zoom / 100.;
            let y = size.1 * 0.5;
            rt.pointer_move(edge - 1., y);
            rt.frame(0.);
            assert!(rt.shared_window_keys().is_empty());
            rt.pointer_move(edge + 1., y);
            rt.frame(0.);
            assert!(rt.find("dock-drop-indicator").is_none());
            let key = rt.shared_window_keys()[0].to_owned();
            rt.pointer_up(edge + 1., y);
            rt.frame(0.);
            assert_eq!(rt.state.island_dock.window("one").unwrap().key(), key);
            assert_eq!(rt.shared_window_keys(), [key.as_str()]);
        }
    }
}
