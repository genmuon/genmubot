use super::*;
use crate::theme::{self, radius};
use std::rc::Rc;

const HEAD: f32 = 44.0;
const LINE: f32 = 54.0;
const PAD: f32 = 8.0;

fn control(
    key: String,
    label: String,
    icon: &'static rune::Icon,
    k: &Kit,
    act: impl Fn(&mut State) + 'static,
) -> El {
    icon_button(key, label.clone(), icon, 28.0, k, act).help(label)
}

fn header(s: &State, k: &Kit, b: &Bookmark<'_>) -> El {
    let id = b.id;
    let open = id.to_owned();
    let g = &s.island_dock.glance;
    let pins = active_pins(s);
    let pinned = pins.iter().any(|pin| pin == id);
    let mut line = row()
        .w_full()
        .min_w(0.0)
        .h(HEAD)
        .center_y()
        .px(PAD)
        .gap(if narrow(s) { 4.0 } else { 6.0 })
        .child(theme::focus_ring(
            k,
            row()
                .key(format!("glance-open-{id}"))
                .focusable(true)
                .role("button")
                .label(b.name.clone())
                .center_y()
                .gap(6.0)
                .h(36.0)
                .grow(1.0)
                .min_w(0.0)
                .hover_group()
                .child(bookmark_mark(s, k, b, 16.0))
                .child(
                    text(b.name.clone())
                        .min_w(0.0)
                        .truncate()
                        .font(font(k, 14.0, 600.0))
                        .color(k.c.text_base)
                        .group_color(k.c.text_accent),
                )
                .children(
                    b.connector
                        .and_then(|kind| connector_widget::team_icon(kind, k)),
                )
                .on_press(move |s: &mut State| expand(s, &open)),
            radius::MD,
        ));
    if !pins.is_empty()
        && let Some(bot) = s.selected.as_ref()
    {
        let saved = g.saved.combinations.contains_key(bot);
        let title = if saved {
            tr("不再记住组合")
        } else {
            tr("为此 Bot 记住")
        };
        let remember = control(
            "glance-remember".into(),
            title,
            &icons::BOOKMARK,
            k,
            remember,
        );
        line = line.child(if saved {
            remember.fill(k.c.bg_accent.alpha(0.14))
        } else {
            remember
        });
    }
    if narrow(s) && (id != SPACE || has_folders(s)) {
        let entry = id.to_owned();
        line = line.child(control(
            format!("glance-actions-{id}"),
            tr("更多操作"),
            &icons::DOTS,
            k,
            move |s| open_menu(s, &entry, None),
        ));
    }
    let action = id.to_owned();
    if pinned || pins.len() == 2 {
        line = line.child(control(
            format!("glance-expand-{id}"),
            tr("展开"),
            &icons::MAXIMIZE2,
            k,
            move |s| expand(s, &action),
        ));
    } else {
        line = line.child(control(
            format!("glance-pin-{id}"),
            tr("固定速览"),
            &icons::PIN,
            k,
            move |s| pin(s, &action),
        ));
    }
    let closed = id.to_owned();
    line.child(control(
        format!("glance-close-{id}"),
        tr("关闭"),
        &icons::X,
        k,
        move |s| close(s, &closed),
    ))
}

fn ready(s: &State, item: &chat_drop::Item) -> bool {
    s.ready
        && s.selected.is_some()
        && item.available(s)
        && (matches!(item, chat_drop::Item::Card { .. }) || s.attachments_ready())
}

