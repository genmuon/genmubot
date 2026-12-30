//! A peek borrows the space in front of the dock without editing the full-size layout.
use super::*;
use crate::view::{chat_drop, connector_widget, mail, sidebar, source_card, space, widget};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

mod links;
mod panel;
mod rows;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use links::bookmarks;
pub(in crate::view) use links::{
    Destination, drop_folder, drop_repository, folder_menu, pin_button,
};
pub(super) use links::{
    all, family, group, link, over_rail, remove, saved_name, sort_groups, toggle_stack,
};
pub(in crate::view) use panel::{drag_chip, in_chat, overlay};
pub(super) use panel::{empty_body, preview_row};
pub(super) use rows::{RowCache, cached as cached_rows, warm};

pub(super) const FLOW: rune::Curve =
    rune::Curve::tween(0.34, rune::Easing::cubic(0.22, 0.74, 0.24, 1.0));
pub(super) fn row_inset(s: &State) -> f32 {
    theme::glass_radius(s) - radius::MD
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Saved {
    links: Vec<links::Link>,
    pub(super) stacks: BTreeSet<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) front: Option<String>,
}

#[derive(Default)]
pub(crate) struct Glance {
    pub(crate) saved: Saved,
    peek: Option<String>,
    held: bool,
    expanded: Option<Expanded>,
    stack: Option<String>,
    pub(in crate::view) dragging: Option<links::DragLink>,
    pub(super) pressed: Option<([f32; 2], f64)>,
    double: Option<([f32; 2], f64)>,
}

struct Expanded {
    source: String,
    held: bool,
    phone_bot: Option<String>,
}

impl Glance {
    pub(crate) fn restore(&mut self, value: &Value) {
        let mut saved: Saved = serde_json::from_value(value.clone()).unwrap_or_default();
        let mut seen = BTreeSet::new();
        saved
            .links
            .retain(|v| v.valid() && seen.insert(v.id.clone()));
        saved.links.truncate(64);
        saved.stacks.retain(|n| n.len() < 64);
        saved.front = saved.front.filter(|id| !id.is_empty() && id.len() <= 256);
        *self = Self {
            saved,
            ..Default::default()
        };
    }

    pub(crate) fn change_view(&mut self) {
        self.dismiss();
        (self.expanded, self.dragging) = (None, None);
    }

    fn dismiss(&mut self) {
        (self.peek, self.stack, self.held) = (None, None, false);
    }
}

pub(crate) fn mail_changed(s: &mut State) {
    if !s.ready || s.snapshot_preview || !crate::desktop::shown() || s.mail.actions.len() >= 8 {
        return;
    }
    if let Some(id) = current(s)
        && let Some(Destination::Mail { pane, .. }) = links::destination(s, id)
        && s.mail
            .boxes
            .get(&pane)
            .is_some_and(|b| !b.needs_refresh && !b.relogin && !b.behind && b.page().is_some())
        && s.mail
            .ui_for(&pane)
            .is_none_or(|ui| ui.error.is_none() && !ui.settings_page)
    {
        let id = id.to_owned();
        warm(s, &id);
    }
}

pub(super) fn mail_panes(s: &State) -> Vec<String> {
    current(s)
        .into_iter()
        .map(|id| links::target(s, id))
        .filter(|id| island(s, id).is_some_and(|i| i["kind"] == "mail"))
        .map(str::to_owned)
        .collect()
}

fn allowed(s: &State, id: &str) -> bool {
    id != BOT && (visible_pane(s, id) || link(s, id).is_some_and(|l| l.target.available(s)))
}

pub(super) fn dismiss_for(s: &mut State, pane: &str) {
    if current(s).is_some_and(|id| links::target(s, id) == pane) {
        escape(s);
    }
}

pub(in crate::view) fn escape(s: &mut State) -> bool {
    if !shown(s) {
        return false;
    }
    s.island_dock.glance.dismiss();
    s.island_dock.flyout = None;
    true
}

pub(in crate::view) fn let_go(s: &mut State) -> bool {
    s.island_dock.glance.held && escape(s)
}

fn current(s: &State) -> Option<&str> {
    s.island_dock
        .glance
        .peek
        .as_deref()
        .filter(|id| allowed(s, id))
}

