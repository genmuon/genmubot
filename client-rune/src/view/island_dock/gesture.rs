//! Desktop shelf and panel placement; native content remains in its restricted slots.
use super::super::chat_drop;
use super::*;
use layout::Placement;

pub(super) const SLOP: f32 = 6.0;
const NEEDS_BESIDE: f32 = 600.0;

pub(super) struct Carry {
    id: String,
    shelf: bool,
    stays: bool,
    preview: Option<windows::Preview>,
    pub(super) moved: bool,
    sort: Option<[f32; 4]>,
    start: [f32; 2],
    shift: rune::Live<[f32; 2]>,
    opacity: rune::Live<f32>,
    over: Option<Drop>,
    session: Option<u32>,
    owner: Option<String>,
}

pub(super) fn preview<'a>(
    s: &'a State,
    key: Option<&str>,
) -> Option<(&'a String, &'a windows::Preview)> {
    let c = s.island_dock.carry.as_ref()?;
    let preview = c.preview.as_ref()?;
    (c.session == s.backend_session && preview.follows(key?)).then_some((&c.id, preview))
}

pub(super) fn presented(s: &mut State, key: &str) -> bool {
    let Some(c) = &mut s.island_dock.carry else {
        return false;
    };
    let Some(p) = c.preview.as_mut().filter(|p| p.follows(key) && p.live()) else {
        return false;
    };
    if c.session != s.backend_session {
        return false;
    }
    p.shown = true;
    p.expand();
    c.opacity.set(0.);
    true
}

#[derive(PartialEq)]
enum Drop {
    Place {
        to: String,
        side: Placement,
        marker: [f32; 4],
    },
    Quote([f32; 4]),
    Edit([f32; 4]),
    Rail([f32; 4]),
}

pub(super) fn contains([x, y, w, h]: [f32; 4], [px, py]: [f32; 2]) -> bool {
    (x..=x + w).contains(&px) && (y..=y + h).contains(&py)
}

pub(super) fn contains_open([x, y, w, h]: [f32; 4], [px, py]: [f32; 2]) -> bool {
    (x..x + w).contains(&px) && (y..y + h).contains(&py)
}