fn line(s: &State, k: &Kit, id: &str, index: usize, entry: rows::Row) -> El {
    let session = s.backend_session;
    let view = s.chat_view;
    let row_id = format!("{id}-{index}");
    let item = entry.item.clone();
    let entry = Rc::new(entry);
    let mut line = row().h(LINE).w_full().min_w(0.0).center_y().gap(PAD);
    let clicked = id.to_owned();
    let label = entry.clone();
    let mut body = row()
        .key(format!("glance-row-{row_id}"))
        .role("button")
        .label(format!("{} · {}", entry.title, entry.detail))
        .focusable(true)
        .radius(radius::MD)
        .hover_group()
        .hover(theme::hover_fill(k))
        .press(k.c.pressed)
        .min_w(0.0)
        .grow(1.0)
        .center_y()
        .h(LINE - 4.0)
        .px(4.0)
        .gap(6.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(entry.title.clone())
                        .font(font(k, 13.0, 600.0))
                        .color(k.c.text_base)
                        .group_color(k.c.text_accent)
                        .max_lines(1)
                        .truncate(),
                )
                .children((!entry.detail.is_empty()).then(|| {
                    text(entry.detail.clone())
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted)
                        .max_lines(1)
                        .truncate()
                })),
        )
        .children((!entry.end.is_empty()).then(|| {
            text(entry.end.clone())
                .max_w(80.0)
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .max_lines(1)
                .truncate()
        }))
        .on_press(move |s: &mut State| {
            if s.chat_view == view && s.backend_session == session {
                label.visit(s, &clicked);
            }
        });
    let plus = item.filter(|_| s.selected.is_some()).map(|item| {
        let included = item.included(s);
        let off = included || !ready(s, &item);
        let key = id.to_owned();
        let help = if included {
            tr("已引用")
        } else {
            tr("引用到对话")
        };
        icon_button_off(
            format!("glance-add-{row_id}"),
            format!("{help} {}", entry.title),
            if included {
                &icons::CHECK
            } else {
                &icons::PLUS
            },
            28.0,
            k,
            off,
            move |s| {
                if session == s.backend_session
                    && view == s.chat_view
                    && allowed(s, &key)
                    && ready(s, &item)
                {
                    item.clone().add(s);
                }
            },
        )
        .help(help)
    });
    if !narrow(s)
        && let Some(item) = entry.item.clone()
        && s.selected.is_some()
    {
        let from = id.to_owned();
        body = body.on_drag(move |s: &mut State, d, tx| {
            let at = chat_drop::pointer(s, d);
            let valid = view == s.chat_view && session == s.backend_session && allowed(s, &from);
            match d.phase {
                Phase::Move if valid && d.dx.hypot(d.dy) >= 6.0 => {
                    chat_drop::track(s, at, d, |_| Some(item.clone()));
                    tx.instant();
                }
                Phase::Up => {
                    chat_drop::finish(s, (valid && !d.cancelled()).then_some(at), tx);
                }
                _ => (),
            }
        });
    }
    line = line
        .child(theme::focus_ring(k, body, radius::MD))
        .children(plus);
    line
}

