use super::*;
use crate::theme::{self, radius};
use std::sync::Arc;

const HEAD: f32 = 44.0;
const LINE: f32 = 40.0;
const LINE_GAP: f32 = 2.0;
const PAD: f32 = 8.0;
const KEEPS_FOCUS: bool = !crate::view::quota::PHONE;
const REVEAL: &[rune::Beat] = &[
    rune::Beat::new(0.).opacity(0.).translate(0., -4.),
    rune::Beat::new(0.15).opacity(0.).translate(0., -4.),
    rune::Beat::new(0.34).easing(rune::Easing::EASE_OUT),
];

fn control(
    key: String,
    label: String,
    icon: &'static rune::Icon,
    k: &Kit,
    act: impl Fn(&mut State) + 'static,
) -> El {
    icon_button(key, label.clone(), icon, 28.0, k, act).help(label)
}

fn divided(k: &Kit, mut parent: El, items: impl IntoIterator<Item = El>) -> El {
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            parent = parent.child(theme::hairline(k));
        }
        parent = parent.child(item);
    }
    parent
}

pub(in crate::view::island_dock) fn preview_row(
    k: &Kit,
    key: String,
    entry: &rows::Row,
    (stacked, pad, end_max): (bool, f32, f32),
    on_press: impl Fn(&mut State, &mut rune::Tx) + 'static,
    augment: impl FnOnce(El) -> El,
) -> El {
    let label = [entry.title.as_str(), &entry.detail, &entry.end]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let title = clipped(entry.title.clone(), font(k, 13.0, 600.0), k.c.text_base)
        .help_when_truncated(&entry.title);
    let title = if entry.is_file() {
        title.truncate_middle()
    } else {
        title.max_lines(1)
    };
    let main = if stacked {
        col()
            .min_w(0.)
            .grow(1.)
            .child(title)
            .children((!entry.detail.is_empty()).then(|| {
                clipped(entry.detail.clone(), font(k, 12.0, 400.0), k.c.text_muted).max_lines(1)
            }))
    } else {
        let title = title.group_color(k.c.text_accent);
        if entry.detail.is_empty() {
            title.grow(1.0)
        } else {
            crate::view::titled(k, title, &entry.detail, k.c.text_muted)
        }
    };
    let body = flex_row(key, 6.0)
        .role("button")
        .label(label)
        .focusable(true)
        .hover(theme::hover_fill(k))
        .press(k.c.pressed)
        .grow(1.0)
        .px(pad)
        .child(main)
        .children((!entry.end.is_empty()).then(|| {
            clipped(entry.end.clone(), font(k, 12.0, 400.0), k.c.text_muted)
                .max_w(end_max)
                .max_lines(1)
        }))
        .on_press(on_press);
    theme::focus_ring(k, augment(body), radius::MD)
}

