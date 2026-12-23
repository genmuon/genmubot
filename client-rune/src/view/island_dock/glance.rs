//! A peek borrows the space in front of the dock. It never edits the
//! synchronized full-size layout or takes a pane away from another window.
use super::*;
use crate::view::{chat_drop, connector_widget, mail, sidebar, source_card, space, widget};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

mod links;
mod panel;
mod rows;
#[cfg(test)]
mod tests;
pub(in crate::view) use links::{
    Destination, drop_folder, drop_repository, folder_menu, pin_button,
};
pub(super) use links::{
    bookmarks, group, link, over_rail, remove, saved_name, sort_groups, toggle_stack,
};
pub(in crate::view) use panel::{drag_chip, in_chat, overlay};
use rows::warm;

/// Keep preview rows concentric with both the docked and detached panel.
pub(super) fn row_inset(s: &State) -> f32 {
    crate::theme::glass_radius(s) - crate::theme::radius::MD
}

pub(super) fn warm_edge(s: &mut State, id: &str) {
    warm(s, id);
}

pub(super) struct EdgeRow {
    pub title: String,
    pub detail: String,
    pub end: String,
    action: EdgeAction,
}

enum EdgeAction {
    OpenPane,
    Bot(String),
    Row(Box<rows::Row>),
}

impl EdgeRow {
    pub(super) fn open_pane(title: String) -> Self {
        Self {
            title,
            detail: String::new(),
            end: String::new(),
            action: EdgeAction::OpenPane,
        }
    }

    pub(super) fn open(&self, s: &mut State, id: &str) {
        match &self.action {
            EdgeAction::OpenPane => show(s, id),
            EdgeAction::Bot(bot_id) => {
                if s.work_bots().any(|b| {
                    b["id"].as_str() == Some(bot_id.as_str())
                        && b["deleted"] != true
                        && b["hidden"] != true
                        && !sidebar::listed_room(b)
                }) {
                    s.select_bot(bot_id.clone());
                    if !s.fixture {
                        crate::desktop::return_to_window();
                    }
                } else {
                    show(s, BOT);
                }
            }
            EdgeAction::Row(row) => row.visit(s, id),
        }
    }
}

pub(super) fn edge_rows(s: &State, id: &str) -> Vec<EdgeRow> {
    if id == BOT {
        return s
            .work_bots()
            .filter(|bot| {
                bot["deleted"] != true && bot["hidden"] != true && !sidebar::listed_room(bot)
            })
            .filter_map(|bot| {
                let bot_id = bot["id"].as_str()?.trim();
                let name = bot["name"].as_str()?.trim();
                (!bot_id.is_empty() && !name.is_empty()).then(|| EdgeRow {
                    title: name.to_owned(),
                    detail: String::new(),
                    end: String::new(),
                    action: EdgeAction::Bot(bot_id.to_owned()),
                })
            })
            .take(3)
            .collect();
    }
    rows::list(s, id, 3)
        .into_iter()
        .map(|r| EdgeRow {
            title: r.title.clone(),
            detail: r.detail.clone(),
            end: r.end.clone(),
            action: EdgeAction::Row(Box::new(r)),
        })
        .collect()
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Saved {
    links: Vec<links::Link>,
    stacks: BTreeSet<String>,
    /// Only for desktops that have room for a single pane. Never sync the phone page.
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
    /// Where and when the pointer last pressed a bookmark or let go of a pane. While it stays,
    /// no preview follows.
    pub(super) pressed: Option<([f32; 2], f64)>,
    /// Where a bookmark was pressed, and until when another press there belongs to a double-click.
    double: Option<([f32; 2], f64)>,
}

struct Expanded {
    source: String,
    // Hover previews end on activation. Only an explicit preview has a return path.
    held: bool,
    // On narrow windows opening a pane temporarily leaves the conversation.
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
        saved.stacks.retain(|name| name.len() < 64);
        saved.front = saved.front.filter(|id| !id.is_empty() && id.len() <= 256);
        *self = Self {
            saved,
            ..Default::default()
        };
    }

    pub(crate) fn change_view(&mut self) {
        self.dismiss();
        self.expanded = None;
        self.dragging = None;
    }

    fn dismiss(&mut self) {
        self.peek = None;
        self.stack = None;
        self.held = false;
    }
}

fn changed(s: &mut State) {
    s.island_dock.layouts_revision = s.island_dock.layouts_revision.wrapping_add(1);
}

/// A refresh can invalidate the page of a second filter on the same mailbox.
/// Only fetch missing pages after a successful read, never after an error.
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

/// Closes what a press opened, not what only follows the pointer.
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
    let list = s.island_dock.glance.stack.as_deref();
    list.is_some_and(|kind| !links::members(s, kind).is_empty()) || current(s).is_some()
}