pub(in crate::view) fn shown(s: &State) -> bool {
    s.island_dock
        .glance
        .stack
        .as_deref()
        .is_some_and(|k| !links::members(s, k).is_empty())
        || current(s).is_some()
}

pub(super) fn passing(s: &State) -> bool {
    !s.island_dock.glance.held && (s.island_dock.glance.stack.is_some() || current(s).is_some())
}

pub(in crate::view) fn kinds(s: &State) -> Vec<&'static str> {
    let mut out: Vec<_> = current(s)
        .into_iter()
        .filter_map(|id| island(s, links::target(s, id)).and_then(connector_widget::kind))
        .collect();
    for l in &s.island_dock.glance.saved.links {
        if let Destination::Repository { pane, .. } = &l.target
            && visible_pane(s, pane)
            && let Some(k) = island(s, pane).and_then(connector_widget::kind)
            && !out.contains(&k)
        {
            out.push(k);
        }
    }
    out
}

#[cfg(test)]
pub(super) fn group_ids(s: &State, kind: &str) -> Vec<String> {
    links::members(s, kind)
        .into_iter()
        .map(|b| b.id.to_owned())
        .collect()
}
pub(super) fn fixed(s: &State, id: &str) -> bool {
    s.island_dock.glance.held && active(s, id)
}
pub(super) fn active(s: &State, id: &str) -> bool {
    s.island_dock.glance.peek.as_deref() == Some(id)
}
pub(super) fn hovering(s: &State, id: &str) -> bool {
    !s.island_dock.glance.held && active(s, id)
}
pub(super) fn expanding(s: &State, id: &str) -> bool {
    s.island_dock
        .glance
        .expanded
        .as_ref()
        .is_some_and(|v| links::target(s, &v.source) == id)
}

pub(super) fn return_origin_visible_in(
    s: &State,
    id: &str,
    preview: bool,
    snap: Option<&RailSnapshot<'_>>,
) -> bool {
    if preview && !fixed(s, id) {
        return false;
    }
    let Some(kind) = snap.map_or_else(|| group(s, id), |sn| sn.group(id)) else {
        return !preview
            || !snap.map_or_else(
                || columns(s).iter().any(|c| c.contains(&id)),
                |sn| sn.is_open(id),
            );
    };
    let owned;
    let cols = match snap {
        Some(sn) => &sn.columns[..],
        None => {
            owned = columns(s);
            &owned[..]
        }
    };
    cols.iter()
        .flatten()
        .copied()
        .find(|&p| {
            snap.map_or_else(
                || links::entry(s, p).is_some_and(|e| links::family(s, &e) == Some(kind)),
                |sn| sn.group(p) == Some(kind),
            )
        })
        .map_or(preview, |first| !preview && first == id)
}

#[cfg(test)]
pub(super) fn return_origin_visible(s: &State, id: &str, preview: bool) -> bool {
    return_origin_visible_in(s, id, preview, None)
}

pub(super) fn linked(s: &State) -> Option<&str> {
    let g = &s.island_dock.glance;
    if g.stack.is_some() || shown(s) {
        return None;
    }
    g.expanded
        .as_ref()
        .filter(|v| {
            let p = links::target(s, &v.source);
            allowed(s, &v.source) && is_shown(s, p) && !detached(s, p)
        })
        .map(|v| v.source.as_str())
}

fn rep_key(s: &State, kind: &str) -> Option<String> {
    links::bookmarks(s)
        .into_iter()
        .find(|b| links::family(s, b) == Some(kind))
        .map(|b| format!("island-bookmark-{}", b.id))
}

pub(super) fn anchor_key(s: &State) -> Option<String> {
    s.island_dock.glance.stack.as_deref().map_or_else(
        || current(s).map(|id| bookmark_key(s, id)),
        |k| rep_key(s, k),
    )
}

pub(super) fn bookmark_key(s: &State, id: &str) -> String {
    if id == BOT {
        return "sidebar-restore".into();
    }
    if pinned_usage(s, id) {
        return "usage-entry".into();
    }
    if pinned_space(s, id) {
        return "space-entry".into();
    }
    group(s, id)
        .and_then(|k| rep_key(s, k))
        .unwrap_or_else(|| format!("island-bookmark-{id}"))
}

