//! A peek borrows the space in front of the dock. It never edits the
//! synchronized full-size layout or takes a pane away from another window.
use super::*;
use crate::view::{chat_drop, connector_widget, mail, source_card, space, widget};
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
pub(super) use links::{bookmarks, group, link, toggle_stack};
pub(super) use panel::beside_list;
pub(in crate::view) use panel::{in_chat, overlay};
use rows::warm;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Saved {
    links: Vec<links::Link>,
    stacks: BTreeSet<String>,
    /// Opt in per Bot. No message, subject, search, or widget payload.
    combinations: BTreeMap<String, Vec<String>>,
}

#[derive(Default)]
pub(crate) struct Glance {
    pub(crate) saved: Saved,
    pins: Vec<String>,
    peek: Option<String>,
    held: bool,
    rear_hover: Option<String>,
    // Only the last pane opened from a preview can fold back into that deck.
    // Keep bookmark ids, never a copy of a mailbox, account or widget payload.
    expanded: Option<Expanded>,
    stack: Option<String>,
    owner: Option<String>,
    restore_pending: bool,
    pub(in crate::view) dragging: Option<links::DragLink>,
}

struct Expanded {
    source: String,
    pins: Vec<String>,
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
        saved.combinations.retain(|id, pins| {
            !id.is_empty()
                && id.len() <= 128
                && (1..=2).contains(&pins.len())
                && pins
                    .iter()
                    .all(|id| !id.is_empty() && id.len() <= 160 && id != BOT)
                && pins.first() != pins.get(1)
        });
        *self = Self {
            saved,
            ..Default::default()
        };
    }

    pub(crate) fn change_view(&mut self, bot: Option<&str>) {
        self.dismiss();
        self.expanded = None;
        self.dragging = None;
        if self.owner.as_deref() != bot {
            self.owner = bot.map(str::to_owned);
            self.pins = bot
                .and_then(|id| self.saved.combinations.get(id))
                .cloned()
                .unwrap_or_default();
            self.restore_pending = !self.pins.is_empty();
        }
    }

    fn dismiss(&mut self) {
        self.peek = None;
        self.rear_hover = None;
        self.stack = None;
        self.held = false;
    }
}