/// Something is open that closes when the pointer leaves it. Every key of the rail asks, so
/// this does not look whether a list has members.
pub(super) fn passing(s: &State) -> bool {
    let g = &s.island_dock.glance;
    !g.held && (g.stack.is_some() || current(s).is_some())
}

pub(in crate::view) fn kinds(s: &State) -> Vec<&'static str> {
    let mut kinds = current(s)
        .into_iter()
        .filter_map(|id| island(s, links::target(s, id)).and_then(connector_widget::kind))
        .collect::<Vec<_>>();
    // Resolve bookmarked repositories after restart against the same live feed.
    // A saved name alone never authorizes a row or a query for a repository.
    for link in &s.island_dock.glance.saved.links {
        if let Destination::Repository { pane, .. } = &link.target
            && visible_pane(s, pane)
            && let Some(kind) = island(s, pane).and_then(connector_widget::kind)
            && !kinds.contains(&kind)
        {
            kinds.push(kind);
        }
    }
    kinds
}

pub(super) fn group_ids(s: &State, kind: &str) -> Vec<String> {
    links::members(s, kind)
        .into_iter()
        .map(|b| b.id.to_owned())
        .collect()
}

pub(super) fn fixed(s: &State, id: &str) -> bool {
    let g = &s.island_dock.glance;
    g.held && g.peek.as_deref() == Some(id)
}

/// A destination only gets one transition origin. Prefer a full pane over
/// its own preview when both share a stack.
pub(super) fn return_origin_visible(s: &State, id: &str, preview: bool) -> bool {
    if preview && !fixed(s, id) {
        return false;
    }
    let Some(kind) = group(s, id) else {
        return !preview || !columns(s).into_iter().flatten().any(|p| p == id);
    };
    let same =
        |p: &str| links::entry(s, p).is_some_and(|entry| links::family(s, &entry) == Some(kind));
    if let Some(first) = columns(s).into_iter().flatten().find(|p| same(p)) {
        return !preview && first == id;
    }
    preview
}

pub(super) fn active(s: &State, id: &str) -> bool {
    s.island_dock.glance.peek.as_deref() == Some(id)
}

pub(super) fn linked(s: &State) -> Option<&str> {
    let g = &s.island_dock.glance;
    if g.stack.is_some() || shown(s) {
        return None;
    }
    g.expanded
        .as_ref()
        .filter(|v| {
            let pane = links::target(s, &v.source);
            allowed(s, &v.source) && is_shown(s, pane) && !detached(s, pane)
        })
        .map(|v| v.source.as_str())
}

pub(super) fn anchor_key(s: &State) -> Option<String> {
    let g = &s.island_dock.glance;
    if let Some(kind) = g.stack.as_deref() {
        return bookmarks(s)
            .into_iter()
            .find(|b| links::family(s, b) == Some(kind))
            .map(|b| key(b.id));
    }
    current(s).map(|id| bookmark_key(s, id))
}

/// The key of the bookmark that stands for `id`, the same one for a whole stack.
pub(super) fn bookmark_key(s: &State, id: &str) -> String {
    if id == BOT {
        return "sidebar-restore".to_owned();
    }
    if pinned_usage(s, id) {
        return "usage-entry".to_owned();
    }
    if pinned_space(s, id) {
        return "space-entry".to_owned();
    }
    if let Some(kind) = group(s, id)
        && let Some(rep) = bookmarks(s)
            .into_iter()
            .find(|b| links::family(s, b) == Some(kind))
    {
        return key(rep.id);
    }
    key(id)
}

/// What leads to the bookmarks where the window does not show them, else the rail itself.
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

/// The widget of the open preview, or the first one of the open list.
fn first_id(s: &State) -> Option<&str> {
    match s.island_dock.glance.stack.as_deref() {
        Some(kind) => links::members(s, kind).first().map(|b| b.id),
        None => current(s),
    }
}

/// Where Space puts the keyboard: never on the button that closes what it opened.
pub(super) fn first_key(s: &State) -> Option<String> {
    let list = s.island_dock.glance.stack.is_some();
    let control = if list { "member" } else { "open" };
    first_id(s).map(|id| format!("glance-{control}-{id}"))
}

pub(super) fn hovering(s: &State, id: &str) -> bool {
    let g = &s.island_dock.glance;
    !g.held && g.peek.as_deref() == Some(id)
}

pub(super) const FLOW: rune::Curve =
    rune::Curve::tween(0.34, rune::Easing::cubic(0.22, 0.74, 0.24, 1.0));

pub(super) fn expanding(s: &State, id: &str) -> bool {
    s.island_dock
        .glance
        .expanded
        .as_ref()
        .is_some_and(|v| links::target(s, &v.source) == id)
}