fn card(
    s: &State,
    k: &Kit,
    b: &Bookmark<'_>,
    paired: bool,
    entries: Vec<rows::Row>,
    height: f32,
) -> El {
    let mut body = col()
        .px(PAD)
        .pb(4.0)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    if entries.is_empty() {
        let id = b.id.to_owned();
        let label = tr("打开");
        body = body.child(row().h(LINE).center().child(button(
            format!("glance-more-{id}"),
            label,
            k,
            move |s| expand(s, &id),
        )));
    }
    for (i, entry) in entries.into_iter().enumerate() {
        if i > 0 {
            body = body.child(theme::hairline(k));
        }
        body = body.child(line(s, k, b.id, i, entry));
    }
    // Move the contents inside a fixed glass surface so the seam with the rail stays closed.
    let enter = if s.motion.reduced_motion() {
        Transition::none()
    } else if paired {
        crate::view::motion::page_enter(-radius::LG, 0.0)
    } else if narrow(s) {
        crate::view::motion::page_enter(0.0, 12.0)
    } else {
        crate::view::motion::page_enter(12.0, 0.0)
    };
    let face = col()
        .key(format!("glance-card-{}", b.id))
        .grow(1.0)
        .min_h(0.0)
        .child(header(s, k, b))
        .child(theme::hairline(k))
        .child(body.grow(1.0))
        .transition(enter);
    let content = col()
        .min_h(0.0)
        .grow(1.)
        .clip_rounded(radius::LG)
        .child(face);
    // Tuck the right rim under the rail, mirroring the rail's own left inset.
    // Only trim the meeting edge. Leave room on the left for the outer shadow.
    let joined = !narrow(s) && !columns(s).is_empty();
    let inset = if joined { 3. } else { 0. };
    let panel = col().mr(-inset).pr(inset).grow(1.).min_h(0.).min_w(0.);
    let surface = theme::surface(panel, s, k, 128 + u32::from(paired))
        .radius(radius::LG)
        .transition(Transition::none());
    // A tall draft or keyboard can shrink the sheet below its preferred height.
    // Keep the list's own scroll viewport inside the space the chat gave it.
    let height = if narrow(s) && s.selected.is_some() {
        rune::memo::layout_size("glance-surface").map_or(height, |size| height.min(size[1]))
    } else {
        height
    };
    let card = flight(s, b.id, surface, content, height, true);
    let card = if joined {
        col()
            .ml(-40.)
            .pl(40.)
            .clip_x()
            .grow(1.)
            .min_h(0.)
            .child(card)
    } else {
        card
    };
    col()
        .key("glance-surface")
        .grow(1.)
        .w_full()
        .min_h(0.)
        .min_w(0.)
        .transition(Transition::none())
        .child(card)
        .children(return_origin(s, b.id, true))
}

fn rear_card(s: &State, k: &Kit, b: &Bookmark<'_>, edge: f32) -> El {
    let id = b.id.to_owned();
    let hover = id.clone();
    let lifted = s.island_dock.glance.rear_hover.as_deref() == Some(b.id);
    let spread = if lifted && !narrow(s) && !s.motion.reduced_motion() {
        5.0
    } else {
        0.0
    };
    // Only the exposed strip is a button. The name stays available to screen readers.
    let tab = el()
        .key(format!("glance-front-{id}"))
        .role("button")
        .label(b.name.clone())
        .focusable(true)
        .w(edge)
        .h_full()
        .press(k.c.pressed)
        .on_hover_change(move |s: &mut State, inside, tx| {
            if narrow(s) {
                return;
            }
            let rear = &mut s.island_dock.glance.rear_hover;
            if inside {
                *rear = Some(hover.clone());
            } else if rear.as_ref() == Some(&hover) {
                *rear = None;
            }
            tx.animated();
        })
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            enter(s, &id, true);
            if tx.focus_visible() {
                tx.focus(format!("glance-open-{id}"), true);
            }
        });
    let glass = theme::surface(el(), s, k, 128)
        .key("glance-back-glass")
        .pin(Some(-spread), Some(0.), Some(0.), Some(0.))
        .animated_changes()
        .frame_motion(Spring::from_motion(0.22, 0.14))
        .radius(radius::LG)
        .inert()
        .a11y_hidden()
        .children(lifted.then(|| {
            el().pin(Some(0.), Some(0.), Some(0.), Some(0.))
                .radius(radius::LG)
                .fill(k.c.bg_accent.alpha(0.12))
        }));
    col()
        .key(format!("glance-rear-{}", b.id))
        .pin(Some(0.0), Some(6.0), Some(edge), Some(6.0))
        .child(glass)
        .child(theme::focus_ring(k, tab, radius::LG))
        .children(return_origin(s, b.id, true))
        .transition(Transition::none())
}

