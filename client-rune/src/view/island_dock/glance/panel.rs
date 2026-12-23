use super::*;
use crate::theme::{self, radius};
use std::rc::Rc;

const HEAD: f32 = 44.0;
const LINE: f32 = 54.0;
// A centred row leaves this much space above and below its highlight.
const LINE_GAP: f32 = 2.0;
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

// The caption stays still while its glass grows. Let the rim reach the
// controls before showing anything outside the original tab.
fn reveal(s: &State, drop: bool, content: El) -> El {
    if !drop || s.motion.reduced_motion() {
        return content;
    }
    const REVEAL: &[rune::Beat] = &[
        rune::Beat::new(0.).opacity(0.).translate(0., -4.),
        rune::Beat::new(0.15).opacity(0.).translate(0., -4.),
        rune::Beat::new(0.34).easing(rune::Easing::EASE_OUT),
    ];
    content.sequence(rune::Sequence::new(REVEAL))
}

/// A press here leaves the keyboard in the message box. On a phone it still folds the on-screen
/// keyboard.
const KEEPS_FOCUS: bool = !crate::view::quota::PHONE;

/// The place of a control in the order of Tab. What hovering opened is for the pointer alone.
fn tab_stop(s: &State) -> i32 {
    if passing(s) { -1 } else { 0 }
}