fn header(s: &State, k: &Kit, b: &Bookmark<'_>) -> El {
    let (id, open, beside, tab) = (
        b.id,
        b.id.to_owned(),
        !narrow(s),
        if passing(s) { -1 } else { 0 },
    );
    let open_btn = flex_row(format!("glance-open-{id}"), 6.0)
        .focusable(true)
        .tab_index(tab)
        .preserve_focus_on_press(KEEPS_FOCUS)
        .role("button")
        .label(b.name.clone())
        .pl(6.0)
        .h(if beside { 28. } else { 36. })
        .grow(1.0)
        .hover_group()
        .children((!beside).then(|| bookmark_mark(s, k, b, 16.0)))
        .child(
            clipped(
                b.name.clone(),
                if beside {
                    font(k, 12., 500.)
                } else {
                    font(k, 14., 600.)
                },
                k.c.text_base,
            )
            .group_color(k.c.text_accent),
        )
        .children(
            b.connector
                .filter(|_| !beside)
                .and_then(|kind| connector_widget::team_icon(kind, k)),
        )
        .on_press(move |s: &mut State| expand(s, &open));
    let inset = row_inset(s);
    let mut line = flex_row("glance-head", if beside { 6.0 } else { 4.0 })
        .h(if beside { STEP } else { HEAD })
        .pl(if beside { LABEL_PAD - 6.0 } else { inset })
        .pr(inset)
        .child(theme::focus_ring(k, open_btn, radius::MD));
    if !beside && (id != SPACE || has_folders(s)) {
        let entry = id.to_owned();
        line = line.child(control(
            format!("glance-actions-{id}"),
            tr("更多操作"),
            &icons::DOTS,
            k,
            move |s| open_menu(s, &entry, None),
        ));
    }
    if !hovering(s, id) {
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

fn line(s: &State, k: &Kit, id: &str, index: usize, entry: &rows::Row) -> El {
    let (session, view, tab, row_id) = (
        s.backend_session,
        s.chat_view,
        if passing(s) { -1 } else { 0 },
        format!("{id}-{index}"),
    );
    let (clicked, from, label) = (id.to_owned(), id.to_owned(), Arc::new(entry.clone()));
    let drag_item = (!narrow(s) && s.selected.is_some())
        .then(|| entry.item.clone())
        .flatten();
    let ready = |s: &State, item: &rows::RowQuote| {
        let card = !matches!(
            item,
            rows::RowQuote::Direct(chat_drop::Item::Letter(..) | chat_drop::Item::File { .. })
        );
        s.ready && s.selected.is_some() && item.available(s) && (card || s.attachments_ready())
    };
    let body = preview_row(
        k,
        format!("glance-row-{row_id}"),
        entry,
        (false, 12.0 - row_inset(s), 116.0),
        move |s: &mut State, tx: &mut rune::Tx| {
            if s.chat_view == view && s.backend_session == session {
                label.visit(s, &clicked);
                if label.opens_chat() {
                    crate::view::conversation::type_next(s, tx);
                }
            }
        },
        move |mut body| {
            body = body
                .tab_index(tab)
                .preserve_focus_on_press(KEEPS_FOCUS)
                .hover_group()
                .h(LINE - 2.0 * LINE_GAP);
            if let Some(item) = drag_item {
                body = body.on_drag(move |s: &mut State, d, tx| {
                    let (at, valid) = (
                        chat_drop::pointer(s, d),
                        view == s.chat_view && session == s.backend_session && allowed(s, &from),
                    );
                    match d.phase {
                        Phase::Move if valid && d.dx.hypot(d.dy) >= 6.0 => {
                            chat_drop::track(s, at, d, tx, |_| item.resolve());
                            tx.instant();
                        }
                        Phase::Up => {
                            chat_drop::finish(s, Some(at), d, !valid, tx);
                            leave(s, tx);
                        }
                        _ => (),
                    }
                });
            }
            body
        },
    );
    let plus = entry
        .item
        .as_ref()
        .filter(|_| s.selected.is_some())
        .map(|item| {
            let (included, key, quote) = (item.included(s), id.to_owned(), item.clone());
            let help = tr(if included {
                "已引用"
            } else {
                "引用到对话"
            });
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
                included || !ready(s, item),
                move |s| {
                    if session == s.backend_session
                        && view == s.chat_view
                        && allowed(s, &key)
                        && ready(s, &quote)
                    {
                        quote.clone().add(s);
                    }
                },
            )
            .help(help)
            .tab_index(tab)
        });
    row()
        .h(LINE)
        .w_full()
        .min_w(0.0)
        .center_y()
        .gap(PAD)
        .child(body)
        .children(plus)
}

pub(in crate::view::island_dock) fn empty_body(s: &State, k: &Kit, b: &Bookmark<'_>) -> El {
    let pane = links::target(s, b.id);
    let (reading, failed) = if let Some(kind) = b.connector {
        let paths = connector_widget::paths(s, kind);
        (
            paths
                .iter()
                .any(|p| s.connector_widgets.reading.contains(p)),
            connector_widget::refresh_error(s, kind).is_some()
                || paths
                    .iter()
                    .any(|p| s.panel_cache.get(p).is_some_and(|v| v["error"].is_string())),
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
        let lim = s.panel_cache.get(&s.edge_limits());
        (
            s.ready && lim.is_none(),
            lim.is_some_and(|v| v["error"].is_string()),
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

fn pane_shell(s: &State, k: &Kit, head: El, body: El, above: bool, hover: bool) -> [El; 2] {
    let list = reveal_seq(
        s,
        hover,
        col()
            .key("glance-list")
            .min_h(0.)
            .grow(1.)
            .children((!above).then(|| theme::hairline(k)))
            .child(body.grow(1.0))
            .children(above.then(|| theme::hairline(k))),
        REVEAL,
    );
    if above { [list, head] } else { [head, list] }
}

fn card(
    s: &State,
    k: &Kit,
    b: &Bookmark<'_>,
    above: bool,
    entries: &[rows::Row],
    height: f32,
) -> El {
    let (beside, inset) = (!narrow(s), row_inset(s));
    let body = vflex()
        .key("glance-rows")
        .px(inset)
        .py(inset - LINE_GAP)
        .scroll(TOP_SCROLL);
    let body = if entries.is_empty() {
        body.child(empty_body(s, k, b))
    } else {
        divided(
            k,
            body,
            entries
                .iter()
                .enumerate()
                .map(|(i, e)| line(s, k, b.id, i, e)),
        )
    };
    let enter = if s.motion.reduced_motion() || beside {
        Transition::none()
    } else {
        crate::view::motion::page_enter(0.0, 12.0)
    };
    let face = col()
        .key(format!("glance-card-{}", b.id))
        .grow(1.0)
        .min_h(0.0)
        .children(pane_shell(
            s,
            k,
            header(s, k, b),
            body,
            above,
            hovering(s, b.id),
        ))
        .transition(enter);
    let content = col()
        .min_h(0.0)
        .grow(1.)
        .clip_rounded(theme::glass_radius(s))
        .child(face);
    let base = col().grow(1.).min_h(0.).min_w(0.);
    let surface = if beside {
        base
    } else {
        theme::surface(base, s, k, 128)
    }
    .transition(Transition::none());
    let height = if !beside && s.selected.is_some() {
        rune::memo::layout_size("glance-surface").map_or(height, |sz| height.min(sz[1]))
    } else {
        height
    };
    vflex()
        .key("glance-surface")
        .grow(1.)
        .transition(Transition::none())
        .child(flight(s, b.id, surface, content, height, true))
        .children(return_origin(s, b.id, true, None))
}

fn stack(s: &State, k: &Kit, kind: &str, max: f32, above: bool) -> Option<(El, f32)> {
    let (inset, members, tab) = (
        row_inset(s),
        links::members(s, kind),
        if passing(s) { -1 } else { 0 },
    );
    let first = members.first()?.id.to_owned();
    let list = divided(
        k,
        col()
            .min_h(0.0)
            .shrink()
            .scroll(TOP_SCROLL)
            .scroll_margin(theme::RING),
        members.iter().map(|b| {
            let (id, show) = (b.id.to_owned(), b.id.to_owned());
            let member = flex_row(format!("glance-member-{id}"), PAD)
                .role("button")
                .label(b.name.clone())
                .focusable(true)
                .tab_index(tab)
                .preserve_focus_on_press(KEEPS_FOCUS)
                .h(44.0 - 2.0 * LINE_GAP)
                .grow(1.0)
                .hover_group()
                .hover(theme::hover_fill(k))
                .px(14.0 - inset)
                .child(bookmark_mark(s, k, b, 16.0))
                .child(
                    clipped(b.name.clone(), font(k, 13.0, 500.0), k.c.text_base)
                        .help_when_truncated(b.name.clone()),
                )
                .children(
                    b.connector
                        .and_then(|knd| connector_widget::team_icon(knd, k)),
                )
                .children(
                    b.mail
                        .then(|| {
                            mail_badge(k, &format!("member-{id}"), false, mail_unread_count(s, &id))
                        })
                        .flatten(),
                )
                .on_press(move |s: &mut State| expand(s, &show));
            let open = theme::focus_ring(k, member, radius::MD);
            let open = preview_gestures(open, &id, |s, id| enter(s, id, true));
            let remove = link(s, &id).is_some().then(|| {
                control(
                    format!("glance-unlink-{id}"),
                    tr("从边栏移除"),
                    &icons::TRASH_2,
                    k,
                    move |s| links::ask_remove(s, &id),
                )
                .tab_index(tab)
            });
            row()
                .h(44.0)
                .center_y()
                .w_full()
                .gap(PAD)
                .child(open)
                .children(remove)
        }),
    );
    let split = compact_off("glance-unstack", tr("分开显示"), k, false, move |s| {
        toggle_stack(s, &first)
    })
    .tab_index(tab)
    .preserve_focus_on_press(KEEPS_FOCUS)
    .min_w(0.)
    .shrink();
    let phone = narrow(s);
    // The foot: its gap and the split key, plus on a phone the top caption row with its close key.
    let foot = if phone { 72.0 } else { 32.0 };
    let height = members.len() as f32 * 45.0 + foot + 2.0 * inset;
    let dismiss = || {
        control(
            "glance-dismiss-stack".into(),
            tr("关闭"),
            &icons::X,
            k,
            |s| s.island_dock.glance.dismiss(),
        )
        .tab_index(tab)
    };
    let mut body = col()
        .key("glance-rows")
        .w_full()
        .min_h(0.)
        .shrink()
        .padding(inset)
        .gap(theme::RING);
    if phone {
        body = body.child(
            row()
                .w_full()
                .center_y()
                .gap(PAD)
                .child(grow_text(
                    members[0].name.clone(),
                    font(k, 12., 500.),
                    k.c.text_base,
                ))
                .child(dismiss()),
        );
    }
    let body = body
        .child(theme::ring_room(list))
        .child(row().center_y().gap(PAD).child(split).child(el().grow(1.0)));
    let chooser = col()
        .key("glance-chooser")
        .clip_rounded(theme::glass_radius(s))
        .w_full()
        .min_h(0.)
        .transition(Transition::none());
    if phone {
        return Some((
            theme::surface(chooser.max_h(max).child(body), s, k, 132),
            height.min(max),
        ));
    }
    let hover = !s.island_dock.glance.held;
    let caption = flex_row("glance-stack-caption", PAD)
        .h(STEP)
        .pl(LABEL_PAD)
        .pr(inset)
        .child(grow_text(
            members[0].name.clone(),
            font(k, 12., 500.),
            k.c.text_base,
        ))
        .child(reveal_seq(s, hover, dismiss(), REVEAL));
    Some((
        chooser
            .grow(1.)
            .children(pane_shell(s, k, caption, body, above, hover)),
        (height + STEP).min(max),
    ))
}

fn visible(s: &State) -> bool {
    s.ready
        && !popout::covers_main(s)
        && !popup_open(s)
        && (!s.island_dock.collapsed
            || narrow(s)
            || current(s).is_some_and(|id| pinned_space(s, id) || pinned_usage(s, id)))
}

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
    let bookmark = anchor_key(s)?;
    let (inner, h) = if let Some(kind) = &s.island_dock.glance.stack {
        stack(s, k, kind, max, above)?
    } else {
        let front = current(s)?;
        let (b, entries) = (links::entry(s, front)?, rows::cached(s, front, 3));
        let h =
            (head + (LINE + 1.0) * entries.len().max(1) as f32 + 2.0 * (row_inset(s) - LINE_GAP))
                .min(max);
        (card(s, k, &b, above, &entries, h), h)
    };
    let pane = vflex()
        .key("widget-glance")
        .role("dialog")
        .label(links::entry(s, first_id(s)?)?.name)
        .focus_return(way_in(s))
        .on_focus_within_change(drop_unseen)
        .hover_delays(Duration::ZERO, TAB_DWELL)
        .on_hover_change(|s: &mut State, inside, tx| {
            if !inside {
                leave(s, tx);
            }
        })
        .child(inner.focus_return(bookmark));
    Some((pane.h(h).transition(Transition::none()), h))
}

pub(in crate::view) fn in_chat(s: &State, k: &Kit, height: f32) -> (Option<El>, Option<El>) {
    if !narrow(s) || !visible(s) || !shown(s) {
        return (None, None);
    }
    let inset = theme::corner(s, 131) - radius::MD;
    let strip = theme::surface(
        super::super::shelf(s, k, true, STEP + 2.0 * inset).px(inset),
        s,
        k,
        131,
    )
    .mb(PAD)
    .focus_return(way_in(s))
    .on_focus_within_change(drop_unseen);
    let sheet = content(s, k, (height * 0.44).min((height - 176.0).max(0.0)), false)
        .map(|(p, _)| p.shrink().scroll(TOP_SCROLL).mb(PAD));
    (Some(strip), sheet)
}

pub(in crate::view) fn drag_chip(s: &State, k: &Kit) -> Option<El> {
    let drag = s.island_dock.glance.dragging.as_ref()?;
    let ink = if drag.workbench.is_some_and(|at| links::over_rail(s, at)) {
        k.c.text_accent
    } else {
        k.c.icon_base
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
        .absolute(drag.point[0] - 16.0, drag.point[1] - 16.0)
        .inert(),
    )
}

pub(in crate::view) fn overlay(s: &State, k: &Kit, canvas: [f32; 2]) -> Vec<El> {
    let (dock, space) = (&s.island_dock, s.island_dock.space.get());
    let mobile = space.narrow;
    let mut layers = Vec::new();
    if s.carry_window.as_deref().unwrap_or("main") == "main"
        && let Some(chip) = drag_chip(s, k)
    {
        layers.push(chip);
    }
    if !visible(s) || !shown(s) || (mobile && s.selected.is_some()) {
        return layers;
    }
    let lanes = columns(s);
    let box_ = geometry_for(space, &lanes);
    let (top, bottom) = if mobile {
        (box_.top + 44.0, space.height - TAB_FLOOR)
    } else {
        (box_.top, space.height - box_.bottom)
    };
    if mobile {
        if let Some((pane, h)) = content(s, k, bottom - top, false) {
            layers.push(pane.absolute(0.0, bottom - h).w(space.width));
        }
        return layers;
    }
    let Some(anchor) = anchor_key(s) else {
        return layers;
    };
    let [x, y] = rune::memo::window_layout(&anchor)
        .map(|[x, y, _, _]| [x - canvas[0], y - canvas[1]])
        .unwrap_or_else(|| {
            let rx = if lanes.is_empty() {
                PANEL_GAP
            } else {
                box_.left + width_for(space, &lanes)
            };
            let ry = anchor
                .strip_prefix("island-bookmark-")
                .and_then(|id| dock.drag_rects.get(id))
                .map_or(top + 12.0, |r| (r[1] - canvas[1]) / theme::zoom(s));
            [rx, ry]
        });
    let left = if dock.collapsed { x } else { x + space.rail };
    let bottom = if dock.collapsed {
        (space.height - super::super::OWNER_HEIGHT - 14.).max(top)
    } else {
        bottom
    };
    let w = (MAX_LABEL + LABEL_PAD * 2.).min(space.width - left - PAD);
    let y = y.clamp(top, (bottom - STEP).max(top));
    let above = bottom - y < STEP + LINE + PAD && y - top > bottom - y - STEP;
    let room = if above { y + STEP - top } else { bottom - y };
    if w > 0.
        && let Some((pane, height)) = content(s, k, room, above)
    {
        let (origin, overlap) = (
            if above { y + STEP - height } else { y },
            if theme::uses_glass(s) {
                TAB_OVERLAP
            } else {
                0.
            },
        );
        let exit = if s.motion.reduced_motion() {
            Transition::none()
        } else if overlap > 0. {
            Transition::scale_anchor(0.5, rune::Vec2::new(0., if above { 1. } else { 0. }))
                .allow_small_scale()
                .combined(Transition::offset(-0.5 * w * theme::zoom(s), 0.))
        } else {
            Transition::opacity()
        };
        let glass = theme::tab_sheet(
            abs_el(
                "glance-extension",
                [left - overlap, origin, w + overlap, height],
            ),
            s,
            k,
        )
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
    layers
}