fn stack(s: &State, k: &Kit, kind: &str, max: f32) -> Option<El> {
    let members = links::members(s, kind);
    let first = members.first()?.id.to_owned();
    let mut list = col().min_h(0.0).w_full().scroll(ScrollSpec {
        stick_bottom: false,
    });
    for (idx, b) in members.iter().enumerate() {
        let id = b.id.to_owned();
        let show = id.clone();
        if idx > 0 {
            list = list.child(theme::hairline(k));
        }
        let open = theme::focus_ring(
            k,
            row()
                .key(format!("glance-member-{id}"))
                .role("button")
                .label(b.name.clone())
                .focusable(true)
                .h(44.0)
                .gap(PAD)
                .center_y()
                .min_w(0.0)
                .grow(1.0)
                .hover_group()
                .hover(theme::hover_fill(k))
                .radius(radius::MD)
                .px(6.0)
                .child(bookmark_mark(s, k, b, 16.0))
                .child(
                    text(b.name.clone())
                        .min_w(0.0)
                        .truncate()
                        .color(k.c.text_base)
                        .font(font(k, 13.0, 500.0)),
                )
                .children(
                    b.connector
                        .and_then(|kind| connector_widget::team_icon(kind, k)),
                )
                .children(
                    b.mail
                        .then(|| {
                            mail_badge(k, &format!("member-{id}"), false, mail_unread_count(s, &id))
                        })
                        .flatten(),
                )
                .on_press(move |s: &mut State| expand(s, &show)),
            radius::MD,
        );
        let open = preview_gestures(open, &id, |s, id| enter(s, id, true));
        let remove = link(s, &id).is_some().then(|| {
            control(
                format!("glance-unlink-{id}"),
                tr("移除书签"),
                &icons::X,
                k,
                move |s| links::remove(s, &id),
            )
        });
        list = list.child(
            row()
                .center_y()
                .w_full()
                .gap(PAD)
                .child(open)
                .children(remove),
        );
    }
    let split = button("glance-unstack", tr("拆分书签"), k, move |s| {
        toggle_stack(s, &first)
    })
    .min_w(0.)
    .shrink();
    Some(
        theme::surface(
            col()
                .key("glance-chooser")
                .clip_rounded(radius::LG)
                .w_full()
                .max_h(max)
                .padding(PAD)
                .gap(4.0)
                .child(list)
                .child(
                    row()
                        .center_y()
                        .gap(PAD)
                        .child(split)
                        .child(el().grow(1.0))
                        .child(control(
                            "glance-dismiss-stack".into(),
                            tr("关闭"),
                            &icons::X,
                            k,
                            |s| {
                                s.island_dock.glance.dismiss();
                            },
                        )),
                ),
            s,
            k,
            132,
        )
        .transition(Transition::none()),
    )
}

fn visible(s: &State) -> bool {
    s.ready
        && s.panel.is_none()
        && s.stage.open.is_none()
        && s.island_dock.popup.is_none()
        && (!s.island_dock.collapsed || narrow(s))
}

fn content(s: &State, k: &Kit, max: f32) -> Option<(El, f32)> {
    if max <= HEAD {
        return None;
    }
    let g = &s.island_dock.glance;
    // One or two cards share the same right edge as the full widget.
    let edge = if narrow(s) { 32.0 } else { 40.0 };
    let mut pane = col()
        .key("widget-glance")
        .w_full()
        .pl(edge)
        .min_w(0.0)
        .min_h(0.0)
        .hover_delays(Duration::ZERO, TAB_DWELL)
        .on_hover_change(|s: &mut State, inside, tx| {
            if !inside {
                leave(s, tx);
            }
        });
    let h = if let Some(kind) = &g.stack {
        let chooser = stack(s, k, kind, max)?;
        pane = pane.child(chooser);
        (links::members(s, kind).len() as f32 * 45.0 + 56.0).min(max)
    } else {
        let active = current(s);
        let (front, rest) = active.split_last()?;
        if let Some(id) = rest.first() {
            pane = pane.child(rear_card(s, k, &links::entry(s, id)?, edge));
        }
        let b = links::entry(s, front)?;
        let entries = rows::list(s, front, 3);
        let height = (HEAD + (LINE + 1.0) * entries.len().max(1) as f32 + 6.0).min(max);
        pane = pane.child(card(s, k, &b, !rest.is_empty(), entries, height));
        height
    };
    let enter = if narrow(s)
        || g.held
        || g.stack.is_some()
        || !g.pins.is_empty()
        || s.motion.reduced_motion()
    {
        Transition::none()
    } else {
        Transition::asymmetric(Transition::reveal(rune::Edge::Trailing), Transition::none())
    };
    Some((
        pane.h(h).transition(enter).transition_motion(
            rune::Curve::tween(0.25, rune::Easing::EASE_OUT),
            rune::Anim::INSTANT,
        ),
        h,
    ))
}