fn header(s: &State, k: &Kit, b: &Bookmark<'_>) -> El {
    let id = b.id;
    let open = id.to_owned();
    let beside_rail = !narrow(s);
    let hover = hovering(s, id);
    let mut line = row()
        .key("glance-head")
        .w_full()
        .min_w(0.0)
        .h(if beside_rail { STEP } else { HEAD })
        .center_y()
        // The title keeps 6 of it, so that its focus ring stands clear of the words.
        .pl(if beside_rail { LABEL_PAD } else { PAD } - 6.0)
        .pr(PAD)
        .gap(if narrow(s) { 4.0 } else { 6.0 })
        .child(theme::focus_ring(
            k,
            row()
                .key(format!("glance-open-{id}"))
                .focusable(true)
                .tab_index(tab_stop(s))
                .preserve_focus_on_press(KEEPS_FOCUS)
                .role("button")
                .label(b.name.clone())
                .center_y()
                .gap(6.0)
                .pl(6.0)
                .h(if beside_rail { 28. } else { 36. })
                .grow(1.0)
                .min_w(0.0)
                .hover_group()
                .children((!beside_rail).then(|| bookmark_mark(s, k, b, 16.0)))
                .child(
                    text(b.name.clone())
                        .min_w(0.0)
                        .truncate()
                        .font(if beside_rail {
                            font(k, 12., 500.)
                        } else {
                            font(k, 14., 600.)
                        })
                        .color(k.c.text_base)
                        .group_color(k.c.text_accent),
                )
                .children(
                    b.connector
                        .filter(|_| !beside_rail)
                        .and_then(|kind| connector_widget::team_icon(kind, k)),
                )
                .on_press(move |s: &mut State| expand(s, &open)),
            radius::MD,
        ));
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
    if !hover {
        let action = id.to_owned();
        line = line
            .child(control(
                format!("glance-expand-{id}"),
                tr("展开"),
                &icons::MAXIMIZE2,
                k,
                move |s| expand(s, &action),
            ))
            .child(control(
                format!("glance-close-{id}"),
                tr("关闭"),
                &icons::X,
                k,
                |s| {
                    escape(s);
                },
            ));
    }
    line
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
        .tab_index(tab_stop(s))
        .preserve_focus_on_press(KEEPS_FOCUS)
        .hover_group()
        .hover(theme::hover_fill(k))
        .press(k.c.pressed)
        .min_w(0.0)
        .grow(1.0)
        .center_y()
        .h(LINE - 2.0 * LINE_GAP)
        .px(12.0 - row_inset(s))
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
                .max_w(116.0)
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .max_lines(1)
                .truncate()
        }))
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            if s.chat_view == view && s.backend_session == session {
                label.visit(s, &clicked);
                if label.opens_chat() {
                    crate::view::conversation::type_next(s, tx);
                }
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
        .tab_index(tab_stop(s))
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
                    leave(s, tx);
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

fn empty_body(s: &State, k: &Kit, b: &Bookmark<'_>) -> El {
    let pane = links::target(s, b.id);
    let (reading, failed) = if let Some(kind) = b.connector {
        let paths = connector_widget::paths(s, kind);
        (
            paths
                .iter()
                .any(|path| s.connector_widgets.reading.contains(path)),
            connector_widget::refresh_error(s, kind).is_some()
                || paths.iter().any(|path| {
                    s.panel_cache
                        .get(path)
                        .is_some_and(|v| v["error"].is_string())
                }),
        )
    } else if b.mail {
        (
            s.mail.busy_for(pane),
            s.mail.ui_for(pane).is_some_and(|ui| ui.error.is_some()),
        )
    } else if pane == SPACE {
        let folder = match link(s, b.id).map(|l| &l.target) {
            Some(Destination::Folder { path }) => path.as_str(),
            _ => s.space.folder(),
        };
        space::folder_status(s, folder)
    } else if pane == USAGE {
        let limits = s.panel_cache.get(&s.edge_limits());
        (
            s.ready && limits.is_none(),
            limits.is_some_and(|v| v["error"].is_string()),
        )
    } else {
        widget::preview_status(s, pane)
    };
    let line = row().w_full().h(LINE).center().role("status");
    if reading {
        line.key("glance-loading")
            .label(tr("加载中"))
            .child(crate::view::parts::spinner(k, 16.0))
    } else if failed {
        line.key("glance-failed").child(muted(tr("加载失败"), k))
    } else {
        line.key("glance-empty").child(muted(tr("暂无记录"), k))
    }
}

fn card(
    s: &State,
    k: &Kit,
    b: &Bookmark<'_>,
    above: bool,
    entries: Vec<rows::Row>,
    height: f32,
) -> El {
    let beside_rail = !narrow(s);
    let hover = hovering(s, b.id);
    let inset = row_inset(s);
    let mut body = col()
        .key("glance-rows")
        .px(inset)
        .py(inset - LINE_GAP)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    if entries.is_empty() {
        body = body.child(empty_body(s, k, b));
    }
    for (i, entry) in entries.into_iter().enumerate() {
        if i > 0 {
            body = body.child(theme::hairline(k));
        }
        body = body.child(line(s, k, b.id, i, entry));
    }
    let enter = if s.motion.reduced_motion() || beside_rail {
        Transition::none()
    } else {
        crate::view::motion::page_enter(0.0, 12.0)
    };
    // The keys keep the focus when the preview turns over.
    let list = col()
        .key("glance-list")
        .min_h(0.)
        .grow(1.)
        .children((!above).then(|| theme::hairline(k)))
        .child(body.grow(1.0))
        .children(above.then(|| theme::hairline(k)));
    let list = reveal(s, hover, list);
    let title = header(s, k, b);
    let face = col()
        .key(format!("glance-card-{}", b.id))
        .grow(1.0)
        .min_h(0.0)
        .children(if above { [list, title] } else { [title, list] })
        .transition(enter);
    let content = col()
        .min_h(0.0)
        .grow(1.)
        .clip_rounded(theme::glass_radius(s))
        .child(face);
    let panel = col().grow(1.).min_h(0.).min_w(0.);
    let surface = if beside_rail {
        panel
    } else {
        theme::surface(panel, s, k, 128)
    }
    .transition(Transition::none());
    // A tall draft or keyboard can shrink the sheet below its preferred height.
    // Keep the list's own scroll viewport inside the space the chat gave it.
    let height = if narrow(s) && s.selected.is_some() {
        rune::memo::layout_size("glance-surface").map_or(height, |size| height.min(size[1]))
    } else {
        height
    };
    let card = flight(s, b.id, surface, content, height, true);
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

fn stack(s: &State, k: &Kit, kind: &str, max: f32, above: bool) -> Option<(El, f32)> {
    let inset = row_inset(s);
    let members = links::members(s, kind);
    let first = members.first()?.id.to_owned();
    let mut list = col()
        .min_h(0.0)
        .shrink()
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_margin(theme::RING);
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
                .tab_index(tab_stop(s))
                .preserve_focus_on_press(KEEPS_FOCUS)
                .h(44.0)
                .gap(PAD)
                .center_y()
                .min_w(0.0)
                .grow(1.0)
                .hover_group()
                .hover(theme::hover_fill(k))
                .px(14.0 - inset)
                .child(bookmark_mark(s, k, b, 16.0))
                .child(
                    text(b.name.clone())
                        .min_w(0.0)
                        .truncate()
                        .help_when_truncated(b.name.clone())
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
                &icons::TRASH_2,
                k,
                move |s| links::ask_remove(s, &id),
            )
            .tab_index(tab_stop(s))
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
    .tab_index(tab_stop(s))
    .preserve_focus_on_press(KEEPS_FOCUS)
    .min_w(0.)
    .shrink();
    let height = members.len() as f32 * 45.0 + 40.0 + 2.0 * inset;
    let dismiss = || {
        control(
            "glance-dismiss-stack".into(),
            tr("关闭"),
            &icons::X,
            k,
            |s| s.island_dock.glance.dismiss(),
        )
        .tab_index(tab_stop(s))
    };
    let body = col()
        .key("glance-rows")
        .w_full()
        .min_h(0.)
        .shrink()
        .padding(inset)
        .gap(theme::RING)
        .child(theme::ring_room(list))
        .child(
            row()
                .center_y()
                .gap(PAD)
                .child(split)
                .child(el().grow(1.0))
                .children(narrow(s).then(dismiss)),
        );
    let chooser = col()
        .key("glance-chooser")
        .clip_rounded(theme::glass_radius(s))
        .w_full()
        .min_h(0.)
        .transition(Transition::none());
    if narrow(s) {
        return Some((
            theme::surface(chooser.max_h(max).child(body), s, k, 132),
            height.min(max),
        ));
    }
    // Keep the original caption under the pointer, including on an upward reveal.
    let hover = !s.island_dock.glance.held;
    let caption = row()
        .key("glance-stack-caption")
        .h(STEP)
        .center_y()
        .pl(LABEL_PAD)
        .pr(PAD)
        .gap(PAD)
        .child(
            text(members[0].name.clone())
                .min_w(0.)
                .grow(1.)
                .truncate()
                .color(k.c.text_base)
                .font(font(k, 12., 500.)),
        )
        .child(reveal(s, hover, dismiss()));
    let list = col()
        .key("glance-list")
        .grow(1.)
        .min_h(0.)
        .children((!above).then(|| theme::hairline(k)))
        .child(body.grow(1.))
        .children(above.then(|| theme::hairline(k)));
    let list = reveal(s, hover, list);
    let pane = chooser.grow(1.).children(if above {
        [list, caption]
    } else {
        [caption, list]
    });
    Some((pane, (height + STEP).min(max)))
}

fn visible(s: &State) -> bool {
    s.ready
        && !crate::view::popout::covers_main(s)
        && !popup_open(s)
        && (!s.island_dock.collapsed
            || narrow(s)
            || current(s).is_some_and(|id| pinned_space(s, id) || pinned_usage(s, id)))
}

/// What closes with the focus inside gives it to the key that leads to the bookmarks. After the
/// mouse nobody sees it there, and the next space would press that key.
fn drop_unseen(s: &mut State, inside: bool, tx: &mut rune::Tx) {
    if !inside && !tx.focus_visible() && tx.focus_within(way_in(s)) {
        tx.blur();
    }
}

fn content(s: &State, k: &Kit, max: f32, above: bool) -> Option<(El, f32)> {
    let head = if !narrow(s) { STEP } else { HEAD };
    if max <= head {
        return None;
    }
    let g = &s.island_dock.glance;
    let bookmark = anchor_key(s)?;
    let mut pane = col()
        .key("widget-glance")
        .role("dialog")
        .label(links::entry(s, first_id(s)?)?.name)
        // The list or card inside names its bookmark first. That one can go with the preview.
        .focus_return(way_in(s))
        .on_focus_within_change(drop_unseen)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .hover_delays(Duration::ZERO, TAB_DWELL)
        .on_hover_change(|s: &mut State, inside, tx| {
            if !inside {
                leave(s, tx);
            }
        });
    let h = if let Some(kind) = &g.stack {
        let (chooser, height) = stack(s, k, kind, max, above)?;
        pane = pane.child(chooser.focus_return(bookmark));
        height
    } else {
        let front = current(s)?;
        let b = links::entry(s, front)?;
        let entries = rows::list(s, front, 3);
        let padding = 2.0 * (row_inset(s) - LINE_GAP);
        let height = (head + (LINE + 1.0) * entries.len().max(1) as f32 + padding).min(max);
        let card = card(s, k, &b, above, entries, height);
        pane = pane.child(card.focus_return(bookmark));
        height
    };
    Some((pane.h(h).transition(Transition::none()), h))
}

/// In the conversation both controls participate in layout. A change to the
/// keyboard, the message header or the draft never leaves a stale sheet offset.
pub(in crate::view) fn in_chat(s: &State, k: &Kit, height: f32) -> (Option<El>, Option<El>) {
    if !narrow(s) || !visible(s) || !shown(s) {
        return (None, None);
    }
    let inset = theme::corner(s, 131) - radius::MD;
    let strip = super::super::shelf(s, k, true, STEP + 2.0 * inset).px(inset);
    let strip = theme::surface(strip, s, k, 131)
        .mb(PAD)
        .focus_return(way_in(s))
        .on_focus_within_change(drop_unseen);
    let sheet =
        content(s, k, (height * 0.44).min((height - 176.0).max(0.0)), false).map(|(pane, _)| {
            pane.shrink()
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .mb(PAD)
        });
    (Some(strip), sheet)
}

pub(in crate::view) fn drag_chip(s: &State, k: &Kit) -> Option<El> {
    let drag = s.island_dock.glance.dragging.as_ref()?;
    let [x, y] = drag.point;
    let ink = if drag.workbench.is_some_and(|at| links::over_rail(s, at)) {
        k.c.text_accent
    } else {
        k.c.text_muted
    };
    Some(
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
    )
}

pub(in crate::view) fn overlay(s: &State, k: &Kit) -> Vec<El> {
    let dock = &s.island_dock;
    let space = dock.space.get();
    let mobile = space.narrow;
    let mut layers = Vec::new();
    if s.carry_window.as_deref().unwrap_or("main") == "main"
        && let Some(chip) = drag_chip(s, k)
    {
        layers.push(chip);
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
    if !mobile {
        let Some(anchor) = anchor_key(s) else {
            return layers;
        };
        let [x, y] = rune::memo::window_layout(&anchor)
            .map(|[x, y, _, _]| [x, y])
            .unwrap_or_else(|| {
                let rail_x = if lanes.is_empty() {
                    PANEL_GAP
                } else {
                    box_.left + width(s)
                };
                let rail_y = anchor
                    .strip_prefix("island-bookmark-")
                    .and_then(|id| dock.drag_rects.get(id))
                    .map_or(top + 12.0, |r| r[1] / theme::zoom(s));
                [rail_x, rail_y]
            });
        let left = if dock.collapsed { x } else { x + space.rail };
        let bottom = if dock.collapsed {
            (space.height - super::super::OWNER_HEIGHT - 14.).max(top)
        } else {
            bottom
        };
        let w = (MAX_LABEL + LABEL_PAD * 2.).min(space.width - left - PAD);
        // Never move a row under the pointer when the final bookmark opens.
        let y = y.clamp(top, (bottom - STEP).max(top));
        let above = bottom - y < STEP + LINE + PAD && y - top > bottom - y - STEP;
        let room = if above { y + STEP - top } else { bottom - y };
        if w > 0.
            && let Some((pane, height)) = content(s, k, room, above)
        {
            let origin = if above { y + STEP - height } else { y };
            // Continue the tab's lens behind the list. It stays outside the rail's
            // scroll clip so the last visible bookmark can open a full preview.
            let overlap = if theme::uses_glass(s) {
                TAB_OVERLAP
            } else {
                0.
            };
            // Keep the closing lens separate from its rows. Another tab
            // can take over the lens without leaving text over the chat.
            let exit = if s.motion.reduced_motion() {
                Transition::none()
            } else if overlap > 0. {
                let anchor = rune::Vec2::new(0., if above { 1. } else { 0. });
                Transition::scale_anchor(0.5, anchor)
                    .allow_small_scale()
                    .combined(Transition::offset(-0.5 * w * theme::zoom(s), 0.))
            } else {
                Transition::opacity()
            };
            let glass = theme::tab_sheet(el().key("glance-extension"), s, k)
                .absolute(left - overlap, origin)
                .size(w + overlap, height)
                .radius(theme::glass_radius(s))
                .matched("island-shelf-tab")
                .matched_in_place()
                .matched_motion(FLOW)
                .transition(Transition::asymmetric(Transition::none(), exit))
                .transition_motion(
                    rune::Anim::INSTANT,
                    rune::Curve::tween(0.18, rune::Easing::EASE_OUT),
                )
                .inert();
            layers.push(glass);
            layers.push(pane.absolute(left, origin).w(w).instant_entrances());
        }
        return layers;
    }
    // Outside a conversation the phone widget occupies the full window width.
    let w = space.width;
    if let Some((pane, h)) = content(s, k, bottom - top, false) {
        layers.push(pane.absolute(0.0, bottom - h).w(w));
    }
    layers
}