pub(super) fn way_in(s: &State) -> &'static str {
    if narrow(s) {
        if s.selected.is_some() {
            "composer-plus"
        } else {
            "tab-widgets"
        }
    } else if s.island_dock.collapsed {
        "island-restore-all"
    } else {
        "island-shelf"
    }
}

fn first_id(s: &State) -> Option<&str> {
    match s.island_dock.glance.stack.as_deref() {
        Some(k) => links::members(s, k).first().map(|b| b.id),
        None => current(s),
    }
}

pub(super) fn first_key(s: &State) -> Option<String> {
    first_id(s).map(|id| {
        format!(
            "glance-{}-{id}",
            if s.island_dock.glance.stack.is_some() {
                "member"
            } else {
                "open"
            }
        )
    })
}

pub(in crate::view) fn toolbar(s: &State, id: &str, tools: El) -> El {
    const APPEAR: &[rune::Beat] = &[
        rune::Beat::new(0.).opacity(0.).translate(0., -5.),
        rune::Beat::new(0.10).opacity(0.).translate(0., -5.),
        rune::Beat::new(0.32).easing(rune::Easing::EASE_OUT),
    ];
    reveal_seq(s, expanding(s, id), tools, APPEAR)
}

pub(in crate::view) fn list_arrival(s: &State, id: &str, list: El) -> El {
    const ARRIVE: &[rune::Beat] = &[
        rune::Beat::new(0.).translate(0., -60.),
        rune::Beat::new(0.24).easing(rune::Easing::EASE_OUT),
    ];
    reveal_seq(s, expanding(s, id), list, ARRIVE)
}

pub(super) fn flight(s: &State, id: &str, face: El, content: El, height: f32, preview: bool) -> El {
    let pane = links::target(s, id);
    if s.motion.reduced_motion() || (preview && is_shown(s, pane)) {
        return face.child(content);
    }
    let key = format!("widget-flow-{:?}-{pane}", s.backend_session);
    let mut canvas = col()
        .absolute(0., 0.)
        .w_full()
        .h(s.island_dock.space.get().height)
        .child(col().h(height).w_full().child(content))
        .matched(format!("{key}-content"))
        .matched_crop()
        .matched_motion(FLOW);
    if narrow(s) {
        canvas = canvas.matched_in_place();
    }
    face.child(
        el().w_full()
            .h_full()
            .clip_rounded(theme::glass_radius(s))
            .child(canvas),
    )
    .matched(key)
    .matched_crop()
    .matched_motion(FLOW)
}

pub(super) fn has_folders(s: &State) -> bool {
    s.island_dock
        .glance
        .saved
        .links
        .iter()
        .any(|l| matches!(l.target, Destination::Folder { .. }))
}

#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn fixture(s: &mut State, id: &str, references: bool) {
    s.island_dock.glance.change_view();
    enter(s, id, true);
    if references
        && let Some(item) = rows::list(s, "fixture-github", 1)
            .pop()
            .and_then(|r| r.item)
    {
        item.add(s);
    }
}

pub(super) fn stack_menu(s: &State, id: &str) -> bool {
    s.menu_at.is_some() && menu_widget(s).is_none() && group(s, id).is_some()
}

pub(super) fn menu_reorder(
    s: &State,
    id: &str,
    mut list: crate::view::menu::Menu,
) -> crate::view::menu::Menu {
    for (offset, key, label) in [
        (-1, "island-earlier", "向前移动"),
        (1, "island-later", "向后移动"),
    ] {
        if sort_to(s, id, offset).is_some() {
            let target = id.to_owned();
            list = list.item(
                key,
                tr(label),
                close_and(move |s| move_bookmark(s, &target, offset)),
            );
        }
    }
    list
}

pub(super) fn menu(
    s: &State,
    id: &str,
    mut list: crate::view::menu::Menu,
) -> crate::view::menu::Menu {
    let Some(b) = links::entry(s, id) else {
        return list;
    };
    let (stack, target) = (stack_menu(s, id), id.to_owned());
    if stack || current(s) != Some(id) {
        list = list.item(
            "glance-preview",
            tr("速览"),
            close_and(move |s| {
                if stack {
                    s.island_dock.glance.dismiss();
                    press(s, &target);
                } else {
                    enter(s, &target, true);
                }
            }),
        );
    }
    if let Some(fam) = links::family(s, &b)
        && links::members(s, fam).len() > 1
    {
        let target = id.to_owned();
        list = list.item(
            "glance-stack",
            tr(if group(s, id).is_some() {
                "分开显示"
            } else {
                "合并同类图标"
            }),
            close_and(move |s| toggle_stack(s, &target)),
        );
    }
    if !pinned_space(s, id) && !pinned_usage(s, id) {
        list = menu_reorder(s, id, list);
    }
    if !stack && link(s, id).is_some() {
        let target = id.to_owned();
        list = list.item(
            "glance-remove",
            tr("从边栏移除"),
            close_and(move |s| links::remove(s, &target)),
        );
    }
    list
}

