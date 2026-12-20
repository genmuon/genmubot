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

fn header(s: &State, k: &Kit, b: &Bookmark<'_>, first: bool, behind: bool) -> El {
    let id = b.id;
    let open = id.to_owned();
    let g = &s.island_dock.glance;
    let pinned = g.pins.iter().any(|pin| pin == id);
    let mut line = row()
        .w_full()
        .min_w(0.0)
        .h(HEAD)
        .center_y()
        .px(PAD)
        .gap(PAD)
        .child(theme::focus_ring(
            k,
            row()
                .key(if behind {
                    format!("glance-front-{id}")
                } else {
                    format!("glance-open-{id}")
                })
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
                        .font(if behind {
                            font(k, 13.0, 500.0)
                        } else {
                            font(k, 14.0, 600.0)
                        })
                        .color(if behind {
                            k.c.text_muted
                        } else {
                            k.c.text_base
                        })
                        .group_color(k.c.text_accent),
                )
                .children(
                    b.connector
                        .and_then(|kind| connector_widget::team_icon(kind, k)),
                )
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    if behind {
                        enter(s, &open, true);
                        if tx.focus_visible() {
                            tx.focus(format!("glance-open-{open}"), true);
                        }
                    } else {
                        expand(s, &open);
                    }
                }),
            radius::MD,
        ));
    if first
        && pinned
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
    if behind {
        return line;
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
    if pinned || active_pins(s).len() == 2 {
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
    height: f32,
    entries: Vec<rows::Row>,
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
    let content = col()
        .min_h(0.0)
        .clip_rounded(radius::LG)
        .child(header(s, k, b, !paired, false))
        .child(theme::hairline(k))
        .child(body.grow(1.0));
    // In-chat scroll bounds cut off outer shadows. Elsewhere clip only the contents.
    let panel = if narrow(s) && s.selected.is_some() {
        content
    } else {
        col().child(content.grow(1.0))
    };
    let panel = panel
        .key(format!("glance-card-{}", b.id))
        .h(height)
        .w_full()
        .min_h(0.0)
        .min_w(0.0)
        .children(return_origin(s, b.id, true));
    let enter = if s.motion.reduced_motion() {
        Transition::none()
    } else if paired {
        crate::view::motion::page_enter(0.0, -radius::LG)
    } else {
        crate::view::motion::page_enter(
            if narrow(s) { 0.0 } else { 12.0 },
            if narrow(s) { 12.0 } else { 0.0 },
        )
    };
    theme::surface(panel, s, k, 128 + u32::from(paired))
        .radius(radius::LG)
        .transition(enter)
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
    let mut pane = col()
        .key("widget-glance")
        .w_full()
        // Keep the pointer path from the bookmark inside the hover target.
        .px(if narrow(s) {
            2.0 * PAD
        } else {
            2.0 * PANEL_GAP
        })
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
        // In a very short window keep the front controls reachable without unpinning either source.
        let rear = rest.first().filter(|_| max >= HEAD * 2.0 + LINE);
        let offset = if let Some(id) = rear {
            let b = links::entry(s, id)?;
            // Distinct keys keep the renderer from shrinking a whole list into a title on swap.
            let back = col()
                .key(format!("glance-rear-{id}"))
                .mx(PAD)
                .min_w(0.0)
                .h(HEAD + radius::LG)
                .mb(-radius::LG)
                .clip_rounded(radius::LG)
                .child(header(s, k, &b, true, true))
                .children(return_origin(s, id, true));
            pane = pane.child(
                theme::surface(back, s, k, 128)
                    .radius(radius::LG)
                    .transition(Transition::none()),
            );
            HEAD
        } else {
            0.0
        };
        let b = links::entry(s, front)?;
        let entries = rows::list(s, front, 3);
        let height = (HEAD + (LINE + 1.0) * entries.len().max(1) as f32 + 6.0).min(max - offset);
        pane = pane.child(card(s, k, &b, rear.is_some(), height, entries));
        offset + height
    };
    Some((pane.h(h), h))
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
    let left = if mobile { PANEL_GAP } else { box_.left };
    let w = if mobile {
        space.width - 2.0 * left
    } else if lanes.len() > 1 {
        space.secondary
    } else {
        space.primary
    };
    let x = if mobile {
        left
    } else if lanes.is_empty() {
        PANEL_GAP + RAIL
    } else {
        left + width(s) - w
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