fn target(s: &State, carry: &Carry, point: [f32; 2], lanes: &[Vec<Pane<'_>>]) -> Option<Drop> {
    let (from, space) = (carry.id.as_str(), s.island_dock.space.get());
    let ok = matches!(from, BOT | COLLAB | SPACE | USAGE)
        || island(s, from).is_some_and(super::dockable);
    if !ok || super::super::stage::covers(s, point) {
        return None;
    }
    if glance::over_rail(s, point) && lanes.iter().flatten().any(|p| p.id == from) {
        let m = s.motion.anchor("island-shelf")?;
        return (!s.mail.busy_for(from)).then(|| Drop::Rail(chat_drop::canvas_rect(s, m)));
    }
    let right = lanes
        .last()
        .and_then(|l| l.last())
        .map_or(space.panel.left, |p| p.box_.right);
    let rem = lanes
        .iter()
        .filter(|c| c.iter().any(|p| p.id != from))
        .count();
    let across = space.beside > 0 && rem < 2 && space.width - right >= NEEDS_BESIDE;
    let rect = |p: &Pane<'_>| [p.box_.left, p.box_.top, p.box_.width(), p.height(space)];
    let drop = |p: &Pane<'_>, side| {
        let [x, y, w, h] = rect(p);
        let marker = match side {
            Placement::Top => [x, y - 2., w, 4.],
            Placement::Bottom => [x, y + h - 2., w, 4.],
            Placement::Left => [x - 2., y, 4., h],
            Placement::Right => [x + w - 2., y, 4., h],
        };
        (p.id != from).then(|| Drop::Place {
            to: p.id.into(),
            side,
            marker,
        })
    };
    for lane in lanes {
        for pane in lane {
            let r = rect(pane);
            if pane.id == from || !contains(r, point) {
                continue;
            }
            let along = (point[0] - r[0]) / r[2];
            let side = if across && along < 0.25 {
                Placement::Left
            } else if across && along > 0.75 {
                Placement::Right
            } else if point[1] < r[1] + r[3] / 2.0 {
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
    if (s.panel.is_some() && popout::covers_main(s)) || (s.backend_session.is_none() && !s.fixture)
    {
        return None;
    }
    let (widget, archived) = (island(s, from)?, super::super::conversation::archived(s));
    if let Some(kind) = connector_widget::kind(widget) {
        let chat = s.selected.is_some() || s.bots.iter().any(|b| b["main"] == true);
        return (chat
            && !archived
            && !connector_widget::read_only(widget)
            && connector_widget::quotable(s, kind))
        .then_some(Drop::Quote(marker));
    }
    let owner = edit_owner(s, from)?;
    (carry.owner.as_deref() == Some(owner) && !(archived && s.selected.as_deref() == Some(owner)))
        .then_some(Drop::Edit(marker))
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
    if narrow(s) {
        return element;
    }
    let (id, zoom) = (id.to_owned(), theme::zoom(s));
    let element = if shelf {
        let m = id.clone();
        element.on_drawn_layout_tx(move |s: &mut State, rect, tx| {
            if s.island_dock.drag_rects.get(&m) != Some(&rect) {
                s.island_dock.drag_rects.insert(m.clone(), rect);
            }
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
                (s.replies.preview, s.island_dock.dropped) = (None, None);
                drag.set_data_xy([drag.start_x, drag.w]);
                s.island_dock.carry = Some(Carry {
                    id: id.clone(),
                    shelf,
                    stays: glance::link(s, &id).is_some()
                        || (shelf && glance::group(s, &id).is_some()),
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
            if moved && !carry.moved {
                if let Some(pin) = &pin {
                    s.replies.preview = Some(pin.clone());
                }
                if shelf {
                    glance::escape(s);
                }
            }
            let can_detach = moved && !carry.stays && windows::allowed(s, &id);
            let ([x, y], space) = (drag.window_point(), s.island_dock.space.get());
            let vp = [space.width * zoom, space.height * zoom];
            let at_edge = |m: f32| x < m || y < m || x >= vp[0] - m || y >= vp[1] - m;
            let detach = can_detach && at_edge(SLOP);
            let [start_x, width] = drag.data_xy();
            let offset = (drag.dy / (zoom * STEP)).round() as isize;
            let on_rail =
                !detach && shelf && (-12.0..=width + 12.0).contains(&(start_x + drag.dx / zoom));
            let sorting = on_rail && offset != 0;
            let sort =
                sorting
                    .then(|| sort_to(s, &id, offset))
                    .flatten()
                    .and_then(|(to, after)| {
                        let row = *s.island_dock.drag_rects.get(&to)?;
                        let [rx, ry, rw, rh] = chat_drop::canvas_rect(s, row);
                        Some([rx, if after { ry + rh + 2.0 } else { ry - 4.0 }, rw, 2.0])
                    });
            let lanes = if moved && !on_rail && !carry.stays && (!detach || carry.preview.is_none())
            {
                positioned(s, &columns(s))
            } else {
                Vec::new()
            };
            let pane = lanes.iter().flatten().find(|p| p.id == id);
            let pv_pt = drag
                .screen_point()
                .filter(|_| can_detach && !on_rail && !detached(s, &id));
            let detach = detach || (pane.is_none() && pv_pt.is_some() && at_edge(28.0 * zoom));
            // A bookmark can belong to a pane that is already open. Its grab
            // point is relative to the small tab, not the pane beside it.
            let pane = pane.filter(|_| !shelf);
            let over = (moved && !on_rail && !detach && !carry.stays)
                .then(|| target(s, &carry, chat_drop::pointer(s, drag), &lanes))
                .flatten();
            let only_pos = carry.over == over && carry.sort == sort && (!shelf || carry.moved);
            (carry.moved, carry.sort) = (carry.moved | moved, sort);
            if let Some(pt) = pv_pt {
                let pv = carry.preview.get_or_insert_with(|| {
                    windows::Preview::begin(s, pane, carry.start, pt, tx.scale())
                });
                let near = if pane.is_some() {
                    pv.near_edge([x, y], vp, [drag.dx, drag.dy])
                } else {
                    at_edge(if pv.live() { 72. } else { 48. } * zoom)
                };
                if detach || near {
                    pv.follow(pt, tx.scale());
                    if !pv.live() && drag.phase == Phase::Move {
                        pv.show(s, &id, shelf, tx);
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
                if carry.preview.is_none()
                    && let Some(p) = pane
                {
                    dx = dx.clamp(-p.box_.left, (space.width - p.box_.right).max(-p.box_.left));
                    dy = dy.clamp(-p.box_.top, p.box_.bottom.max(-p.box_.top));
                }
                carry.shift.set([dx, dy]);
                carry.opacity.set(
                    if carry.preview.as_ref().is_some_and(|p| p.shown && p.live()) {
                        0.
                    } else {
                        1.
                    },
                );
                s.island_dock.carry = Some(carry);
                if only_pos {
                    tx.live_only();
                } else {
                    tx.local_only();
                    tx.instant();
                }
                return;
            }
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
            } else if let Some(dest) = carry.over {
                match dest {
                    Drop::Place { to, side, .. } => {
                        super::free_hidden_slots(s);
                        let d = &mut s.island_dock;
                        if d.layout.place(&id, &to, side, d.space.get())
                            && d.windows.contains_key(&id)
                        {
                            windows::dock(s, &id);
                        }
                        super::sync(s);
                    }
                    Drop::Quote(_) => connector_widget::quote(s, &id),
                    Drop::Edit(_) => begin_edit(s, &id),
                    Drop::Rail(_) => glance::put_away(s, &id),
                }
            }
        })
}

pub(super) fn lift(s: &State, id: &str, shelf: bool, element: El) -> El {
    let Some(c) = s
        .island_dock
        .carry
        .as_ref()
        .filter(|c| c.id == id && c.shelf == shelf && (shelf || !c.stays))
    else {
        return element;
    };
    element
        .live_offset(&c.shift)
        .live_opacity(&c.opacity)
        .raise()
        .cursor(rune::Cursor::Grabbing)
}

pub(in crate::view) fn ends_drag(s: &mut State, id: &str, tx: &rune::Tx) -> bool {
    tx.press_point().is_some()
        && (carried(s, id) || s.island_dock.dropped.take().as_deref() == Some(id))
}

pub(super) fn carried_bookmark(s: &State, id: &str) -> bool {
    s.island_dock.carry.as_ref().is_some_and(|c| c.shelf) && carried(s, id)
}

pub(super) fn carried(s: &State, id: &str) -> bool {
    s.island_dock
        .carry
        .as_ref()
        .is_some_and(|c| c.moved && c.id == id)
}

pub(super) fn indicator(s: &State, k: &Kit) -> Option<El> {
    let c = s.island_dock.carry.as_ref()?;
    if let Some(rect) = c.sort {
        return Some(
            abs_el("dock-sort-indicator", rect)
                .radius(radius::XS)
                .fill(k.c.bg_accent)
                .a11y_hidden(),
        );
    }
    let dest = c.over.as_ref()?;
    let (rect, words) = match dest {
        Drop::Place { marker, .. } | Drop::Rail(marker) => (*marker, None),
        Drop::Quote(marker) => (*marker, Some(tr("引用到对话"))),
        Drop::Edit(marker) => {
            let mut w = tr("让 Bot 修改");
            if s.selected != c.owner
                && let Some(bot) = s
                    .bots
                    .iter()
                    .find(|b| b["id"].as_str() == c.owner.as_deref())
            {
                w += &format!("\u{2003}{}", bot["name"].as_str().unwrap_or_default());
            }
            (*marker, Some(w))
        }
    };
    let ind = abs_el("dock-drop-indicator", rect).a11y_hidden();
    Some(if matches!(dest, Drop::Place { .. }) {
        ind.radius(crate::theme::radius::XS).fill(k.c.bg_accent)
    } else {
        ind.radius(crate::theme::glass_radius(s))
            .fill(k.c.bg_accent.alpha(0.06))
            .border(2.0, k.c.bg_accent)
            .raise()
            .justify_center()
            .items_start()
            .pt(12.0)
            .children(words.map(|w| {
                super::super::conversation::drop_hint(k, w)
                    .max_w(rect[2] - 24.0)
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
            rt.pointer_move(edge - 42., y);
            rt.frame(0.);
            assert!(rt.shared_window_keys().is_empty());
            rt.pointer_move(edge - 1., y);
            rt.frame(0.);
            let warm = rt.shared_window_keys()[0].to_owned();
            assert!(rt.state.island_dock.windows.is_empty());
            rt.pointer_up(edge - 1., y);
            rt.frame(0.);
            assert!(
                rt.shared_window_keys().is_empty(),
                "warming up must not detach"
            );

            let (x, start_y) = rt.find("island-bookmark-one").unwrap();
            rt.pointer_down(x, start_y);
            rt.frame(0.);
            rt.pointer_move(edge - 1., y);
            rt.frame(0.);
            let key = rt.shared_window_keys()[0].to_owned();
            assert_ne!(warm, key);
            // The previous preview can finish presenting during the next drag.
            assert!(!presented(&mut rt.state, &warm));
            let opacity = rt.state.island_dock.carry.as_ref().unwrap().opacity.clone();
            assert_eq!(opacity.get(), 1.);
            assert!(presented(&mut rt.state, &key));
            assert_eq!(opacity.get(), 0.);
            for at in [edge + 1., edge - 22. * zoom / 100., edge + 1.] {
                rt.pointer_move(at, y);
                rt.frame(0.);
                assert_eq!(rt.shared_window_keys(), [key.as_str()]);
                assert_eq!(opacity.get(), 0.);
            }
            assert!(rt.find("dock-drop-indicator").is_none());
            rt.pointer_up(edge + 1., y);
            rt.frame(0.);
            assert_eq!(rt.state.island_dock.window("one").unwrap().key(), key);
            assert_eq!(rt.shared_window_keys(), [key.as_str()]);
        }
    }
}