pub(super) fn press(s: &mut State, id: &str) {
    if id == BOT {
        return show(s, id);
    }
    if let Some(kind) = group(s, id) {
        let g = &mut s.island_dock.glance;
        let close = g.stack.as_deref() == Some(kind) && g.held;
        g.dismiss();
        if !close {
            (g.stack, g.held) = (Some(kind.into()), true);
        }
        s.island_dock.flyout = None;
        return;
    }
    if windows::SUPPORTED && !narrow(s) && links::showing(s, id) {
        let pane = links::target(s, id).to_owned();
        return put_away(s, &pane);
    }
    expand(s, id);
}

pub(super) fn repeated(s: &mut State, id: &str, tx: &mut rune::Tx) -> bool {
    let again = second_press(s, tx);
    s.island_dock.glance.pressed = tx
        .press_point()
        .map(|p| ([p.window_x, p.window_y], tx.clock()));
    if let Some((at, now)) = s.island_dock.glance.pressed {
        let until = now + tx.double_click_interval();
        s.island_dock.glance.double = Some((at, until));
        tx.wake_at(until);
    }
    (group(s, id).is_none() || tx.press_clicks() < 2) && again
}

pub(in crate::view) fn double_click(s: &State, origin: [f32; 2], zoom: f32) -> Option<El> {
    let ([x, y], _) = s.island_dock.glance.double?;
    let sz = STEP / zoom;
    Some(
        el().key("double-click")
            .absolute(
                (x - origin[0]) / zoom - sz / 2.,
                (y - origin[1]) / zoom - sz / 2.,
            )
            .size(sz, sz)
            .preserve_focus_on_press(true)
            .a11y_hidden()
            .wheel_passes_below()
            .hover_passes_below()
            .on_press(|_: &mut State| {}),
    )
}

pub(in crate::view) fn poll(s: &mut State, tx: &rune::Tx) -> bool {
    s.island_dock
        .glance
        .double
        .take_if(|(_, until)| *until <= tx.clock())
        .is_some()
}

pub(super) fn second_press(s: &State, tx: &rune::Tx) -> bool {
    tx.press_point()
        .zip(s.island_dock.glance.pressed)
        .is_some_and(|(p, ([x, y], then))| {
            tx.clock() - then <= tx.double_click_interval()
                && (p.window_x - x).hypot(p.window_y - y) < STEP / 2.
        })
}

pub(super) fn put_away(s: &mut State, pane: &str) {
    if !s.mail.busy_for(pane) {
        s.island_dock.glance.change_view();
        minimize(s, pane);
    }
}

pub(super) fn opened_in(s: &State, id: &str, snap: Option<&RailSnapshot<'_>>) -> bool {
    match snap.map_or_else(|| group(s, id), |sn| sn.group(id)) {
        Some(kind) => s.island_dock.glance.stack.as_deref() == Some(kind),
        None => snap.map_or_else(
            || links::showing(s, id),
            |sn| links::showing_in(s, id, &sn.columns),
        ),
    }
}

pub(super) fn hold(s: &mut State, id: &str) {
    if group(s, id).is_some() {
        press(s, id)
    } else {
        enter(s, id, true)
    }
}

pub(super) fn prefetch_connector(s: &mut State, id: &str) {
    if s.ready
        && !s.island_dock.glance.held
        && s.chat_carry.is_none()
        && allowed(s, id)
        && group(s, id).is_none()
        && let Some(kind) = island(s, links::target(s, id)).and_then(connector_widget::kind)
    {
        connector_widget::read_missing(s, connector_widget::paths(s, kind));
    }
}