/// In the conversation both controls participate in layout. A change to the
/// keyboard, the message header or the draft never leaves a stale sheet offset.
pub(in crate::view) fn in_chat(s: &State, k: &Kit, height: f32) -> (Option<El>, Option<El>) {
    if !narrow(s) || !visible(s) || !shown(s) {
        return (None, None);
    }
    let strip = theme::surface(super::super::shelf(s, k, true, 36.0).px(4.0), s, k, 131)
        .radius(radius::LG)
        .mb(PAD);
    let sheet = content(s, k, (height * 0.44).min((height - 176.0).max(0.0))).map(|(pane, _)| {
        pane.shrink()
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .mb(PAD)
    });
    (Some(strip), sheet)
}

/// Hover must never move a Bot under the pointer. Only anchored previews
/// reserve space, so the list below them remains reachable for switching Bots.
fn reserve_space(s: &State, h: f32) -> bool {
    !narrow(s) && h > 154.0 + HEAD && !active_pins(s).is_empty()
}
pub(in crate::view::island_dock) fn beside_list(s: &State, k: &Kit) -> Option<El> {
    if narrow(s) || !visible(s) || !shown(s) {
        return None;
    }
    let space = s.island_dock.space.get();
    let h = space.height - space.panel.bottom - space.panel.top;
    if !reserve_space(s, h) {
        return None;
    }
    content(s, k, h - 154.0).map(|(pane, _)| pane)
}

pub(in crate::view) fn overlay(s: &State, k: &Kit) -> Vec<El> {
    let dock = &s.island_dock;
    let g = &dock.glance;
    let space = dock.space.get();
    let mobile = space.narrow;
    let mut layers = Vec::new();
    if let Some(drag) = &g.dragging {
        let [x, y] = drag.point;
        let ink = if links::over_rail(s, drag.point) {
            k.c.text_accent
        } else {
            k.c.text_muted
        };
        layers.push(
            theme::surface(
                row()
                    .center()
                    .size(32.0, 32.0)
                    .child(rune::icon(&icons::BOOKMARK, 16.0).color(ink)),
                s,
                k,
                130,
            )
            .key("bookmark-drag")
            .absolute(x - 16.0, y - 16.0)
            .inert(),
        );
    }
    if !visible(s) || !shown(s) || mobile && s.selected.is_some() {
        return layers;
    }
    let box_ = geometry(s);
    let top = if mobile { box_.top + 44.0 } else { box_.top };
    let bottom = if mobile {
        space.height - TAB_FLOOR
    } else {
        space.height - box_.bottom
    };
    let lanes = columns(s);
    if lanes.len() == 1 && lanes[0] == [BOT] && reserve_space(s, bottom - top) {
        return layers;
    }
    // Outside a conversation the phone widget occupies the full window width.
    let w = if mobile {
        space.width
    } else if lanes.len() > 1 {
        space.secondary
    } else {
        space.primary
    };
    let x = if mobile {
        0.0
    } else if lanes.is_empty() {
        PANEL_GAP + RAIL
    } else {
        box_.left + width(s) - w
    };
    if let Some((pane, h)) = content(s, k, bottom - top) {
        let anchor = g
            .peek
            .as_ref()
            .or(g.pins.first())
            .and_then(|id| dock.drag_rects.get(id));
        let y = if mobile {
            bottom - h
        } else if g.pins.is_empty() {
            anchor
                .map_or(top, |r| r[1] / theme::zoom(s) - HEAD)
                .clamp(top, (bottom - h).max(top))
        } else {
            top
        };
        layers.push(pane.absolute(x, y).w(w));
    }
    layers
}