pub(in crate::view) fn toolbar(s: &State, id: &str, tools: El) -> El {
    if s.motion.reduced_motion() || !expanding(s, id) {
        return tools;
    }
    const APPEAR: &[rune::Beat] = &[
        rune::Beat::new(0.).opacity(0.).translate(0., -5.),
        rune::Beat::new(0.10).opacity(0.).translate(0., -5.),
        rune::Beat::new(0.32).easing(rune::Easing::EASE_OUT),
    ];
    tools.sequence(rune::Sequence::new(APPEAR))
}

pub(in crate::view) fn list_arrival(s: &State, id: &str, list: El) -> El {
    if s.motion.reduced_motion() || !expanding(s, id) {
        return list;
    }
    // Make room for the controls as they appear. Keep the scroller at its
    // final width throughout, including on a phone with larger type.
    const ARRIVE: &[rune::Beat] = &[
        rune::Beat::new(0.).translate(0., -60.),
        rune::Beat::new(0.24).easing(rune::Easing::EASE_OUT),
    ];
    list.sequence(rune::Sequence::new(ARRIVE))
}

// A common top-aligned canvas keeps titles and list rows at their normal
// sizes. Rune interpolates the visible clip independently of that canvas.
pub(super) fn flight(s: &State, id: &str, face: El, content: El, height: f32, preview: bool) -> El {
    let pane = links::target(s, id);
    if s.motion.reduced_motion() || (preview && is_shown(s, pane)) {
        return face.child(content);
    }
    let key = format!("widget-flow-{:?}-{pane}", s.backend_session);
    let canvas = col()
        .absolute(0., 0.)
        .w_full()
        .h(s.island_dock.space.get().height)
        .child(col().h(height).w_full().child(content))
        .matched(format!("{key}-content"))
        .matched_crop()
        .matched_motion(FLOW);
    let canvas = if narrow(s) {
        canvas.matched_in_place()
    } else {
        canvas
    };
    face.child(
        el().w_full()
            .h_full()
            .clip_rounded(crate::theme::glass_radius(s))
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

/// A menu opened on a stack's bookmark is about the whole stack. A member has its own in its
/// pane and, on a phone, on its preview.
pub(super) fn stack_menu(s: &State, id: &str) -> bool {
    s.menu_at.is_some() && menu_widget(s).is_none() && group(s, id).is_some()
}

pub(super) fn menu(
    s: &State,
    id: &str,
    mut list: crate::view::menu::Menu,
) -> crate::view::menu::Menu {
    let Some(b) = links::entry(s, id) else {
        return list;
    };
    let stack = stack_menu(s, id);
    let target = id.to_owned();
    list = list.item("glance-preview", tr("速览"), move |s| {
        crate::view::panels::close(s);
        close_popup(s);
        if stack {
            // A press would close a list that is already open.
            s.island_dock.glance.dismiss();
            press(s, &target);
        } else {
            enter(s, &target, true);
        }
    });
    if let Some(family) = links::family(s, &b)
        && links::members(s, family).len() > 1
    {
        let action = if group(s, id).is_some() {
            tr("拆分书签")
        } else {
            tr("堆叠同类书签")
        };
        let target = id.to_owned();
        list = list.item("glance-stack", action, move |s| {
            crate::view::panels::close(s);
            close_popup(s);
            toggle_stack(s, &target);
        });
    }
    if !pinned_space(s, id) && !pinned_usage(s, id) {
        if sort_to(s, id, -1).is_some() {
            let earlier = id.to_owned();
            list = list.item("island-earlier", tr("向前移动"), move |s| {
                crate::view::panels::close(s);
                move_bookmark(s, &earlier, -1);
                close_popup(s);
            });
        }
        if sort_to(s, id, 1).is_some() {
            let later = id.to_owned();
            list = list.item("island-later", tr("向后移动"), move |s| {
                crate::view::panels::close(s);
                move_bookmark(s, &later, 1);
                close_popup(s);
            });
        }
    }
    if !stack && link(s, id).is_some() {
        let remove = id.to_owned();
        list = list.item("glance-remove", tr("移除书签"), move |s| {
            crate::view::panels::close(s);
            close_popup(s);
            links::remove(s, &remove);
        });
    }
    list
}

pub(super) fn press(s: &mut State, id: &str) {
    if id == BOT {
        show(s, id);
        return;
    }
    if let Some(kind) = group(s, id) {
        let g = &mut s.island_dock.glance;
        let close = g.stack.as_deref() == Some(kind) && g.held;
        g.dismiss();
        if !close {
            g.stack = Some(kind.to_owned());
            g.held = true;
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

/// The second press of a double-click. The first may have shifted the rail under the pointer,
/// so it can land on another bookmark. A stack's own list opens and closes at any pace.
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

/// Under the rail and over the page that a bookmark opens in its place: the second press of a
/// double-click is not for that page.
pub(in crate::view) fn double_click(s: &State, origin: [f32; 2], zoom: f32) -> Option<El> {
    let ([x, y], _) = s.island_dock.glance.double?;
    let size = STEP / zoom;
    Some(
        el().key("double-click")
            .absolute(
                (x - origin[0]) / zoom - size / 2.,
                (y - origin[1]) / zoom - size / 2.,
            )
            .size(size, size)
            .preserve_focus_on_press(true)
            .a11y_hidden()
            .wheel_passes_below()
            .hover_passes_below()
            .on_press(|_: &mut State| {}),
    )
}

pub(in crate::view) fn poll(s: &mut State, tx: &rune::Tx) -> bool {
    let double = &mut s.island_dock.glance.double;
    double.take_if(|(_, until)| *until <= tx.clock()).is_some()
}

/// The first press of this double-click was on a bookmark.
pub(super) fn second_press(s: &State, tx: &rune::Tx) -> bool {
    tx.press_point()
        .zip(s.island_dock.glance.pressed)
        .is_some_and(|(p, ([x, y], then))| {
            tx.clock() - then <= tx.double_click_interval()
                && (p.window_x - x).hypot(p.window_y - y) < STEP / 2.
        })
}

/// Puts an open widget away, together with any preview. A mailbox at work stays.
pub(super) fn put_away(s: &mut State, pane: &str) {
    if s.mail.busy_for(pane) {
        return;
    }
    s.island_dock.glance.change_view();
    minimize(s, pane);
}

/// What a press on this bookmark opens is open already.
pub(super) fn opened(s: &State, id: &str) -> bool {
    match group(s, id) {
        Some(kind) => s.island_dock.glance.stack.as_deref() == Some(kind),
        None => links::showing(s, id),
    }
}

pub(super) fn hold(s: &mut State, id: &str) {
    if group(s, id).is_some() {
        press(s, id)
    } else {
        enter(s, id, true)
    }
}

/// Use the title dwell for a single missing feed. A stack is a chooser, not a preview.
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
    if (!held && s.island_dock.glance.held && shown(s))
        || !s.ready
        || !allowed(s, id)
        || s.island_dock.carry.as_ref().is_some_and(|c| c.moved)
        || s.chat_carry.is_some()
    {
        return;
    }
    let rect = s.island_dock.drag_rects.get(id);
    let pressed = s.island_dock.glance.pressed;
    if !held
        && rect
            .zip(pressed)
            .is_some_and(|(r, (at, _))| gesture::contains(*r, at))
    {
        return;
    }
    if !held && let Some(kind) = group(s, id) {
        let g = &mut s.island_dock.glance;
        g.peek = None;
        g.stack = Some(kind.to_owned());
        g.held = false;
        return;
    }
    if !held && links::showing(s, id) {
        return;
    }
    let g = &mut s.island_dock.glance;
    g.stack = None;
    g.peek = Some(id.to_owned());
    g.held = held;
    if held {
        s.island_dock.flyout = None;
    }
    warm(s, id);
}

/// The pointer left the rail or the open card. On the rail it may be on its way
/// into the card, so there only a rest on another key closes it.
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
        // Unless the rail moved and brought this key under a still pointer.
        let pressed = &mut s.island_dock.glance.pressed;
        if let (Some((rect, _)), Some((at, _))) = (drawn, *pressed)
            && !gesture::contains(rect, at)
        {
            *pressed = None;
        }
    });
}

fn key(id: &str) -> String {
    format!("island-bookmark-{id}")
}

pub(in crate::view) fn phone(s: &mut State) {
    crate::view::panels::close(s);
    if !shown(s) {
        let id = bookmarks(s)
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
    let target = link(s, id).map(|v| v.target.clone());
    let pane = links::target(s, id).to_owned();
    let whole = links::destination(s, id).filter(|_| !s.mail.busy_for(&pane));
    let origin = if is_shown(s, &pane) {
        s.island_dock
            .glance
            .expanded
            .take()
            .filter(|v| v.source == id)
    } else if current(s) == Some(id) {
        Some(Expanded {
            source: id.to_owned(),
            held: s.island_dock.glance.held,
            phone_bot: if narrow(s) { s.selected.clone() } else { None },
        })
    } else {
        None
    };
    s.island_dock.flyout = None;
    s.island_dock.glance.dismiss();
    if let Some(dest) = target {
        dest.open(s)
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
    // A phone leaves the conversation as part of opening a pane.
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