/// Restored previews may need a first read, but must never delay changing chat.
pub(super) fn load_restored(s: &mut State) {
    if !s.island_dock.glance.restore_pending || !s.ready || s.snapshot_preview || !s.bots_loaded {
        return;
    }
    s.island_dock.glance.restore_pending = false;
    for id in active_pins(s) {
        warm(s, &id);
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
    for id in current(s) {
        if let Some(Destination::Mail { pane, .. }) = link(s, &id).map(|l| &l.target)
            && s.mail
                .boxes
                .get(pane)
                .is_some_and(|b| !b.needs_refresh && !b.relogin && !b.behind && b.page().is_some())
            && s.mail
                .ui_for(pane)
                .is_none_or(|ui| ui.error.is_none() && !ui.settings_page)
        {
            warm(s, &id);
        }
    }
}

pub(super) fn mail_panes(s: &State) -> Vec<String> {
    current(s)
        .iter()
        .map(|id| links::target(s, id))
        .filter(|id| island(s, id).is_some_and(|i| i["kind"] == "mail"))
        .map(str::to_owned)
        .collect()
}

fn allowed(s: &State, id: &str) -> bool {
    id != BOT && (visible_pane(s, id) || link(s, id).is_some_and(|l| l.target.available(s)))
}

fn remember(s: &mut State) {
    let Some(bot) = s.selected.clone() else {
        return;
    };
    let g = &mut s.island_dock.glance;
    if g.saved.combinations.remove(&bot).is_none() && !g.pins.is_empty() {
        g.saved.combinations.insert(bot, g.pins.clone());
    }
    changed(s);
}

fn set_pins(s: &mut State, mut pins: Vec<String>) {
    pins.retain(|id| allowed(s, id));
    pins.truncate(2);
    let g = &mut s.island_dock.glance;
    g.pins = pins;
    if let Some(bot) = &s.selected
        && g.saved.combinations.contains_key(bot)
    {
        if g.pins.is_empty() {
            g.saved.combinations.remove(bot);
        } else {
            g.saved.combinations.insert(bot.clone(), g.pins.clone());
        }
        changed(s);
    }
}

fn pin(s: &mut State, id: &str) {
    if !allowed(s, id) {
        return;
    }
    let mut pins = active_pins(s);
    if !pins.iter().any(|p| p == id) && pins.len() < 2 {
        pins.push(id.to_owned());
    }
    set_pins(s, pins);
    s.island_dock.glance.dismiss();
    s.island_dock.flyout = None;
}

fn active_pins(s: &State) -> Vec<String> {
    s.island_dock
        .glance
        .pins
        .iter()
        .filter(|p| allowed(s, p))
        .cloned()
        .collect()
}

fn close(s: &mut State, id: &str) {
    let g = &mut s.island_dock.glance;
    if g.peek.as_deref() == Some(id) || g.stack.is_some() {
        g.dismiss();
    } else {
        let mut pins = active_pins(s);
        pins.retain(|p| p != id);
        set_pins(s, pins);
    }
    s.island_dock.flyout = None;
}

pub(in crate::view) fn escape(s: &mut State) -> bool {
    if !shown(s) {
        return false;
    }
    let g = &mut s.island_dock.glance;
    if g.peek.is_some() || g.stack.is_some() {
        g.dismiss();
    } else {
        // Hiding a remembered pair does not remove the saved preference.
        g.pins.clear();
    }
    s.island_dock.flyout = None;
    true
}

fn current(s: &State) -> Vec<String> {
    let mut slots = active_pins(s);
    if let Some(id) = s.island_dock.glance.peek.as_ref().filter(|p| allowed(s, p))
        && !slots.contains(id)
    {
        if slots.len() == 2 {
            slots.clear();
        }
        slots.push(id.clone());
    }
    slots
}

pub(in crate::view) fn shown(s: &State) -> bool {
    let g = &s.island_dock.glance;
    g.stack.is_some()
        || g.peek.as_deref().is_some_and(|id| allowed(s, id))
        || g.pins.iter().any(|id| allowed(s, id))
}

pub(in crate::view) fn kinds(s: &State) -> Vec<&'static str> {
    let mut kinds = current(s)
        .into_iter()
        .filter_map(|id| island(s, links::target(s, &id)).and_then(connector_widget::kind))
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
    (g.held && g.peek.as_deref() == Some(id)) || g.pins.iter().any(|p| p == id)
}

/// A destination only gets one transition origin. Prefer a full pane over
/// its own preview, then the first fixed card when both share a stack.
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
        && current(s)
            .iter()
            .find(|p| fixed(s, p) && same(p))
            .is_some_and(|p| p == id)
}

pub(super) fn active(s: &State, id: &str) -> bool {
    let g = &s.island_dock.glance;
    g.peek.as_deref() == Some(id) || g.pins.iter().any(|p| p == id)
}