pub(super) fn enter(s: &mut State, id: &str, held: bool) {
    let blocked_hover = !held
        && ((s.island_dock.glance.held && shown(s))
            || s.island_dock
                .drag_rects
                .get(id)
                .zip(s.island_dock.glance.pressed)
                .is_some_and(|(r, (at, _))| gesture::contains(*r, at)));
    if blocked_hover
        || !s.ready
        || !allowed(s, id)
        || s.island_dock.carry.as_ref().is_some_and(|c| c.moved)
        || s.chat_carry.is_some()
    {
        return;
    }
    if !held && let Some(kind) = group(s, id) {
        let g = &mut s.island_dock.glance;
        (g.peek, g.stack, g.held) = (None, Some(kind.into()), false);
        return;
    }
    if !held && links::showing(s, id) {
        return;
    }
    let g = &mut s.island_dock.glance;
    (g.stack, g.peek, g.held) = (None, Some(id.into()), held);
    if held {
        s.island_dock.flyout = None;
    }
    warm(s, id);
}

pub(super) fn leave(s: &mut State, tx: &rune::Tx) {
    s.island_dock.glance.pressed = None;
    if passing(s)
        && !tx.is_hovered("widget-glance")
        && !tx.is_hovered("island-shelf")
        && s.chat_carry.is_none()
    {
        s.island_dock.glance.dismiss();
    }
}

pub(super) fn rest(s: &mut State, key: &str, tx: &mut rune::Tx) {
    if passing(s) && anchor_key(s).as_deref() != Some(key) {
        s.island_dock.glance.dismiss();
    }
    tx.read_presented(key, |s: &mut State, drawn, _| {
        if let (Some((rect, _)), Some((at, _))) = (drawn, s.island_dock.glance.pressed)
            && !gesture::contains(rect, at)
        {
            s.island_dock.glance.pressed = None;
        }
    });
}

#[cfg(test)]
fn key(id: &str) -> String {
    format!("island-bookmark-{id}")
}

pub(in crate::view) fn phone(s: &mut State) {
    panels::close(s);
    if !shown(s) {
        let id = links::bookmarks(s)
            .into_iter()
            .find(|i| !matches!(i.id, BOT | SPACE | COLLAB))
            .map(|i| i.id)
            .or_else(|| s.bots.iter().any(sidebar::listed_room).then_some(COLLAB))
            .unwrap_or(SPACE)
            .to_owned();
        hold(s, &id);
    }
}

pub(super) fn expand(s: &mut State, id: &str) {
    if !allowed(s, id) {
        return;
    }
    let (target, pane) = (
        link(s, id).map(|v| v.target.clone()),
        links::target(s, id).to_owned(),
    );
    let whole = links::destination(s, id).filter(|_| !s.mail.busy_for(&pane));
    let origin = if is_shown(s, &pane) {
        s.island_dock
            .glance
            .expanded
            .take()
            .filter(|v| v.source == id)
    } else if current(s) == Some(id) {
        Some(Expanded {
            source: id.into(),
            held: s.island_dock.glance.held,
            phone_bot: narrow(s).then(|| s.selected.clone()).flatten(),
        })
    } else {
        None
    };
    s.island_dock.flyout = None;
    s.island_dock.glance.dismiss();
    if let Some(dest) = target {
        dest.open(s);
    } else if id == SPACE {
        super::show_space(s);
    } else {
        super::show(s, id);
        match whole {
            Some(Destination::Mail { folder, filter, .. }) => s.mail.open_filter(folder, filter),
            Some(Destination::Repository { repo, .. }) => {
                connector_widget::focus_project(s, id, repo)
            }
            _ => {}
        }
    }
    s.island_dock.glance.expanded = origin.filter(|_| is_shown(s, &pane));
}

pub(super) fn fold(s: &mut State, pane: &str) {
    if !expanding(s, pane) {
        return;
    }
    let Some(Expanded {
        source: id,
        held: true,
        phone_bot,
    }) = s.island_dock.glance.expanded.take()
    else {
        return;
    };
    if !s.ready || shown(s) || !allowed(s, &id) {
        return;
    }
    if let Some(bot) = phone_bot {
        if s.selected.is_some() || !s.bots.iter().any(|b| b["id"] == bot) {
            return;
        }
        s.select_bot(bot);
    }
    enter(s, &id, true);
}