pub(super) fn linked(s: &State) -> Option<String> {
    let g = &s.island_dock.glance;
    if g.stack.is_some() {
        return None;
    }
    let mut deck = current(s);
    if deck.is_empty() {
        return g
            .expanded
            .as_ref()
            .filter(|v| allowed(s, &v.source) && is_shown(s, links::target(s, &v.source)))
            .map(|v| v.source.clone());
    }
    if deck.len() == 2 && deck.first() == g.rear_hover.as_ref() {
        deck.pop();
    }
    deck.pop()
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

// A hidden rear card belongs to the open pane. It has not been closed, so
// its glyph must not fly across the front card on the way back to the rail.
pub(super) fn parked(s: &State, id: &str) -> bool {
    s.island_dock
        .glance
        .expanded
        .as_ref()
        .is_some_and(|v| v.pins.iter().any(|pin| pin == id))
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
            .clip_rounded(crate::theme::radius::LG)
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
pub(crate) fn fixture(s: &mut State, pair: bool, references: bool) {
    s.island_dock.glance.change_view(s.selected.as_deref());
    if pair {
        pin(s, "fixture-mail");
        pin(s, "fixture-github");
    } else {
        enter(s, "fixture-mail", true);
    }
    if references
        && let Some(item) = rows::list(s, "fixture-github", 1)
            .pop()
            .and_then(|r| r.item)
    {
        item.add(s);
    }
}

pub(super) fn menu(
    s: &State,
    id: &str,
    mut list: crate::view::menu::Menu,
) -> crate::view::menu::Menu {
    let Some(b) = links::entry(s, id) else {
        return list;
    };
    let target = id.to_owned();
    list = list.item("glance-preview", tr("速览"), move |s| {
        crate::view::panels::close(s);
        close_popup(s);
        enter(s, &target, true);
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
    if link(s, id).is_some() {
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
        let close = g.stack.as_deref() == Some(kind);
        g.dismiss();
        if !close {
            g.stack = Some(kind.to_owned());
        }
        s.island_dock.flyout = None;
        return;
    }
    expand(s, id);
}

pub(super) fn hold(s: &mut State, id: &str) {
    if group(s, id).is_some() {
        press(s, id)
    } else {
        enter(s, id, true)
    }
}

pub(super) fn enter(s: &mut State, id: &str, held: bool) {
    if (!held
        && (s.island_dock.glance.held
            || s.island_dock.glance.stack.is_some()
            || group(s, id).is_some()))
        || !s.ready
        || !allowed(s, id)
        || s.island_dock.carry.as_ref().is_some_and(|c| c.moved)
        || s.chat_carry.is_some()
    {
        return;
    }
    let g = &mut s.island_dock.glance;
    g.stack = None;
    g.rear_hover = None;
    // Only reorder the live pair. Looking at a card never rewrites a saved combination.
    if g.pins.len() == 2 && g.pins[0] == id {
        g.pins.swap(0, 1);
    }
    g.peek = (!g.pins.iter().any(|pin| pin == id)).then(|| id.to_owned());
    g.held = held && g.peek.is_some();
    if held {
        s.island_dock.flyout = None;
    }
    warm(s, id);
}

pub(super) fn leave(s: &mut State, tx: &rune::Tx) {
    let g = &s.island_dock.glance;
    if !g.held
        && g.peek.is_some()
        && !tx.is_hovered("widget-glance")
        && !tx.is_hovered("glance-crossing")
        && !tx.is_hovered(&key(g.peek.as_ref().unwrap()))
        && !(g.peek.as_deref() == Some(SPACE) && tx.is_hovered("space-entry"))
        && s.chat_carry.is_none()
    {
        s.island_dock.glance.dismiss();
    }
}

fn key(id: &str) -> String {
    format!("island-bookmark-{id}")
}

pub(in crate::view) fn phone(s: &mut State) {
    crate::view::panels::close(s);
    if !shown(s) {
        let id = bookmarks(s)
            .into_iter()
            .find(|i| i.id != BOT && i.id != SPACE)
            .map(|i| i.id.to_owned())
            .unwrap_or_else(|| SPACE.to_owned());
        hold(s, &id);
    }
}

pub(super) fn expand(s: &mut State, id: &str) {
    if !allowed(s, id) {
        return;
    }
    let target = link(s, id).map(|v| v.target.clone());
    let pane = links::target(s, id).to_owned();
    let origin = if is_shown(s, &pane) {
        s.island_dock
            .glance
            .expanded
            .take()
            .filter(|v| v.source == id)
    } else if current(s).last().is_some_and(|front| front == id) {
        Some(Expanded {
            source: id.to_owned(),
            pins: active_pins(s),
            phone_bot: if narrow(s) { s.selected.clone() } else { None },
        })
    } else {
        None
    };
    let g = &mut s.island_dock.glance;
    g.dismiss();
    g.pins.clear();
    if let Some(dest) = target {
        dest.open(s)
    } else if id == SPACE {
        super::show_space(s);
    } else {
        super::show(s, id);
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
        mut pins,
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
    pins.retain(|pin| allowed(s, pin));
    s.island_dock.glance.pins = pins;
    enter(s, &id, true);
}
