//! Workbench bookmarks. The shelf owns navigation and metadata edits; HTML stays in ContentHost.
use super::*;
use crate::desktop::content::Request;
use rune::{AnimExt, Phase, Spring, TextEdit, Transition};
use std::{
    cell::Cell,
    collections::{BTreeMap, HashMap, HashSet},
    time::Duration,
};

mod edge_peek;
mod gesture;
pub(crate) mod glance;
mod layout;
mod prompts;
mod resize;
mod windows;
pub(crate) use windows::poll_windows;
pub(super) use windows::show_related;
pub use windows::workbench_point;

#[cfg(test)]
pub(crate) fn fixture_detach(s: &mut State, id: &str, tx: &mut rune::Tx) {
    windows::open(s, id, tx);
}
use super::space::BOOKMARK as SPACE;
pub(crate) use layout::Layout;
pub(super) use layout::{BOT, PANEL_FLOOR, PANEL_GAP, TAB_FLOOR};
use layout::{MIN_HEIGHT, Space};
pub(crate) use resize::PanelBox;
pub(super) use resize::{CHAT_WIDTH, OWNER_WIDTH};
pub(crate) const COLLAB: &str = "collaboration";
pub(crate) const USAGE: &str = "usage";
const RAIL: f32 = 48.0;
pub(super) const OWNER_HEIGHT: f32 = 52.0;
const STEP: f32 = 32.0;
const COLUMN: f32 = RAIL / 2.0;
pub(crate) const TAB_DWELL: Duration = Duration::from_millis(135);
pub(crate) const PREVIEW_DWELL: Duration = Duration::from_millis(600);
/// A straight way from a bookmark into its open list brushes the next ones.
const PASS_DWELL: Duration = Duration::from_millis(300);
const LABEL_PAD: f32 = 10.0;
// Leave room for the longest built-in title at 18 pt text and 80% interface size.
pub(super) const MAX_LABEL: f32 = 216.0;
// The opening spring overshoots by about 9.5%. Leave room for rapid reversals too.
const BOUNCE: f32 = MAX_LABEL / 8.0;
const TAB_GLIDE: rune::Curve = rune::Curve::tween(0.17, rune::Easing::cubic(0.16, 0.8, 0.25, 1.0));
pub(crate) const TAB_OVERLAP: f32 = 18.0;
pub(crate) const TAB_REACH: f32 = MAX_LABEL + 2.0 * LABEL_PAD + BOUNCE;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Actions,
    Rename,
    Icon,
    Ask,
    Clear,
    Delete,
}

enum Popup {
    Add,
    Layouts,
    Bookmark {
        id: String,
        session: Option<u32>,
        menu: Menu,
        from_header: bool,
    },
}

#[derive(Default)]
pub(crate) struct DockState {
    pub order: Vec<String>,
    pub layout: Layout,
    /// Named layouts belong to the device's scoped navigation. Only the active layout is synced.
    pub(crate) layouts: BTreeMap<String, Value>,
    /// Fingerprinting preferences runs on every UI tick. Do not rehash each saved layout.
    pub(crate) layouts_revision: u64,
    pub(crate) collapsed: bool,
    flyout: Option<String>,
    edge_peek: Option<edge_peek::Peek>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    strip_rect: Option<[f32; 4]>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    usage_wheel: f32,
    pub(crate) glance: glance::Glance,
    visits: HashMap<String, u32>,
    /// The panes that just made room for another one, while their bookmarks light up.
    gave_way: Option<(Vec<String>, std::time::Instant)>,
    /// Widgets that have not been on screen since a Bot saved them, new or with changed code, or
    /// since they came while the owner was busy with the dock.
    /// Known limit: in memory only, so a restart forgets them.
    pub(crate) fresh: HashSet<String>,
    pub(crate) windows: BTreeMap<String, windows::WidgetWindow>,
    restore_pending: bool,
    /// The native window to expand on the next UI update when navigation has no Tx.
    expand_pending: Option<String>,
    placement_due: Option<std::time::Instant>,
    calendar_due: Option<std::time::Instant>,
    pub panel: PanelBox,
    pub feedback: HashMap<String, Feedback>,
    space: Cell<Space>,
    popup: Option<Popup>,
    input: TextEdit,
    pending_prompt: Option<String>,
    /// True when `s.error` inside a widget popup came from a server/send failure (vs local validation).
    server_error: bool,
    pulling: Option<resize::Pull>,
    carry: Option<gesture::Carry>,
    /// The bookmark a drag just let go of: its release lands on it, which is not a click.
    dropped: Option<String>,
    drag_rects: HashMap<String, [f32; 4]>,
}

impl DockState {
    pub(crate) fn restore_order(&mut self, order: &Value) {
        self.order = order
            .as_list()
            .iter()
            .filter_map(Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= 200)
            .take(160)
            .map(str::to_owned)
            .collect();
        // Older saved strips predate Collaborations. Preserve all explicit positions.
        if !self.order.is_empty() && !self.order.iter().any(|id| id == COLLAB) {
            let next = self
                .order
                .iter()
                .position(|id| id == BOT)
                .map_or(0, |i| i + 1);
            self.order.insert(next, COLLAB.to_owned());
        }
    }

    pub(crate) fn restore_layouts(&mut self, saved: &Value) {
        self.collapsed = false;
        self.layouts_revision = self.layouts_revision.wrapping_add(1);
        self.layouts = saved
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(name, data)| valid_name(name) && data["columns"].is_array())
            .map(|(name, data)| {
                let (layout, panel) = read_layout(data);
                (name.clone(), snapshot(&layout, panel))
            })
            .collect();
    }

    pub(crate) fn has_active_preedit(&self) -> bool {
        self.input.preedit().is_some()
    }

    pub(crate) fn has_pending_window_work(&self) -> bool {
        self.edge_peek.is_some() || self.placement_due.is_some() || self.expand_pending.is_some()
    }
}

#[derive(Default)]
pub(crate) struct Feedback {
    pub status: Option<String>,
    pub link: Option<String>,
    pub mail_selection: Option<String>,
    pub mail_context: Option<([f32; 2], Option<String>)>,
}

struct Bookmark<'a> {
    id: &'a str,
    name: String,
    emoji: &'a str,
    mail: bool,
    /// The connector kind includes the scope, e.g. github and team-github.
    connector: Option<&'static str>,
    pinned: bool,
}

pub(super) fn island<'a>(s: &'a State, id: &str) -> Option<&'a Value> {
    if id.is_empty() || matches!(id, BOT | COLLAB | SPACE | USAGE) {
        return None;
    }
    s.islands
        .iter()
        .find(|item| item["id"] == id)
        .or_else(|| s.replies.pin(id))
}

fn bookmark<'a>(s: &State, item: &'a Value) -> Option<Bookmark<'a>> {
    let id = item["id"].as_str()?;
    if id.is_empty()
        || matches!(id, BOT | COLLAB | SPACE | USAGE)
        || !super::connector_widget::visible(s, item)
    {
        return None;
    }
    let name = super::connector_widget::name(item)
        .filter(|name| !name.trim().is_empty())
        .or_else(|| dockable(item).then(|| tr("挂件")))?;
    let mail = item["kind"] == "mail";
    Some(Bookmark {
        id,
        name,
        // Empty: drawn as the kind's line icon, not a text glyph the system
        // turns into a colour emoji.
        emoji: item["emoji"].as_str().unwrap_or(""),
        mail,
        connector: super::connector_widget::kind(item),
        pinned: item["pinned"] == true,
    })
}

fn pane_bookmark<'a>(s: &'a State, id: &str) -> Option<Bookmark<'a>> {
    let (id, name, emoji) = match id {
        BOT => (BOT, "Bot".into(), "☉"),
        COLLAB => (COLLAB, tr("协作列表"), ""),
        SPACE => (SPACE, tr("资料空间"), "▤"),
        USAGE => (USAGE, tr("用量"), ""),
        _ => return bookmark(s, island(s, id)?),
    };
    Some(Bookmark {
        id,
        name,
        emoji,
        mail: false,
        connector: None,
        pinned: false,
    })
}

fn items(s: &State) -> Vec<Bookmark<'_>> {
    let mut rows: Vec<_> = [BOT, COLLAB, SPACE]
        .into_iter()
        .chain(
            (!narrow(s) && visible_pane(s, USAGE) && !super::sidebar::on_bar(s, USAGE))
                .then_some(USAGE),
        )
        .filter_map(|id| pane_bookmark(s, id))
        .collect();
    rows.extend(
        s.islands
            .iter()
            .chain(&s.replies.pins)
            .filter_map(|item| bookmark(s, item)),
    );
    // One mailbox needs just a short label. Keep account identities when
    // several mailboxes share the shelf, including the one in an open pane.
    let mut mailboxes = rows.iter_mut().filter(|row| row.mail);
    if let Some(single) = mailboxes.next()
        && mailboxes.next().is_none()
        && single.name.contains('@')
    {
        single.name = tr("邮件");
    }
    rows.sort_by_key(|item| {
        (
            !item.pinned,
            s.island_dock
                .order
                .iter()
                .position(|id| id == item.id)
                .unwrap_or(usize::MAX),
        )
    });
    rows
}

pub(super) fn measure(s: &State, width: f32, height: f32, top: f32, narrow: bool) {
    let dock = &s.island_dock;
    let preview = dock.pulling.as_ref().map(|pull| &pull.preview);
    let preferred = preview
        .and_then(|preview| preview.panel)
        .unwrap_or(dock.panel);
    let second = preview
        .and_then(|preview| preview.second)
        .or(dock.layout.second);
    let mut space = Space::measured(width, height, top, narrow, preferred, second);
    // Determine whether Bot has a bookmark using the compact layout first.
    // A wider rail can hide a pane beside Company, never reveal one.
    dock.space.set(space);
    if !narrow && !dock.collapsed && needs_marker_column(s) {
        space.rail = RAIL;
        dock.space.set(space);
    }
}

fn needs_marker_column(s: &State) -> bool {
    // A stack still shows its connector scope or the sum of its mail counts.
    if s.islands.iter().chain(&s.replies.pins).any(|item| {
        if item["kind"].is_null() {
            return false;
        }
        bookmark(s, item)
            .is_some_and(|b| b.connector.is_some() || (b.mail && mail_unread_count(s, b.id) > 0))
    }) {
        return true;
    }
    let show_bots = !columns(s).iter().any(|ids| ids.contains(&BOT));
    !s.island_dock.fresh.is_empty() || super::sidebar::rail_has_badge(s, show_bots)
}

pub(super) fn rail_width(s: &State) -> f32 {
    s.island_dock.space.get().rail
}

fn visible_pane(s: &State, id: &str) -> bool {
    matches!(id, BOT | COLLAB | SPACE)
        || (id == USAGE && !cfg!(any(target_os = "android", target_os = "ios")))
        || island(s, id)
            .is_some_and(|item| dockable(item) && super::connector_widget::visible(s, item))
}

fn columns(s: &State) -> Vec<Vec<&str>> {
    let space = s.island_dock.space.get();
    if (space.narrow && s.selected.is_some()) || (!space.narrow && s.island_dock.collapsed) {
        return Vec::new();
    }
    let mut columns = s.island_dock.layout.shown(
        space,
        // A card still being dragged out by its handle has no pane yet, even at a place
        // another device left for it.
        |id| {
            s.island_dock.window(id).is_none()
                && !(space.narrow && id == USAGE)
                && visible_pane(s, id)
                && s.replies.preview.as_ref().is_none_or(|pin| pin["id"] != id)
        },
        |id| {
            if !space.narrow
                && space.beside == 0
                && s.island_dock.visits.is_empty()
                && s.island_dock.glance.saved.front.as_deref() == Some(id)
            {
                u32::MAX
            } else {
                s.island_dock.visits.get(id).copied().unwrap_or_default()
            }
        },
    );
    if columns.is_empty() && (space.narrow || !s.ready) && !detached(s, BOT) {
        columns.push(vec![BOT]);
    }
    // A compact desktop keeps the bookmarks beside Company or Market,
    // without changing which panes should return when the card closes.
    if !space.narrow && s.stage.open.is_some() && !s.popouts.has_stage() {
        let right = space.panel.right
            + if columns.len() > 1 {
                PANEL_GAP + space.secondary
            } else {
                0.
            };
        let room = space.width - right - space.rail - PANEL_GAP - super::card_window::MARGIN;
        if room < super::stage::DEFAULT_SIZE[0] {
            columns.clear();
        }
    }
    columns
}

pub fn narrow(s: &State) -> bool {
    s.island_dock.space.get().narrow
}

/// In a narrow workbench the Bot tab can point to a separate desktop window.
/// A widget in the foreground still belongs to the Widgets tab.
pub(super) fn on_bots_tab(s: &State) -> bool {
    columns(s)
        .into_iter()
        .flatten()
        .next()
        .is_none_or(|id| id == BOT)
}

/// The window's width as last measured.
pub fn window_width(s: &State) -> f32 {
    s.popouts
        .width
        .get()
        .unwrap_or_else(|| s.island_dock.space.get().width)
}

pub(super) fn width(s: &State) -> f32 {
    let space = s.island_dock.space.get();
    match columns(s).len() {
        0 => 0.0,
        1 => space.primary,
        _ => space.primary + PANEL_GAP + space.secondary,
    }
}

pub(super) fn geometry(s: &State) -> PanelBox {
    geometry_for(s.island_dock.space.get(), &columns(s))
}

fn geometry_for(space: Space, columns: &[Vec<&str>]) -> PanelBox {
    let mut box_ = space.panel;
    if columns.iter().map(Vec::len).sum::<usize>() > 1 {
        box_.bottom = PANEL_FLOOR;
    }
    box_
}

pub(super) fn grips(s: &State, k: &Kit) -> Vec<El> {
    let columns = columns(s);
    let typing = super::conversation::typing(s, super::quota::PHONE);
    let grips = resize::grips(
        s,
        k,
        s.island_dock.space.get(),
        geometry_for(s.island_dock.space.get(), &columns),
        &positioned(s, &columns),
    );
    grips
        .into_iter()
        .map(|grip| grip.preserve_focus_on_press(typing))
        .collect()
}

#[derive(Clone, Copy)]
struct Pane<'a> {
    id: &'a str,
    box_: PanelBox,
}

impl Pane<'_> {
    fn height(self, space: Space) -> f32 {
        space.height - self.box_.top - self.box_.bottom
    }
}

fn positioned<'a>(s: &State, columns: &[Vec<&'a str>]) -> Vec<Vec<Pane<'a>>> {
    let dock = &s.island_dock;
    let space = dock.space.get();
    let box_ = geometry_for(space, columns);
    let joined = columns.iter().map(Vec::len).sum::<usize>() > 1;
    let preview = dock.pulling.as_ref().map(|pull| &pull.preview.heights);
    columns
        .iter()
        .enumerate()
        .map(|(lane, ids)| {
            let left = if lane == 0 {
                box_.left
            } else {
                box_.right + PANEL_GAP
            };
            let right = if lane == 0 {
                box_.right
            } else {
                left + space.secondary
            };
            let mut top = box_.top;
            let heights = layout::row_heights(ids, space.height - top - box_.bottom, |id| {
                if !joined {
                    return None;
                }
                preview
                    .and_then(|sizes| {
                        sizes
                            .iter()
                            .find_map(|(key, height)| (key == id).then_some(*height))
                    })
                    .or_else(|| dock.layout.heights.get(id).copied())
            });
            ids.iter()
                .zip(heights)
                .map(|(id, height)| {
                    let pane = Pane {
                        id,
                        box_: PanelBox {
                            left,
                            right,
                            top,
                            bottom: space.height - top - height,
                        },
                    };
                    top += height + PANEL_GAP;
                    pane
                })
                .collect()
        })
        .collect()
}

fn widget_pane(s: &State, k: &Kit, id: &str, size: [f32; 2]) -> El {
    if id == USAGE {
        super::panels::usage::widget(s, k, size)
    } else if id == COLLAB {
        super::sidebar::rooms(s, k, narrow(s) && !detached(s, id), size[0])
    } else if id == SPACE {
        super::space::pane(s, k)
    } else if island(s, id).is_some_and(|item| item["kind"] == "mail") {
        super::mail::widget(s, k, id, size)
    } else {
        super::content::widget(s, k, id, size)
    }
}

pub(super) fn panels(s: &State, k: &Kit, narrow: bool, phone_size: [f32; 2]) -> Option<El> {
    let columns = columns(s);
    if columns.is_empty() {
        return (narrow && s.selected.is_none() && detached(s, BOT)).then(|| {
            col().h_full().center().child(button(
                "sidebar-restore",
                tr("打开 Bot 列表"),
                k,
                show_bots,
            ))
        });
    }
    let space = s.island_dock.space.get();
    // A tablet or an unfolded phone wide enough for the dock moves and sizes panes as a computer does.
    let sizes = (!narrow).then(|| positioned(s, &columns));
    let mut dock = row().key("island-dock").gap(PANEL_GAP).h_full().min_h(0.0);
    for (index, column) in columns.into_iter().enumerate() {
        let pane_width = if narrow {
            phone_size[0]
        } else if index == 0 {
            space.primary
        } else {
            space.secondary
        };
        let mut lane = col()
            .key(format!("island-column-{index}"))
            .transition(Transition::none())
            .w(pane_width)
            .h_full()
            .min_h(0.0)
            .gap(PANEL_GAP);
        if narrow {
            // Reserve the bookmark row before moving the pane. Its title must
            // never pass under the incoming bookmarks.
            lane = lane.frame_motion(rune::Spring::NONE);
        }
        for (at, id) in column.into_iter().enumerate() {
            // A separate optical surface for each pane, including while two lanes are visible.
            let glass = 64 + (32 * index + at) as u32;
            let pane_height = sizes.as_ref().map(|sizes| sizes[index][at].height(space));
            let pane = if id == BOT {
                super::sidebar(s, k, narrow, pane_width)
            } else {
                let content =
                    widget_pane(s, k, id, [pane_width, pane_height.unwrap_or(space.height)]);
                if glance::expanding(s, id) {
                    let face = crate::theme::surface(col(), s, k, glass)
                        .w_full()
                        .h_full()
                        .min_h(0.0);
                    glance::flight(
                        s,
                        id,
                        face,
                        content,
                        pane_height.unwrap_or(phone_size[1]),
                        false,
                    )
                } else {
                    crate::theme::surface(content, s, k, glass)
                }
            };
            let target = id.to_owned();
            let cell = col()
                .key(format!("island-pane-{id}"))
                .min_h(MIN_HEIGHT)
                .hover_group()
                .on_focus_within_change(move |s: &mut State, inside, tx| {
                    if !inside {
                        focus_left(s, &target, tx);
                    }
                });
            let cell = if let Some(height) = pane_height {
                cell.h(height).child(pane)
            } else {
                // The outer pane slides. Its text arrives fully painted on the first frame.
                cell.grow(1.0).child(pane.instant_entrances()).transition(
                    super::motion::page_enter(if id == BOT { -12.0 } else { 12.0 }, 0.0),
                )
            };
            let cell = if glance::expanding(s, id) {
                cell.transition(Transition::none())
            } else {
                cell
            };
            let cell = cell.children(return_origin(s, id, false));
            lane = lane.child(gesture::lift(s, id, false, cell));
        }
        dock = dock.child(lane);
    }
    Some(dock)
}

/// A pane that leaves the window with the focus inside hands it to its bookmark. `focus_return`
/// would also take it from a pane that only moves to the other column.
fn focus_left(s: &mut State, id: &str, tx: &mut rune::Tx) {
    // A field that the same change gave the keyboard to keeps it. A message box that has just
    // come into the window does not count as one yet.
    if tx.text_focused()
        || tx.focus_within("composer-input")
        || columns(s).into_iter().flatten().any(|v| v == id)
    {
        return;
    }
    let chat = narrow(s) && s.selected.is_some();
    if !tx.focus_visible() || chat && id == BOT {
        // Nobody saw it, or a chat took the place of the list. Left on a neighbour, it would
        // turn the next space into a press.
        tx.blur();
        return;
    }
    // A narrow chat shows the bookmarks only with a preview, the page of the Bots never. A
    // deleted widget takes its own along.
    let bare = if chat {
        !glance::shown(s)
    } else if narrow(s) {
        on_bots_tab(s)
    } else {
        s.island_dock.collapsed || !visible_pane(s, id)
    };
    let key = if bare {
        glance::way_in(s).to_owned()
    } else {
        glance::bookmark_key(s, id)
    };
    tx.focus(key, true);
}

// A letter opened from the shelf can outlive its transient preview.
pub(super) fn mail_visible(s: &State, id: &str) -> bool {
    is_shown(s, id)
        || s.panel.as_deref() == Some(super::mail::CARD)
            && s.mail.card.as_deref() == Some(id)
            && visible_pane(s, id)
            && island(s, id).is_some_and(|p| p["kind"] == "mail")
            && s.mail.session == s.backend_session
}

pub(crate) fn requests(s: &State) -> Vec<(String, Request)> {
    if !s.ready {
        return Vec::new();
    }
    s.mail
        .card
        .as_deref()
        .filter(|id| mail_visible(s, id))
        .into_iter()
        .filter_map(|id| {
            let item = island(s, id)?;
            (item["kind"] == "mail")
                .then(|| super::mail::html_request(s, id))
                .flatten()
                .map(|request| (id.to_owned(), request))
        })
        .collect()
}

/// Headless scenes open a widget the way its bookmark does.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn fixture_show(s: &mut State, id: &str) {
    show(s, id);
}

pub(super) fn show_space(s: &mut State) {
    show(s, SPACE);
    if s.island_dock.space.get().narrow {
        super::stage::close(s);
        s.deselect_bot();
    }
}

pub(super) fn detached(s: &State, id: &str) -> bool {
    s.island_dock.window(id).is_some() && windows::allowed(s, id)
}

/// Only an explicit trip to chat or a different workbench raises the main window.
pub(super) fn show_workbench(s: &State, id: &str) {
    if !s.fixture && detached(s, id) {
        crate::desktop::return_to_window();
    }
}

pub(super) fn showing_body(s: &State, id: &str, main_visible: bool) -> bool {
    !s.island_dock
        .windows
        .get(id)
        .is_some_and(windows::WidgetWindow::compact)
        && foreground(s, id, main_visible)
}

pub(super) fn foreground(s: &State, id: &str, main_visible: bool) -> bool {
    s.island_dock.window(id).map_or(main_visible, |window| {
        !window.is_closed() && window.is_minimized() != Some(true)
    })
}

pub(crate) fn usage_widget_shown(s: &State) -> bool {
    usage_present(s) && showing_body(s, USAGE, true)
}

pub(crate) fn usage_present(s: &State) -> bool {
    detached(s, USAGE)
        || ((s.fixture || crate::desktop::shown())
            && s.island_dock
                .layout
                .columns
                .iter()
                .flatten()
                .any(|id| id == USAGE)
            && is_shown(s, USAGE))
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn release_usage_edge(s: &mut State, screen: (i32, i32), scale: f32, tx: &mut rune::Tx) {
    if !s.ready || !s.usage_edge || usage_present(s) {
        return;
    }
    let point = windows::desktop_point(screen, scale);
    s.usage_edge = false;
    if crate::desktop::shown()
        && windows::dock_requested(s, false, point, crate::desktop::main_placement)
    {
        if super::sidebar::on_bar(s, USAGE) {
            s.island_dock.layout.remove(USAGE);
        } else {
            show(s, USAGE);
        }
        sync(s);
    } else {
        windows::float_usage(s, screen, scale, tx);
    }
    tx.animated();
}

pub(in crate::view) fn set_usage_edge(s: &mut State, enabled: bool) {
    s.usage_edge = enabled;
    if enabled {
        windows::remove(s, USAGE);
        s.island_dock.layout.remove(USAGE);
        sync(s);
    }
}

fn park_usage_edge(s: &mut State, point: (f32, f32), tx: &mut rune::Tx) -> bool {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        use crate::desktop::edge;
        let board = s
            .panel_cache
            .get(&s.edge_limits())
            .filter(|board| !edge::visible_rings(board, &s.usage_edge_hidden).is_empty())
            .or_else(|| s.panel_cache.get(crate::model::USAGE_LIMITS));
        if edge::near_right(point)
            && board
                .is_some_and(|board| !edge::visible_rings(board, &s.usage_edge_hidden).is_empty())
        {
            set_usage_edge(s, true);
            edge::set_at(point.1);
            tx.animated();
            return true;
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = (s, point, tx);
    false
}

pub(crate) fn is_shown(s: &State, id: &str) -> bool {
    detached(s, id) || columns(s).iter().any(|column| column.contains(&id))
}

/// Opens the new-widget prompt dialog (first-party widgets remain available at custom-widget limit).
pub(super) fn open_new_widget(s: &mut State) {
    close_popup(s);
    s.error = None;
    s.island_dock.input = TextEdit::new("");
    // A touch keyboard would cover the choices before the reader asks to type.
    s.island_dock.input.focused = !narrow(s);
    s.island_dock.popup = Some(Popup::Add);
    // An admin may add the team Bots' connectors' widgets too: which are signed in.
    if s.hooks.session().is_team_admin(s) {
        s.dispatch(Action::ReadPanel(super::panels::connections::TEAM.into()));
    }
}

pub(super) fn minimize(s: &mut State, id: &str) {
    windows::remove(s, id);
    if id == COLLAB {
        s.collaboration_filter = None;
    } else if id == SPACE {
        s.space.exit_selection();
    } else if island(s, id).is_some_and(|item| item["kind"] == "mail") {
        s.mail.activate(Some(id.to_owned()));
        s.mail.ui.settings_page = false;
        s.mail.hide();
    }
    let space = s.island_dock.space.get();
    if !space.narrow {
        s.island_dock.layout.remove(id);
    } else if is_shown(s, id) {
        // Only this window turns away. Another device may have the pane open.
        s.island_dock.layout.show(BOT, space);
    }
    s.island_dock.feedback.remove(id);
    // Put away by hand, a pane that has just made room does not light up either.
    s.island_dock.gave_way = None;
    glance::fold(s, id);
}

/// Whether a menu or a dialog of the rail is open. A page that a reply opens can take the menu's
/// place, and `popup` then keeps what the menu was about.
fn popup_open(s: &State) -> bool {
    super::popout::menu_open(s, MENU) || dialog_size(s).is_some()
}

pub(crate) fn covers_content(s: &State) -> bool {
    popup_open(s)
        || s.island_dock.pulling.is_some()
        || s.island_dock.carry.is_some()
        // The sheet asking about a link stands over the whole window.
        || super::content::pending_link(s).is_some()
        // So does a right-click menu over a card.
        || s.context_menu.is_some()
        || super::context_menu::is_standard_open(s)
        // And the centered release-notes popup card + scrim.
        || super::update::news_visible(s)
}

pub(super) use gesture::{answer_handle, ends_drag as ends_answer_drag};

fn drag_header(s: &State, header: El, id: &str) -> El {
    if detached(s, id) {
        return windows::drag_header(header, id);
    }
    let header = if !narrow(s) && windows::allowed(s, id) {
        let target = id.to_owned();
        let session = s.backend_session;
        header.on_double_press(move |s: &mut State, tx: &mut rune::Tx| {
            if session == s.backend_session {
                windows::open(s, &target, tx);
            }
        })
    } else {
        header
    };
    gesture::bind(s, header, id, false)
}

pub(super) fn drop_indicator(s: &State, k: &Kit) -> Option<El> {
    // Every mark of a drag is a line in the accent.
    let mut k = k.clone();
    k.c.bg_accent = crate::theme::accent_line(&k, k.c.bg_accent);
    gesture::indicator(s, &k)
}

fn dockable(item: &Value) -> bool {
    item["kind"] == "mail"
        || item["kind"] == "reply"
        || super::widget::is_widget(item)
        || super::connector_widget::kind(item).is_some()
}

/// Every pane on screen, in dock order.
pub(super) fn shown_ids(s: &State) -> Vec<String> {
    columns(s)
        .into_iter()
        .flatten()
        .map(str::to_owned)
        .chain(
            s.island_dock
                .windows
                .keys()
                .filter(|id| detached(s, id))
                .cloned(),
        )
        .collect()
}

/// The chat beside the dock (in layout points), where a carried card or pane goes in as a
/// quote.
fn chat_target(s: &State, point: [f32; 2], right: f32) -> Option<[f32; 4]> {
    let space = s.island_dock.space.get();
    let rect = [
        right + PANEL_GAP,
        10.0,
        space.width - right - PANEL_GAP - 10.0,
        space.height - 20.0,
    ];
    (gesture::contains(rect, point) && !super::stage::covers(s, point)).then_some(rect)
}

/// Whether a window point (in layout points) is over that chat, and not over the Company card
/// floating on it.
pub fn over_chat(s: &State, point: [f32; 2]) -> bool {
    chat_target(s, point, s.island_dock.space.get().panel.left + width(s)).is_some()
}

/// The compact workbench has room for either a pane or chat, never both.
pub(super) fn phone_drop_rect(s: &State) -> [f32; 4] {
    let space = s.island_dock.space.get();
    [
        10.0,
        space.height - 64.0,
        (space.width - 20.0).max(0.0),
        56.0,
    ]
}

pub(super) fn over_drop_target(s: &State, point: [f32; 2]) -> bool {
    if narrow(s) {
        gesture::contains(phone_drop_rect(s), point)
    } else {
        over_chat(s, point)
    }
}

/// A file can land only on an actual, unobscured mailbox in this workbench.
pub(super) fn mail_at(s: &State, point: [f32; 2]) -> Option<&str> {
    if s.panel.is_some() || narrow(s) || covers_content(s) || super::stage::covers(s, point) {
        return None;
    }
    let space = s.island_dock.space.get();
    positioned(s, &columns(s))
        .into_iter()
        .flatten()
        .find_map(|pane| {
            let rect = [
                pane.box_.left,
                pane.box_.top,
                pane.box_.width(),
                pane.height(space),
            ];
            (gesture::contains(rect, point)
                && island(s, pane.id).is_some_and(|item| item["kind"] == "mail"))
            .then_some(pane.id)
        })
}

pub(crate) fn clip_content(s: &State, id: &str, rect: [f32; 4]) -> [f32; 4] {
    let columns = columns(s);
    let lanes = positioned(s, &columns);
    let Some(pane) = lanes.iter().flatten().find(|pane| pane.id == id) else {
        return [0.0; 4];
    };
    let zoom = crate::theme::zoom(s);
    let left = rect[0].max(pane.box_.left * zoom);
    let top = rect[1].max(pane.box_.top * zoom);
    let right = (rect[0] + rect[2]).min(pane.box_.right * zoom);
    let bottom =
        (rect[1] + rect[3]).min((s.island_dock.space.get().height - pane.box_.bottom) * zoom);
    [left, top, (right - left).max(0.0), (bottom - top).max(0.0)]
}

/// Preserve hidden slots until this device actually rearranges panes. A desktop
/// window or a reply only known to another device must not evict a visible pane.
fn free_hidden_slots(s: &mut State) {
    let pins = &s.replies.pins;
    let dock = &mut s.island_dock;
    dock.layout.retain(|id| {
        !dock.windows.contains_key(id)
            && (!id.starts_with("reply-") || pins.iter().any(|pin| pin["id"] == id))
    });
}

fn reveal(s: &mut State, id: &str) {
    let space = s.island_dock.space.get();
    if space.narrow {
        // Turning a page leaves the wide window alone: what it hides, and which pane is on top.
        s.island_dock.layout.show(id, space);
        return;
    }
    s.island_dock.collapsed = false;
    let mut gone = shown_ids(s);
    let hidden = !is_shown(s, id);
    let dock = &mut s.island_dock;
    let present = dock.layout.columns.iter().flatten().any(|open| open == id);
    if space.beside == 0 && dock.glance.saved.front.as_deref() != Some(id) {
        dock.glance.saved.front = Some(id.into());
        dock.layouts_revision = dock.layouts_revision.wrapping_add(1);
    }
    let highest = dock.visits.values().copied().max().unwrap_or_default();
    let visits = dock.visits.entry(id.to_owned()).or_default();
    // Where panes hide one another, the one drawn is the one with the most visits.
    let covered = hidden && (present || space.beside == 0);
    *visits = if covered { highest } else { *visits }.saturating_add(1);
    if !present {
        free_hidden_slots(s);
    }
    s.island_dock.layout.show(id, space);
    // Opening a second pane can consume the room an inline card had beside the first.
    if s.stage.open.is_some() && !s.popouts.has_stage() && columns(s).is_empty() {
        super::stage::close(s);
    }
    let shown = shown_ids(s);
    gone.retain(|open| !shown.contains(open));
    if !gone.is_empty() {
        let until = std::time::Instant::now() + Duration::from_secs(2);
        s.island_dock.gave_way = Some((gone, until));
    }
}

pub(crate) fn open_mail(s: &mut State, id: &str) {
    open_mail_at(s, id, None);
}

fn open_mail_at(s: &mut State, id: &str, saved: Option<(String, crate::mail_operations::Filter)>) {
    if !island(s, id).is_some_and(|item| item["kind"] == "mail") {
        return;
    }
    close_popup(s);
    if s.mail.current.as_deref() != Some(id) {
        s.mail.cancel_assistant();
    }
    s.mail.activate(Some(id.to_owned()));
    s.mail.ui.settings_page = false;
    if let Some((folder, filter)) = saved {
        s.mail.open_filter(folder, filter);
    } else if !s.mail.busy_for(id) {
        s.mail.open(id.to_owned());
    }
    if focus_detached(s, id) {
        return;
    }
    reveal(s, id);
    if s.island_dock.space.get().narrow {
        s.deselect_bot();
    }
}

/// The phone's Bot tab.
pub(super) fn show_bots(s: &mut State) {
    show(s, BOT)
}

/// The phone's widget tab: the collaborations while they have news, else the owner's first widget,
/// else the collaborations again. While there are none of either, it offers a new widget.
pub(super) fn show_widgets(s: &mut State) {
    if !on_bots_tab(s) {
        return;
    }
    if !detached(s, COLLAB) && super::sidebar::collaboration_has_news(s) {
        show(s, COLLAB);
        if !on_bots_tab(s) {
            return;
        }
    }
    let widgets = items(s)
        .into_iter()
        .map(|item| item.id.to_owned())
        .filter(|id| !matches!(id.as_str(), BOT | COLLAB | SPACE | USAGE) && !detached(s, id))
        .collect::<Vec<_>>();
    for id in widgets {
        show(s, &id);
        if is_shown(s, &id) {
            return;
        }
    }
    show(s, COLLAB);
    if !s.bots.iter().any(super::sidebar::listed_room) {
        open_new_widget(s);
    }
}

fn focus_detached(s: &mut State, id: &str) -> bool {
    if let Some(window) = s
        .island_dock
        .window(id)
        .filter(|w| !w.is_closed() && windows::allowed(s, id))
    {
        if s.island_dock.windows[id].compact() {
            s.island_dock.expand_pending = Some(window.key().to_owned());
        } else {
            window.focus();
        }
        return true;
    }
    false
}

pub(crate) fn show(s: &mut State, id: &str) {
    if id == USAGE {
        if (narrow(s) || !visible_pane(s, id)) && !detached(s, id) {
            s.open_usage();
            return;
        }
        if s.panel.as_deref() == Some("usage") {
            s.panel = None;
        }
        super::panels::usage::open_widget(s);
    }
    s.island_dock.flyout = None;
    close_popup(s);
    if s.stage.open.is_some() && !s.popouts.has_stage() && (narrow(s) || columns(s).is_empty()) {
        super::stage::close(s);
    }
    if focus_detached(s, id) {
        return;
    }
    if matches!(id, BOT | COLLAB | SPACE | USAGE) {
        if id == COLLAB && narrow(s) && s.selected.is_some() {
            s.deselect_bot();
        }
        reveal(s, id);
        return;
    }
    let Some(item) = island(s, id).filter(|item| super::connector_widget::visible(s, item)) else {
        return;
    };
    if item["kind"] == "mail" {
        open_mail(s, id);
    } else if super::connector_widget::kind(item).is_some() {
        reveal(s, id);
        if narrow(s) && s.selected.is_some() {
            s.deselect_bot();
        }
        super::connector_widget::read(s);
    } else if item["kind"] == "reply" || super::widget::is_widget(item) {
        reveal(s, id);
        // A phone shows the conversation instead of the dock. Only an explicit open
        // leaves the chat here (open_saved never opens a new widget on a phone).
        if narrow(s) && s.selected.is_some() {
            s.deselect_bot();
        }
    }
}

pub(crate) fn sync(s: &mut State) {
    // The arrangement belongs to all of the owner's devices. A narrow window turns pages of
    // its own, so it never tidies what a computer has open.
    let narrow = narrow(s);
    if s.bots_loaded && !s.snapshot_preview && s.ready {
        for id in s.replies.retain_access(&s.bots) {
            if !narrow {
                s.island_dock.layout.remove(&id);
            }
        }
    }
    // What a button said belongs to its pin and goes with it.
    if let Some((id, _)) = &s.replies.failed
        && !s.replies.pins.iter().any(|pin| pin["id"] == id.as_str())
    {
        s.replies.failed = None;
    }
    windows::sync(s);
    let islands = || s.islands.iter().chain(&s.replies.pins);
    // The layout is shared by the account's devices and a pinned reply is kept by one of
    // them. Its place stays for that device; here it is simply not drawn.
    // Known limit: a pin whose device is gone keeps its place, at most 64 a device.
    if !narrow {
        s.island_dock.layout.retain(|id| {
            matches!(id, BOT | COLLAB | SPACE | USAGE)
                || (id.starts_with("reply-") && !islands().any(|item| item["id"] == id))
                || islands().any(|item| item["id"] == id && dockable(item))
        });
    }
    let exists = |id: &str| {
        matches!(id, BOT | COLLAB | SPACE | USAGE) || islands().any(|item| item["id"] == id)
    };
    s.island_dock.visits.retain(|id, _| exists(id));
    s.island_dock.fresh.retain(|id| exists(id));
    s.island_dock.drag_rects.retain(|id, _| exists(id));
    if matches!(&s.island_dock.popup, Some(Popup::Bookmark { id, menu, .. }) if
        (!exists(id) && glance::link(s,id).is_none()) || (*menu != Menu::Actions && glance::saved_name(s, id).is_none() && island(s, id).is_none_or(super::connector_widget::read_only)))
    {
        close_popup(s);
    }
    // A connector's widget opens once the list has it, as a new mailbox does. While the owner is
    // busy with the dock it stays a bookmark: opening it would close a dialog with its words.
    if let Some(kind) = s.connector_widgets.adding.clone()
        && let Some(id) = s
            .islands
            .iter()
            .find(|item| item["kind"] == kind.as_str())
            .and_then(|item| item["id"].as_str())
            .map(str::to_owned)
    {
        s.connector_widgets.adding = None;
        if covers_content(s) {
            s.island_dock.fresh.insert(id);
        } else {
            show(s, &id);
        }
    }
    super::connector_widget::read(s);
    if s.ready && s.mail.session.is_some() && s.panel.as_deref() != Some("mail") {
        let mut shown = shown_ids(s);
        if !crate::desktop::shown() {
            shown.retain(|id| foreground(s, id, false));
        } else {
            for id in glance::mail_panes(s) {
                if !shown.contains(&id) {
                    shown.push(id);
                }
            }
        }
        for id in &shown {
            if s.mail.current.as_ref() != Some(id) && s.mail.boxes.contains_key(id) {
                s.mail.refresh_changed(id);
            }
        }
        let missing = shown
            .iter()
            .map(String::as_str)
            .filter(|id| island(s, id).is_some_and(|item| item["kind"] == "mail"))
            .filter(|id| {
                s.mail
                    .boxes
                    .get(*id)
                    .is_none_or(|b| b.status.is_none() || b.needs_refresh)
            })
            .filter(|id| {
                !s.mail.busy_for(id) && s.mail.ui_for(id).is_none_or(|ui| ui.error.is_none())
            })
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let previous = s.mail.current.clone();
        for id in missing
            .into_iter()
            .take(8usize.saturating_sub(s.mail.actions.len()))
        {
            s.mail.activate(Some(id.clone()));
            s.mail.ui.settings_page = false;
            s.mail.open(id);
        }
        s.mail.activate(previous);
    }
}

/// The widgets Bots saved since the last list, new or changed.
pub(crate) fn saved(before: &[Value], after: &[Value]) -> Vec<String> {
    let saved = after.iter().filter(|item| {
        super::widget::is_widget(item)
            && !before
                .iter()
                .any(|old| old["id"] == item["id"] && old["version"] == item["version"])
    });
    saved
        .filter_map(|item| item["id"].as_str().map(str::to_owned))
        .collect()
}

/// Opens what the Bot of the open chat just saved beside that chat and the first pane. Where it
/// would have to cover one of them, or while the owner is busy with the dock, it stays a bookmark.
pub(crate) fn open_saved(s: &mut State, id: &str) {
    let bot = island(s, id).and_then(|item| item["bot_id"].as_str());
    if bot.is_none() || bot != s.selected.as_deref() {
        return;
    }
    let space = s.island_dock.space.get();
    let room = space.beside > 0
        && (!s.chat_side
            || super::chat_side::fits_beside_chat(
                space.width,
                space.panel.right + PANEL_GAP + space.secondary,
                super::chat_side::width(s),
            ));
    if room
        && !s.island_dock.collapsed
        && !super::popout::covers_main(s)
        && !covers_content(s)
        && !is_shown(s, id)
    {
        show(s, id);
    }
}

/// What Bots just saved and is still not on screen gets a mark on its bookmark.
pub(crate) fn mark_saved(s: &mut State, saved: Vec<String>) {
    s.island_dock.fresh.extend(saved);
    forget_seen(s);
}

/// A widget on screen is not new any more, whichever way it got there.
fn forget_seen(s: &mut State) -> bool {
    let mut fresh = std::mem::take(&mut s.island_dock.fresh);
    let marked = fresh.len();
    fresh.retain(|id| !is_shown(s, id) || !showing_body(s, id, true));
    let changed = fresh.len() < marked;
    s.island_dock.fresh = fresh;
    changed
}

pub(crate) fn reset(s: &mut State) {
    s.popouts = Default::default();
    close_popup(s);
    edge_peek::dismiss(s);
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        s.island_dock.usage_wheel = 0.;
    }
    s.island_dock.close_windows();
    s.island_dock.pulling = None;
    s.island_dock.carry = None;
    s.island_dock.flyout = None;
    s.island_dock.feedback.clear();
    s.island_dock.layouts.clear();
    s.island_dock.glance = Default::default();
    s.island_dock.layouts_revision = s.island_dock.layouts_revision.wrapping_add(1);
    s.island_dock.collapsed = false;
}

fn manage(s: &mut State, id: &str) {
    if island(s, id).is_some()
        || glance::link(s, id).is_some()
        || id == USAGE
        || id == COLLAB
        || (!narrow(s) && matches!(id, SPACE | BOT))
        || (id == SPACE && glance::has_folders(s))
    {
        close_popup(s);
        s.error = None;
        s.island_dock.popup = Some(Popup::Bookmark {
            id: id.into(),
            session: s.backend_session,
            menu: Menu::Actions,
            from_header: false,
        });
    }
}

/// The panel a bookmark's Menu opens under; `bookmark_menu` draws it.
pub(crate) const MENU: &str = "island-menu";

/// A right-click (or the phone's "…") on a bookmark: its Menu, at the pointer.
pub(super) fn open_menu(s: &mut State, id: &str, at: Option<rune::PointerPress>) {
    manage(s, id);
    if s.island_dock.popup.is_some() {
        s.panel = Some(MENU.into());
        s.menu_at = at.map(|p| [p.x, p.y]);
    }
}

/// All expanded widgets keep the same trailing controls and drag surface.
pub(super) fn header(key: &str) -> El {
    row()
        .key(key)
        .w_full()
        .min_h(36.)
        .center_y()
        .gap(2.)
        .pl(12.)
        .pr(6.)
        .pt(6.)
        .pb(4.)
}

pub(super) fn key_size(s: &State, id: &str) -> f32 {
    if narrow(s) && !detached(s, id) {
        32.
    } else {
        28.
    }
}

pub(super) fn more_anchor(id: &str) -> String {
    format!("island-more-{id}")
}

fn has_header_menu(s: &State, id: &str) -> bool {
    detached(s, id) || island(s, id).is_some_and(|item| !super::connector_widget::read_only(item))
}

fn header_menu_open_for(s: &State, id: &str) -> bool {
    (s.panel.as_deref() == Some(MENU) && menu_widget(s) == Some(id))
        || (matches!(
            s.panel.as_deref(),
            Some(super::connector_widget::MENU | super::connector_widget::TEAM_MENU)
        ) && super::connector_widget::menu_widget(s) == Some(id))
        || (id == BOT && s.panel.as_deref() == Some("bot-add"))
        || (id == SPACE && s.panel.as_deref() == Some(super::space::ADD))
}

pub(super) fn header_actions(
    s: &State,
    k: &Kit,
    id: &str,
    header_key: &str,
    mut head: El,
    extra_chrome: Option<El>,
    minimize_key: impl Into<String>,
) -> El {
    let desktop = detached(s, id);
    let size = key_size(s, id);
    let has_menu = has_header_menu(s, id);
    let can_context_menu = has_menu || (!narrow(s) && windows::allowed(s, id));
    if can_context_menu {
        let target = id.to_owned();
        head = head.on_secondary_press(move |s: &mut State, at, _| {
            open_header_menu(s, &target);
            s.menu_at = Some([at.x, at.y]);
        });
    }
    if has_menu || extra_chrome.is_some() {
        let keep_chrome = narrow(s) || header_menu_open_for(s, id);
        let mut chrome = row()
            .key(format!("island-chrome-{id}"))
            .center_y()
            .gap(2.)
            .group_opacity(if keep_chrome { 1.0 } else { 0.0 }, 1.0)
            .group_focus_within(header_key)
            .children(extra_chrome);
        if has_menu {
            let key = more_anchor(id);
            s.motion.mark_mounted_anchor(&key);
            let target = id.to_owned();
            chrome = chrome.child(icon_button(
                key,
                tr("更多操作"),
                &icons::DOTS,
                size,
                k,
                move |s| open_header_menu(s, &target),
            ));
        }
        head = head.child(chrome);
    }
    // The narrow Bot tab is a full page. Every collapsible pane keeps its minimize key visible.
    if desktop || id != BOT || !narrow(s) {
        let target = id.to_owned();
        head = head.child(super::icon_key::icon_key_tx(
            minimize_key,
            tr("最小化"),
            &icons::MINIMIZE2,
            size,
            k,
            super::icon_key::Look::default().disabled(!desktop && s.mail.busy_for(id)),
            move |s, tx| {
                if desktop {
                    windows::shrink(s, tx);
                } else {
                    // The next press on its bookmark is no second click.
                    s.island_dock.glance.pressed = None;
                    minimize(s, &target);
                }
            },
        ));
    }
    drag_header(s, head, id)
}

fn open_header_menu(s: &mut State, id: &str) {
    if s.panel.as_deref() == Some(MENU)
        && matches!(
            &s.island_dock.popup,
            Some(Popup::Bookmark {
                id: open,
                menu: Menu::Actions,
                from_header: true,
                ..
            }) if open == id
        )
    {
        s.panel = None;
        s.menu_at = None;
        close_popup(s);
        return;
    }
    if matches!(id, USAGE | SPACE | BOT | COLLAB) || island(s, id).is_some() || detached(s, id) {
        close_popup(s);
        s.error = None;
        s.island_dock.popup = Some(Popup::Bookmark {
            id: id.into(),
            session: s.backend_session,
            menu: Menu::Actions,
            from_header: true,
        });
        s.panel = Some(MENU.into());
        s.menu_at = None;
    }
}

/// Header buttons move with their pane. The workbench bookmark stays on the workbench.
pub(super) fn menu_widget(s: &State) -> Option<&str> {
    match &s.island_dock.popup {
        Some(Popup::Bookmark {
            id,
            from_header: true,
            ..
        }) => Some(id),
        _ => None,
    }
}

pub(super) fn menu_window<'a>(s: &'a State, id: &str) -> Option<&'a str> {
    // Keep the anchor until removal dismisses its menu, even on a native close.
    s.island_dock.window(id).map(rune::WindowHandle::key)
}

/// The control whose Menu is open, which takes focus back when it closes.
pub(super) fn menu_trigger(s: &State) -> Option<String> {
    match &s.island_dock.popup {
        Some(Popup::Bookmark {
            id,
            from_header: true,
            ..
        }) => has_header_menu(s, id).then(|| more_anchor(id)),
        Some(Popup::Bookmark { id, .. }) => Some(glance::bookmark_key(s, id)),
        _ => None,
    }
}

/// Keep widget actions, window placement and destructive commands in separate groups.
/// Bookmark ordering and shelf layout commands belong to the shelf.
pub(super) fn bookmark_menu(s: &State) -> Option<super::menu::Menu> {
    let Some(Popup::Bookmark {
        id,
        menu: Menu::Actions,
        from_header,
        ..
    }) = &s.island_dock.popup
    else {
        return None;
    };
    let from_header = *from_header;
    let desktop = from_header && detached(s, id);
    let compact = from_header && !desktop && narrow(s);
    let stack = glance::stack_menu(s, id);
    let mut window = super::menu::Menu::new(256.);
    if desktop {
        if has_status(s, id) {
            window = window.item_tx("widget-island", tr("灵动岛"), windows::show_island);
        }
        window = window.item_tx("widget-dock", tr("放回侧边栏"), windows::dock_current);
    } else if !narrow(s) && !detached(s, id) && windows::allowed(s, id) {
        let target = id.clone();
        let session = s.backend_session;
        window = window.item_tx(
            "island-popout",
            tr("在新窗口中打开"),
            move |s: &mut State, tx| {
                if s.backend_session != session {
                    return;
                }
                let keyboard = tx.focus_visible();
                super::panels::close(s);
                windows::open(s, &target, tx);
                if keyboard {
                    tx.focus(glance::bookmark_key(s, &target), true);
                }
            },
        );
    } else if detached(s, id) {
        let target = id.clone();
        window = window.item("widget-dock", tr("放回侧边栏"), move |s| {
            super::panels::close(s);
            windows::dock(s, &target);
        });
    }
    let layouts = |list: super::menu::Menu| {
        if narrow(s) || from_header {
            return list;
        }
        let mut group =
            super::menu::Menu::new(256.).item("island-layouts", tr("挂件布局"), |s| {
                super::panels::close(s);
                open_layouts(s);
            });
        if !s.island_dock.collapsed {
            group = group.item("island-collapse-all", tr("收起全部挂件"), |s| {
                super::panels::close(s);
                collapse(s);
                sync(s);
            });
        }
        list.group(group)
    };
    if from_header && matches!(id.as_str(), BOT | COLLAB | SPACE | USAGE) {
        return Some(window);
    }
    if matches!(id.as_str(), BOT | COLLAB) {
        let mut list = super::menu::Menu::new(256.0);
        if sort_to(s, id, -1).is_some() {
            let target = id.clone();
            list = list.item("island-earlier", tr("向前移动"), move |s| {
                super::panels::close(s);
                move_bookmark(s, &target, -1);
                close_popup(s);
            });
        }
        if sort_to(s, id, 1).is_some() {
            let target = id.clone();
            list = list.item("island-later", tr("向后移动"), move |s| {
                super::panels::close(s);
                move_bookmark(s, &target, 1);
                close_popup(s);
            });
        }
        return Some(layouts(list.group(window)));
    }
    if stack || matches!(id.as_str(), USAGE | SPACE) || glance::link(s, id).is_some() {
        let list = glance::menu(s, id, super::menu::Menu::new(256.0));
        // A stack stays on the rail: no window for one of its members.
        return Some(layouts(if stack { list } else { list.group(window) }));
    }
    let item = island(s, id)?;
    let blocked = s.busy || !s.ready;
    let pinned = item["pinned"] == true;
    let mail = item["kind"] == "mail";
    let reply = item["kind"] == "reply";
    let page = item["kind"].is_null();
    // Each row closes the menu first; a row that leads on opens its dialog over the dock.
    let pick = |f: fn(&mut State, &str)| {
        let id = id.clone();
        move |s: &mut State| {
            s.panel = None;
            s.menu_at = None;
            f(s, &id)
        }
    };
    // Fit the longest localized action at maximum text size. The menu still measures
    // its rows and only grows to this limit when needed.
    let mut list = super::menu::Menu::new(368.0);
    if from_header && let Some(kind) = super::connector_widget::kind(item) {
        list = list
            .item(format!("island-refresh-{id}"), tr("刷新"), move |s| {
                super::panels::close(s);
                super::connector_widget::manual_refresh(s, kind);
            })
            .disabled(!s.ready);
    } else if from_header && let Some(enabled) = super::widget::refresh_enabled(s, id) {
        list = list
            .item(
                format!("island-refresh-{id}"),
                tr("刷新"),
                pick(|s, id| {
                    close_popup(s);
                    super::widget::refresh_sources(s, id);
                }),
            )
            .disabled(!enabled);
    }
    if !from_header || compact {
        list = glance::menu(s, id, list);
    }
    if super::connector_widget::read_only(item) {
        return Some(layouts(list.group(window)));
    }
    if from_header
        && let Some(kind) = super::connector_widget::kind(item)
        && super::connector_widget::app(kind) == "github"
    {
        list = list
            .item(
                format!("island-repositories-{id}"),
                tr("选择仓库"),
                move |s| {
                    super::panels::close(s);
                    super::connector_widget::open_menu(s, kind);
                },
            )
            .trailing(&icons::CHEVRON_RIGHT)
            .disabled(!s.ready);
    }
    if page {
        list = list
            .item("island-ask", tr("让 AI 改"), pick(open_ask))
            .disabled(blocked);
    }
    let settings = super::menu::Menu::new(368.)
        .item(
            "island-rename",
            tr("重命名"),
            pick(|s, id| edit(s, id, Menu::Rename)),
        )
        .disabled(blocked)
        .item(
            "island-icon",
            tr("更换图标"),
            pick(|s, id| edit(s, id, Menu::Icon)),
        )
        .disabled(blocked)
        .item(
            "island-pin",
            tr(if pinned { "取消置顶" } else { "置顶" }),
            pick(|s, id| {
                let pinned = island(s, id).is_some_and(|item| item["pinned"] == true);
                mutate(
                    s,
                    id,
                    Menu::Actions,
                    Action::EditIsland {
                        id: id.into(),
                        changes: serde_json::json!({"pinned": !pinned}),
                    },
                );
                close_popup(s);
            }),
        )
        .disabled(blocked);
    list = layouts(list.group(settings).group(window));
    if mail && from_header {
        list = super::mail::header_menu(s, id, list);
    }
    list = list.sep();
    if page {
        list = list
            .item(
                "island-clear",
                tr("清空内容"),
                pick(|s, id| edit(s, id, Menu::Clear)),
            )
            .disabled(blocked);
    }
    list = list.item(
        "island-delete",
        tr(if reply {
            // A pinned reply is still in the chat: this takes back the pin, nothing more.
            "取消固定"
        } else {
            "删除"
        }),
        pick(|s, id| {
            let mail = island(s, id).is_some_and(|item| item["kind"] == "mail");
            if mail {
                // It signs out as well, so the mailbox asks its own question.
                super::mail::delete_mailbox(s, id);
                close_popup(s);
            } else {
                edit(s, id, Menu::Delete);
            }
        }),
    );
    if !reply {
        list = list.danger();
    }
    let busy = mail && (s.mail.busy_for(id) || s.mail.session.is_none());
    Some(list.disabled(blocked || busy))
}

// A pinned Space or Usage shortcut lives below Add. It must not take a second slot in the list or its sort order.
fn pinned_space(s: &State, id: &str) -> bool {
    id == SPACE && !narrow(s) && super::sidebar::on_bar(s, SPACE)
}

fn pinned_usage(s: &State, id: &str) -> bool {
    id == USAGE && !narrow(s) && super::sidebar::on_bar(s, USAGE)
}

// Phones already have a Bot tab. Desktop shows the bookmark only without an inline Bot pane.
fn shelf_bookmarks<'a>(s: &'a State, narrow: bool, shown: &[Vec<&str>]) -> Vec<Bookmark<'a>> {
    let mut visible = glance::bookmarks(s);
    if narrow || shown.iter().any(|ids| ids.contains(&BOT)) {
        visible.retain(|item| item.id != BOT);
    }
    visible
}

/// The bookmark `id` would take the place of, moved `offset` keys along its own partition.
fn sort_to(s: &State, id: &str, offset: isize) -> Option<(String, bool)> {
    let visible = shelf_bookmarks(s, narrow(s), &columns(s));
    let from = visible.iter().position(|item| item.id == id)?;
    let to = from.saturating_add_signed(offset).min(visible.len() - 1);
    (to != from && visible[from].pinned == visible[to].pinned)
        .then(|| (visible[to].id.to_owned(), to > from))
}

fn move_bookmark(s: &mut State, id: &str, offset: isize) {
    let Some((target, _)) = sort_to(s, id, offset) else {
        return;
    };
    // Move by visible slot, even if two stacks' members were interleaved before grouping.
    let mut groups = glance::sort_groups(s);
    let Some(from) = groups.iter().position(|group| group[0].id == id) else {
        return;
    };
    let Some(to) = groups.iter().position(|group| group[0].id == target) else {
        return;
    };
    let moved = groups.remove(from);
    groups.insert(to, moved);

    // A pinned widget can have unpinned folder or repository bookmarks in its stack.
    let mut rows = groups.into_iter().flatten().collect::<Vec<_>>();
    rows.sort_by_key(|item| !item.pinned);
    let mut order = rows
        .into_iter()
        .map(|item| item.id.to_owned())
        .collect::<Vec<_>>();
    if pinned_space(s, SPACE) && !order.iter().any(|id| id == SPACE) {
        order.push(SPACE.into());
    }
    for existing in &s.island_dock.order {
        if !order.iter().any(|id| id == existing) {
            order.push(existing.clone());
        }
    }
    s.island_dock.order = order;
}

pub(super) fn heading_mark(s: &State, k: &Kit, id: &str) -> Option<El> {
    if detached(s, id) {
        return None;
    }
    pane_bookmark(s, id).map(|item| bookmark_mark(s, k, &item, 16.0).mr(4.0).a11y_hidden())
}

fn bookmark_mark(_s: &State, k: &Kit, item: &Bookmark<'_>, size: f32) -> El {
    match item.id {
        id if id == SPACE
            || matches!(
                glance::link(_s, id).map(|l| &l.target),
                Some(glance::Destination::Folder { .. })
            ) =>
        {
            rune::icon(&super::panels::icons::FOLDER, size)
                .color(k.c.text_base)
                .group_color(k.c.text_accent)
        }
        USAGE => super::panels::usage::widget_mark(_s, k, size),
        COLLAB => rune::icon(&icons::USERS, size)
            .color(k.c.text_base)
            .group_color(k.c.text_accent),
        BOT => rune::icon(&super::panels::icons::BOT, size)
            .color(k.c.text_base)
            .group_color(k.c.text_accent),
        _ if item.emoji.is_empty()
            && let Some(kind) = item.connector =>
        {
            super::panels::connections::brand_mark_sized(
                super::connector_widget::app(kind),
                size,
                k,
            )
        }
        _ if item.emoji.is_empty() => rune::icon(
            if item.mail {
                &super::panels::icons::MAIL
            } else {
                &icons::LAYOUT_DASHBOARD
            },
            size,
        )
        .color(k.c.text_base)
        .group_color(k.c.text_accent),
        _ => text(item.emoji)
            .font(font(k, size, 400.0))
            .color(k.c.text_muted),
    }
}

/// Only visually identical bookmarks need an extra cue. Include open panes so
/// opening a sibling or sorting the rail never changes the remaining initials.
fn bookmark_initials<'a>(items: &[Bookmark<'a>]) -> HashMap<&'a str, String> {
    let mut groups = Vec::with_capacity(items.len());
    for item in items
        .iter()
        .filter(|row| !matches!(row.id, BOT | COLLAB | SPACE | USAGE))
    {
        let icon = match item.emoji {
            "" if item.mail => "mail",
            "" => item
                .connector
                .map(super::connector_widget::app)
                .unwrap_or("widget"),
            emoji => emoji,
        };
        let scope = item.connector.map(super::connector_widget::team);
        let initial = item
            .name
            .chars()
            .find(|c| c.is_alphabetic())
            .map(|c| c.to_ascii_uppercase());
        groups.push(((icon, scope), initial, item.name.as_str(), item.id));
    }
    groups.sort_unstable();
    let mut marks = HashMap::new();
    for group in groups
        .chunk_by(|a, b| a.0 == b.0)
        .filter(|group| group.len() > 1)
    {
        let mut number = 0;
        for peers in group.chunk_by(|a, b| a.1 == b.1) {
            for &(_, initial, _, id) in peers {
                let mark = match initial {
                    Some(c) if peers.len() == 1 => c.to_string(),
                    _ => {
                        number += 1;
                        number.to_string()
                    }
                };
                marks.insert(id, mark);
            }
        }
    }
    marks
}

/// Replace a generic grid with its monogram. Keep a real icon or chosen
/// emoji visible and put the cue in its corner, separate from unread counts.
fn desktop_mark(
    s: &State,
    k: &Kit,
    item: &Bookmark<'_>,
    size: f32,
    initial: Option<String>,
) -> (El, Option<El>) {
    let icon = || bookmark_mark(s, k, item, size).font(crate::theme::ui(size, 400.0));
    let Some(letter) = initial else {
        return (icon(), None);
    };
    let placeholder = item.emoji.is_empty() && !item.mail && item.connector.is_none();
    let unit = size / 15.0;
    let (side, size, weight) = if placeholder {
        (16.0 * unit, 11.0 * unit, 600.0)
    } else {
        (12.0 * unit, 9.5 * unit, 650.0)
    };
    let size = match letter.chars().count() {
        1 => size,
        2 => size - 1.5,
        digits => side * 1.4 / digits as f32,
    };
    let cue = el()
        .key("initial")
        .size(side, side)
        .center()
        .a11y_hidden()
        .child(
            text(letter)
                .font(crate::theme::ui(size, weight))
                .color(k.c.text_base)
                .group_color(k.c.text_accent),
        );
    if placeholder {
        (
            cue.radius(crate::theme::radius::XS)
                .fill(k.c.text_base.alpha(0.08)),
            None,
        )
    } else {
        let corner = cue
            .absolute(
                if rail_width(s) == STEP {
                    STEP - side - 2.
                } else {
                    COLUMN - side
                },
                STEP - side - 2.0,
            )
            .radius(crate::theme::radius::PILL)
            .fill(crate::theme::sheet(s, k));
        (icon(), Some(corner))
    }
}

// Two inward curves join the active bookmark to the card on its left.
fn linked_tab(k: &Kit, rail: f32) -> El {
    let tip = rail - 3.0;
    let path = rune::Path::new()
        .move_to([0., 0.])
        .cubic_to([0., 6.], [3., 8.], [9., 8.])
        .line_to([tip - 10., 8.])
        .cubic_to([tip - 3., 8.], [tip, 11.], [tip, 18.])
        .line_to([tip, 22.])
        .cubic_to([tip, 29.], [tip - 3., 32.], [tip - 10., 32.])
        .line_to([9., 32.])
        .cubic_to([3., 32.], [0., 34.], [0., 40.])
        .close();
    rune::canvas(rune::Shape::new().fill_path(&path, k.c.bg_accent.alpha(0.17)))
        .key("linked-tab")
        .absolute(0., -4.)
        .size(rail, STEP + 8.)
        .paint_order(-1)
        .inert()
        .a11y_hidden()
        .matched("active-glance-tab")
        .matched_in_place()
        .matched_motion(TAB_GLIDE)
}

fn open_tab(k: &Kit) -> El {
    el().key("open-pane")
        .absolute(0.0, 6.0)
        .size(3.0, 20.0)
        .radius(crate::theme::radius::PILL)
        // With Increase contrast on, the accent itself may be too faint for a line.
        .fill(if k.is_increased_contrast() {
            k.c.border_focus
        } else {
            k.c.bg_accent
        })
        .inert()
}

/// A pinned shortcut shows its open pane as a bookmark does. `rail_key` already joins the one
/// whose preview was expanded.
pub(super) fn mark_open(s: &State, k: &Kit, key: El, id: &str) -> El {
    let open = columns(s).iter().any(|column| column.contains(&id)) || glance::active(s, id);
    if open && glance::linked(s) != Some(id) {
        key.child(open_tab(k))
    } else {
        key
    }
}

fn tab_close() -> Spring {
    Spring::from_motion(0.21, 0.08)
}

// The usage card is anchored to the expanded tab. Keep it still while the pointer
// is over the card, even after the tab's own hover has ended.
fn expanded_tab(s: &State) -> Option<&str> {
    s.island_dock
        .flyout
        .as_deref()
        .or((s.usage.peek && s.panel.is_none()).then_some("usage-entry"))
}

// Match only the glyph. The workbench, hit targets and native content remain
// in their own layers. Rune uses the final scrolled slot and the window zoom.
fn return_key(s: &State, id: &str) -> String {
    let group = glance::group(s, id);
    format!(
        "return-{:?}-{}-{}",
        s.backend_session,
        group.is_some(),
        group.unwrap_or(id)
    )
}

fn return_origin(s: &State, id: &str, preview: bool) -> Option<El> {
    if s.motion.reduced_motion() || !glance::return_origin_visible(s, id, preview) {
        return None;
    }
    Some(
        el().key(format!("return-from-{id}"))
            .size(28.0, 28.0)
            .pin(None, Some(8.0), Some(8.0), None)
            .inert()
            .a11y_hidden()
            .transition(Transition::none())
            .matched(return_key(s, id))
            .matched_motion(rune::Anim::INSTANT),
    )
}

fn returning(s: &State, id: &str, mark: El, open: bool) -> El {
    if s.motion.reduced_motion() {
        return mark;
    }
    if open {
        return el()
            .key("active-glyph")
            .size(16.0, 16.0)
            .center()
            .inert()
            .child(mark);
    }
    let mark = if island(s, id)
        .is_some_and(|p| p["kind"] == "mail" || super::connector_widget::kind(p).is_some())
    {
        mark.key(format!("return-slot-{id}"))
    } else {
        mark
    };
    mark.transition(Transition::none())
        .matched(return_key(s, id))
        .matched_motion(rune::Curve::tween(
            0.34,
            rune::Easing::cubic(0.25, 0.74, 0.24, 1.0),
        ))
}

fn preview_allowed(s: &State, tx: &rune::Tx) -> bool {
    !tx.pressing()
        && !super::popout::covers_main(s)
        && !popup_open(s)
        && s.island_dock.carry.is_none()
}

/// Keep the hit target independent of the spring, including at the tip of a moving tab.
pub(super) fn rail_key(
    s: &State,
    k: &Kit,
    key: &str,
    name: &str,
    mark: El,
    corner: Option<El>,
    markers: impl IntoIterator<Item = El>,
) -> El {
    let shortcut = match key {
        "space-entry" => Some(SPACE),
        "usage-entry" => Some(USAGE),
        _ => None,
    };
    let mark = if let Some(id) = shortcut {
        returning(s, id, mark, is_shown(s, id) || glance::fixed(s, id))
    } else {
        mark
    };
    let active = expanded_tab(s);
    // An open preview or list has its own caption, and its rows lie where a name opens.
    let expanded = active == Some(key) && (narrow(s) || !glance::shown(s));
    let style = font(k, 12.0, 500.0);
    // Only shape the active name. The rail always owns the icon and status.
    let reach = if expanded {
        let (label, _) = rune::text::measure(name, &[], style, None);
        label.ceil().min(MAX_LABEL) + 2.0 * LABEL_PAD
    } else {
        0.0
    };
    let rail = rail_width(s);
    let compact = rail == STEP;
    let width = rail + reach;
    let open = Spring::from_motion(0.29, 0.4);
    let close = tab_close();
    let reduced = s.motion.reduced_motion();
    // Hover styling responds immediately, independent of the title's dwell time.
    let spring = if expanded {
        open
    } else if active.is_none() {
        close
    } else {
        Spring::NONE
    };
    let contents = if reduced {
        rune::Anim::INSTANT
    } else {
        spring.into()
    };
    // A lifted bookmark already has its own floating surface.
    let joined = expanded && !s.island_dock.carry.as_ref().is_some_and(|drag| drag.moved);
    let slide = if reduced {
        Transition::none()
    } else {
        // Entry inherits the workbench scale. Exit travels in window coordinates.
        Transition::asymmetric(
            Transition::offset(-reach, 0.0),
            Transition::offset(-reach * crate::theme::zoom(s), 0.0),
        )
        .fade_last(0.01)
        .springs(rune::SpringPair::new(open, close))
    };
    // The lens melts the tab into the rail; the outline it gets without one would run across it.
    let join = if crate::theme::system_opaque(s) {
        rail
    } else {
        rail - TAB_OVERLAP
    };
    let face = row()
        .key("face")
        .absolute(0.0, 0.0)
        .size(width, STEP)
        .animated_changes()
        .motion(spring)
        // Only the tongue of the glass travels between rows. Keep it behind
        // the icons and hand its on-screen position to the compositor.
        .child(
            el().key("track")
                .absolute(join, 0.0)
                .size(TAB_REACH + TAB_OVERLAP, STEP)
                .clip_x()
                .inert()
                .a11y_hidden()
                .children(joined.then(|| {
                    crate::theme::tab_sheet(el().key("extension"), s, k)
                        .size(width - join, STEP)
                        .radius(crate::theme::glass_radius(s))
                        .matched("island-shelf-tab")
                        .matched_in_place()
                        .matched_motion(TAB_GLIDE)
                        .transition(slide)
                })),
        )
        .child(
            el().key("glyph")
                .absolute(0.0, 0.0)
                .size(if compact { rail } else { COLUMN }, STEP)
                .pl(if compact { 0. } else { 4. })
                .center()
                .child(
                    mark.group_scale(1.25)
                        .group_focus_within(key)
                        .group_motion(Spring::from_motion(0.19, 0.38), close),
                )
                .children(corner),
        )
        .children((!compact).then(|| {
            el().key("marker")
                .absolute(COLUMN, 0.0)
                .size(COLUMN, STEP)
                .center()
                .children(markers)
        }))
        .child(
            row()
                .key("caption")
                .frame_motion(contents)
                // Keep the reveal inside the rounded tip, even mid-spring.
                .absolute(rail, 0.0)
                .size((reach - LABEL_PAD).max(0.0), STEP)
                .center_y()
                .clip_x()
                .children(expanded.then(|| {
                    let title = text(name.to_owned())
                        .key("title")
                        .ml(LABEL_PAD)
                        .font(style)
                        .color(k.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate();
                    if reduced {
                        title.transition(Transition::none())
                    } else {
                        title.transition_motion(
                            rune::Curve::tween(0.10, rune::Easing::EASE_OUT).delay(0.05),
                            rune::Curve::tween(0.065, rune::Easing::EASE_OUT),
                        )
                    }
                })),
        );
    let hover = key.to_owned();
    let focus = key.to_owned();
    let dwell = if glance::passing(s) {
        PASS_DWELL
    } else {
        TAB_DWELL
    };
    let button = row()
        .key(key.to_owned())
        .role("button")
        .focusable(true)
        .help_when_descendant_truncated("face/caption/title", name, None)
        .hover_group()
        // Match leave and enter so adjacent tabs can hand off the same glass.
        .hover_delays(dwell, TAB_DWELL)
        .on_hover_change(move |s: &mut State, inside, tx| {
            if inside {
                glance::rest(s, &hover, tx);
                s.island_dock.flyout = Some(hover.clone());
                // A name opens in full, also where the edge of the rail cut its bookmark off.
                tx.scroll_into_view(format!("{hover}/face/caption/title"));
                if !narrow(s)
                    && preview_allowed(s, tx)
                    && let Some(id) = hover.strip_prefix("island-bookmark-")
                {
                    glance::prefetch_connector(s, id);
                }
            } else if s.island_dock.flyout.as_ref() == Some(&hover) {
                s.island_dock.flyout = None;
            }
            tx.animated();
        })
        .on_focus_change(move |s: &mut State, focused, tx| {
            if focused && tx.focus_visible() {
                // Tab takes over from a parked pointer. Cancel only the rail's
                // idle hover, leaving a live press or drag alone.
                if tx.is_hovered("island-shelf")
                    && !tx.is_hovered(&focus)
                    && !tx.pressing()
                    && s.island_dock.carry.is_none()
                {
                    tx.cancel_pointer();
                }
                s.island_dock.flyout = Some(focus.clone());
            } else if !focused
                && s.island_dock.flyout.as_ref() == Some(&focus)
                && !tx.is_hovered(&focus)
            {
                s.island_dock.flyout = None;
            }
        })
        .self_start()
        .size(width, STEP)
        .frame_motion(rune::Anim::INSTANT)
        .radius(crate::theme::radius::MD)
        .press(k.c.pressed)
        .child(face);
    let button = if shortcut.is_some() && glance::linked(s) == shortcut {
        button.child(linked_tab(k, rail))
    } else {
        button
    };
    let button = super::icon_key::keeps_typing(button, super::quota::PHONE);
    crate::theme::focus_ring(k, button, crate::theme::radius::MD)
}

/// A press on a key of the rail that is no bookmark. The first press of a double-click on a
/// bookmark can move the rail and bring this key under the pointer.
pub(super) fn once(press: impl Fn(&mut State) + 'static) -> impl Fn(&mut State, &mut rune::Tx) {
    move |s, tx| {
        if !glance::second_press(s, tx) {
            press(s);
        }
    }
}

fn preview_gestures(key: El, id: &str, preview: fn(&mut State, &str)) -> El {
    let hold = id.to_owned();
    let space = id.to_owned();
    key.on_long_press(move |s: &mut State, _, tx| {
        preview(s, &hold);
        tx.animated();
    })
    // However long a mouse waits, its press stays a click or a drag.
    .long_press_pointer_kinds([rune::PointerKind::Touch])
    .on_key(move |s: &mut State, event, tx| {
        if matches!(&event.key, rune::Key::Text(t) if t == " ")
            && event.mods == rune::Mods::default()
        {
            // On the bookmark of an open list, `preview` alone would close it.
            glance::escape(s);
            preview(s, &space);
            if let Some(first) = glance::first_key(s) {
                // A list that was open already can be scrolled down.
                tx.scroll_into_view(first.clone());
                tx.focus(first, true);
            }
            tx.animated();
            return true;
        }
        false
    })
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn usage_scroll(key: El) -> El {
    key.on_wheel(|s: &mut State, wheel, _| {
        if !s.moves_bots() || s.online_desktops().is_empty() {
            return false;
        }
        s.island_dock.usage_wheel += wheel.dy;
        if s.island_dock.usage_wheel.abs() >= 40. {
            let step = if s.island_dock.usage_wheel > 0. {
                -1
            } else {
                1
            };
            s.island_dock.usage_wheel = 0.;
            s.turn_edge_computer(step);
        }
        true
    })
}

/// Light up the bookmark of a pane that made room for another, once, so that the eye finds it.
fn gave_way(s: &State, k: &Kit, id: &str) -> Option<El> {
    const FADE: &[rune::Beat] = &[rune::Beat::new(0.0), rune::Beat::new(0.9).opacity(0.0)];
    let (panes, until) = s.island_dock.gave_way.as_ref()?;
    // Past its time the light must not return when the rail is built again.
    if s.motion.reduced_motion() || std::time::Instant::now() >= *until {
        return None;
    }
    let slot = return_key(s, id);
    panes
        .iter()
        .any(|pane| return_key(s, pane) == slot)
        .then(|| {
            el().key("gave-way")
                .absolute(0.0, 0.0)
                .size(rail_width(s), STEP)
                .radius(crate::theme::radius::MD)
                .fill(k.c.bg_accent.alpha(0.3))
                .paint_order(-1)
                .inert()
                .a11y_hidden()
                .sequence(rune::Sequence::new(FADE))
        })
}

/// Built-in bookmarks retain drag and keyboard support beside the account shortcuts.
pub(super) fn bookmark_button(s: &State, k: &Kit, key: El, id: &str) -> El {
    let open = id.to_owned();
    let mut key = key
        // A menu closed with the mouse would hand its bookmark a focus that nobody sees.
        .keyboard_focus_only()
        // A list opens over a chat without stopping the typing. A phone folds its keyboard.
        .preserve_focus_on_press(!super::quota::PHONE)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            if gesture::ends_drag(s, &open, tx) || glance::repeated(s, &open, tx) {
                return;
            }
            let bookmark = glance::bookmark_key(s, &open);
            let focused = tx.focus_visible() && tx.focus_within(&bookmark);
            glance::press(s, &open);
            if focused {
                // A page has its own bookmarks. The list of the Bots takes its bookmark away.
                let key = if open == BOT {
                    "sidebar-minimize".to_owned()
                } else {
                    bookmark
                };
                tx.focus(key, true);
            }
        })
        .press_on_return();
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if id == USAGE {
        key = usage_scroll(key);
    }
    if id != BOT {
        key = preview_gestures(key, id, glance::hold);
    }
    if matches!(id, BOT | COLLAB | SPACE | USAGE) {
        let target = id.to_owned();
        key = key.on_secondary_press(move |s: &mut State, at, _| open_menu(s, &target, Some(at)));
    }
    let shows = glance::opened(s, id);
    key = if !windows::SUPPORTED {
        // Phones do not say `expanded` next to a value.
        key.a11y_selected(shows)
    } else if !narrow(s) || glance::group(s, id).is_some() {
        // Another press closes it again.
        key.expanded(shows)
    } else if shows {
        // On Windows a reader cannot press a button that is `selected`.
        key.current(rune::Current::True)
    } else {
        key
    };
    if narrow(s) {
        return key;
    }
    let key = key.children(gave_way(s, k, id));
    // The Bot list's bookmark comes and goes above the others. Without a key they
    // would trade places, and each icon would fly in from its neighbour's slot.
    let frame = || row().key(format!("bookmark-slot-{id}")).self_start();
    // The wrapper shares the button's hit area as its caption grows. Rune
    // cancels this dwell on exit, including a sweep across adjacent icons.
    let slot = |key| {
        let slot = frame().child(key);
        if id == BOT {
            return slot;
        }
        let id = id.to_owned();
        slot.hover_delays(TAB_DWELL + PREVIEW_DWELL, Duration::ZERO)
            .on_hover_change(move |s: &mut State, inside, tx| {
                if inside
                    && preview_allowed(s, tx)
                    && s.island_dock.flyout.as_deref().is_some_and(|key| {
                        key.strip_prefix("island-bookmark-") == Some(id.as_str())
                            || (key == "space-entry" && id == SPACE)
                            || (key == "usage-entry" && id == USAGE)
                    })
                {
                    glance::enter(s, &id, false);
                    tx.animated();
                }
            })
    };
    let tab = gesture::bind(s, key, id, true);
    if !gesture::carried(s, id) {
        return slot(tab);
    }
    let tab = tab.fill(crate::theme::sheet(s, k));
    // One level deeper than at rest. On release the icon then counts as new in
    // its slot and flies there from the pointer.
    row().self_start().child(
        frame().child(gesture::lift(
            s,
            id,
            true,
            tab.scale(1.06)
                .rotate(-2f32.to_radians())
                .shadow(10.0, 24.0, Color::BLACK.alpha(0.2)),
        )),
    )
}

pub(super) fn shelf(s: &State, k: &Kit, narrow: bool, height: f32) -> El {
    if !narrow && s.island_dock.collapsed {
        let mut restore = icon_button(
            "island-restore-all",
            tr("恢复挂件"),
            &icons::LAYOUT_DASHBOARD,
            STEP,
            k,
            |s| {
                s.island_dock.collapsed = false;
                sync(s);
            },
        )
        .focus_return("island-shelf")
        // The key that hid them all is hidden too. Nothing else would take the focus.
        .on_mount(|_: &mut State, tx| {
            if tx.focus_visible() && tx.focused().is_none() {
                tx.focus("island-restore-all", true);
            }
        })
        .help(tr("恢复挂件"));
        // The bookmarks of the Bots and the group chats are hidden too. Their marks stay on the
        // one key that is left, in the same two columns as on the rail.
        if let Some((words, marks)) = super::sidebar::hidden_news(s, k) {
            restore = restore.a11y_value(words).w(RAIL).pr(COLUMN - 4.0).child(
                el().key("marker")
                    .absolute(COLUMN, 0.0)
                    .size(COLUMN, STEP)
                    .child(marks),
            );
        }
        return crate::theme::surface(restore, s, k, 200);
    }
    // Resolve the visible panes once for the entire shelf, not once per bookmark.
    let rail = rail_width(s);
    let shown = columns(s);
    let tucked = !narrow && !shown.is_empty();
    let visible = shelf_bookmarks(s, narrow, &shown);
    // Keep neighbouring widgets reachable when the phone strip is crowded.
    let compact_names = narrow && (visible.len() > 4 || window_width(s) < 360.);
    let mut initials = if narrow {
        HashMap::new()
    } else {
        bookmark_initials(&visible)
    };
    let shortcuts = if narrow {
        Vec::new()
    } else {
        super::sidebar::owner_keys(s, k)
    };
    // Keep Add and the account controls reachable while bookmarks scroll.
    // An unusually short window can still scroll the entire strip.
    let footer_height = (shortcuts.len() + 1) as f32 * STEP + 5.0 + 4.0;
    let natural_height = visible.len() as f32 * STEP + 4.0 + footer_height;
    let scrolling = !narrow && natural_height > height;
    // Half a bookmark at the edge shows that there are more.
    let rows = ((height - footer_height - 4.0) / STEP - 0.5).floor() + 0.5;
    let scroll_all = scrolling && rows < 1.0;
    let mut list = if narrow {
        row().gap(4.0)
    } else {
        col().key("island-bookmarks").pt(4.0)
    }
    // What closes can hand the focus to a bookmark out of sight.
    .on_focus_within_change(|_: &mut State, inside, tx| {
        if inside
            && tx.focus_visible()
            && let Some(bookmark) = tx.focused_path().map(str::to_owned)
        {
            tx.scroll_into_view(bookmark);
        }
    });
    let linked = if narrow { None } else { glance::linked(s) };
    for item in &visible {
        let id = item.id.to_owned();
        let key_name = if id == BOT {
            "sidebar-restore".into()
        } else {
            format!("island-bookmark-{id}")
        };
        let team = item
            .connector
            .and_then(|kind| super::connector_widget::team_icon(kind, k));
        let is_open = |id: &str| shown.iter().any(|column| column.contains(&id));
        let grouped = glance::group(s, &id);
        let members = grouped
            .map(|kind| glance::group_ids(s, kind))
            .unwrap_or_default();
        let badge = if grouped == Some("mail") {
            // Filter shortcuts must never count their mailbox twice.
            mail_badge(
                k,
                &id,
                !narrow,
                members
                    .iter()
                    .filter(|id| glance::link(s, id).is_none())
                    .map(|id| mail_unread_count(s, id))
                    .sum(),
            )
        } else {
            shelf_badge(s, &id, k, false)
        };
        // A count or an alert says more than the word.
        let new = badge.is_none() && s.island_dock.fresh.contains(&id);
        let badge = badge.or_else(|| {
            new.then(|| super::badge::bookmark_new(!narrow, k).key(format!("island-badge-{id}")))
        });
        let open = is_open(&id)
            || glance::active(s, &id)
            || members.iter().any(|v| is_open(v) || glance::active(s, v));
        let away = is_open(&id)
            || glance::fixed(s, &id)
            || members.iter().any(|v| is_open(v) || glance::fixed(s, v));
        let value = [
            if id == BOT {
                // The frame around its two marks has no words of its own.
                super::sidebar::news_words(s)
            } else {
                badge.as_ref().and_then(|b| b.label_ref()).map(Into::into)
            },
            grouped.map(|_| {
                genmubot_client_core::i18n::t("{0} 个书签", &[&members.len().to_string()])
            }),
        ]
        .into_iter()
        .flatten()
        .reduce(|badge, stack| format!("{badge} · {stack}"));
        let mut key = if narrow {
            // A horizontal scroller uses the unbounded text width for its hit area
            // even when max_w clips the label. Give both the same shaped width.
            let style = font(k, 12.0, 500.0);
            let natural = rune::text::measure(&item.name, &[], style, None).0.ceil();
            // Keep ordinary translated names intact. Only a long custom
            // label needs a shorter hit area to reveal its next neighbour.
            let width = if natural <= 10.0 * style.size {
                natural
            } else {
                (window_width(s) * 0.17).clamp(44.0, 10.0 * style.size)
            };
            let icon_only = compact_names && matches!(item.id, COLLAB | SPACE);
            let button = row()
                .key(key_name)
                .role("button")
                .focusable(true)
                .h(STEP)
                .px(6.0)
                .gap(4.0)
                .center_y()
                .min_w(0.0)
                .radius(crate::theme::radius::MD)
                .hover_group()
                .hover(crate::theme::hover_fill(k))
                .press(k.c.pressed)
                .child(returning(s, &id, bookmark_mark(s, k, item, 16.0), away))
                .children((!icon_only).then(|| {
                    text(item.name.clone())
                        .font(style)
                        .w(width)
                        .truncate()
                        .color(k.c.text_base)
                }))
                .children(team)
                .children(badge);
            let button = if !open && (icon_only || width < natural) {
                button.help(item.name.clone())
            } else {
                button
            };
            crate::theme::focus_ring(k, button, crate::theme::radius::MD)
        } else {
            let scope = team.or_else(|| {
                item.connector.map(|_| {
                    rune::icon(&icons::USER, 13.0)
                        .role("img")
                        .label(tr("个人连接器"))
                })
            });
            let badge = badge.map(|b| {
                if scope.is_some() {
                    // A connector can have both a scope and a notification.
                    super::badge::bookmark_dot(b)
                } else {
                    b
                }
            });
            let (mark, corner) = desktop_mark(s, k, item, 15.0, initials.remove(item.id));
            rail_key(
                s,
                k,
                &key_name,
                &item.name,
                returning(s, &id, mark, away),
                corner,
                scope
                    .map(|m| m.color(k.c.text_muted))
                    .into_iter()
                    .chain(badge),
            )
        }
        .label(item.name.clone());
        if let Some(value) = value {
            key = key.a11y_value(value);
        }
        if !narrow
            && linked
                .is_some_and(|front| front == id || members.iter().any(|member| member == front))
        {
            key = key.child(linked_tab(k, rail));
        } else if open {
            if narrow {
                key = key.fill(k.c.bg_accent.alpha(0.12));
            } else {
                key = key.child(open_tab(k));
            }
        }
        if grouped.is_some() {
            key = key.child(
                el().key("stack-mark")
                    .absolute(if rail == STEP { 9.5 } else { 5.0 }, STEP - 4.0)
                    .size(13.0, 2.0)
                    .radius(crate::theme::radius::PILL)
                    .fill(k.c.text_muted)
                    .inert(),
            );
        }
        if !narrow || !matches!(item.id, BOT | SPACE) {
            let context = id.clone();
            key = key
                .on_secondary_press(move |s: &mut State, at, _| open_menu(s, &context, Some(at)));
        }
        if !scrolling && !narrow {
            key = key.wheel_passes_below();
        }
        list = list.child(bookmark_button(s, k, key, &id));
    }
    if narrow {
        let add = icon_button(
            "island-add",
            tr("新建挂件"),
            &icons::PLUS,
            STEP,
            k,
            open_new_widget,
        );
        let strip = row()
            .key("island-shelf")
            .role("toolbar")
            .label(tr("挂件"))
            .h(height)
            .w_full()
            .center_y()
            .gap(4.0)
            .child(
                row()
                    .min_w(0.0)
                    .grow(1.0)
                    .scroll_x()
                    .scroll_edge_fade(12.0)
                    .scroll_margin(12.0)
                    .child(list)
                    .instant_entrances(),
            )
            .child(add.instant_entrances());
        let strip = ends_preview(strip);
        return if s.motion.reduced_motion() {
            strip
        } else {
            strip
                .matched(format!("phone-bookmarks-{:?}", s.backend_session))
                .matched_crop()
                .matched_motion(glance::FLOW)
        };
    }

    let add = rail_key(
        s,
        k,
        "island-add",
        &tr("新建挂件"),
        super::icons::hover_glyph(
            &icons::PLUS,
            16.0,
            1.8,
            [k.c.text_muted, k.c.text_accent],
            false,
        ),
        None,
        [],
    )
    .label(tr("新建挂件"))
    .on_press(once(open_new_widget))
    .on_secondary_press(|s, _, _| open_layouts(s));
    let divider_inset = if rail == STEP { 6. } else { 10. };
    let mut footer = Some(
        col()
            .key("island-shortcuts")
            .self_start()
            .pb(4.0)
            .child(if scroll_all {
                add
            } else {
                add.wheel_passes_below()
            })
            .child(
                el().size(rail - 2. * divider_inset, 1.0)
                    .ml(divider_inset)
                    .my(2.0)
                    .fill(k.c.border_base),
            )
            .child(
                col()
                    .key("owner-bar")
                    .w(rail)
                    .self_start()
                    .children(shortcuts),
            ),
    );
    let h = if scroll_all {
        list = list.children(footer.take());
        height.max(STEP)
    } else if scrolling {
        rows * STEP + 4.0 + footer_height
    } else {
        natural_height
    };
    // The glass shader uses a uniform corner radius. Tuck its left corners
    // under the panel, clipping only the background, never the buttons.
    let inset = if tucked {
        crate::theme::glass_radius(s)
    } else {
        0.0
    };
    let glass = crate::theme::surface(el().key("island-shelf-glass"), s, k, 199)
        .absolute(-inset, 0.0)
        .size(rail + inset, h)
        .wheel_passes_below();
    let glass = if tucked {
        el().absolute(0.0, 0.0)
            .size(rail + TAB_REACH + 18.0, h)
            .clip_x()
            .child(glass)
    } else {
        glass
    };
    if scrolling {
        // A vertical scroll viewport clips both axes. Size it to the widest
        // visible button so a short tab doesn't take wheel events from chat.
        // Keep the rounded tip inside the clip while a long tab shortens or closes.
        let (slack, motion): (f32, rune::Anim) = if expanded_tab(s).is_some() {
            (BOUNCE, TAB_GLIDE.into())
        } else {
            (0.0, tab_close().into())
        };
        // Keep the scrollbar's entire hit strip beyond the clickable row.
        use rune_kit::ScrollBar;
        let mut bar = super::parts::bare_style(k).scroll_only();
        if expanded_tab(s).is_some() {
            // Past an open name it would lie over the chat.
            bar = bar.thumb(Color::TRANSPARENT);
        }
        list = list
            .self_start()
            .pr(slack + bar.strip())
            .h(if scroll_all { h } else { h - footer_height })
            .frame_motion(motion)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .scroll_edge_fade(12.0)
            // Room for the focus ring, but no more than a row has around its name: revealing
            // the name must not bring the next bookmark under the pointer.
            .scroll_margin((STEP - font(k, 12.0, 500.0).line_height) / 2.0)
            .scroll_bar_styled(bar)
            // The room for names and the bar is not the rail: a preview closes there.
            .hover_passes_below();
    } else if !narrow {
        // The layer that the scroll bar adds. Without it every icon would count as new once
        // one more bookmark makes the rail scroll, and fly there while the rail moves.
        list = col().key("island-bookmarks-scroll-area").child(list);
    }
    let rail = col()
        .key("island-shelf")
        .role("toolbar")
        .label(tr("挂件"))
        .size(rail, h)
        .frame_motion(glance::FLOW)
        .child(glass)
        .child(list)
        .children(footer);
    ends_preview(rail)
}

/// A passing preview ends when the pointer leaves the bookmarks. A window can turn narrow under
/// a resting pointer: the strip then takes the place of the rail and has to notice it as well.
fn ends_preview(bookmarks: El) -> El {
    bookmarks
        .hover_delays(Duration::ZERO, TAB_DWELL)
        .on_hover_change(|s: &mut State, inside, tx| {
            if inside {
                tx.live_only();
            } else {
                glance::leave(s, tx);
                tx.animated();
            }
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GithubAttention {
    None,
    Review,
    Urgent,
}

fn status_dot(fill: Color, label: String) -> El {
    el().size(8.0, 8.0)
        .radius(crate::theme::radius::PILL)
        .fill(fill)
        .role("status")
        .label(label)
}

fn mail_unread_count(s: &State, id: &str) -> usize {
    s.mail.boxes.get(id).map_or(0, |b| b.unread_count())
}

fn label_matches(label: &str, zh: &str) -> bool {
    label == zh || label == genmubot_client_core::i18n::t_server(zh)
}

fn github_attention(s: &State, kind: &str) -> GithubAttention {
    let Some(feed) = super::connector_widget::updates_path(s, kind)
        .and_then(|path| s.panel_cache.get(&path))
        .filter(|feed| feed["error"].is_null())
    else {
        return GithubAttention::None;
    };
    let mut review = false;
    for project in feed.list("projects") {
        for pr in project.list("updates") {
            let labels: Vec<&str> = pr
                .list("labels")
                .iter()
                .filter_map(|entry| entry["label"].as_str())
                .collect();
            if labels
                .iter()
                .any(|label| label_matches(label, "已合并") || label_matches(label, "已关闭"))
            {
                continue;
            }
            if labels.iter().any(|label| {
                label_matches(label, "检查失败")
                    || label_matches(label, "有合并冲突")
                    || label_matches(label, "要求修改")
            }) {
                return GithubAttention::Urgent;
            }
            if labels.iter().any(|label| label_matches(label, "待审阅")) {
                review = true;
            }
        }
    }
    if review {
        GithubAttention::Review
    } else {
        GithubAttention::None
    }
}

fn calendar_upcoming(s: &State, kind: &str, now: chrono::DateTime<chrono::Utc>) -> bool {
    announced_meeting(s, kind, now).is_some()
}

/// The event to announce, and the minutes until it starts, negative once it is under way. One
/// about to start comes before those under way, and the earliest first.
fn announced_meeting<'a>(
    s: &'a State,
    kind: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<(i64, &'a Value)> {
    // Only the selected calendar's current week can signal an event. The cache
    // also holds other calendars and the weeks the reader has browsed.
    let path = super::connector_widget::calendar_week_path(s, kind, 0);
    let value = s.panel_cache.get(&path).filter(|v| v["error"].is_null())?;
    let mut next = None;
    let window = chrono::Duration::minutes(15);
    for event in value.list("events") {
        if event["all_day"] == true || event["self_status"] == "declined" {
            continue;
        }
        let Some(start) = event["start"]
            .as_str()
            .and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok())
            .map(|dt| dt.with_timezone(&chrono::Utc))
        else {
            continue;
        };
        let end = event["end"]
            .as_str()
            .and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok())
            .map(|dt| dt.with_timezone(&chrono::Utc));
        let ongoing = start <= now && end.is_some_and(|end| now < end);
        let soon = start >= now && (start - now) <= window;
        if (soon || ongoing)
            && next.is_none_or(|(behind, first, _)| (ongoing, start) < (behind, first))
        {
            next = Some((ongoing, start, event));
        }
    }
    let (_, start, event) = next?;
    let minutes = ((start - now).num_milliseconds() + 59999) / 60000;
    Some((minutes, event))
}

fn meeting_line((minutes, event): (i64, &Value)) -> String {
    let time = if minutes <= 0 {
        tr("进行中")
    } else {
        genmubot_client_core::i18n::t("{0} 分钟后", &[&minutes.to_string()])
    };
    let title = event["title"].as_str().unwrap_or_default();
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        time
    } else {
        format!("{time} · {title}")
    }
}

fn mail_badge(k: &Kit, id: &str, rail: bool, unread: usize) -> Option<El> {
    (unread > 0).then(|| {
        super::badge::bookmark_count(unread as u64, rail, k)
            .key(format!("island-badge-{id}"))
            .label(genmubot_client_core::i18n::t(
                "{0} 封未读邮件",
                &[&unread.to_string()],
            ))
    })
}

/// Subtle micro-badges on minimized first-party widget bookmarks.
fn shelf_badge(s: &State, id: &str, k: &Kit, island_mode: bool) -> Option<El> {
    if id == BOT {
        return super::sidebar::news_marks(s, k, island_mode);
    }
    if id == COLLAB {
        return super::sidebar::collaboration_marks(s, k, island_mode);
    }
    let kind = island(s, id).and_then(|item| item["kind"].as_str())?;
    match kind {
        "mail" => mail_badge(k, id, !island_mode && !narrow(s), mail_unread_count(s, id)),
        "github" | "team-github" => match github_attention(s, kind) {
            GithubAttention::Urgent => Some(
                status_dot(
                    crate::theme::status(k.dark, crate::theme::Kind::Danger).fill,
                    tr("有 PR 需要处理"),
                )
                .key(format!("island-badge-{id}")),
            ),
            GithubAttention::Review => Some(
                status_dot(
                    crate::theme::status(k.dark, crate::theme::Kind::Warning).fill,
                    tr("有 PR 待审阅"),
                )
                .key(format!("island-badge-{id}")),
            ),
            GithubAttention::None => None,
        },
        "calendar" | "team-calendar" => calendar_upcoming(s, kind, chrono::Utc::now())
            .then(|| super::badge::dot(tr("即将有日程"), k).key(format!("island-badge-{id}"))),
        _ => None,
    }
}

/// Whether a Dynamic Island can say more than the widget's name: a badge above, or the quota left.
fn has_status(s: &State, id: &str) -> bool {
    let kind = island(s, id).and_then(|item| item["kind"].as_str());
    matches!(id, BOT | COLLAB | USAGE)
        || matches!(
            kind.map(super::connector_widget::app),
            Some("mail" | "github" | "calendar")
        )
}

fn edit(s: &mut State, id: &str, menu: Menu) {
    let Some(item) = island(s, id) else { return };
    if super::connector_widget::read_only(item) {
        return close_popup(s);
    }
    s.island_dock.input = if menu == Menu::Icon {
        TextEdit::new(item["emoji"].as_str().unwrap_or(""))
    } else {
        TextEdit::new(super::connector_widget::name(item).unwrap_or_default())
    };
    // The rename form takes focus as it opens.
    s.island_dock.input.focused = menu == Menu::Rename;
    if let Some(Popup::Bookmark { menu: value, .. }) = &mut s.island_dock.popup {
        *value = menu;
    }
}

pub fn close_popup(s: &mut State) {
    super::popout::end_menu(s, MENU);
    s.island_dock.popup = None;
    s.island_dock.pending_prompt = None;
    s.island_dock.server_error = false;
}

fn edit_owner<'a>(s: &'a State, id: &str) -> Option<&'a str> {
    let widget = island(s, id).filter(|widget| widget["kind"].is_null())?;
    widget["bot_id"]
        .as_str()
        .and_then(|owner| s.bots.iter().find(|bot| bot["id"] == owner))
        .or_else(|| s.bots.iter().find(|bot| bot["main"] == true))?["id"]
        .as_str()
}

fn begin_edit(s: &mut State, id: &str) {
    if s.backend_session.is_none() && !s.fixture {
        return;
    }
    let Some(owner) = edit_owner(s, id).map(str::to_owned) else {
        return;
    };
    let name = island(s, id)
        .and_then(|widget| widget["name"].as_str())
        .unwrap_or("")
        .to_owned();
    if s.selected.as_deref() != Some(owner.as_str()) {
        s.select_bot(owner);
    }
    let Some(scope) = s.composition_scope() else {
        return;
    };
    let reply = crate::composition::MessageReply {
        sources: vec![],
        card: None,
        entry: 0,
        from: crate::composition::ReplyFrom::Edit,
        name: Some(name),
        text: tr("改这个挂件"),
    };
    if let Err(error) = s.composition.set_reply(scope.conversation, Some(reply)) {
        s.error = Some(error);
    }
}

fn open_ask(s: &mut State, id: &str) {
    if island(s, id).is_some_and(|item| item["kind"].is_null()) {
        let from_header = menu_widget(s) == Some(id);
        close_popup(s);
        s.error = None;
        s.island_dock.server_error = false;
        s.island_dock.input = TextEdit::new("");
        s.island_dock.input.focused = true;
        s.island_dock.popup = Some(Popup::Bookmark {
            id: id.into(),
            session: s.backend_session,
            menu: Menu::Ask,
            from_header,
        });
    }
}

/// "Ask AI to fix" under a widget's error or schedule warning: switches to the owning Bot and
/// sends a structured diagnostic prompt with widget id, name, error, and top-level data/kept key
/// names.
pub(super) fn ask_fix(s: &mut State, id: &str, error: &str, source: &str) {
    let (data_keys, kept_keys) = super::widget::diagnostic_keys(s, id);
    prompts::send_fix(s, id, error, source, &data_keys, &kept_keys);
}

pub(crate) fn prompt_sent(s: &mut State, key: &str) {
    if s.island_dock.pending_prompt.as_deref() == Some(key) {
        close_popup(s);
    }
}

pub(crate) fn prompt_failed(s: &mut State, key: &str, error: &str) {
    if s.island_dock.pending_prompt.as_deref() == Some(key) {
        s.island_dock.pending_prompt = None;
    }
    if key.starts_with("widget:") {
        s.island_dock.server_error = true;
        s.error = Some(error.to_owned());
    }
}

fn clear_is_open(s: &State, id: &str) -> bool {
    matches!(&s.island_dock.popup,
        Some(Popup::Bookmark { id: open, session, menu: Menu::Clear, .. })
            if open == id && *session == s.backend_session)
}

fn clear(s: &mut State, id: &str) {
    if !clear_is_open(s, id)
        || !s.ready
        || s.busy
        || !island(s, id).is_some_and(|item| item["kind"].is_null())
    {
        return;
    }
    if super::widget::saving(s, id) {
        s.error = Some(tr("挂件内容正在保存，请稍后再试。"));
        return;
    }
    s.error = None;
    s.dispatch(Action::ClearIsland(id.to_owned()));
}

pub(crate) fn clear_confirmed(s: &mut State, session: u32, id: &str) -> bool {
    if s.backend_session == Some(session) && clear_is_open(s, id) {
        close_popup(s);
        super::widget::cleared(s, id);
        return true;
    }
    false
}

fn popup_dismissible(s: &State) -> bool {
    !s.busy
        || !matches!(
            &s.island_dock.popup,
            Some(Popup::Bookmark {
                menu: Menu::Clear,
                ..
            })
        )
}

fn mutate(s: &mut State, id: &str, expected: Menu, action: Action) {
    let current = matches!(&s.island_dock.popup,
        Some(Popup::Bookmark { id: selected, session, menu, .. })
            if selected == id && *session == s.backend_session && *menu == expected);
    if current
        && s.ready
        && !s.busy
        && let Some(pin) = s.replies.pins.iter_mut().find(|p| p["id"] == id)
    {
        match action {
            Action::EditIsland {
                id: target,
                changes,
            } if target == id => {
                for field in ["name", "emoji", "pinned"] {
                    if let Some(value) = changes.get(field) {
                        pin[field] = value.clone();
                    }
                }
            }
            Action::DeleteIsland(target) if target == id => {
                s.replies.pins.retain(|p| p["id"] != id);
                if !narrow(s) {
                    s.island_dock.layout.remove(id);
                }
            }
            _ => return,
        }
        s.replies.revision = s.replies.revision.wrapping_add(1);
        close_popup(s);
        sync(s);
        return;
    }
    let allowed = island(s, id).is_some_and(|item| {
        !super::connector_widget::read_only(item)
            && (!matches!(action, Action::DeleteIsland(_))
                || item["kind"].is_null()
                || super::connector_widget::kind(item).is_some())
    });
    if current && s.ready && !s.busy && allowed {
        edit(s, id, Menu::Actions);
        s.dispatch(action);
    }
}

pub(super) fn choose_icon(s: &mut State, id: &str, emoji: &str) {
    if matches!(&s.island_dock.popup, Some(Popup::Bookmark { id: open, session, menu: Menu::Icon, .. })
        if open == id && *session == s.backend_session)
        && s.ready
        && !s.busy
    {
        let action = Action::EditIsland {
            id: id.to_owned(),
            changes: serde_json::json!({"emoji": emoji}),
        };
        mutate(s, id, Menu::Icon, action);
        close_popup(s);
    }
}

const ADD_ROW: f32 = 36.0;

fn add_choices(s: &State) -> impl Iterator<Item = (&'static str, &'static str, &'static str)> + '_ {
    use super::connector_widget as connector;
    connector::KINDS.into_iter().filter(|(kind, _, _)| {
        if connector::team(kind) {
            connector::addable(s, kind)
        } else {
            (*kind != "github" || s.developer)
                && !s.islands.iter().any(|item| item["kind"] == *kind)
        }
    })
}

fn add_height(lines: usize, mobile: bool) -> f32 {
    // Header, form insets, template heading and prompt, then the desktop actions.
    154.0 + (ADD_ROW + 1.0) * lines as f32 + if mobile { 0.0 } else { 45.0 }
}

/// Show what each tap does. A connector that needs setup opens its own connection
/// page, while a template starts a conversation with the main Bot.
fn add_dialog(s: &State, k: &Kit, width: f32, height: f32, phone: bool) -> El {
    use super::connector_widget as connector;
    // Sheet insets, scrollbar and group padding leave 52pt outside the rows.
    let room = if super::popout::in_prompt(s) {
        width
    } else {
        400.0_f32.min(width - 40.0)
    } - 52.0;
    let face = font(k, 13.0, 500.0);
    let action = |key: String, enabled: bool| {
        let line = row()
            .key(key)
            .min_h(ADD_ROW)
            .center_y()
            .px(6.0)
            .gap(8.0)
            .radius(crate::theme::radius::MD)
            .role("button")
            .focusable(enabled);
        if enabled {
            super::list_row::states(k, line, false)
        } else {
            line.disabled(true).opacity(0.55)
        }
    };
    let entry = |key, mark: El, name: String, brief: &str, verb: &str, enabled| {
        let label = tr(verb);
        let hint = format!("{name} · {label}");
        let small = font(k, 12.0, 550.0);
        let ink = if enabled {
            k.c.text_accent
        } else {
            k.c.text_muted
        };
        let fits = room >= 210.0
            && rune::text::measure(&name, &[], face, None).0
                + rune::text::measure(&label, &[], small, None).0
                + 48.0
                <= room;
        let trailing = if fits {
            text(label).font(small).color(ink)
        } else {
            let icon = match verb {
                "添加" => &icons::PLUS,
                "去连接" => &icons::CHEVRON_RIGHT,
                _ => &icons::CIRCLE_ALERT,
            };
            rune::icon(icon, 14.0).color(ink)
        };
        action(key, enabled)
            .w_full()
            .label(hint.clone())
            .help(if fits { tr(brief) } else { hint })
            .child(mark)
            .child(
                text(name)
                    .font(face)
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )
            .child(trailing)
    };
    let mail_ready = s.ready && !s.mail.busy && s.mail.session.is_some();
    let mut rows = vec![
        entry(
            "island-add-mail".into(),
            super::icons::hover_glyph(
                &super::panels::icons::MAIL,
                20.0,
                1.8,
                [k.c.text_base, k.c.text_accent],
                false,
            ),
            tr("邮箱"),
            if s.mail.session.is_none() {
                "当前环境暂不可用"
            } else {
                "收信和回信"
            },
            if s.mail.session.is_none() {
                "不可用"
            } else {
                "添加"
            },
            mail_ready,
        )
        .on_press(|s: &mut State| {
            if s.ready && !s.mail.busy && s.mail.session.is_some() {
                close_popup(s);
                s.mail
                    .enqueue(crate::mail_operations::MailAction::CreateMailbox { settings: false });
            }
        }),
    ];
    let mut setup = Vec::new();
    for (kind, name, brief) in add_choices(s) {
        let app = connector::app(kind);
        let enabled = s.ready && !s.busy;
        let mark = || super::panels::connections::brand_mark_sized(app, 20.0, k);
        let name = if room < 210.0 && app == "calendar" {
            tr("日历")
        } else {
            genmubot_client_core::i18n::t_server(name)
        };
        if connector::team(kind) || connector::addable(s, kind) {
            let name = if connector::team(kind) {
                format!("{} · {name}", tr("团队"))
            } else {
                name
            };
            rows.push(
                entry(
                    format!("island-add-{kind}"),
                    mark(),
                    name,
                    brief,
                    "添加",
                    enabled,
                )
                .on_press(move |s: &mut State| {
                    close_popup(s);
                    connector::add(s, kind);
                }),
            );
        } else if phone {
            // The app's page has no sign-in to offer here either. A phone shows no tooltip, so
            // the reason keeps a line of its own, and only the icon fades.
            let note = tr("在电脑上连接");
            setup.push(
                action(format!("island-connect-{kind}"), false)
                    .opacity(1.0)
                    .w_full()
                    .label(format!("{name} · {note}"))
                    .child(mark().opacity(0.55))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .child(text(name).font(face).color(k.c.text_muted).truncate())
                            .child(
                                text(note)
                                    .font(font(k, 12.0, 400.0))
                                    .color(k.c.text_muted)
                                    .wrap_anywhere(),
                            ),
                    ),
            );
        } else {
            setup.push(
                entry(
                    format!("island-connect-{kind}"),
                    mark(),
                    name,
                    brief,
                    "去连接",
                    enabled,
                )
                .on_press(move |s: &mut State| {
                    if s.ready && !s.busy {
                        close_popup(s);
                        super::panels::connections::connect_widget(s, kind);
                    }
                }),
            );
        }
    }
    rows.extend(setup);
    // Keep the label before the decoration. Very long translations get a row
    // of their own on the narrowest phones.
    let widest = prompts::TEMPLATES
        .iter()
        .map(|item| rune::text::measure(&tr(item.name), &[], face, None).0)
        .fold(0.0_f32, f32::max);
    let columns = if room >= (widest + 12.0) * 2.0 + 1.0 {
        2
    } else {
        1
    };
    let icons_fit = columns == 1 || room >= (widest + 36.0) * 2.0 + 1.0;
    let templates = prompts::TEMPLATES
        .chunks(columns)
        .enumerate()
        .map(|(i, pair)| {
            let mut line = row().w_full();
            for (j, template) in pair.iter().enumerate() {
                if j > 0 {
                    line = line.child(crate::theme::column_rule(k, 0.0));
                }
                let glyph = match template.name {
                    "比赛" => &icons::TROPHY,
                    "待办" => &icons::LIST_CHECKS,
                    "日程" => &icons::CALENDAR_DAYS,
                    "行情" => &icons::TRENDING_UP,
                    "资讯" => &icons::NEWSPAPER,
                    _ => &icons::REPEAT,
                };
                let name = tr(template.name);
                let key = action(
                    format!("island-template-{}", i * columns + j),
                    prompts::available(s),
                )
                .w(0.0)
                .grow(1.0)
                .min_w(0.0)
                .label(name.clone())
                .help(tr(template.brief));
                let key = if icons_fit {
                    key.child(super::icons::hover_glyph(
                        glyph,
                        16.0,
                        1.8,
                        [k.c.text_muted, k.c.text_accent],
                        false,
                    ))
                } else {
                    key.center()
                };
                line = line.child(
                    key.child(
                        text(name)
                            .font(face)
                            .color(k.c.text_base)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .on_press(move |s: &mut State| {
                        if prompts::available(s) {
                            prompts::send(s, Some(template))
                        }
                    }),
                );
            }
            line
        })
        .collect::<Vec<_>>();
    let preferred_height = add_height(rows.len() + templates.len(), narrow(s));
    let mut body = col()
        .w_full()
        .gap(8.0)
        .child(super::grouped(k, rows))
        .child(
            row()
                .center_y()
                .gap(6.0)
                .child(rune::icon(&icons::SPARKLES, 14.0).color(k.c.text_muted))
                .child(
                    text(tr("模板"))
                        .font(font(k, 12.0, 550.0))
                        .color(k.c.text_muted),
                ),
        )
        .child(super::grouped(k, templates))
        .child(prompts::ask(s, k, "想要什么挂件？"));
    if let Some(error) = &s.error {
        body = body.child(if s.island_dock.server_error {
            super::notice::danger(k, error.as_str())
        } else {
            super::notice::validation(k, error.as_str())
        });
    }
    let sheet = super::panels::dialog_sheet(
        s,
        k,
        "island-popup",
        &tr("新建挂件"),
        body,
        if narrow(s) {
            Vec::new()
        } else {
            let editing =
                !s.island_dock.input.text.is_empty() || s.island_dock.has_active_preedit();
            vec![
                panels::small_action(k, "island-layouts", "挂件布局", editing, open_layouts),
                panels::small_action(k, "island-collapse-all", "收起全部挂件", editing, collapse),
            ]
        },
        dismiss,
    );
    super::panels::stacked(s, k, sheet, preferred_height, [width, height], dismiss)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name == name.trim()
        && name.chars().count() <= 30
        && !name.chars().any(char::is_control)
}

pub(super) fn parked(s: &State, id: &str) -> bool {
    !narrow(s)
        && s.island_dock
            .layout
            .columns
            .iter()
            .flatten()
            .any(|open| open == id)
}

pub(super) fn collapse(s: &mut State) {
    close_popup(s);
    glance::escape(s);
    // The rail is built anew when it returns, which would play the light again.
    s.island_dock.gave_way = None;
    s.island_dock.collapsed = true;
}

fn open_layouts(s: &mut State) {
    close_popup(s);
    s.island_dock.input = TextEdit::new("");
    s.island_dock.popup = Some(Popup::Layouts);
}

// Keep only pane IDs and geometry. Content, connector bindings and grants belong to this session.
fn snapshot(layout: &Layout, panel: PanelBox) -> Value {
    serde_json::json!({"columns":layout.columns,"second":layout.second,"heights":layout.heights,"panel":panel})
}

fn read_layout(value: &Value) -> (Layout, PanelBox) {
    let mut layout = Layout::restore(&value["columns"]);
    layout.restore_sizes(&value["second"], &value["heights"]);
    (layout, PanelBox::restore(&value["panel"]))
}

fn can_save_layout(s: &State) -> bool {
    let dock = &s.island_dock;
    let name = dock.input.text.trim();
    s.ready
        && matches!(dock.popup, Some(Popup::Layouts))
        && !dock.has_active_preedit()
        && valid_name(name)
        && !dock.layouts.contains_key(name)
}

fn save_layout(s: &mut State) {
    if !can_save_layout(s) {
        return;
    }
    let dock = &mut s.island_dock;
    dock.layouts_revision = dock.layouts_revision.wrapping_add(1);
    dock.layouts.insert(
        dock.input.text.trim().to_owned(),
        snapshot(&dock.layout, dock.panel),
    );
    dock.input = TextEdit::new("");
}

fn apply_layout(s: &mut State, name: &str) {
    if !s.ready || !matches!(s.island_dock.popup, Some(Popup::Layouts)) {
        return;
    }
    let Some(value) = s.island_dock.layouts.get(name) else {
        return;
    };
    let (mut layout, panel) = read_layout(value);
    layout.retain(|id| visible_pane(s, id));
    let docked_ids: Vec<String> = layout.columns.iter().flatten().cloned().collect();
    for id in &docked_ids {
        windows::remove(s, id);
    }
    if docked_ids.iter().any(|id| id == USAGE) {
        super::panels::usage::open_widget(s);
    }
    s.island_dock.panel = panel;
    s.island_dock.layout = layout;
    s.island_dock.collapsed = false;
    close_popup(s);
    sync(s);
}

fn layouts_dialog(s: &State, k: &Kit, width: f32, height: f32) -> El {
    let dock = &s.island_dock;
    let count = dock.layouts.len();
    let mut body = col().w_full().gap(6.0);
    let name = dock.input.text.trim();
    body = body.child(
        crate::theme::well(
            k,
            TextInput::new(&dock.input)
                .label(tr("布局名称"))
                .placeholder(tr("布局名称"))
                .width(None)
                .on_edit(|s: &mut State| &mut s.island_dock.input)
                .on_submit(|s: &mut State, _| save_layout(s))
                .plain()
                .build(k),
            dock.input.focused,
        )
        .key("island-layout-name"),
    );
    if dock.layouts.contains_key(name) || name.chars().count() > 30 {
        body = body.child(
            text(tr(if dock.layouts.contains_key(name) {
                "已经有同名的了"
            } else {
                "名称不能超过 30 个字符"
            }))
            .font(font(k, 12.0, 400.0))
            .color(k.c.text_muted),
        );
    }

    for (i, name) in dock.layouts.keys().enumerate() {
        let target = name.clone();
        let deleted = name.clone();
        body = body.child(
            row()
                .w_full()
                .center_y()
                .gap(4.0)
                .child(
                    super::list_row::pressable(k, false)
                        .key(format!("island-layout-load-{i}"))
                        .grow(1.0)
                        .min_w(0.0)
                        .min_h(36.0)
                        .label(name.clone())
                        .child(
                            text(name.clone())
                                .font(font(k, 13.0, 500.0))
                                .color(k.c.text_base)
                                .max_lines(1)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(
                            text(tr("切换"))
                                .font(font(k, 12.0, 500.0))
                                .color(k.c.text_accent),
                        )
                        .on_press(move |s: &mut State| apply_layout(s, &target)),
                )
                .child(icon_button(
                    format!("island-layout-remove-{i}"),
                    genmubot_client_core::i18n::t("删除 {0}", &[name]),
                    &icons::TRASH_2,
                    28.0,
                    k,
                    move |s| {
                        if matches!(s.island_dock.popup, Some(Popup::Layouts)) {
                            let dock = &mut s.island_dock;
                            dock.layouts.remove(&deleted);
                            dock.layouts_revision = dock.layouts_revision.wrapping_add(1);
                        }
                    },
                )),
        );
    }

    let buttons = vec![panels::small_primary(
        k,
        "island-layout-save",
        "保存当前布局",
        !can_save_layout(s),
        save_layout,
    )];
    let title = tr("挂件布局");
    let sheet = panels::dialog_sheet(s, k, "island-layout-popup", &title, body, buttons, dismiss);
    panels::stacked(
        s,
        k,
        sheet,
        176.0 + count as f32 * 42.0,
        [width, height],
        dismiss,
    )
}

// Two title lines at most in the target row, with the regular confirmation footer.
const UNPIN_SIZE: [f32; 2] = [360., 164.];

pub(super) fn dialog_size(s: &State) -> Option<(&'static str, [f32; 2])> {
    Some(match s.island_dock.popup.as_ref()? {
        Popup::Add => (
            "widget-add",
            [
                400.,
                add_height(
                    1 + add_choices(s).count() + prompts::TEMPLATES.len().div_ceil(2),
                    narrow(s),
                ),
            ],
        ),
        Popup::Layouts => (
            "widget-layouts",
            [
                400.,
                (176. + 42. * s.island_dock.layouts.len() as f32).min(760.),
            ],
        ),
        Popup::Bookmark { id, menu, .. } => {
            let unpins = glance::saved_name(s, id).is_some() || island(s, id)?["kind"] == "reply";
            match menu {
                Menu::Actions => return None,
                Menu::Icon => ("widget-icon", [344., 480.]),
                Menu::Ask => ("widget-ask", [360., 220.]),
                Menu::Rename => ("widget-rename", [360., 150.]),
                Menu::Delete if unpins => ("widget-unpin", UNPIN_SIZE),
                Menu::Clear | Menu::Delete => ("widget-confirm", [400., 220.]),
            }
        }
    })
}

pub(super) fn dismiss(s: &mut State) {
    if popup_dismissible(s) {
        close_popup(s);
    }
}

fn confirm(s: &State, k: &Kit, width: f32, height: f32, id: &str, menu: Menu, title: &str) -> El {
    let clearing = menu == Menu::Clear;
    let page = island(s, id).is_some_and(|item| item["kind"].is_null());
    let details = tr(if clearing {
        "页面保留，里面存的内容会清掉，无法恢复。"
    } else if page {
        "将从侧栏移除该挂件并清除其本地数据，无法恢复。"
    } else {
        "将从侧栏移除该挂件，不会影响已连接的外部数据，之后可重新添加。"
    });
    let id = id.to_owned();
    let confirm_label = tr(if clearing { "清空" } else { "删除" });
    let confirm_key = if clearing {
        "island-clear-confirm"
    } else {
        "island-delete-confirm"
    };
    super::confirm_dialog::Confirm::ask(
        k,
        (title, &details, &confirm_label),
        ("island-popup-close", confirm_key),
        (true, s.busy, !s.ready),
    )
    .overlay(
        (s, k, &details),
        (
            Some("island-confirm-shade"),
            "island-popup",
            [width, height],
        ),
        close_popup,
        move |s| {
            if clearing {
                clear(s, &id)
            } else {
                mutate(s, &id, Menu::Delete, Action::DeleteIsland(id.clone()));
            }
        },
        |s: &mut State| {
            if popup_dismissible(s) {
                close_popup(s);
            }
        },
    )
}

/// Only the local pin or the saved bookmark goes away. Keep its name out of the prompt title and
/// reserve destructive styling for operations that delete data.
fn unpin(s: &State, k: &Kit, view: [f32; 2], id: String, name: &str) -> El {
    let saved = glance::saved_name(s, &id).is_some();
    let target = panels::settings_line()
        .h(44.)
        .gap(8.)
        .child(rune::icon(&icons::PIN, 16.).color(k.c.text_muted))
        .child(
            text(name)
                .key("name")
                .font(font(k, 13., 500.))
                .color(k.c.text_base)
                .grow(1.)
                .min_w(0.)
                .wrap_anywhere()
                .max_lines(2),
        )
        .help_when_descendant_truncated("name", name, None);
    let body = panels::list(k, vec![target]).key("island-unpin-target");
    let dialog = super::confirm_dialog::Confirm::body(
        (
            &tr(if saved {
                "移除书签"
            } else {
                "取消固定"
            }),
            body,
            &tr("确认"),
        ),
        ("island-popup-close", "island-delete-confirm"),
        (false, s.busy, !s.ready),
    )
    .alert(s, k, close_popup, move |s| {
        if saved {
            close_popup(s);
            glance::remove(s, &id);
        } else {
            mutate(s, &id, Menu::Delete, Action::DeleteIsland(id.clone()));
        }
    })
    .key("island-popup");
    panels::stacked_w(s, k, dialog, UNPIN_SIZE[0], UNPIN_SIZE[1], view, dismiss)
}

pub(super) fn popup(s: &State, k: &Kit, width: f32, height: f32) -> Option<El> {
    let popup = s.island_dock.popup.as_ref()?;
    let mut page = col().gap(10.0).padding(16.0);
    let action_title;
    let mut footer_override: Option<El> = None;
    match popup {
        Popup::Add => return Some(add_dialog(s, k, width, height, super::quota::PHONE)),
        Popup::Layouts => return Some(layouts_dialog(s, k, width, height)),
        Popup::Bookmark { id, menu, .. } => {
            let menu = *menu;
            if menu == Menu::Delete
                && let Some(name) = glance::saved_name(s, id)
            {
                return Some(unpin(s, k, [width, height], id.clone(), &name));
            }
            let item = island(s, id)?;
            let id = id.clone();
            let title = super::connector_widget::name(item).unwrap_or_else(|| tr("挂件"));
            let name = title.as_str();
            let blocked = s.busy || !s.ready;
            let confirm_title = if menu == Menu::Clear {
                genmubot_client_core::i18n::t("清空「{0}」？", &[name])
            } else if menu == Menu::Delete && item["kind"] == "reply" {
                return Some(unpin(s, k, [width, height], id, name));
            } else if menu == Menu::Delete {
                genmubot_client_core::i18n::t("删除「{0}」挂件？", &[name])
            } else {
                name.to_owned()
            };
            if matches!(menu, Menu::Clear | Menu::Delete) {
                return Some(confirm(s, k, width, height, &id, menu, &confirm_title));
            }
            action_title = match menu {
                Menu::Actions => return None,
                Menu::Rename => tr("重命名挂件"),
                Menu::Icon => tr("更换图标"),
                Menu::Ask => tr("让 AI 改"),
                Menu::Clear | Menu::Delete => unreachable!("drawn by confirm"),
            };
            page = page.child(
                col()
                    .w_full()
                    .gap(2.0)
                    .child(
                        text(action_title.clone())
                            .font(font(k, 15.0, 600.0))
                            .color(k.c.text_base)
                            .max_lines(1),
                    )
                    .children((!name.is_empty()).then(|| {
                        text(name.to_owned())
                            .font(font(k, 12.0, 400.0))
                            .color(k.c.text_muted)
                            .max_lines(1)
                    })),
            );
            match menu {
                Menu::Actions => return None,
                Menu::Icon => {
                    page = page.child(super::emoji_picker::embedded(
                        s,
                        k,
                        super::emoji_picker::Target::Widget(id.clone()),
                        item["emoji"].as_str().unwrap_or(""),
                        (width.min(360.0) - 44.0).max(0.0),
                        blocked,
                    ));
                }
                Menu::Rename => {
                    let field = "name";
                    let label = tr("挂件名称");
                    let value = s.island_dock.input.text.trim();
                    let save = {
                        let id = id.clone();
                        std::rc::Rc::new(move |s: &mut State| {
                            if s.busy || !s.ready || s.island_dock.input.preedit().is_some() {
                                return;
                            }
                            let value = s.island_dock.input.text.trim().to_owned();
                            // An unchanged localized title must not become a permanent rename.
                            if value == title {
                                return close_popup(s);
                            }
                            if !value.is_empty() {
                                mutate(
                                    s,
                                    &id,
                                    menu,
                                    Action::EditIsland {
                                        id: id.clone(),
                                        changes: serde_json::json!({(field): value}),
                                    },
                                );
                                close_popup(s);
                            }
                        })
                    };
                    let enter = save.clone();
                    page = page.child(
                        crate::theme::well(
                            k,
                            TextInput::new(&s.island_dock.input)
                                .label(label)
                                .width(None)
                                .on_edit(|s: &mut State| &mut s.island_dock.input)
                                .on_submit(move |s: &mut State, _| enter(s))
                                .plain()
                                .build(k),
                            s.island_dock.input.focused,
                        )
                        .key("island-edit-input"),
                    );
                    footer_override = Some(
                        row()
                            .w_full()
                            .gap(8.0)
                            .justify_end()
                            .child(ghost_off(
                                "island-popup-close",
                                tr("取消"),
                                k,
                                !popup_dismissible(s),
                                close_popup,
                            ))
                            .child(
                                crate::theme::Button::new(tr("保存"))
                                    .variant(rune_kit::ButtonVariant::Submit)
                                    .disabled(blocked || value.is_empty())
                                    .on_press(move |s| save(s))
                                    .build(k)
                                    .key("island-edit-save"),
                            ),
                    );
                }
                Menu::Ask => {
                    page = page.child(prompts::ask(s, k, "想怎么改"));
                }
                Menu::Clear | Menu::Delete => unreachable!("drawn by confirm"),
            }
        }
    }
    if let Some(error) = &s.error {
        page = page.child(if s.island_dock.server_error {
            super::notice::danger(k, error.as_str())
        } else {
            super::notice::validation(k, error.as_str())
        });
    }
    let footer = footer_override.unwrap_or_else(|| {
        row().w_full().justify_end().child(ghost_off(
            "island-popup-close",
            tr("取消"),
            k,
            !popup_dismissible(s),
            close_popup,
        ))
    });
    if super::popout::in_prompt(s) {
        let mut contents = page.child(footer).w_full();
        if matches!(
            popup,
            Popup::Bookmark {
                menu: Menu::Rename,
                ..
            }
        ) {
            let zoom = crate::theme::zoom(s);
            contents = contents.on_layout_tx(move |_: &mut State, [_, _, _, need], tx| {
                if need > height + 1. {
                    tx.resize_window_instant((width * zoom, need.ceil() * zoom));
                }
                tx.live_only();
            });
        }
        return Some(
            super::parts::bare_dialog_scroll(
                k,
                col()
                    .w_full()
                    .h_full()
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(contents.shrink_by(0.)),
            )
            .key("island-popup")
            .role("dialog")
            .label(action_title)
            .window_drag(),
        );
    }
    let icon = matches!(
        popup,
        Popup::Bookmark {
            menu: Menu::Icon,
            ..
        }
    );
    let w = (width.min(360.0) - 24.0).max(1.0);
    let popup_height = if icon { 480.0 } else { 220.0 };
    let body = super::parts::bare_dialog_scroll(
        k,
        page.child(footer)
            .max_h((height - 32.0).max(1.0))
            .scroll(ScrollSpec {
                stick_bottom: false,
            }),
    );
    Some(super::panels::modal_overlay(
        s,
        k,
        body,
        super::panels::ModalShell {
            shade_key: Some("island-popup-shade"),
            sheet_key: "island-popup",
            role: "dialog",
            label: action_title,
            width: w,
            height: popup_height,
            fixed_height: false,
        },
        [width, height],
        dismiss,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    fn workbench() -> State {
        State {
            islands: vec![
                json!({"id":"one","name":"日历","version":"v1"}),
                json!({"id":"two","name":"笔记","version":"v1"}),
                json!({"id":"pinned","name":"邮箱","kind":"mail","pinned":true}),
            ],
            ready: true,
            backend_session: Some(4),
            ..State::default()
        }
    }

    #[test]
    fn phone_bookmarks_reserve_only_the_visible_part_of_long_names() {
        let mut s = State::default();
        crate::fixtures::phone_widgets(&mut s);
        let name = "W".repeat(30);
        s.islands.push(json!({"id":"wide","name":name}));
        s.islands.push(json!({"id":"next","name":"Next"}));
        let mut rt = Runtime::new(s, crate::view::view, (390.0, 720.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let label = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some(&name))
            .unwrap();
        let [x, _, w, _] = rt.presented("island-bookmark-wide").unwrap().0;
        let end = label.rect[0] + label.rect[2];
        assert!(label.text_cut);
        assert!(
            (x + w - end - 6.0).abs() < 1.0,
            "button ends at {}, text at {end}",
            x + w
        );
        let next = rt.presented("island-bookmark-next").unwrap().0;
        assert!(next[0] < rt.presented("island-add").unwrap().0[0]);
    }

    #[test]
    fn a_crowded_phone_shelf_keeps_add_available_without_focusing_the_keyboard() {
        let mut s = State::default();
        crate::fixtures::phone_widgets(&mut s);
        for i in 0..8 {
            s.islands
                .push(json!({"id":format!("widget-{i}"), "name":"Weekly review"}));
        }
        let mut rt = Runtime::new(s, crate::view::view, (320.0, 680.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find("island-add").unwrap();
        assert!(x + 18.0 <= 320.0);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.find("island-template-5").is_some());
        assert!(!rt.state.island_dock.input.focused);
    }

    #[test]
    fn a_phone_without_widgets_offers_a_new_one_on_the_widgets_tab() {
        use crate::view::market::tests::tap;
        for boot in [json!({}), json!({"team":{"company":"northwind"}})] {
            let s = State {
                fixture: true,
                ready: true,
                boot,
                ..State::default()
            };
            let mut rt = Runtime::new(s, crate::view::view, (390.0, 844.0), Env::new(false, 1.0));
            rt.frame(0.0);
            tap(&mut rt, "tab-widgets");
            assert!(rt.find("island-template-0").is_some());
            tap(&mut rt, "panel-close");
            // The page behind the dialog has the plus. The tab does not ask again.
            for _ in 0..2 {
                assert!(rt.find("island-template-0").is_none());
                assert!(is_shown(&rt.state, COLLAB) && rt.find("island-add").is_some());
                tap(&mut rt, "tab-widgets");
            }
            // With a group chat the page has something to show.
            tap(&mut rt, "tab-bots");
            rt.state.bots = vec![json!({"id":"group","name":"Group","members":["a","b"]})];
            tap(&mut rt, "tab-widgets");
            assert!(rt.find("bot-group").is_some());
            assert!(rt.find("island-template-0").is_none());
        }
    }

    #[test]
    fn phone_headers_keep_secondary_actions_in_the_visible_widgets_menu() {
        for (scene, id, actions) in [
            (
                crate::fixtures::phone_widgets as fn(&mut State),
                "fixture-widget",
                ["island-refresh-fixture-widget", "island-ask"],
            ),
            (
                crate::fixtures::github_widget,
                "fixture-github",
                [
                    "island-refresh-fixture-github",
                    "island-repositories-fixture-github",
                ],
            ),
            (
                crate::fixtures::mail_inbox,
                "fixture-mail",
                ["mail-refresh", "mail-assistant"],
            ),
        ] {
            let mut s = State::default();
            scene(&mut s);
            s.selected = None;
            s.ui_size = 130.;
            s.island_dock.layout.columns = vec![vec![id.into()]];
            let mut rt = Runtime::new(s, crate::view::view, (320., 670.), Env::new(false, 1.));
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            for key in actions {
                assert!(rt.find(key).is_none(), "{key}");
            }
            let (x, y) = rt.find(&format!("island-more-{id}")).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            for key in actions {
                assert!(rt.find(key).is_some(), "{key}");
            }
        }
    }

    #[test]
    fn multiple_mail_bookmarks_keep_their_identity_and_custom_names() {
        let mut s = workbench();
        s.islands = vec![json!({"id":"a","name":"a@example.org","kind":"mail"})];
        let names = |s: &State| {
            items(s)
                .into_iter()
                .filter(|row| row.mail)
                .map(|row| row.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&s), [tr("邮件")]);
        s.islands
            .push(json!({"id":"b","name":"b@example.org","kind":"mail"}));
        assert_eq!(names(&s), ["a@example.org", "b@example.org"]);
        s.islands[1]["name"] = json!("Billing");
        assert_eq!(names(&s), ["a@example.org", "Billing"]);
    }

    #[test]
    fn compact_desktop_keeps_frequent_widgets_and_restores_the_full_layout_on_expansion() {
        let mut s = workbench();
        show(&mut s, "one");
        show(&mut s, "one");
        show(&mut s, "two");
        let original = s.island_dock.layout.columns.clone();
        assert_eq!(columns(&s), vec![vec![BOT], vec!["one", "two"]]);
        measure(&s, 780.0, 700.0, 10.0, false);
        assert_eq!(columns(&s), vec![vec!["one"]]);
        measure(&s, 1180.0, 320.0, 10.0, false);
        assert_eq!(columns(&s), vec![vec![BOT], vec!["one", "two"]]);
        measure(&s, 1180.0, 260.0, 10.0, false);
        assert_eq!(columns(&s), vec![vec![BOT], vec!["one"]]);
        show(&mut s, "two");
        assert_eq!(columns(&s), vec![vec![BOT], vec!["two"]]);
        measure(&s, 1180.0, 800.0, 10.0, false);
        assert_eq!(s.island_dock.layout.columns, original);
        assert_eq!(columns(&s), vec![vec![BOT], vec!["one", "two"]]);
        // A reconnect to the server leaves on top what was on top.
        measure(&s, 780.0, 700.0, 10.0, false);
        show(&mut s, BOT);
        reset(&mut s);
        assert_eq!(columns(&s), vec![vec![BOT]]);
    }

    #[test]
    fn a_window_with_room_for_one_pane_returns_to_the_bot_list_behind_a_widget() {
        let mut s = workbench();
        measure(&s, 880.0, 700.0, 10.0, false);
        // The list has been opened more often than either widget.
        for _ in 0..3 {
            show(&mut s, BOT);
        }
        // Nothing fits beside the list, so what a Bot saves waits behind its bookmark.
        open_saved(&mut s, "one");
        assert_eq!(columns(&s), vec![vec![BOT]]);
        for id in ["one", "two"] {
            show(&mut s, id);
            assert_eq!(columns(&s), vec![vec![id]]);
        }
        // Turning pages in a narrower window leaves on top here what was on top, also right
        // after a start, when nothing has been opened yet.
        let mut started = workbench();
        started.island_dock.layout.columns = s.island_dock.layout.columns.clone();
        for s in [&mut started, &mut s] {
            measure(s, 600.0, 700.0, 10.0, true);
            for _ in 0..3 {
                show(s, BOT);
            }
            measure(s, 880.0, 700.0, 10.0, false);
            assert_eq!(columns(s), vec![vec!["two"]]);
        }
        minimize(&mut s, "two");
        assert_eq!(columns(&s), vec![vec![BOT]]);
    }

    #[test]
    fn compact_desktop_restores_the_last_front_pane_without_changing_phone_pages() {
        let mut s = workbench();
        measure(&s, 880., 700., 10., false);
        show(&mut s, "two");
        show(&mut s, BOT);
        measure(&s, 600., 700., 10., true);
        show(&mut s, "two");
        let mut next = workbench();
        next.island_dock.layout.columns = s.island_dock.layout.columns.clone();
        let saved = json!(&s.island_dock.glance.saved);
        next.island_dock.glance.restore(&saved);
        measure(&next, 880., 700., 10., false);
        assert_eq!(columns(&next), vec![vec![BOT]]);
        measure(&next, 1280., 700., 10., false);
        assert_eq!(columns(&next), vec![vec![BOT], vec!["two"]]);
        measure(&next, 880., 700., 10., false);
        show(&mut next, "two");
        assert_eq!(columns(&next), vec![vec!["two"]]);
    }

    #[test]
    fn a_bot_saved_widget_never_forces_the_side_panel_over_chat() {
        let mut s = workbench();
        s.islands[0]["bot_id"] = json!("a");
        s.selected = Some("a".into());
        s.chat_side = true;
        measure(&s, 1024., 800., 10., false);
        assert!(s.island_dock.space.get().beside > 0);
        open_saved(&mut s, "one");
        assert!(!is_shown(&s, "one"));
        measure(&s, 1500., 800., 10., false);
        super::super::market::sheet::press(&mut s);
        open_saved(&mut s, "one");
        assert!(s.stage.open.is_some());
        assert!(!is_shown(&s, "one"));
        super::super::stage::close(&mut s);
        open_saved(&mut s, "one");
        assert!(is_shown(&s, "one"));
    }

    #[test]
    fn a_pane_that_makes_room_for_another_lights_up_its_bookmark_once() {
        for (size, open, gone) in [
            // The second column holds a single pane.
            ((1180.0, 500.0), &["one", "two"][..], "island-bookmark-one"),
            // It holds two, and the newer one stays.
            (
                (1180.0, 650.0),
                &["one", "post", "two"],
                "island-bookmark-one",
            ),
            // Stacked bookmarks share the one that shows.
            ((1180.0, 500.0), &["post", "one"], "island-bookmark-pinned"),
            // The widget covers the list.
            ((880.0, 700.0), &[BOT, "one"], "sidebar-restore"),
        ] {
            for reduced in [false, true] {
                let mut s = workbench();
                s.fixture = true;
                s.islands
                    .push(json!({"id":"post","name":"Post","kind":"mail"}));
                glance::toggle_stack(&mut s, "post");
                let mut rt = Runtime::new(s, crate::view::view, size, Env::new(false, 1.0));
                rt.set_system_reduced_motion(reduced);
                rt.frame(0.0);
                let lit = |rt: &Runtime<State>| {
                    let mut lit = rt.elements();
                    lit.retain(|e| e.key.as_deref() == Some("gave-way"));
                    assert!(lit.len() < 2);
                    lit.pop().map(|e| {
                        assert!(e.path.contains(gone), "{}", e.path);
                        rt.presented("gave-way").unwrap().1
                    })
                };
                let (last, before) = open.split_last().unwrap();
                rt.update(|s, _| before.iter().for_each(|id| show(s, id)));
                rt.frame(0.0);
                assert_eq!(lit(&rt), None);
                rt.update(|s, _| show(s, last));
                rt.frame(0.0);
                rt.frame(0.1);
                let bright = lit(&rt).map(|opacity| opacity > 0.5);
                assert_eq!(bright, (!reduced).then_some(true));
                rt.frame(0.9);
                assert!(lit(&rt).is_none_or(|opacity| opacity == 0.0));
                // A pane put away by hand needs no hint, nor does the one that had made room.
                for id in open.iter().rev() {
                    rt.update(|s, _| minimize(s, id));
                    rt.frame(0.0);
                    rt.frame(0.1);
                    assert!(lit(&rt).is_none_or(|opacity| opacity == 0.0));
                    rt.frame(0.4);
                }
                // Hiding and restoring everything does not repeat it.
                rt.update(|s, _| {
                    open.iter().for_each(|id| show(s, id));
                    collapse(s);
                });
                rt.frame(0.0);
                rt.frame(0.5);
                rt.update(|s, _| s.island_dock.collapsed = false);
                rt.frame(0.0);
                rt.frame(0.1);
                assert_eq!(lit(&rt), None);
            }
        }
    }

    #[test]
    fn a_narrow_window_keeps_the_pane_in_use_and_widening_brings_back_the_rest() {
        let mut s = workbench();
        for id in ["one", "two", "one"] {
            show(&mut s, id);
        }
        // Another device pinned a reply, which draws nothing here.
        s.island_dock.layout.columns[1].push("reply-elsewhere".into());
        let open = s.island_dock.layout.columns.clone();
        measure(&s, 600.0, 760.0, 10.0, true);
        assert_eq!(columns(&s), vec![vec!["one"]]);
        // A document in a window of its own steps aside for a chat; it is not the page here.
        minimize(&mut s, SPACE);
        assert_eq!(columns(&s), vec![vec!["one"]]);
        minimize(&mut s, "one");
        assert_eq!(columns(&s), vec![vec![BOT]]);
        show(&mut s, SPACE);
        measure(&s, 1180.0, 800.0, 10.0, false);
        assert_eq!(columns(&s), vec![vec![BOT], vec!["one", "two"]]);
        // A widget deleted while the window is narrow takes only the page with it.
        measure(&s, 600.0, 760.0, 10.0, true);
        show(&mut s, "two");
        s.islands.retain(|item| item["id"] != "two");
        // The same reply was pinned here too, and its Bot is gone.
        s.bots_loaded = true;
        s.replies.pins = vec![json!({"id":"reply-elsewhere"})];
        sync(&mut s);
        assert!(s.replies.pins.is_empty());
        assert_eq!(columns(&s), vec![vec!["one"]]);
        assert_eq!(s.island_dock.layout.columns, open);
        measure(&s, 1180.0, 800.0, 10.0, false);
        sync(&mut s);
        assert_eq!(
            s.island_dock.layout.columns,
            [vec![BOT], vec!["one", "reply-elsewhere"]]
        );
        // What is hidden in the wide window stays hidden there.
        collapse(&mut s);
        measure(&s, 600.0, 760.0, 10.0, true);
        show(&mut s, "one");
        assert_eq!(columns(&s), vec![vec!["one"]]);
        measure(&s, 1180.0, 800.0, 10.0, false);
        assert!(columns(&s).is_empty());
    }

    #[test]
    fn named_layouts_restore_only_available_panes_and_safe_geometry() {
        let mut s = workbench();
        s.island_dock.layout.columns = vec![
            vec![BOT.into()],
            vec!["one".into(), "two".into(), "private".into()],
        ];
        s.island_dock.layout.heights =
            HashMap::from([("one".into(), 180.0), ("two".into(), 300.0)]);
        s.island_dock.layout.second = Some(280.0);
        s.island_dock.panel.left = 18.0;
        open_layouts(&mut s);
        s.island_dock.input = TextEdit::new("  Writing  ");
        save_layout(&mut s);
        s.island_dock.layout = Layout::default();
        s.island_dock.input = TextEdit::new("Writing");
        assert!(!can_save_layout(&s));
        save_layout(&mut s);
        s.island_dock.input = TextEdit::new("Reading");
        save_layout(&mut s);
        let mut saved = json!(s.island_dock.layouts);
        saved["Writing"]["content"] = json!("never persisted");
        saved["  "] = json!({"columns":[["bots"]]});
        let mut next = workbench();
        next.islands.retain(|item| item["id"] != "one");
        next.islands
            .push(json!({"id":"private","kind":"github","name":"GitHub"}));
        next.developer = false;
        next.island_dock.restore_layouts(&saved);
        assert_eq!(next.island_dock.layouts.len(), 2);
        assert!(next.island_dock.layouts["Writing"].get("content").is_none());
        open_layouts(&mut next);
        apply_layout(&mut next, "Writing");
        assert_eq!(shown_ids(&next), vec![BOT, "two"]);
        assert_eq!(
            next.island_dock.layout.heights,
            HashMap::from([("two".into(), 300.0)])
        );
        assert_eq!(next.island_dock.layout.second, Some(280.0));
        assert_eq!(next.island_dock.panel.left, 18.0);
        open_layouts(&mut next);
        apply_layout(&mut next, "Reading");
        assert_eq!(shown_ids(&next), vec![BOT]);
        reset(&mut next);
        assert!(next.island_dock.layouts.is_empty());
    }

    #[test]
    fn files_land_only_in_an_uncovered_mailbox_in_the_current_workbench() {
        let mut s = workbench();
        s.mail.set_session(4);
        s.island_dock.layout.columns = vec![vec![SPACE.into()], vec!["pinned".into()]];
        s.mail.boxes.entry("pinned".into()).or_default().status =
            Some(crate::mail_operations::MailStatus {
                address: Some("owner@example.invalid".into()),
                attachments: true,
                ..Default::default()
            });
        assert_eq!(mail_at(&s, [315., 80.]), Some("pinned"));
        super::super::mail::drop_into_draft(&mut s, "pinned", |mail| {
            mail.attach_space_file("mine/guide.txt".into(), "guide.txt".into(), 3)
        });
        assert_eq!(s.mail.card.as_deref(), Some("pinned"));
        assert_eq!(s.mail.compose().unwrap().files.len(), 1);
        assert!(s.mail.actions.is_empty());
        assert_eq!(mail_at(&s, [315., 80.]), None);
        s.backend_session = Some(8);
        super::super::mail::drop_into_draft(&mut s, "pinned", |_| panic!("stale workbench"));
    }

    #[test]
    fn an_open_mail_pane_refreshes_after_another_device_reads_it_while_its_neighbor_is_active() {
        let mut s = workbench();
        s.islands = vec![
            json!({"kind":"mail","id":"first","mail_changes":1}),
            json!({"kind":"mail","id":"second","mail_changes":1}),
        ];
        s.island_dock.layout.columns =
            vec![vec![BOT.into()], vec!["first".into(), "second".into()]];
        s.mail.set_session(4);
        for id in ["first", "second"] {
            let b = s.mail.boxes.entry(id.into()).or_default();
            b.status = Some(crate::mail_operations::MailStatus {
                address: Some(format!("{id}@example.invalid")),
                ..Default::default()
            });
        }
        s.mail.activate(Some("second".into()));
        s.mail.changed_elsewhere(&s.islands);
        s.islands[0]["mail_changes"] = json!(2);
        s.mail.changed_elsewhere(&s.islands);
        sync(&mut s);
        assert_eq!(s.mail.current.as_deref(), Some("second"));
        assert!(
            matches!(s.mail.actions.front(), Some(crate::mail_operations::MailAction::Refresh{scope, ..}) if scope.island == "first")
        );
        sync(&mut s);
        assert_eq!(s.mail.actions.len(), 1);
    }

    #[test]
    fn every_column_grows_with_the_window() {
        let mut s = workbench();
        s.fixture = true;
        s.bots = vec![json!({"id":"chat","name":"Bot","main":true})];
        s.selected = Some("chat".into());
        s.island_dock.layout.columns = vec![vec![BOT.into()], vec!["one".into(), "two".into()]];
        // Sizes saved at a smaller window, as joining a second column and dragging leave them.
        s.island_dock.layout.heights = HashMap::from([
            (BOT.into(), 560.0),
            ("one".into(), 200.0),
            ("two".into(), 350.0),
        ]);
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 700.0), Env::new(false, 1.0));
        let panes = |rt: &mut Runtime<State>| {
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let elements = rt.elements();
            [BOT, "one", "two"].map(|id| {
                let key = format!("island-pane-{id}");
                let rect = elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some(key.as_str()))
                    .unwrap_or_else(|| panic!("missing {key}"))
                    .rect;
                (rect[3], rect[1] + rect[3])
            })
        };
        let small = panes(&mut rt);
        rt.set_viewport((1180.0, 1000.0), 1.0);
        let large = panes(&mut rt);
        for at in 0..3 {
            assert!(
                large[at].0 > small[at].0 + 50.0,
                "{at}: {small:?} → {large:?}"
            );
        }
        // Both columns end on the same line.
        assert!((large[0].1 - large[2].1).abs() < 1.0, "{large:?}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_traffic_lights_sit_above_the_panes_and_the_chat_at_each_zoom() {
        let chrome = rune::Chrome {
            traffic_lights: Some((22.0, crate::view::TRAFFIC_LIGHT_TOP)),
            ..rune::Chrome::DEFAULT
        };
        let [left, top, _, height] = chrome.traffic_light_rects().unwrap()[0];
        for ui_size in [80.0, 100.0, 130.0] {
            let mut s = workbench();
            s.ui_size = ui_size;
            s.bots = vec![json!({"id":"chat","name":"Bot","main":true})];
            s.selected = Some("chat".into());
            s.island_dock.layout.columns = vec![vec![BOT.into()], vec![SPACE.into()]];
            let mut rt = Runtime::new(s, crate::view::view, (1280.0, 860.0), Env::new(false, 1.0));
            rt.set_titlebar_inset(chrome.titlebar_inset());
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            for key in ["sidebar-search", "space-minimize", "bot-panel-header"] {
                let ([_, y, ..], _) = rt.presented(key).unwrap();
                assert!(y >= top + height, "{key} at {ui_size}%: {y}");
            }
            // No pane makes room for them any more: its title starts where its pane does.
            let title = rt
                .elements()
                .into_iter()
                .find(|e| e.path.contains("bot-panel-header") && e.text.as_deref() == Some("Bot"))
                .unwrap();
            assert!(
                title.rect[0] < left + 40.0,
                "Bot title at {ui_size}%: {:?}",
                title.rect
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_restore_bookmark_and_narrow_back_key_clear_the_traffic_lights() {
        let chrome = rune::Chrome {
            traffic_lights: Some((22.0, crate::view::TRAFFIC_LIGHT_TOP)),
            ..rune::Chrome::DEFAULT
        };
        let [_, top, _, height] = chrome.traffic_light_rects().unwrap()[0];
        for (width, key) in [(1180.0, "sidebar-restore"), (500.0, "back-bots")] {
            let mut s = workbench();
            s.bots = vec![json!({"id":"chat","name":"Bot","main":true})];
            s.selected = Some("chat".into());
            minimize(&mut s, BOT);
            let mut rt = Runtime::new(s, crate::view::view, (width, 800.0), Env::new(false, 1.0));
            rt.set_titlebar_inset(chrome.titlebar_inset());
            rt.frame(0.0);
            let ([_, y, ..], _) = rt.presented(key).unwrap();
            assert!(y >= top + height, "{key} top: {y}");
            let title = if width == 500.0 {
                "chat-heading"
            } else {
                "chat-side-toggle"
            };
            let ([x, y, ..], _) = rt.presented(title).unwrap();
            assert!(y >= top + height || x > 100.0, "{title} at {x}, {y}");
        }
    }

    #[test]
    fn legacy_bookmark_order_places_collaborations_next_to_bots_once() {
        let mut dock = DockState::default();
        dock.restore_order(&json!(["mail", BOT, SPACE, "calendar"]));
        assert_eq!(dock.order, ["mail", BOT, COLLAB, SPACE, "calendar"]);
        dock.restore_order(&json!([SPACE, "mail"]));
        assert_eq!(dock.order, [COLLAB, SPACE, "mail"]);
        dock.restore_order(&json!([BOT, SPACE, COLLAB]));
        assert_eq!(dock.order, [BOT, SPACE, COLLAB]);
        dock.restore_order(&json!([]));
        assert!(dock.order.is_empty());
    }

    #[test]
    fn order_retains_pinned_partition_and_builtin_keys() {
        let mut s = workbench();
        let order = |s: &State| {
            items(s)
                .into_iter()
                .map(|item| item.id.to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(order(&s), ["pinned", BOT, COLLAB, SPACE, "one", "two"]);
        move_bookmark(&mut s, "two", -1);
        move_bookmark(&mut s, "pinned", 3);
        assert_eq!(order(&s), ["pinned", BOT, COLLAB, SPACE, "two", "one"]);
        manage(&mut s, SPACE);
        assert!(s.island_dock.popup.is_some());
        close_popup(&mut s);
        measure(&s, 390.0, 780.0, 10.0, true);
        manage(&mut s, SPACE);
        assert!(s.island_dock.popup.is_none());
    }

    #[test]
    fn dragging_or_using_the_menu_moves_whole_interleaved_stacks() {
        let mut s = workbench();
        s.fixture = true;
        s.islands = vec![
            json!({"id":"a","name":"Mail A","kind":"mail"}),
            json!({"id":"b","name":"Notes B","kind":"notion"}),
            json!({"id":"c","name":"Calendar"}),
            json!({"id":"a2","name":"Mail A2","kind":"mail"}),
            json!({"id":"b2","name":"Notes B2","kind":"notion"}),
        ];
        glance::toggle_stack(&mut s, "a");
        glance::toggle_stack(&mut s, "b");
        let mut rt = Runtime::new(s, crate::view::view, (1440., 860.), Env::new(false, 1.));
        rt.frame(0.);
        let (x, y) = rt.find("island-bookmark-a").unwrap();
        rt.pointer_down(x, y);
        rt.frame(0.);
        rt.pointer_move(x, y + STEP);
        rt.frame(0.);
        assert!(rt.find("dock-sort-indicator").is_some());
        rt.pointer_up(x, y + STEP);
        rt.frame(0.);
        let order = |s: &State| {
            s.island_dock
                .order
                .iter()
                .filter(|id| !matches!(id.as_str(), BOT | COLLAB | SPACE))
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(order(&rt.state), ["b", "b2", "a", "a2", "c"]);

        rt.update(|s, _| {
            open_menu(s, "a", None);
            s.menu_at = Some([120., 120.]);
        });
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        for key in ["island-earlier", "island-later"] {
            let count = rt
                .elements()
                .iter()
                .filter(|e| e.key.as_deref() == Some(key))
                .count();
            assert_eq!(count, 1, "{key}");
        }
        tap_quote(&mut rt, "island-earlier");
        assert_eq!(order(&rt.state), ["a", "a2", "b", "b2", "c"]);
    }

    #[test]
    fn movement_actions_stop_at_the_visible_pin_boundary_and_hide_the_phone_bot_tab() {
        let mut s = workbench();
        s.islands
            .push(json!({"id":"other","name":"Other","pinned":true}));
        s.islands
            .push(json!({"id":"second","name":"Second","kind":"mail"}));
        glance::toggle_stack(&mut s, "pinned");
        manage(&mut s, "pinned");
        let menu = bookmark_menu(&s).unwrap();
        assert!(!menu.contains("island-earlier"));
        assert!(menu.contains("island-later"));
        move_bookmark(&mut s, "pinned", 1);
        assert_eq!(&s.island_dock.order[..2], ["other", "pinned"]);
        assert_eq!(glance::group_ids(&s, "mail"), ["pinned", "second"]);
        let menu = bookmark_menu(&s).unwrap();
        assert!(menu.contains("island-earlier"));
        assert!(!menu.contains("island-later"));
        let order = s.island_dock.order.clone();
        move_bookmark(&mut s, "pinned", 1);
        assert_eq!(s.island_dock.order, order);

        measure(&s, 390., 720., 0., true);
        s.selected = Some("chat".into());
        assert!(sort_to(&s, COLLAB, -1).is_none());
        assert_eq!(sort_to(&s, SPACE, -1), Some((COLLAB.into(), false)));
        assert_eq!(sort_to(&s, SPACE, 1), Some(("one".into(), true)));
    }

    #[test]
    fn opening_and_refreshing_widget_use_only_its_authoritative_version() {
        use super::super::widget::{Job, finish, poll, run_scope};
        let mut s = workbench();
        s.fixture = true;
        show(&mut s, "one");
        assert!(requests(&s).is_empty(), "a widget pane needs no web view");
        let now = std::time::Instant::now();
        poll(&mut s, now, true);
        let code = Job::Code {
            island: "one".into(),
            run: run_scope(&s, "one").expect("opened run"),
        };
        assert_eq!(s.widgets.jobs, std::slice::from_ref(&code));
        s.widgets.jobs.clear();
        let source = "widget({ view: () => text('hi') })";
        finish(
            &mut s,
            code.clone(),
            Ok(serde_json::json!({"code": source, "version": "v1", "kept": null})),
        );
        poll(&mut s, now, true);
        assert!(s.widgets.jobs.is_empty());
        s.islands[0]["version"] = "v2".into();
        sync(&mut s);
        poll(&mut s, now, true);
        let refreshed = Job::Code {
            island: "one".into(),
            run: run_scope(&s, "one").expect("refreshed run"),
        };
        assert_ne!(refreshed, code, "an updated version starts another run");
        assert_eq!(s.widgets.jobs, [refreshed]);
        s.widgets.jobs.clear();
        s.islands.remove(0);
        sync(&mut s);
        poll(&mut s, now, true);
        assert!(s.widgets.jobs.is_empty());
    }

    #[test]
    fn delete_requires_matching_confirmation_and_current_session() {
        let mut s = workbench();
        manage(&mut s, "one");
        mutate(
            &mut s,
            "one",
            Menu::Delete,
            Action::DeleteIsland("one".into()),
        );
        assert!(s.actions.is_empty());
        edit(&mut s, "one", Menu::Delete);
        mutate(
            &mut s,
            "two",
            Menu::Delete,
            Action::DeleteIsland("two".into()),
        );
        assert!(s.actions.is_empty());
        s.backend_session = Some(5);
        mutate(
            &mut s,
            "one",
            Menu::Delete,
            Action::DeleteIsland("one".into()),
        );
        assert!(s.actions.is_empty());
        s.backend_session = Some(4);
        mutate(
            &mut s,
            "one",
            Menu::Delete,
            Action::DeleteIsland("one".into()),
        );
        assert!(
            matches!(&s.actions[..], [Action::Scoped { session: 4, action }] if matches!(action.as_ref(), Action::DeleteIsland(id) if id == "one"))
        );
        s.actions.clear();
        manage(&mut s, "pinned");
        edit(&mut s, "pinned", Menu::Delete);
        mutate(
            &mut s,
            "pinned",
            Menu::Delete,
            Action::DeleteIsland("pinned".into()),
        );
        assert!(s.actions.is_empty());
    }

    #[test]
    fn a_mailbox_always_goes_through_settings_on_delete_attempt() {
        let mut s = workbench();
        s.islands[0]["kind"] = serde_json::json!("mail");
        manage(&mut s, "one");
        edit(&mut s, "one", Menu::Delete);
        mutate(
            &mut s,
            "one",
            Menu::Delete,
            Action::DeleteIsland("one".into()),
        );
        assert!(s.actions.is_empty());
    }

    #[test]
    fn clear_preserves_page_and_requires_a_matching_widget_and_backend_session() {
        let mut s = workbench();
        let original = s.islands[0].clone();
        manage(&mut s, "one");
        clear(&mut s, "one");
        assert!(s.actions.is_empty());
        edit(&mut s, "one", Menu::Clear);
        clear(&mut s, "two");
        s.backend_session = Some(5);
        clear(&mut s, "one");
        assert!(s.actions.is_empty());
        s.backend_session = Some(4);
        clear(&mut s, "one");
        assert!(
            matches!(&s.actions[..], [Action::Scoped { session: 4, action }]
            if matches!(action.as_ref(), Action::ClearIsland(id) if id == "one"))
        );
        assert!(!clear_confirmed(&mut s, 5, "one"));
        assert!(!clear_confirmed(&mut s, 4, "two"));
        assert!(clear_confirmed(&mut s, 4, "one"));
        assert_eq!(s.islands[0], original);
        assert!(s.island_dock.popup.is_none());
        s.actions.clear();
        manage(&mut s, "pinned");
        edit(&mut s, "pinned", Menu::Clear);
        clear(&mut s, "pinned");
        assert!(s.actions.is_empty());
    }

    #[test]
    fn eight_desktop_grips_move_the_panel_and_shelf_while_drag_cancel_preserves_the_saved_box() {
        use rune::{Key, KeyEvent, Mods};
        let mut s = workbench();
        s.fixture = true;
        s.bots = vec![json!({"id":"chat","name":"Bot","main":true})];
        s.selected = Some("chat".into());
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        let rect = |rt: &mut Runtime<State>, key| {
            rt.elements()
                .iter()
                .find(|item| item.key.as_deref() == Some(key))
                .unwrap()
                .rect
        };
        rt.frame(0.0);
        for edge in [
            "top",
            "right",
            "bottom",
            "left",
            "top-left",
            "top-right",
            "bottom-left",
            "bottom-right",
        ] {
            assert!(rt.find(&format!("dock-resize-{edge}")).is_some());
        }
        assert_eq!(rect(&mut rt, "island-dock")[2], 276.0);
        let (x, y) = rt.find("dock-resize-right").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_move(x + 70.0, y);
        rt.frame(0.0);
        assert_eq!(rt.state.island_dock.panel, PanelBox::default());
        assert_eq!(rect(&mut rt, "island-shelf")[0], 356.0);
        assert_eq!(rect(&mut rt, "chat-surface")[0], 366.0);
        let shortcuts = rect(&mut rt, "owner-bar");
        assert_eq!((shortcuts[0], shortcuts[2]), (356.0, STEP));
        rt.pointer_up(x + 70.0, y);
        rt.frame(0.0);
        assert_eq!(rt.state.island_dock.panel.right, 356.0);
        rt.key(KeyEvent {
            key: Key::Left,
            mods: Mods {
                shift: true,
                ..Default::default()
            },
        });
        rt.frame(0.0);
        assert_eq!(rt.state.island_dock.panel.right, 316.0);
        let (x, y) = rt.find("dock-resize-bottom-right").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_move(x + 25.0, y - 45.0);
        rt.frame(0.0);
        assert_eq!(geometry(&rt.state).bottom, PANEL_GAP + 45.0);
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(geometry(&rt.state).bottom, PANEL_GAP);
        assert_eq!(rt.state.island_dock.panel.right, 316.0);
        assert!(rt.state.island_dock.pulling.is_none());
    }

    #[test]
    fn desktop_cell_resize_persists_only_the_selected_lane_width_and_height() {
        let mut s = workbench();
        s.fixture = true;
        show(&mut s, "one");
        show(&mut s, "two");
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let drag = |rt: &mut Runtime<State>, grip, dx: f32, dy: f32| {
            let (x, y) = rt.find(grip).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_move(x + dx, y + dy);
            rt.frame(0.0);
            rt.pointer_up(x + dx, y + dy);
            rt.frame(0.0);
        };
        drag(&mut rt, "dock-cell-one-bottom", 0.0, -84.0);
        assert_eq!(rt.state.island_dock.layout.heights["one"], 301.0);
        let space = rt.state.island_dock.space.get();
        let lanes = positioned(&rt.state, &columns(&rt.state));
        assert_eq!(lanes[1][0].height(space), 301.0);
        assert_eq!(lanes[1][1].height(space), 469.0);
        drag(&mut rt, "dock-cell-one-right", 54.0, 0.0);
        assert_eq!(rt.state.island_dock.layout.second, Some(330.0));
        assert_eq!(rt.state.island_dock.panel, PanelBox::default());
    }

    fn dwell(rt: &mut Runtime<State>, x: f32, y: f32) {
        rt.pointer_move(x, y);
        rt.frame(0.0);
        rt.frame(TAB_DWELL.as_secs_f64() - 0.001);
        rt.frame(0.002);
        rt.frame(0.0);
    }

    #[test]
    fn long_upgrade_bookmarks_keep_the_full_engine_list_in_help() {
        let mut s = workbench();
        s.boot["cli_updates"] = json!([{"name":"Claude Code"},{"name":"Codex"},{"name":"Antigravity"},{"name":"OpenCode"}]);
        let full = crate::view::panels::providers::cli_upgrade(&s).unwrap().0;
        let mut rt = Runtime::new(s, crate::view::view, (1040.0, 700.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let (x, y) = rt.find("cli-upgrade").unwrap();
        dwell(&mut rt, x, y);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let button = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("cli-upgrade"))
            .unwrap();
        assert_eq!(button.help.as_deref(), Some(full.as_str()));
        let label = elements
            .iter()
            .find(|e| e.path.ends_with("cli-upgrade/face/caption/title"))
            .unwrap();
        assert!(!label.text_cut);
        assert!(label.text.as_deref().unwrap().contains("CLI"));
    }

    #[test]
    fn desktop_bookmark_cues_only_disambiguate_matching_icons_and_scopes() {
        let mut s = workbench();
        s.developer = true;
        s.islands = vec![
            json!({"id":"a","kind":"mail","name":"design@example.com"}),
            json!({"id":"b","kind":"mail","name":"sales@example.com"}),
            json!({"id":"mine","kind":"github","name":"GitHub"}),
            json!({"id":"team","kind":"team-github","name":"GitHub"}),
            json!({"id":"c","name":"产品进度","version":"v1"}),
            json!({"id":"d","name":"本周计划","version":"v1"}),
            json!({"id":"e","name":"Notes","emoji":"🧩"}),
            json!({"id":"f","name":"Notes","emoji":"🧩"}),
            json!({"id":"g","name":"Notes","emoji":"📝"}),
        ];
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let cue = |rt: &Runtime<State>, id: &str| {
            let path = format!("island-bookmark-{id}/face/glyph/initial/");
            rt.elements()
                .into_iter()
                .find(|e| e.path.contains(&path))
                .and_then(|e| e.text)
        };
        for (id, letter) in [
            ("a", "D"),
            ("b", "S"),
            ("c", "产"),
            ("d", "本"),
            ("e", "1"),
            ("f", "2"),
        ] {
            assert_eq!(cue(&rt, id).as_deref(), Some(letter));
            let icon = rt
                .presented(&format!("island-bookmark-{id}/face/glyph/initial"))
                .unwrap()
                .0;
            let [left, top, ..] = rt.presented(&format!("island-bookmark-{id}")).unwrap().0;
            assert!(icon[0] >= left && icon[0] + icon[2] <= left + COLUMN);
            assert!(icon[1] >= top && icon[1] + icon[3] <= top + STEP);
        }
        for id in ["mine", "team", "g"] {
            assert!(rt.find(&format!("island-bookmark-{id}")).is_some());
            assert!(cue(&rt, id).is_none());
        }
        rt.state.islands.reverse();
        show(&mut rt.state, "a");
        rt.invalidate();
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("island-bookmark-a/open-pane").is_some());
        assert_eq!(cue(&rt, "b").as_deref(), Some("S"));
        assert_eq!(cue(&rt, "e").as_deref(), Some("1"));
        assert_eq!(cue(&rt, "f").as_deref(), Some("2"));
        rt.state.islands.retain(|row| row["id"] != "a");
        rt.invalidate();
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(cue(&rt, "b").is_none());
    }

    #[test]
    fn desktop_bookmark_sweeps_skip_transient_tabs_without_delaying_clicks() {
        let mut rt = Runtime::new(
            workbench(),
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        rt.track_marks = true;
        rt.frame(0.0);
        let one = rt.find("island-bookmark-one").unwrap();
        let two = rt.find("island-bookmark-two").unwrap();
        for (x, y) in [one, two, one, two] {
            rt.pointer_move(x, y);
            rt.frame(0.0);
            for _ in 0..7 {
                rt.frame(1.0 / 60.0);
                assert!(rt.state.island_dock.flyout.is_none());
                assert!(!rt.marks.contains(&crate::liquid::BOOKMARK_TAB));
            }
        }
        rt.frame(0.08);
        rt.frame(0.0);
        assert_eq!(
            rt.state.island_dock.flyout.as_deref(),
            Some("island-bookmark-two")
        );
        rt.pointer_move(one.0, one.1);
        rt.frame(0.0);
        rt.pointer_down(one.0, one.1);
        rt.pointer_up(one.0, one.1);
        rt.frame(0.0);
        assert!(is_shown(&rt.state, "one"));
        rt.pointer_move(900.0, one.1);
        rt.frame(0.2);
        assert!(rt.state.island_dock.flyout.is_none());
    }

    #[test]
    fn desktop_rail_reclaims_the_empty_marker_column_and_restores_it_on_demand() {
        let mut s = workbench();
        s.bots = vec![
            json!({"id":"chat","unread":true}),
            json!({"id":"group","members":["chat"]}),
        ];
        s.selected = Some("chat".into());
        s.islands
            .push(json!({"id":"git","kind":"github","name":"GitHub"}));
        let mut rt = Runtime::new(s, crate::view::view, (1180., 800.), Env::new(false, 1.));
        let check = |rt: &mut Runtime<State>, width: f32| {
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let [left, _, w, _] = rt.presented("island-shelf").unwrap().0;
            assert_eq!(w, width);
            for key in [
                "island-bookmark-one",
                "island-add",
                "settings-entry",
                "usage-entry",
            ] {
                let [x, _, w, _] = rt.presented(key).unwrap().0;
                assert_eq!((x, w), (left, width), "{key}");
                let glyph = rt.presented(&format!("{key}/face/glyph")).unwrap().0;
                assert_eq!(glyph[2], if width == STEP { STEP } else { COLUMN });
            }
        };
        // The open Bot pane and a developer-only bookmark have no slots on this rail.
        check(&mut rt, STEP);
        rt.update(|s, _| s.developer = true);
        check(&mut rt, RAIL);
        rt.update(|s, _| s.developer = false);
        check(&mut rt, STEP);
        let read_mail = |s: &mut State, seen| {
            s.mail
                .boxes
                .entry("pinned".into())
                .or_default()
                .pages
                .insert(
                    "INBOX\0All\0".into(),
                    crate::mail_operations::Page {
                        list: vec![crate::mail_operations::Summary {
                            id: "message".into(),
                            seen: Some(seen),
                            ..Default::default()
                        }],
                        more: false,
                    },
                );
        };
        rt.update(|s, _| read_mail(s, false));
        check(&mut rt, RAIL);
        assert!(rt.find("island-badge-pinned").is_some());
        rt.update(|s, _| read_mail(s, true));
        check(&mut rt, STEP);
        rt.update(|s, _| s.bots[1]["unread"] = json!(true));
        check(&mut rt, RAIL);
        assert!(rt.find("island-badge-collaboration").is_some());
        rt.update(|s, _| s.bots[1]["unread"] = json!(false));
        check(&mut rt, STEP);
        rt.update(|s, _| {
            s.island_dock.fresh.insert("one".into());
        });
        check(&mut rt, RAIL);
        assert!(rt.find("island-badge-one").is_some());
        rt.update(|s, _| s.island_dock.fresh.clear());
        check(&mut rt, STEP);
        rt.update(|s, _| s.island_dock.layout.columns.clear());
        check(&mut rt, RAIL);
        rt.update(|s, _| s.bots[0]["unread"] = json!(false));
        check(&mut rt, STEP);
    }

    #[test]
    fn desktop_bookmark_reserves_both_columns_and_fits_the_shaped_name() {
        let mut s = workbench();
        s.developer = true;
        s.islands = vec![
            json!({"id":"mine","kind":"github","name":"GitHub"}),
            json!({"id":"shared","kind":"team-github","name":"GitHub"}),
            json!({"id":"solo","kind":"notion","name":"Notion"}),
            json!({"id":"mail","kind":"mail","name":"邮件"}),
            json!({"id":"wide","name":"WWWW"}),
            json!({"id":"slim","name":"iiii"}),
            json!({"id":"notes","name":"Product design review"}),
        ];
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let style = font(&crate::theme::with_system(&rt.state, false), 12.0, 500.0);
        let rail = rt.presented("island-shelf").unwrap().0;
        let right = rail[0] + rail[2];
        let labels = [tr("个人连接器"), tr("团队连接器")];
        let scopes = |rt: &Runtime<State>| {
            rt.elements()
                .into_iter()
                .filter(|e| e.label.as_ref().is_some_and(|label| labels.contains(label)))
                .map(|e| e.rect)
                .collect::<Vec<_>>()
        };
        let markers = scopes(&rt);
        assert_eq!(markers.len(), 3);
        assert!(
            markers
                .iter()
                .all(|r| r[0] >= rail[0] + COLUMN && r[0] + r[2] <= right)
        );
        for item in rt.state.islands.clone() {
            let key = format!("island-bookmark-{}", item["id"].as_str().unwrap());
            let name = item["name"].as_str().unwrap();
            let glyph = format!("{key}/face/glyph");
            let before = rt.presented(&glyph).unwrap().0;
            assert_eq!((before[0], before[2]), (rail[0], COLUMN));
            let (x, y) = rt.find(&key).unwrap();
            dwell(&mut rt, x, y);
            rt.settle_all();
            rt.frame(0.0);
            let [left, _, width, _] = rt.presented(&key).unwrap().0;
            let caption = rt
                .presented(&format!("{key}/face/caption/title"))
                .unwrap()
                .0;
            let text_width = rune::text::measure(name, &[], style, None).0;
            let start = caption[0] - right;
            let end = left + width - caption[0] - text_width;
            assert!(
                start > 0.0 && (start - end).abs() <= 1.0,
                "{name}: {start}, {end}"
            );
            assert_eq!(rt.presented(&glyph).unwrap().0, before);
            assert_eq!(scopes(&rt), markers);
            assert_eq!(rt.presented("island-shelf").unwrap().0, rail);
        }
    }

    #[test]
    fn desktop_bookmark_springs_out_and_folds_back_without_moving_the_rail() {
        for reduced in [false, true] {
            let mut s = workbench();
            s.islands[1]["name"] = json!("Design review");
            let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
            rt.track_marks = true;
            rt.set_system_reduced_motion(reduced);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let rail = rt.presented("island-shelf").unwrap().0;
            let key = "island-bookmark-one";
            // Measure the piece the glass renderer actually receives, including
            // its presentation offset, rather than the final hit rectangle.
            let tab = |rt: &Runtime<State>| {
                let mut tabs = rt.instances.iter().zip(&rt.marks).filter_map(|(i, &mark)| {
                    (mark == crate::liquid::BOOKMARK_TAB && i.params[1] == rune::render::KIND_RECT)
                        .then_some(i.rect)
                });
                let first = tabs.next();
                assert!(tabs.next().is_none(), "two glass tabs (reduced {reduced})");
                first
            };
            let width = |rt: &Runtime<State>| tab(rt).map_or(STEP, |[x, _, w, _]| x + w - rail[0]);
            let (x, y) = rt.find(key).unwrap();
            dwell(&mut rt, x, y);
            let target = rt.presented(key).unwrap().0[2];
            assert!(target > STEP && target < STEP + TAB_REACH - BOUNCE);
            if reduced {
                assert!(rt.presented("island-bookmark-one/face/caption").unwrap().0[2] > 0.0);
            }
            rt.frame(0.05);
            if reduced {
                assert_eq!(width(&rt), target);
            } else {
                assert!(
                    STEP < width(&rt) && width(&rt) < target,
                    "width {}",
                    width(&rt)
                );
                let mut peak = width(&rt);
                for _ in 0..30 {
                    rt.frame(1.0 / 60.0);
                    peak = peak.max(width(&rt));
                    assert_eq!(rt.presented("island-shelf").unwrap().0, rail);
                }
                assert!(peak > target && peak < target + BOUNCE, "{peak}");
            }
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(width(&rt), target);
            let start = tab(&rt).unwrap()[1];
            let (x, y) = rt.find("island-bookmark-two").unwrap();
            dwell(&mut rt, x, y);
            let next = rt.presented("island-bookmark-two").unwrap().0[2];
            assert!(next > target);
            rt.frame(1.0 / 30.0);
            let top = tab(&rt).unwrap()[1];
            let end = y - STEP / 2.0;
            if reduced {
                assert_eq!(top, end);
                assert_eq!(width(&rt), next);
            } else {
                assert!(target < width(&rt) && width(&rt) < next);
                assert!(
                    top > start && top < end,
                    "transfer {start} -> {top} -> {end}"
                );
            }
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(width(&rt), next);
            dwell(&mut rt, rail[0] + next + 30.0, y);
            rt.frame(0.05);
            if !reduced {
                assert!(
                    STEP < width(&rt) && width(&rt) < next,
                    "width {}",
                    width(&rt)
                );
            }
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(width(&rt), STEP);
            assert_eq!(rt.presented("island-shelf").unwrap().0, rail);
        }
    }

    #[test]
    fn pinning_space_moves_the_draggable_bookmark_without_duplicating_it() {
        let mut s = workbench();
        s.fixture = true;
        let mut rt = Runtime::new(s, crate::view::view, (1140., 760.), Env::new(false, 1.));
        rt.frame(0.);
        let original = rt.find("island-bookmark-space").unwrap();
        assert!(rt.find("space-entry").is_none());
        rt.state.owner_bar.push(SPACE.into());
        rt.invalidate();
        rt.frame(0.);
        assert!(rt.find("island-bookmark-space").is_none());
        let (x, y) = rt.find("space-entry").unwrap();
        assert!(y > rt.find("settings-entry").unwrap().1);
        rt.pointer_down(x, y);
        rt.pointer_move(x, y - 2. * STEP);
        rt.frame(0.);
        assert!(gesture::carried(&rt.state, SPACE));
        assert!(rt.find("dock-sort-indicator").is_none());
        rt.pointer_move(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
        assert!(!is_shown(&rt.state, SPACE));
        rt.state.owner_bar.retain(|key| key != SPACE);
        rt.invalidate();
        rt.frame(0.);
        assert_eq!(rt.find("island-bookmark-space"), Some(original));
        assert!(rt.find("space-entry").is_none());
    }

    #[test]
    fn pinned_space_and_usage_show_that_they_are_open_like_a_bookmark() {
        let mut s = workbench();
        s.fixture = true;
        s.owner_bar.push(SPACE.into());
        let mut rt = Runtime::new(s, crate::view::view, (1400., 800.), Env::new(false, 1.));
        rt.frame(0.);
        for (id, key) in [
            ("one", "island-bookmark-one"),
            (SPACE, "space-entry"),
            (USAGE, "usage-entry"),
        ] {
            let mark = format!("{key}/open-pane");
            assert!(rt.find(&mark).is_none());
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            assert!(is_shown(&rt.state, id));
            let [left, top, _, _] = rt.presented(key).unwrap().0;
            let [x, y, w, h] = rt.presented(&mark).unwrap_or_else(|| panic!("{mark}")).0;
            assert_eq!([x - left, y - top, w, h], [0., 6., 3., 20.], "{key}");
            // Opened from its preview, the key is joined to the panel instead.
            rt.update(|s, _| {
                minimize(s, id);
                glance::enter(s, id, true);
                glance::expand(s, id);
            });
            rt.frame(0.);
            assert!(rt.find(&format!("{key}/linked-tab")).is_some(), "{key}");
            assert!(rt.find(&mark).is_none(), "{key}");
            rt.update(|s, _| {
                minimize(s, id);
                s.island_dock.glance = Default::default();
            });
            rt.frame(0.);
        }
    }

    #[test]
    fn desktop_shortcuts_stay_pinned_while_bookmarks_scroll_and_survive_hide_all() {
        for height in [480., 730.] {
            let mut s = workbench();
            s.fixture = true;
            s.islands
                .extend((0..36).map(|i| json!({"id":format!("extra-{i}"),"name":"Extra"})));
            let mut rt = Runtime::new(s, crate::view::view, (1060., height), Env::new(false, 1.0));
            rt.frame(0.);
            let keys = [
                "island-add",
                "settings-entry",
                "usage-entry",
                "market-entry",
            ];
            let positions = |rt: &Runtime<State>| keys.map(|key| rt.presented(key).unwrap().0);
            let pinned = positions(&rt);
            let shelf = rt.presented("island-shelf").unwrap().0;
            for [x, y, w, h] in pinned {
                assert_eq!((x, w, h), (shelf[0], STEP, STEP));
                assert!(y + h <= shelf[1] + shelf[3] && y + h < height);
            }
            assert!(pinned.windows(2).all(|p| p[0][1] + STEP <= p[1][1]));
            let (x, y) = rt.find("island-bookmark-one").unwrap();
            rt.wheel(x, y, -185.);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            assert!(rt.find("island-bookmark-one").is_none_or(|p| p.1 < y));
            assert_eq!(positions(&rt), pinned);
            // A compact card temporarily hides the dock and adds its Bot bookmark.
            // Opening and closing it must not reset the bookmark scroll position.
            let bookmark = "island-bookmark-extra-5";
            let scrolled = rt.find(bookmark).unwrap().1;
            for open in [true, false] {
                let (x, y) = rt.find("market-entry").unwrap();
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.);
                rt.settle_all();
                rt.frame(0.);
                assert_eq!(rt.find("stage").is_some(), open);
            }
            assert_eq!(rt.find(bookmark).unwrap().1, scrolled);
            collapse(&mut rt.state);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            assert!(rt.find("settings-entry").is_some() && rt.find("island-add").is_none());
            let (x, y) = rt.find("island-restore-all").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            assert_eq!(positions(&rt), pinned);
        }
    }

    /// The value a screen reader hears after the name of a control.
    fn spoken_value(rt: &Runtime<State>, key: &str) -> Option<String> {
        let (_, node) = (rt.accessibility_tree().nodes.into_iter())
            .find(|(_, node)| node.author_id() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"));
        node.value().map(str::to_owned)
    }

    #[test]
    fn hidden_widgets_leave_what_the_bots_wait_for_on_the_restore_key() {
        let key = "island-restore-all";
        let waiting = |n: &str| Some(genmubot_client_core::i18n::t("{0} 项等你处理", &[n]));
        // What the Bot has, what the group chat has, and what the key shows and says.
        for (pending, unread, group, count, spoken) in [
            (0, false, 0, None, None),
            (0, true, 0, None, Some(tr("未读"))),
            (135, true, 0, Some("99+"), waiting("135")),
            (0, false, 2, Some("2"), waiting("2")),
            (1, true, 2, Some("3"), waiting("3")),
        ] {
            let mut s = workbench();
            s.bots = vec![
                json!({"id":"chat","name":"Bot","unread":unread,"pending_actions":pending}),
                json!({"id":"group","name":"Group","members":["chat"],"pending_actions":group}),
            ];
            s.selected = Some("chat".into());
            collapse(&mut s);
            let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
            rt.frame(0.0);
            assert_eq!(spoken_value(&rt, key), spoken);
            let [x, y, w, h] = rt.presented(key).unwrap().0;
            assert_eq!((w, h), (if spoken.is_some() { RAIL } else { STEP }, STEP));
            let marks = (rt.elements().into_iter())
                .filter(|e| e.path.contains(&format!("{key}/marker/")) && e.role == "status")
                .collect::<Vec<_>>();
            assert_eq!(
                marks.len(),
                usize::from(count.is_some()) + usize::from(unread)
            );
            assert_eq!(marks.iter().find_map(|e| e.text.as_deref()), count);
            for mark in &marks {
                let [left, top, width, height] = mark.rect;
                assert!(left >= x + COLUMN && left + width <= x + w);
                assert!(top >= y && top + height <= y + h);
            }
            // The number belongs to the key: a press on it brings the widgets back.
            let (x, y) = (x + w - 4.0, y + h / 2.0);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            assert!(!rt.state.island_dock.collapsed);
        }
    }

    #[test]
    fn a_crowded_rail_shows_that_it_scrolls_and_opens_every_name_in_full() {
        // The bookmark at a height of the window, and where it starts.
        let at = |rt: &Runtime<State>, y: f32| {
            rt.elements()
                .into_iter()
                .filter_map(|e| Some((e.key?, e.rect[1])))
                .find(|(key, row)| {
                    key.starts_with("island-bookmark-") && (*row..row + STEP).contains(&y)
                })
                .unwrap()
        };
        for (text, zoom) in [(14.0, 100.0), (18.0, 80.0)] {
            let mut s = workbench();
            (s.font_size, s.ui_size) = (text, zoom);
            s.islands
                .extend((0..36).map(|i| json!({"id":format!("extra-{i}"),"name":"Extra"})));
            let mut rt = Runtime::new(
                s,
                |s, cx| {
                    let k = crate::theme::with_system(s, cx.system_dark());
                    col().child(shelf(s, &k, false, 500.0))
                },
                (640.0, 520.0),
                Env::new(false, 1.0),
            );
            rt.set_full_keyboard_access(true);
            rt.frame(0.0);
            let [left, top, _, height] = rt.presented("island-bookmarks").unwrap().0;
            let bottom = top + height;
            let (_, row) = at(&rt, bottom);
            assert_eq!(bottom - row, STEP / 2.0, "half a bookmark shows");
            assert!(
                rt.instances
                    .iter()
                    .any(|i| i.rect[1] > row && i.rect[1] < bottom && i.fade != [0; 4]),
                "and fades out"
            );
            // The second round meets a bookmark cut off at the top.
            for y in [bottom - 0.5, top + 0.5] {
                let (key, _) = at(&rt, y);
                dwell(&mut rt, left + 18.0, y);
                rt.frame(0.1);
                let [x, _, width, _] = rt.presented(key.as_str()).unwrap().0;
                assert!(
                    rt.instances.iter().all(|i| i.rect[0] < x + width),
                    "the scroll bar lies over the chat"
                );
                rt.settle_all();
                rt.frame(1.0);
                assert_eq!(rt.state.island_dock.flyout.as_ref(), Some(&key));
                let (now, row) = at(&rt, y);
                assert_eq!(now, key, "the pointer stays on it");
                assert!(
                    row > top - 0.5 && row + STEP < bottom + 0.5,
                    "{key} is cut off at {row}, between {top} and {bottom}"
                );
            }
            if text > 14.0 {
                continue;
            }
            for _ in 0..15 {
                rt.key(rune::KeyEvent {
                    key: rune::Key::Tab,
                    mods: rune::Mods::default(),
                });
                rt.frame(0.0);
                let button = rt.elements().into_iter().find(|e| e.focused).unwrap();
                assert!(
                    button.rect[1] + STEP + 5.0 <= bottom,
                    "no room for the ring of {:?}",
                    button.key
                );
            }
        }
    }

    #[test]
    fn desktop_bookmark_scroll_view_keeps_the_moving_tip_round() {
        for zoom in [80.0, 100.0, 130.0] {
            let mut s = workbench();
            s.ui_size = zoom;
            s.islands[1]["name"] = json!("W".repeat(30));
            s.islands
                .extend((0..36).map(|i| json!({"id":format!("extra-{i}"),"name":"Extra"})));
            let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
            rt.track_marks = true;
            rt.frame(0.0);
            let short = rt.find("island-bookmark-one").unwrap();
            let long = rt.find("island-bookmark-two").unwrap();
            let outside = (900.0, short.1);
            for ((x, y), frames) in [
                (long, 48),
                (short, 48),
                (long, 48),
                (short, 5),
                (long, 8),
                (outside, 48),
            ] {
                rt.pointer_move(x, y);
                for _ in 0..frames {
                    rt.frame(1.0 / 120.0);
                    for (i, &mark) in rt.instances.iter().zip(&rt.marks) {
                        if mark == crate::liquid::BOOKMARK_TAB
                            && i.params[1] == rune::render::KIND_RECT
                        {
                            let tip = i.rect[0] + i.rect[2];
                            assert!(
                                tip <= i.clip[2] + 0.5,
                                "zoom {zoom}: tip {tip} clipped at {} on move to {x}, {y}",
                                i.clip[2]
                            );
                        }
                    }
                }
                if (x, y) != outside {
                    assert!(rt.marks.contains(&crate::liquid::BOOKMARK_TAB));
                }
            }
        }
    }

    #[test]
    fn desktop_bookmark_opens_from_its_flyout_even_on_a_scrolling_shelf() {
        let long = "Long calendar title that cannot fit on a bookmark";
        for (count, title, help_title) in [
            (0, "日历", None),
            (36, "日历", None),
            (0, long, Some(long)),
            (36, long, Some(long)),
        ] {
            let mut s = workbench();
            s.fixture = true;
            s.islands[0]["name"] = json!(title);
            s.islands
                .extend((0..count).map(|i| json!({"id":format!("extra-{i}"),"name":"Extra"})));
            let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
            rt.frame(0.0);
            let key = "island-bookmark-one";
            let bounds = |rt: &mut Runtime<State>, key| rt.presented(key).unwrap().0;
            let [left, top, width, height] = bounds(&mut rt, key);
            let shelf = bounds(&mut rt, "island-shelf");
            assert_eq!((left, width), (shelf[0], STEP));
            assert_eq!(shelf[2], width);
            let y = top + height * 0.5;
            let move_to = |rt: &mut Runtime<State>, x| {
                dwell(rt, x, y);
                rt.settle_all();
                rt.frame(0.0);
            };
            move_to(&mut rt, left + 18.0);
            let expanded = bounds(&mut rt, key)[2];
            assert_eq!(
                expanded == STEP + MAX_LABEL + 2.0 * LABEL_PAD,
                help_title.is_some()
            );
            assert!(expanded > STEP);
            assert_eq!(bounds(&mut rt, "island-shelf"), shelf);
            assert_eq!(bounds(&mut rt, "island-bookmark-two")[2], width);
            // Dwell near the far edge long enough to reveal an overlay scroll bar.
            let end = left + expanded - 2.0;
            move_to(&mut rt, end);
            rt.frame(0.25);
            assert_eq!(bounds(&mut rt, key)[2], expanded);
            let help = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .and_then(|e| e.help);
            assert_eq!(help.as_deref(), help_title, "only clipped titles need help");
            rt.pointer_down(end, y);
            rt.pointer_up(end, y);
            rt.frame(0.0);
            assert!(is_shown(&rt.state, "one"));
        }
    }

    #[test]
    fn tab_reveals_one_desktop_bookmark_at_a_time() {
        let mut rt = Runtime::new(
            workbench(),
            |s, cx| {
                let k = crate::theme::with_system(s, cx.system_dark());
                col().child(shelf(s, &k, false, 500.0))
            },
            (640.0, 520.0),
            Env::new(false, 1.0),
        );
        rt.set_full_keyboard_access(true);
        rt.frame(0.0);
        // A pending pointer reveal must not take the label back from Tab.
        let (x, y) = rt.find("island-bookmark-two").unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.0);
        for _ in 0..2 {
            rt.key(rune::KeyEvent {
                key: rune::Key::Tab,
                mods: rune::Mods::default(),
            });
            rt.frame(0.0);
            let focused = rt.state.island_dock.flyout.clone().unwrap();
            rt.frame(0.2);
            assert_eq!(rt.state.island_dock.flyout.as_ref(), Some(&focused));
            rt.settle_all();
            rt.frame(0.0);
            let buttons = rt
                .elements()
                .into_iter()
                .filter(|e| {
                    e.key.as_deref().is_some_and(|key| {
                        key.starts_with("island-bookmark-") || key == "sidebar-restore"
                    })
                })
                .collect::<Vec<_>>();
            assert_eq!(buttons.iter().filter(|e| e.focused).count(), 1);
            for button in buttons {
                if button.focused {
                    let title = format!("{}/face/caption/title", button.key.unwrap());
                    assert_eq!(
                        button.rect[2],
                        STEP + rt.presented(&title).unwrap().0[2] + 2.0 * LABEL_PAD
                    );
                } else {
                    assert_eq!(button.rect[2], STEP);
                }
            }
        }
        dwell(&mut rt, x, y);
        assert_eq!(
            rt.state.island_dock.flyout.as_deref(),
            Some("island-bookmark-two")
        );
    }

    #[test]
    fn a_bookmark_sorts_by_pointer_travel_even_after_the_row_moves() {
        for zoom in [80., 100., 130.] {
            let mut s = workbench();
            s.ui_size = zoom;
            s.fixture = true;
            let mut rt = Runtime::new(s, crate::view::view, (1440., 860.), Env::new(false, 1.));
            rt.check_live_only(false);
            rt.frame(0.);
            let (x, y) = rt.find("island-bookmark-one").unwrap();
            rt.pointer_down(x, y);
            rt.frame(0.);
            let before = rt.stats.commits;
            for dy in [22., 28., 30., 32.] {
                rt.pointer_move(x, y + dy * zoom / 100.);
                rt.frame(0.);
                assert!(rt.find("dock-sort-indicator").is_some(), "{zoom}%, {dy}");
            }
            assert_eq!(rt.stats.commits - before, 1, "same destination");
            rt.pointer_up(x, y + STEP * zoom / 100.);
            rt.frame(0.);
            assert!(
                rt.state
                    .island_dock
                    .order
                    .ends_with(&["two".into(), "one".into()])
            );
            assert!(rt.find("dock-sort-indicator").is_none());
        }
    }

    #[test]
    fn increased_contrast_shows_in_full_where_a_bookmark_lands() {
        let mut s = workbench();
        s.fixture = true;
        s.theme_mode = "dark".into();
        s.glass_colors = vec!["#3a4fd1".into()];
        let mut rt = Runtime::new(s, crate::view::view, (1440., 860.), Env::new(false, 1.));
        for on in [false, true] {
            rt.set_system_increased_contrast(on);
            rt.frame(0.);
            let (x, y) = rt.find("island-bookmark-one").unwrap();
            rt.pointer_down(x, y);
            rt.frame(0.);
            rt.pointer_move(x, y + 28.);
            rt.frame(0.);
            let line = crate::theme::for_state(&rt.state).c.border_focus;
            let at = rt.presented("dock-sort-indicator").unwrap().0;
            let mark = rt.instances.iter().find(|i| i.rect == at).unwrap();
            assert_eq!(mark.fill == line.premul_srgb(1.), on);
            rt.pointer_up(x, y);
            rt.frame(0.);
        }
    }

    #[test]
    fn a_floating_card_blocks_dock_drops_behind_it() {
        let mut s = workbench();
        s.fixture = true;
        super::super::market::sheet::press(&mut s);
        let mut rt = Runtime::new(s, crate::view::view, (1440., 840.), Env::new(false, 1.));
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let [left, top, ..] = rt.state.stage.card.get();
        let before = rt.state.island_dock.layout.columns.clone();
        let (x, y) = rt.find("island-bookmark-one").unwrap();
        rt.pointer_down(x, y);
        rt.frame(0.);
        // Crossing the exposed pane previews a drop. The card must cancel it.
        rt.pointer_move(108., top + 80.);
        rt.frame(0.);
        assert!(rt.find("dock-drop-indicator").is_some());
        rt.pointer_move(left + 80., top + 80.);
        rt.frame(0.);
        assert!(rt.find("dock-drop-indicator").is_none());
        rt.pointer_up(left + 80., top + 80.);
        rt.frame(0.);
        assert_eq!(rt.state.island_dock.layout.columns, before);
        assert!(rt.find("island-bookmark-one").is_some());
    }

    #[test]
    fn a_bookmark_can_leave_the_rail_return_and_cancel_without_opening() {
        let size = (1440., 860.);
        let mut rt = rune::App::new(rune::AppSpec::new(
            "Dock",
            size,
            workbench,
            crate::view::view,
        ))
        .headless_runtime(size, Env::new(false, 2.));
        rt.state.fixture = true;
        rt.set_window_pixels(Some((-1200, 40)));
        rt.frame(0.);
        rt.settle_all();
        assert!(rt.find("widget-one").is_none(), "initially a bookmark");
        let order = rt.state.island_dock.order.clone();
        let (x, y) = rt.find("island-bookmark-one").unwrap();
        for escape in [true, false] {
            rt.pointer_down(x, y);
            rt.frame(0.);
            for (px, on_rail, near_edge) in [
                (x, true, false),
                (x + 240., false, false),
                (1430., false, true),
                (x + 240., false, false),
                (x, true, false),
            ] {
                rt.pointer_move(px, y + STEP);
                rt.frame(0.);
                assert_eq!(rt.find("dock-sort-indicator").is_some(), on_rail);
                assert_eq!(rt.shared_window_keys().len(), usize::from(near_edge));
            }
            if escape {
                rt.key(rune::KeyEvent {
                    key: rune::Key::Escape,
                    mods: Default::default(),
                });
            } else {
                rt.pointer_move(x, y);
            }
            rt.frame(0.);
            rt.pointer_up(x, y);
            rt.frame(0.);
            rt.settle_all();
            assert!(rt.state.island_dock.carry.is_none());
            assert!(rt.find("dock-sort-indicator").is_none());
            assert!(rt.shared_window_keys().is_empty());
            assert_eq!(rt.state.island_dock.order, order);
            assert!(
                rt.find("widget-one").is_none(),
                "opened after escape={escape}"
            );
        }
    }

    #[test]
    fn a_dragged_bookmark_follows_the_pointer() {
        let mut s = workbench();
        s.fixture = true;
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        rt.track_marks = true;
        rt.frame(0.0);
        let (x, y) = rt.find("island-bookmark-one").unwrap();
        dwell(&mut rt, x, y);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.marks.contains(&crate::liquid::BOOKMARK_TAB));
        let ([_, before, ..], _) = rt.presented("island-bookmark-one").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_move(x, y + 120.0);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let ([_, after, ..], _) = rt.presented("island-bookmark-one").unwrap();
        assert!(after - before > 100.0, "{before} -> {after}");
        assert!(!rt.marks.contains(&crate::liquid::BOOKMARK_TAB));
        rt.pointer_up(x, y + 120.0);
    }

    #[test]
    fn desktop_shelf_and_panel_header_place_a_widget_on_the_requested_side() {
        let mut s = workbench();
        s.fixture = true;
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let drag = |rt: &mut Runtime<State>, from, to: (f32, f32)| {
            let (x, y) = rt.find(from).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_move(to.0, to.1);
            rt.frame(0.0);
            assert!(rt.find("dock-drop-indicator").is_some());
            rt.pointer_up(to.0, to.1);
            // The drop glides into place; land it before reading where things are.
            rt.settle_all();
            rt.frame(0.0);
        };
        drag(&mut rt, "island-bookmark-one", (35.0, 190.0));
        assert_eq!(
            rt.state.island_dock.layout.columns,
            vec![vec!["one"], vec![BOT]]
        );
        drag(
            &mut rt,
            "island-pane-one/content-dialog/content-header",
            (424.0, 175.0),
        );
        assert_eq!(rt.state.island_dock.layout.columns, vec![vec!["one", BOT]]);
        assert!(rt.state.island_dock.carry.is_none());
    }

    #[test]
    fn dropping_widget_bookmarks_and_headers_on_chat_preserves_drafts_and_quotes_the_edit() {
        for header in [false, true] {
            for zoom in [100.0, 130.0] {
                let mut s = workbench();
                s.fixture = true;
                s.ui_size = zoom;
                s.bots = vec![
                    json!({"id":"main","name":"Main","main":true}),
                    json!({"id":"author","name":"Author"}),
                ];
                s.selected = Some("main".into());
                s.islands[0]["bot_id"] = "author".into();
                s.thread_of.insert("author".into(), "saved-tab".into());
                s.drafts
                    .insert("author#saved-tab".into(), "author draft".into());
                s.composer = TextEdit::new("main draft");
                if header {
                    show(&mut s, "one");
                }
                let mut rt =
                    Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                let before = rt.state.island_dock.layout.columns.clone();
                let source = if header {
                    "island-pane-one/content-dialog/content-header"
                } else {
                    "island-bookmark-one"
                };
                // A header is held by its title; at a larger UI size its keys cover its middle.
                let (x, y) = if header {
                    let ([left, top, _, height], _) = rt.presented(source).unwrap();
                    (left + 24.0, top + height / 2.0)
                } else {
                    rt.find(source).unwrap()
                };
                let ([left, top, width, height], _) = rt.presented("chat-surface").unwrap();
                let to = (left + width * 0.8, top + height * 0.4);
                rt.pointer_down(x, y);
                rt.pointer_move(to.0, to.1);
                rt.frame(0.0);
                assert!(rt.find("dock-drop-indicator").is_some());
                rt.pointer_up(to.0, to.1);
                rt.frame(0.0);
                assert_eq!(rt.state.selected.as_deref(), Some("author"));
                assert_eq!(rt.state.thread.as_deref(), Some("saved-tab"));
                assert_eq!(rt.state.composer.text, "author draft");
                assert_eq!(rt.state.drafts["main"], "main draft");
                assert_eq!(rt.state.island_dock.layout.columns, before);
                let reply = rt.state.selected_references().reply.unwrap();
                assert_eq!(reply.from, crate::composition::ReplyFrom::Edit);
                assert_eq!(reply.entry, 0);
                assert_eq!(reply.name.as_deref(), Some("日历"));
                assert_eq!(reply.text, tr("改这个挂件"));
                assert!(
                    !rt.state
                        .actions
                        .iter()
                        .any(|action| matches!(action, Action::Send { .. }))
                );
                rt.state.chat_loading = false;
                rt.state.actions.clear();
                rt.state.queue_send();
                assert!(
                    matches!(rt.state.actions.last(), Some(Action::Send { bot, thread: Some(thread), snapshot, .. })
                    if bot == "author" && thread == "saved-tab" && snapshot.payload()["reply"]["from"] == "edit" && snapshot.payload()["content"] == "author draft")
                );
            }
        }
    }

    #[test]
    fn the_chat_says_what_a_dropped_widget_becomes_or_shows_no_target() {
        let (quote, edit) = (tr("引用到对话"), tr("让 AI 改"));
        let author = "W".repeat(30);
        for (id, covered, archived, words) in [
            ("one", false, false, Some(format!("{edit} · {author}"))),
            ("one", true, false, None),
            ("two", false, false, Some(edit.clone())),
            ("pinned", false, false, None),
            ("calendar", false, false, Some(quote.clone())),
            ("notion", false, false, None),
            // The conversation in view takes nothing, that of another Bot does.
            ("calendar", false, true, None),
            ("two", false, true, None),
            ("one", false, true, Some(format!("{edit} · {author}"))),
        ] {
            let mut s = workbench();
            s.fixture = true;
            s.bots = vec![
                json!({"id":"main","name":"Main","main":true}),
                json!({"id":"author","name":author}),
            ];
            s.selected = Some("main".into());
            if archived {
                s.thread = Some("old".into());
                s.threads = vec![json!({"id":"old","archived":true})];
            }
            s.islands[0]["bot_id"] = "author".into();
            s.islands.extend(
                ["calendar", "notion"].map(|kind| json!({"id":kind,"name":kind,"kind":kind})),
            );
            // The other app has nothing to quote yet.
            s.panel_cache.insert(
                "/connector-widgets/calendar".into(),
                json!({"events":[{"title":"Review","start":"2099-01-01","end":"2099-01-02",
                    "all_day":true,"place":"","url":"https://calendar.google.com/a"}]}),
            );
            let mut rt = Runtime::new(s, crate::view::view, (780.0, 640.0), Env::new(false, 1.0));
            rt.frame(0.0);
            let (x, y) = rt.find(&format!("island-bookmark-{id}")).unwrap();
            let ([left, top, width, height], _) = rt.presented("chat-surface").unwrap();
            let to = (left + width * 0.8, top + height * 0.4);
            rt.pointer_down(x, y);
            rt.pointer_move(to.0, to.1);
            rt.frame(0.0);
            if covered {
                rt.update(|s, _| s.panel = Some("appearance".into()));
                rt.pointer_move(to.0 + 1.0, to.1);
                rt.frame(0.0);
            }
            let frame = rt.presented("dock-drop-indicator").map(|(rect, _)| rect);
            let label = rt.elements().into_iter().find(|e| {
                e.text
                    .as_ref()
                    .is_some_and(|text| text.starts_with(&quote) || text.starts_with(&edit))
            });
            assert_eq!(
                label.as_ref().and_then(|e| e.text.clone()),
                words,
                "{id}, covered: {covered}, archived: {archived}"
            );
            assert_eq!(frame.is_some(), words.is_some());
            if let Some(([left, _, width, _], label)) = frame.zip(label) {
                let [x, _, w, _] = label.rect;
                assert!(x > left && x + w < left + width, "{id}: {x} {w}");
            }
            rt.pointer_up(to.0, to.1);
            rt.frame(0.0);
            assert_eq!(
                rt.state.selected_references().reply.is_some(),
                words.is_some(),
                "{id}, covered: {covered}, archived: {archived}"
            );
        }
    }

    #[test]
    fn widget_chat_drop_rejects_a_changed_backend_and_mail_stays_out_of_the_edit_flow() {
        for mailbox in [false, true] {
            let mut s = workbench();
            s.fixture = true;
            s.bots = vec![json!({"id":"main","name":"Main","main":true})];
            s.selected = Some("main".into());
            let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
            rt.frame(0.0);
            let source = if mailbox {
                "island-bookmark-pinned"
            } else {
                "island-bookmark-one"
            };
            let (x, y) = rt.find(source).unwrap();
            let ([left, top, width, height], _) = rt.presented("chat-surface").unwrap();
            let to = (left + width * 0.8, top + height * 0.4);
            rt.pointer_down(x, y);
            rt.pointer_move(to.0, to.1);
            rt.frame(0.0);
            if !mailbox {
                rt.update(|s, _| s.backend_session = Some(5));
                rt.frame(0.0);
            }
            rt.pointer_up(to.0, to.1);
            rt.frame(0.0);
            assert!(rt.state.selected_references().reply.is_none());
            assert_eq!(rt.state.selected.as_deref(), Some("main"));
        }
    }

    #[test]
    fn native_bookmarks_open_minimize_and_enter_the_existing_mail_panel() {
        let mut s = workbench();
        s.fixture = true;
        s.bots = vec![json!({"id": "chat", "name": "Bot"})];
        s.selected = Some("chat".into());
        s.mail.session = Some(4);
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        let click = |rt: &mut Runtime<State>, key: &str| {
            rt.settle_all();
            rt.frame(0.0);
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
        };
        rt.frame(0.0);
        click(&mut rt, "island-bookmark-one");
        assert!(is_shown(&rt.state, "one"));
        assert!(rt.find("widget-one").is_some());
        assert!(rt.find("chat-surface").is_some());
        assert!(rt.find("island-bookmark-one/open-pane").is_some());
        click(&mut rt, "island-bookmark-two");
        assert!(rt.find("island-column-0/island-pane-bots").is_some());
        let (_, first_y) = rt.find("island-column-1/island-pane-one").unwrap();
        let (_, second_y) = rt.find("island-column-1/island-pane-two").unwrap();
        assert!(first_y < second_y);
        click(&mut rt, "island-add");
        click(&mut rt, "island-collapse-all");
        assert!(rt.find("chat-surface").is_some());
        assert!(shown_ids(&rt.state).is_empty());
        assert!(rt.find("island-bookmark-pinned").is_none());
        open_saved(&mut rt.state, "pinned");
        assert!(shown_ids(&rt.state).is_empty());
        click(&mut rt, "island-restore-all");
        assert_eq!(shown_ids(&rt.state), vec![BOT, "one", "two"]);
        click(&mut rt, "island-add");
        click(&mut rt, "island-layouts");
        rt.state.island_dock.input = TextEdit::new("Daily");
        click(&mut rt, "island-layout-save");
        assert!(rt.state.island_dock.layouts.contains_key("Daily"));
        click(&mut rt, "island-layout-load-0");
        click(&mut rt, "island-minimize-one");
        assert!(rt.find("island-bookmark-one").is_some());
        assert!(rt.find("island-bookmark-one/open-pane").is_none());
        assert!(rt.find("island-column-1/island-pane-two").is_some());
        click(&mut rt, "island-bookmark-pinned");
        assert!(rt.state.panel.is_none());
        assert!(rt.find("island-pane-pinned").is_some());
        assert_eq!(rt.state.mail.current.as_deref(), Some("pinned"));
    }

    #[test]
    fn an_open_widget_keeps_delete_in_more_away_from_minimize_and_still_confirms() {
        let mut s = workbench();
        s.fixture = true;
        s.ready = true;
        s.backend_session = Some(4);
        s.bots = vec![json!({"id": "chat", "name": "Bot"})];
        s.selected = Some("chat".into());
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        let click = |rt: &mut Runtime<State>, key: &str| {
            rt.settle_all();
            rt.frame(0.0);
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
        };
        rt.frame(0.0);
        click(&mut rt, "island-bookmark-one");
        assert!(rt.find("island-delete-one").is_none());
        click(&mut rt, "island-more-one");
        click(&mut rt, "island-delete");
        assert!(
            rt.state.actions.is_empty(),
            "nothing is deleted before the confirmation"
        );
        // The card stands exactly as tall as its words: under the title + consequence come 18pt,
        // the 32pt keys, and the 20pt inset, nothing clipped and no slack.
        let rect = |rt: &Runtime<State>, of: &dyn Fn(&rune::ElementInfo) -> bool| {
            rt.elements().into_iter().find(|e| of(e)).unwrap().rect
        };
        let card = rect(&rt, &|e| e.key.as_deref() == Some("island-popup"));
        let words = rect(&rt, &|e| {
            e.text.as_deref().is_some_and(|t| t.ends_with("无法恢复。"))
        });
        let slack = card[1] + card[3] - (words[1] + words[3]) - 70.0;
        assert!(slack.abs() < 0.5, "the card is {slack} off its words");
        click(&mut rt, "island-delete-confirm");
        assert!(rt.state.actions.iter().any(|a| matches!(a, Action::Scoped { action, .. } if matches!(action.as_ref(), Action::DeleteIsland(id) if id == "one"))
            || matches!(a, Action::DeleteIsland(id) if id == "one")));
    }

    #[test]
    fn native_widget_creation_and_edit_forms_send_scoped_prompts() {
        use crate::model::SendOrigin;
        use rune::{Ime, Key, KeyEvent, Mods};
        let mut s = workbench();
        s.fixture = true;
        s.bots = vec![
            json!({"id":"main","name":"Main","main":true}),
            json!({"id":"author","name":"Author"}),
        ];
        s.selected = Some("main".into());
        s.islands[0]["bot_id"] = "author".into();
        s.composer = TextEdit::new("keep the chat draft");
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        let click = |rt: &mut Runtime<State>, key: &str| {
            rt.settle_all();
            rt.frame(0.0);
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
        };
        click(&mut rt, "island-add");
        for index in 0..6 {
            assert!(rt.find(&format!("island-template-{index}")).is_some());
        }
        click(&mut rt, "island-ask-input/value/input");
        rt.ime(Ime::Commit("make a calendar".into()));
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(matches!(rt.state.actions.pop(), Some(Action::Send {
            origin: SendOrigin::Widget, bot, thread: None, snapshot, ..
        }) if bot == "main" && snapshot.payload()["content"] == genmubot_client_core::i18n::bundled_t("做一个挂件：{0}", &["make a calendar"])));
        assert!(rt.state.island_dock.popup.is_some());
        click(&mut rt, "panel-close");
        click(&mut rt, "island-add");
        click(&mut rt, "island-template-2");
        assert!(matches!(rt.state.actions.pop(), Some(Action::Send {
            origin: SendOrigin::Widget, bot, thread: None, snapshot, ..
        }) if bot == "main" && snapshot.payload()["display_content"].is_string()
            && snapshot.payload().get("reply").is_none()));
        assert!(rt.state.island_dock.popup.is_none());
        click(&mut rt, "island-bookmark-one");
        click(&mut rt, "island-more-one");
        click(&mut rt, "island-ask");
        click(&mut rt, "island-ask-input/value/input");
        rt.ime(Ime::Commit("put dates first".into()));
        rt.frame(0.0);
        click(&mut rt, "island-ask-send");
        assert!(matches!(rt.state.actions.pop(), Some(Action::Send {
            origin: SendOrigin::Widget, bot, thread: None, snapshot, ..
        }) if bot == "author" && snapshot.payload()["content"] == genmubot_client_core::i18n::bundled_t("修改挂件「{0}」：{1}", &["日历", "put dates first"])));
        assert_eq!(rt.state.composer.text, "keep the chat draft");
    }

    #[test]
    fn a_widget_dialog_takes_every_word_while_something_else_is_saved() {
        for (keys, sends) in [
            (&["island-add"][..], true),
            (&["island-more-one", "island-ask"], true),
            (&["island-more-one", "island-rename"], false),
        ] {
            let mut s = workbench();
            s.fixture = true;
            s.bots = vec![json!({"id": "main", "name": "Main", "main": true})];
            super::super::widget::fixture_load(&mut s, "one", "widget({})", json!({}));
            let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
            for key in keys {
                rt.settle_all();
                rt.frame(0.0);
                let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.0);
            }
            let key = |rt: &mut Runtime<State>, key| {
                rt.key(rune::KeyEvent {
                    key,
                    mods: rune::Mods::default(),
                });
                rt.frame(0.0);
            };
            let out = |rt: &Runtime<State>| {
                rt.state.actions.iter().any(|action| match action {
                    Action::Send { .. } => sends,
                    Action::Scoped { action, .. } => {
                        !sends && matches!(**action, Action::EditIsland { .. })
                    }
                    Action::EditIsland { .. } => !sends,
                    _ => false,
                })
            };
            assert!(rt.state.island_dock.input.focused, "{keys:?}");
            rt.ime(rune::Ime::Commit("一".into()));
            rt.frame(0.0);
            rt.state.busy = true;
            rt.frame(0.0);
            key(&mut rt, rune::Key::Text(" ".into()));
            rt.ime(rune::Ime::Commit("二".into()));
            rt.frame(0.0);
            // Return waits with the words in place.
            key(&mut rt, rune::Key::Enter);
            let words = rt.state.island_dock.input.text.clone();
            assert!(words.ends_with("一 二"), "{keys:?}: {words}");
            assert!(rt.state.island_dock.popup.is_some(), "{keys:?}");
            assert!(!out(&rt), "{keys:?}");
            rt.state.busy = false;
            rt.frame(0.0);
            key(&mut rt, rune::Key::Enter);
            assert!(out(&rt), "{keys:?}");
        }
    }

    #[test]
    fn hot_widget_copy_changes_the_menu_and_short_label_but_keeps_submitted_prompts() {
        use genmubot_client_core::i18n;
        use prompts::{Prompt, TEMPLATES, snapshot};

        let _guard = crate::desktop::TEXT_OVERLAY_TEST_LOCK.lock().unwrap();
        i18n::init(None);
        let mut s = workbench();
        s.fixture = true;
        s.bots = vec![json!({"id":"main","main":true})];
        s.island_dock.popup = Some(Popup::Add);
        let widget = json!({"name":"Notes"});
        let payloads = |bots: &[Value]| {
            [
                Prompt::Template(&TEMPLATES[0]),
                Prompt::Create("calendar"),
                Prompt::Edit {
                    widget: &widget,
                    text: "move the dates",
                },
            ]
            .map(|prompt| snapshot(4, bots, prompt).unwrap().payload())
        };
        let mut expected = payloads(&s.bots);
        let lines = json!({"ui": {
            "比赛": "Hot matches label",
            "用「{0}」模板做一个挂件": "Hot widget request: {0}",
            "做一个挂件：{0}": "Hot create instruction: {0}",
            "修改挂件「{0}」：{1}": "Hot edit instruction: {0}, {1}",
            "每场比赛一张卡片，比分是主角，下面列接下来的赛程": "Hot layout instruction",
            "想看什么比赛": "Hot question",
        }});
        i18n::overlay(Some(json!({"en": lines, "ja": lines, "zh": lines})));
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        rt.settle_all();
        rt.frame(0.0);
        let shown = rt
            .elements()
            .into_iter()
            .any(|e| e.text.as_deref() == Some("Hot matches label"));
        let sent = payloads(&rt.state.bots);
        i18n::overlay(None);
        assert!(shown, "the rendered template name should use the text pack");
        expected[0]["display_content"] = json!("Hot widget request: Hot matches label");
        assert_eq!(sent, expected);
        let entry = json!({
            "id":1, "kind":"user_message", "task_id":"t",
            "content":sent[0]["content"], "display_content":sent[0]["display_content"]
        });
        let rows = crate::presentation::dialogue(std::slice::from_ref(&entry));
        assert_eq!(rows[0]["text"], "Hot widget request: Hot matches label");
        rt.state.island_dock.popup = None;
        rt.state.selected = Some("main".into());
        rt.state.replace_messages(rows);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|e| e.text.as_deref() == Some("Hot widget request: Hot matches label"))
        );
        assert!(!elements.iter().any(|e| {
            e.text
                .as_deref()
                .is_some_and(|text| text.contains("ask_user"))
        }));
        let retry = crate::composition::SendSnapshot::retry(
            crate::composition::Scope::new(4, "main", None),
            &entry,
        )
        .unwrap();
        assert_eq!(retry.payload(), sent[0]);
    }

    /// Presses at `from`, moves to the chat's middle, and lets go, like a real drag.
    fn drag_to_chat(rt: &mut Runtime<State>, from: (f32, f32)) -> bool {
        let ([left, top, width, height], _) = rt.presented("chat-surface").unwrap();
        let to = (left + width * 0.5, top + height * 0.4);
        rt.pointer_down(from.0, from.1);
        rt.pointer_move(from.0 + 10.0, from.1);
        rt.frame(0.0);
        rt.pointer_move(to.0, to.1);
        rt.frame(0.0);
        let veil = rt.find("drop-veil").is_some();
        // A small copy of the card rides at the pointer.
        let zoom = crate::theme::zoom(&rt.state);
        let ([x, y, ..], _) = rt
            .presented("widget-card-carried")
            .expect("no copy of the card under the pointer");
        assert!(
            (x - (to.0 + 10.0 * zoom)).abs() < 1.0 && (y - (to.1 + 12.0 * zoom)).abs() < 1.0,
            "the copy sits at {x},{y}, the pointer at {to:?}"
        );
        rt.pointer_up(to.0, to.1);
        rt.frame(0.0);
        assert!(rt.find("widget-card-carried").is_none());
        veil
    }

    #[test]
    fn a_members_team_github_widget_is_readable_without_edit_or_chat_actions() {
        const ID: &str = "team-github-shared";
        let mut s = State::default();
        crate::fixtures::member_team_github(&mut s);
        manage(&mut s, ID);
        let menu = bookmark_menu(&s).unwrap();
        assert!(menu.contains("island-earlier"));
        assert!(!menu.contains("island-later"));
        for hidden in [
            "island-rename",
            "island-icon",
            "island-pin",
            "island-delete",
            "island-ask",
        ] {
            assert!(!menu.contains(hidden));
        }
        s.actions.clear();
        mutate(
            &mut s,
            ID,
            Menu::Actions,
            Action::EditIsland {
                id: ID.into(),
                changes: json!({"pinned":true}),
            },
        );
        manage(&mut s, ID);
        edit(&mut s, ID, Menu::Delete);
        assert!(s.island_dock.popup.is_none());
        assert!(s.actions.is_empty());

        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find(&format!("island-delete-{ID}")).is_none());
        assert!(rt.find(&format!("island-repositories-{ID}")).is_none());
        assert!(rt.find(&format!("island-more-{ID}")).is_none());
        assert!(rt.find(&format!("island-refresh-{ID}")).is_some());
        assert!(rt.find(&format!("island-minimize-{ID}")).is_some());

        let pr = rt.find("widget-row-r.0.0.0").unwrap();
        rt.pointer_down(pr.0, pr.1);
        rt.pointer_up(pr.0, pr.1);
        rt.frame(0.0);
        assert_eq!(
            rt.state.panel.as_deref(),
            Some(crate::view::connector_widget::pull::CARD)
        );
        crate::view::connector_widget::pull::close(&mut rt.state);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let ([left, top, width, height], _) = rt.presented("chat-surface").unwrap();
        let to = (left + width * 0.5, top + height * 0.4);
        let ([px, py, ..], _) = rt.presented(&format!("island-pane-{ID}")).unwrap();
        let pr = rt.find("widget-row-r.0.0.0").unwrap();
        for from in [pr, (px + 40.0, py + 18.0)] {
            rt.pointer_down(from.0, from.1);
            rt.pointer_move(from.0 + 10.0, from.1);
            rt.pointer_move(to.0, to.1);
            rt.frame(0.0);
            assert!(rt.find("dock-drop-indicator").is_none());
            assert!(rt.find("widget-card-carried").is_none());
            rt.pointer_up(to.0, to.1);
            rt.frame(0.0);
            assert!(rt.state.selected_references().reply.is_none());
        }
        open_menu(&mut rt.state, ID, None);
        rt.state.islands.clear();
        sync(&mut rt.state);
        assert!(rt.state.panel.is_none());
        assert!(!is_shown(&rt.state, ID));
    }

    fn tap_quote(rt: &mut Runtime<State>, key: &str) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    #[test]
    fn drag_a_notion_page_then_change_search_and_open_the_original_page() {
        let mut s = State::default();
        crate::fixtures::notion_widget(&mut s);
        let page = "https://app.notion.com/p/0123456789abcdef0123456789abcdef";
        s.panel_cache.insert(
            "/connector-widgets/notion?q=".into(),
            json!({"pages":[{"title":"Plan","url":page}]}),
        );
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let row = rt.find("widget-row-r.0.0.0").unwrap();
        assert!(drag_to_chat(&mut rt, row));
        let card = rt.state.selected_references().reply.unwrap().card.unwrap();
        assert_eq!(card.kind, "notion");
        assert_eq!(card.title, "Plan");
        assert_eq!(card.target, page);
        rt.state.panel_cache.remove("/connector-widgets/notion?q=");
        tap_quote(&mut rt, "composer-reply-open");
        assert_eq!(
            rt.state.panel.as_deref(),
            Some(crate::view::connector_widget::notion::CARD)
        );
        assert!(
            !rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::OpenUrl(_)))
        );
    }

    #[test]
    fn drag_a_github_pr_and_reopen_the_same_card_in_draft_and_history() {
        use crate::view::connector_widget::pull;
        let mut s = State::default();
        crate::fixtures::github_widget(&mut s);
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let row = rt.find("widget-row-r.0.0.0").unwrap();
        assert!(drag_to_chat(&mut rt, row));
        let reply = rt.state.selected_references().reply.unwrap();
        let card = reply.card.as_ref().unwrap();
        assert_eq!(card.kind, "github");
        assert!(card.meta.contains("genmuon/genmubot #702"), "{card:?}");
        assert_eq!(card.target, "https://github.com/genmuon/genmubot/pull/702");
        assert_eq!(rt.state.panel, None);
        for key in ["composer-reply-open", "message-quote-open"] {
            tap_quote(&mut rt, key);
            assert_eq!(rt.state.panel.as_deref(), Some(pull::CARD));
            assert_eq!(pull::link(&rt.state).as_deref(), Some(card.target.as_str()));
            pull::close(&mut rt.state);
            rt.state.clear_reply();
            rt.state.messages = vec![
                json!({"id":"history","role":"user","entry":7,"text":"Review","reply":reply.value()}),
            ];
        }
        // Never substitute the personal connector for a missing team connector.
        rt.state.messages[0]["reply"]["card"]["kind"] = json!("team-github");
        tap_quote(&mut rt, "message-quote-open");
        assert!(rt.find("widget-snapshot").is_some());
        assert!(
            !rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::OpenUrl(_)))
        );
    }

    #[test]
    fn an_apps_own_widget_goes_into_the_chat_as_a_quote_card_by_card_or_whole() {
        let mut s = State::default();
        crate::fixtures::widgets(&mut s);
        s.islands = vec![json!({"id":"cal","kind":"calendar","name":"日历"})];
        s.panel_cache.insert(
            "/connector-widgets/calendar".into(),
            json!({"events":[
                {"title":"合成周会","start":"2099-01-01","end":"2099-01-02","all_day":true,"place":"","url":"https://calendar.google.com/a"},
                {"title":"合成出差","start":"2099-01-03","end":"2099-01-04","all_day":true,"place":"大阪","url":"https://calendar.google.com/b"},
                {"title":"合成晚饭","start":"2099-01-03","end":"2099-01-04","all_day":true,"place":"","url":"https://calendar.google.com/c"}
            ]}),
        );
        fixture_show(&mut s, "cal");
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        // One event, carried by its row: only that event is quoted, under its day.
        let row = rt
            .find("widget-row-r.1.0.0")
            .expect("the second day's event");
        assert!(drag_to_chat(&mut rt, row), "no veil while carrying");
        let reply = rt.state.selected_references().reply.expect("quoted");
        assert_eq!(reply.from, crate::composition::ReplyFrom::Island);
        let event = reply.card.as_ref().unwrap();
        assert_eq!(event.title, "合成出差");
        assert_eq!(event.target, "https://calendar.google.com/b");
        assert!(reply.text.contains("合成出差") && reply.text.contains("01-03"));
        assert!(!reply.text.contains("合成周会") && !reply.text.contains("合成晚饭"));
        assert!(
            !rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::OpenUrl(_)))
        );
        tap_quote(&mut rt, "composer-reply-open");
        assert_eq!(
            rt.state.panel.as_deref(),
            Some(crate::view::connector_widget::calendar::CARD)
        );
        crate::view::connector_widget::calendar::close(&mut rt.state);
        rt.state.composition = Default::default();
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let ([left, top, _, _], _) = rt.presented("island-pane-cal").unwrap();
        let ([cl, ct, cw, ch], _) = rt.presented("chat-surface").unwrap();
        let (from, to) = ((left + 40.0, top + 18.0), (cl + cw * 0.5, ct + ch * 0.4));
        rt.pointer_down(from.0, from.1);
        rt.pointer_move(from.0 + 10.0, from.1);
        rt.frame(0.0);
        rt.pointer_move(to.0, to.1);
        rt.frame(0.0);
        assert!(
            rt.find("dock-drop-indicator").is_some(),
            "the chat lights up"
        );
        rt.pointer_up(to.0, to.1);
        rt.frame(0.0);
        let reply = rt.state.selected_references().reply.expect("quoted whole");
        assert_eq!(reply.from, crate::composition::ReplyFrom::Island);
        assert!(reply.text.contains("合成周会") && reply.text.contains("合成出差"));
        assert!(reply.card.unwrap().target.is_empty());
        tap_quote(&mut rt, "composer-reply-open");
        assert!(rt.find("widget-snapshot").is_some());
        assert!(
            !rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::Send { .. }))
        );
    }

    #[test]
    fn dragging_a_widget_card_onto_the_chat_quotes_it() {
        for zoom in [100.0, 130.0] {
            let mut s = State::default();
            crate::fixtures::widgets(&mut s);
            s.ui_size = zoom;
            fixture_show(&mut s, "fixture-widget");
            let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            // The top card, in window points like the pointer.
            let (rect, _) = rt.presented("widget-card-r.0").expect("a card was drawn");
            // The card's own face, a PR row in it (which opens on a click and is quoted on its
            // own), and a pressable stat.
            let face = (rect[0] + 20.0, rect[1] + 12.0);
            let row = rt.find("widget-row-r.0.0.0").unwrap();
            let stat = rt.find("widget-stat-r.1.0.0").unwrap();
            for (part, from, card) in [
                ("face", face, "GitHub"),
                ("row", row, "修登录过期"),
                ("stat", stat, "今日"),
            ] {
                rt.state.composition = Default::default();
                assert!(
                    drag_to_chat(&mut rt, from),
                    "zoom {zoom} {part}: no veil while carrying"
                );
                assert!(rt.state.card_carried.is_none());
                let reply = rt.state.selected_references().reply;
                assert!(
                    reply
                        .as_ref()
                        .is_some_and(|r| r.from == crate::composition::ReplyFrom::Island
                            && r.text.contains(card)),
                    "zoom {zoom} {part}: the card was not quoted: {reply:?}"
                );
            }
            assert!(
                !rt.state
                    .actions
                    .iter()
                    .any(|a| matches!(a, Action::OpenUrl(_))),
                "a carried row must not open its link"
            );
            rt.pointer_down(row.0, row.1);
            rt.pointer_up(row.0, row.1);
            rt.frame(0.0);
            assert!(
                rt.state
                    .actions
                    .iter()
                    .any(|a| matches!(a, Action::OpenUrl(_))),
                "zoom {zoom}: a click on the row still opens it"
            );
            rt.state.actions.clear();
        }
    }

    #[test]
    fn files_dropped_directly_on_the_mail_widget_can_be_removed_before_sending() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("example report.txt");
        std::fs::write(&file, b"test").unwrap();
        let mut s = State::default();
        crate::fixtures::mail_inbox(&mut s);
        s.backend_session = s.mail.session;
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let target = rt.find("mail-message-0").unwrap();
        // A native file drop can arrive without a drag preview on Windows.
        rt.drop_files(vec![file], Some(target));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.mail.card.as_deref(), Some("fixture-mail"));
        assert_eq!(
            rt.state.mail.compose().unwrap().files[0].name,
            "example report.txt"
        );
        let (x, y) = rt.find("mail-unattach-0").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.mail.compose().unwrap().files.is_empty());
        assert!(rt.state.mail.actions.is_empty());
    }

    #[test]
    fn dragging_a_mail_row_onto_the_chat_sends_it_there() {
        for zoom in [100.0, 130.0] {
            let mut s = State::default();
            crate::fixtures::mail_inbox(&mut s);
            s.ui_size = zoom;
            let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let from = rt.find("mail-message-0").unwrap();
            let ([left, top, width, height], _) = rt.presented("chat-surface").unwrap();
            let to = (left + width * 0.5, top + height * 0.4);
            rt.pointer_down(from.0, from.1);
            rt.pointer_move(from.0 + 40.0, from.1 + 20.0);
            rt.frame(0.0);
            // A letter chip rides under the pointer while it is carried.
            let ([x, y, ..], _) = rt.presented("mail-drag-chip").unwrap();
            assert!(
                (x - (from.0 + 40.0 + 10.0 * zoom / 100.0)).abs() < 1.0
                    && (y - (from.1 + 20.0 + 12.0 * zoom / 100.0)).abs() < 1.0,
                "zoom {zoom}: chip at {x},{y}, pointer at {from:?}"
            );
            rt.pointer_move(to.0, to.1);
            rt.frame(0.0);
            assert!(
                rt.find("drop-veil").is_some(),
                "zoom {zoom}: no veil while carrying a letter"
            );
            rt.pointer_up(to.0, to.1);
            rt.settle_all();
            rt.frame(0.0);
            assert!(rt.find("mail-drag-chip").is_none());
            assert!(rt.find("drop-veil").is_none());
            let sent = rt.state.mail.ui.transfer_retry.as_ref();
            assert_eq!(
                sent.map(|t| t.reference.id.as_str()),
                Some("0"),
                "zoom {zoom}"
            );
        }
    }

    #[test]
    fn drag_previews_keep_long_labels_inside_at_the_window_edge() {
        let subject = "お支払いが完了するまで、ドメイン名およびホスティングサービスは停止します。";
        let source = "GitHub pull requests for the desktop and mobile workbench";
        let title = "修复团队工作台切换之后，挂件里的长标题不应该超出拖拽预览气泡".repeat(3);
        let hero = "UnbrokenFilenameWithoutAnyNaturalWrapPoints".repeat(3);

        for (width, height, zoom) in [(1180.0, 800.0, 100.0), (450.0, 640.0, 130.0)] {
            let mut s = State::default();
            crate::fixtures::mail_inbox(&mut s);
            s.ui_size = zoom;
            let at = [
                (width - 3.0) / (zoom / 100.0),
                (height - 3.0) / (zoom / 100.0),
            ];
            s.mail.drag_chip = Some((at, subject.into()));
            s.card_carried = Some((at, [source.into(), title.clone(), hero.clone()]));
            let mut rt = Runtime::new(s, crate::view::view, (width, height), Env::new(false, 1.0));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);

            let elements = rt.elements();
            for (key, padding, labels) in [
                ("mail-drag-chip", 10.0, &[subject][..]),
                ("widget-card-carried", 12.0, &[source, &title, &hero][..]),
            ] {
                let ([x, y, w, h], _) = rt.presented(key).unwrap();
                assert!(
                    w >= 200.0 * zoom / 100.0
                        && x >= 0.0
                        && y >= 0.0
                        && x + w <= width
                        && y + h <= height,
                    "{key} overflowed the {width}x{height} window at {zoom}%: {:?}",
                    [x, y, w, h],
                );
                let right = x + w - padding * zoom / 100.0;
                for label in labels {
                    let element = elements
                        .iter()
                        .find(|el| el.path.contains(key) && el.text.as_deref() == Some(*label))
                        .expect("a carried label is visible in the preview");
                    let [left, top, text_w, text_h] = element.rect;
                    assert!(
                        text_w > 0.0
                            && left >= x
                            && left + text_w <= right + 1.0
                            && top >= y
                            && top + text_h <= y + h + 1.0,
                        "label at {:?} overflows {key} at {zoom}%",
                        element.rect,
                    );
                }
            }
        }
    }

    #[test]
    fn a_new_widget_is_marked_and_heard_unless_a_count_says_more() {
        let badge = |rt: &Runtime<State>, id: &str| {
            let key = format!("island-badge-{id}");
            (rt.elements().into_iter()).find(|e| e.key.as_deref() == Some(&key))
        };
        for (size, open) in [((1180.0, 800.0), BOT), ((390.0, 800.0), "fixture-notion")] {
            let mut s = State::default();
            crate::fixtures::shelf(&mut s);
            s.selected = None;
            s.island_dock.layout.columns.clear();
            show(&mut s, open);
            s.islands
                .insert(0, json!({"id":"tides","name":"潮汐","version":"v1"}));
            s.island_dock.fresh = ["tides", "fixture-mail"].map(String::from).into();
            let mut rt = Runtime::new(s, crate::view::view, size, Env::new(false, 1.0));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let mark = badge(&rt, "tides").unwrap();
            assert_eq!(mark.label, Some(tr("新")));
            assert_eq!(spoken_value(&rt, "island-bookmark-tides"), mark.label);
            let [x, _, w, _] = rt.presented("island-bookmark-tides").unwrap().0;
            let start = if open == BOT { x + COLUMN } else { x };
            assert!(mark.rect[0] >= start && mark.rect[0] + mark.rect[2] <= x + w);
            assert_ne!(badge(&rt, "fixture-mail").unwrap().label, mark.label);
            let mail = spoken_value(&rt, "island-bookmark-fixture-mail");
            assert_ne!(mail, mark.label);
            assert!(badge(&rt, "fixture-notion").is_none());

            let (x, y) = rt.find("island-bookmark-tides").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            rt.update(|s, _| assert!(forget_seen(s)));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            assert!(badge(&rt, "tides").is_none());
            assert_ne!(spoken_value(&rt, "island-bookmark-tides"), mark.label);
        }
    }

    #[test]
    fn an_added_widget_that_comes_late_leaves_an_open_dialog_and_its_words() {
        for busy in [false, true] {
            let mut s = workbench();
            s.connector_widgets.adding = Some("notion".into());
            let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
            rt.frame(0.0);
            if busy {
                let (x, y) = rt.find("island-add").unwrap();
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.0);
                rt.ime(rune::Ime::Commit("My next flights".into()));
                rt.frame(0.0);
            }
            rt.update(|s, _| {
                s.islands
                    .push(json!({"id":"pages","kind":"notion","name":"Notion"}));
                sync(s);
            });
            rt.frame(0.0);
            assert_eq!(rt.state.connector_widgets.adding, None);
            assert_eq!(is_shown(&rt.state, "pages"), !busy);
            assert_eq!(rt.find("island-badge-pages").is_some(), busy);
            let typed = rt.elements().into_iter().any(|e| {
                e.path.ends_with("island-ask-input/value/input")
                    && e.text.as_deref() == Some("My next flights")
            });
            assert_eq!(typed, busy);
        }
    }

    #[test]
    fn minimized_shelf_micro_badges_for_mail_github_and_calendar() {
        let mut s = workbench();
        s.fixture = true;
        s.developer = true;
        s.bots = vec![json!({"id":"chat","name":"Bot","unread":true,"pending_actions":135})];
        s.selected = Some("chat".into());
        minimize(&mut s, BOT);
        s.islands = vec![
            json!({"id": "mail-1", "name": "Mail", "kind": "mail", "emoji": ""}),
            json!({"id": "gh-1", "name": "GitHub", "kind": "github", "emoji": ""}),
            json!({"id": "cal-1", "name": "Calendar", "kind": "calendar", "emoji": ""}),
        ];
        // Mail unread count
        let mut mailbox = crate::mail_operations::Mailbox::default();
        mailbox.pages.insert(
            "INBOX\0All\0".into(),
            crate::mail_operations::Page {
                list: vec![
                    crate::mail_operations::Summary {
                        id: "m1".into(),
                        seen: Some(false),
                        ..Default::default()
                    },
                    crate::mail_operations::Summary {
                        id: "m2".into(),
                        seen: Some(false),
                        ..Default::default()
                    },
                    crate::mail_operations::Summary {
                        id: "m3".into(),
                        seen: Some(true),
                        ..Default::default()
                    },
                ],
                more: false,
            },
        );
        s.mail.boxes.insert("mail-1".into(), mailbox);

        // GitHub cached PR feed: failing open PR => Urgent (and stale removed-repo entries ignored)
        s.repositories.chosen = vec!["org/repo".into()];
        let gh_path = super::connector_widget::updates_path(&s, "github").unwrap();
        s.panel_cache.insert(
            "/project-updates?repos=old%2Fremoved".into(),
            json!({
                "projects": [{
                    "repo": "old/removed",
                    "status": "ok",
                    "updates": [{
                        "number": 99,
                        "labels": [{"label": "开放中"}, {"label": "检查失败"}]
                    }]
                }]
            }),
        );
        s.panel_cache.insert(
            gh_path.clone(),
            json!({
                "projects": [{
                    "repo": "org/repo",
                    "status": "ok",
                    "updates": [{
                        "number": 12,
                        "labels": [{"label": "开放中"}, {"label": "检查失败"}]
                    }]
                }]
            }),
        );
        assert_eq!(github_attention(&s, "github"), GithubAttention::Urgent);

        // Calendar cached event starting in 10 minutes
        let now = chrono::Utc::now();
        let soon_start = (now + chrono::Duration::minutes(10)).to_rfc3339();
        let soon_end = (now + chrono::Duration::minutes(40)).to_rfc3339();
        s.panel_cache.insert(
            "/connector-widgets/calendar".into(),
            json!({
                "events": [{
                    "title": "Standup",
                    "all_day": false,
                    "start": soon_start,
                    "end": soon_end
                }]
            }),
        );
        assert!(calendar_upcoming(&s, "calendar", now));
        assert!(!calendar_upcoming(&s, "team-calendar", now));
        s.connector_widgets.calendar_id[0] = Some("another@example.org".into());
        assert!(!calendar_upcoming(&s, "calendar", now));
        s.connector_widgets.calendar_id[0] = None;

        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("island-badge-mail-1").is_some());
        assert!(rt.find("island-badge-gh-1").is_some());
        assert!(rt.find("island-badge-cal-1").is_some());

        let pending = |rt: &Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|e| e.text.as_deref() == Some("99+"))
                .unwrap()
        };
        let count = pending(&rt);
        assert_eq!(
            count.label,
            Some(genmubot_client_core::i18n::t("{0} 项等你处理", &["135"]))
        );
        let rail = rt.presented("island-shelf").unwrap().0;
        assert!(
            count.rect[0] >= rail[0] + COLUMN && count.rect[0] + count.rect[2] <= rail[0] + RAIL
        );
        let (x, y) = rt.find("sidebar-restore").unwrap();
        let unread = |rt: &Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|e| {
                    e.path.contains("sidebar-restore/face/marker/") && e.label == Some(tr("未读"))
                })
                .unwrap()
                .rect
        };
        let dot = unread(&rt);
        assert_eq!(dot, [rail[0] + 40.0, y - STEP / 2.0 + 3.0, 5.0, 5.0]);
        assert!(dot[1] + dot[3] <= count.rect[1]);
        dwell(&mut rt, x, y);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(
            rt.state.island_dock.flyout.as_deref(),
            Some("sidebar-restore")
        );
        assert_eq!(pending(&rt).rect, count.rect);
        assert_eq!(unread(&rt), dot);
        rt.state.bots[0]["pending_actions"] = json!(0);
        rt.invalidate();
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(
            !rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("99+"))
        );
        assert_eq!(unread(&rt), dot);

        for id in ["mail-1", "gh-1", "cal-1"] {
            let badge = format!("island-badge-{id}");
            let before = rt.presented(&badge).unwrap().0;
            assert!(before[0] >= rail[0] + COLUMN && before[0] + before[2] <= rail[0] + RAIL);
            let key = format!("island-bookmark-{id}");
            let (x, y) = rt.find(&key).unwrap();
            if id != "mail-1" {
                assert_eq!(before, [rail[0] + 40.0, y - STEP / 2.0 + 3.0, 5.0, 5.0]);
            }
            dwell(&mut rt, x, y);
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(rt.state.island_dock.flyout.as_deref(), Some(key.as_str()));
            assert_eq!(rt.presented(&badge).unwrap().0, before);
        }

        // Switching GitHub PR to pending review only => Review; merged => None (ignores stale entry).
        rt.state.panel_cache.insert(
            gh_path.clone(),
            json!({
                "projects": [{
                    "repo": "org/repo",
                    "status": "ok",
                    "updates": [{
                        "number": 12,
                        "labels": [{"label": "开放中"}, {"label": "待审阅"}]
                    }]
                }]
            }),
        );
        assert_eq!(
            github_attention(&rt.state, "github"),
            GithubAttention::Review
        );
        rt.state.panel_cache.insert(
            gh_path,
            json!({
                "projects": [{
                    "repo": "org/repo",
                    "status": "ok",
                    "updates": [{
                        "number": 12,
                        "labels": [{"label": "已合并"}, {"label": "检查失败"}]
                    }]
                }]
            }),
        );
        assert_eq!(github_attention(&rt.state, "github"), GithubAttention::None);

        // Declined, far-future, or all-day calendar events produce no upcoming badge.
        let later = (now + chrono::Duration::hours(2)).to_rfc3339();
        rt.state.panel_cache.insert(
            "/connector-widgets/calendar".into(),
            json!({
                "events": [
                    {"title": "Declined", "all_day": false, "self_status": "declined", "start": soon_start, "end": soon_end},
                    {"title": "Holiday", "all_day": true, "start": "2026-04-01"},
                    {"title": "Later", "all_day": false, "start": later}
                ]
            }),
        );
        assert!(!calendar_upcoming(&rt.state, "calendar", now));
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("island-badge-gh-1").is_none());
        assert!(rt.find("island-badge-cal-1").is_none());
    }

    #[test]
    fn add_dialog_quota_exemption_and_disconnected_connector_discovery() {
        let _guard = crate::desktop::TEXT_OVERLAY_TEST_LOCK.lock().unwrap();
        let mut s = workbench();
        s.fixture = true;
        s.developer = true;
        s.mail.session = Some(1);
        s.bots = vec![json!({"id": "main", "main": true})];
        s.boot = json!({
            "entitlements": {
                "unlimited": false,
                "counts": {"islands": 3},
                "limits": {"islands": 3}
            },
            "connectors": [
                {"id": "github", "status": "connected"},
                {"id": "calendar", "status": "disconnected"},
                {"id": "notion", "status": "disconnected"}
            ]
        });
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        let click = |rt: &mut Runtime<State>, key: &str| {
            rt.settle_all();
            rt.frame(0.0);
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
        };

        // At custom-widget limit, `+` still opens Popup::Add (not blocked by quota).
        click(&mut rt, "island-add");
        assert!(matches!(rt.state.island_dock.popup, Some(Popup::Add)));
        assert!(rt.find("island-add-mail").is_some());
        assert!(rt.find("island-add-github").is_some());
        assert!(rt.find("island-connect-calendar").is_some());
        assert!(rt.find("island-connect-notion").is_some());
        assert!(rt.find("island-add-calendar").is_none());
        let (_, footer) = rt.find("island-layouts").unwrap();
        for index in 0..prompts::TEMPLATES.len() {
            let key = format!("island-template-{index}");
            let (_, y) = rt.find(&key).unwrap();
            assert!(y + 32.0 <= footer, "{key} is hidden under the footer");
        }

        // Mail remains freely addable at custom-widget limit.
        click(&mut rt, "island-add-mail");
        assert!(matches!(
            rt.state.mail.actions.pop_front(),
            Some(crate::mail_operations::MailAction::CreateMailbox { settings: false })
        ));

        // Connected GitHub remains freely addable at custom-widget limit.
        click(&mut rt, "island-add");
        click(&mut rt, "island-add-github");
        assert!(matches!(
            rt.state.actions.pop(),
            Some(Action::CreateConnectorIsland(ref kind)) if kind == "github"
        ));

        // Disconnected Calendar opens the Connections panel instead of being hidden.
        click(&mut rt, "island-add");
        click(&mut rt, "island-connect-calendar");
        assert!(rt.state.island_dock.popup.is_none());
        assert!(super::market::sheet::shown(&rt.state));
        assert_eq!(rt.state.stage.market, super::market::sheet::APPS);

        // Custom template is no longer blocked by personal quota and dispatches Action::Send.
        super::stage::close(&mut rt.state);
        rt.state.actions.clear();
        click(&mut rt, "island-add");
        click(&mut rt, "island-template-0");
        assert!(rt.state.island_dock.popup.is_none());
        assert!(
            rt.state
                .actions
                .iter()
                .any(|action| matches!(action, Action::Send { .. }))
        );
        assert_ne!(super::panels::active_page(&rt.state), Some("account"));

        // Custom ask submission also proceeds without redirecting to the account paywall.
        rt.state.actions.clear();
        click(&mut rt, "island-add");
        click(&mut rt, "island-ask-input/value/input");
        rt.ime(rune::Ime::Commit("custom tracker".into()));
        rt.frame(0.0);
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.state.island_dock.popup.is_some());
        assert!(
            rt.state
                .actions
                .iter()
                .any(|action| matches!(action, Action::Send { .. }))
        );
        assert_ne!(super::panels::active_page(&rt.state), Some("account"));
    }

    #[test]
    fn a_phone_says_in_the_row_that_an_app_connects_on_a_computer() {
        let mut s = workbench();
        s.fixture = true;
        s.boot = json!({"connectors": [
            {"id": "calendar", "status": "disconnected"},
            {"id": "notion", "status": "connected"}
        ]});
        open_new_widget(&mut s);
        fn phone(s: &State, cx: &mut rune::Cx<State>) -> El {
            let (width, height) = cx.window_size();
            add_dialog(s, &crate::theme::kit(false), width, height, true)
        }
        // Whatever the font, at 280 points no label fits beside its name, and at 150 the note is
        // too long for a line: it takes more of them rather than lose its end.
        let mut rt = Runtime::new(s, phone, (150.0, 700.0), Env::new(false, 1.0));
        let note = |rt: &mut Runtime<State>| {
            rt.frame(0.0);
            let [_, top, _, height] = rt.presented("island-connect-calendar").unwrap().0;
            let said = tr("在电脑上连接");
            let mut texts = rt.elements().into_iter();
            let note = texts.find(|e| e.text.as_deref() == Some(said.as_str()));
            let [_, y, _, h] = note.unwrap().rect;
            assert!(y >= top && y + h <= top + height);
            h
        };
        let lines = note(&mut rt);
        rt.set_viewport((280.0, 700.0), 1.0);
        assert!(lines > note(&mut rt));
        let tap = |rt: &mut Runtime<State>, key: &str| {
            let [x, y, w, h] = rt.presented(key).unwrap().0;
            rt.pointer_down(x + w / 2.0, y + h / 2.0);
            rt.pointer_up(x + w / 2.0, y + h / 2.0);
            rt.frame(0.0);
        };
        tap(&mut rt, "island-connect-calendar");
        assert!(rt.state.stage.open.is_none() && rt.state.island_dock.popup.is_some());
        tap(&mut rt, "island-add-notion");
        assert!(matches!(
            rt.state.actions.pop(),
            Some(Action::CreateConnectorIsland(ref kind)) if kind == "notion"
        ));
    }

    #[test]
    fn open_regular_widget_header_menu_exposes_pin_rename_clear_and_clear_works_while_open() {
        let mut s = workbench();
        s.fixture = true;
        s.bots = vec![json!({"id": "main", "name": "Main", "main": true})];
        s.selected = Some("main".into());
        super::super::widget::fixture_load(
            &mut s,
            "one",
            r#"widget({ view: ({ kept }) => text(`kept=${kept?.n ?? 0}`) })"#,
            json!({}),
        );
        // Simulate saved kept state on the open widget.
        if let Some(item) = s.islands.iter_mut().find(|item| item["id"] == "one") {
            item["data_version"] = "dv1".into();
        }
        super::super::widget::poll(&mut s, std::time::Instant::now(), true);
        let job = s.widgets.jobs.pop().expect("expected Job::Data");
        super::super::widget::finish(
            &mut s,
            job,
            Ok(json!({"kept": {"n": 9}, "data_version": "dv1"})),
        );
        assert!(is_shown(&s, "one"));
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        let click = |rt: &mut Runtime<State>, key: &str| {
            rt.settle_all();
            rt.frame(0.0);
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
        };
        rt.frame(0.0);
        assert!(rt.find("island-more-one").is_some());
        click(&mut rt, "island-more-one");
        assert_eq!(rt.state.panel.as_deref(), Some(MENU));
        let menu = bookmark_menu(&rt.state).expect("header overflow menu");
        for expected in [
            "island-rename",
            "island-icon",
            "island-pin",
            "island-clear",
            "island-delete",
        ] {
            assert!(menu.contains(expected), "missing {expected}");
        }
        assert!(menu.contains("island-ask"));
        assert!(!menu.contains("island-layouts"));
        assert!(!menu.contains("island-collapse-all"));
        assert!(!menu.contains("island-earlier"));
        assert!(!menu.contains("island-later"));

        fn unwrapped(a: &Action) -> &Action {
            match a {
                Action::Scoped { action, .. } => action.as_ref(),
                other => other,
            }
        }

        // Pin directly while open.
        click(&mut rt, "island-pin");
        assert!(rt.state.actions.iter().any(|a| matches!(
            unwrapped(a),
            Action::EditIsland { id, changes } if id == "one" && changes["pinned"] == true
        )));
        rt.state.actions.clear();

        // Rename directly while open.
        click(&mut rt, "island-more-one");
        click(&mut rt, "island-rename");
        assert!(rt.find("island-edit-input").is_some());
        click(&mut rt, "island-edit-save");
        assert!(rt.state.island_dock.popup.is_none());
        assert!(
            !rt.state
                .actions
                .iter()
                .any(|a| matches!(unwrapped(a), Action::EditIsland { .. }))
        );
        click(&mut rt, "island-more-one");
        click(&mut rt, "island-rename");
        rt.state.island_dock.input = TextEdit::new("新日历");
        click(&mut rt, "island-edit-save");
        assert!(rt.state.actions.iter().any(|a| matches!(
            unwrapped(a),
            Action::EditIsland { id, changes } if id == "one" && changes["name"] == "新日历"
        )));
        assert!(rt.state.island_dock.popup.is_none());
        rt.state.actions.clear();

        // Clear Data directly while open, and confirm live.kept resets to null cleanly.
        click(&mut rt, "island-more-one");
        click(&mut rt, "island-clear");
        assert!(rt.find("island-clear-confirm").is_some());
        click(&mut rt, "island-clear-confirm");
        assert!(rt.state.actions.iter().any(|a| matches!(
            unwrapped(a),
            Action::ClearIsland(id) if id == "one"
        )));
        rt.update(|s, _| {
            assert!(clear_confirmed(s, 4, "one"));
        });
        rt.frame(0.0);
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(
            texts.contains(&"kept=0".to_owned()),
            "open widget must re-render with cleared kept=null: {texts:?}"
        );
    }

    #[test]
    fn every_widget_is_deleted_from_the_same_row_of_its_menus() {
        use crate::mail_operations::{Confirmation, MailAction, MailStatus};
        let open_menu = |id: &str, from_header: bool, address: Option<&str>, busy: bool| {
            let mut s = State {
                fixture: true,
                ready: true,
                islands: vec![
                    json!({"id": "m1", "kind": "mail", "name": "工作邮箱"}),
                    json!({"id": "gh", "kind": "github", "name": "GitHub"}),
                ],
                ..State::default()
            };
            s.mail.session = Some(4);
            if from_header {
                show(&mut s, id);
                s.mail.actions.clear();
            }
            s.mail.boxes.entry("m1".into()).or_default().status = Some(MailStatus {
                address: address.map(str::to_owned),
                ..Default::default()
            });
            if busy {
                let scope = s.mail.scope_for("m1").unwrap();
                s.mail.enqueue(MailAction::ReadStatus(scope));
            }
            if from_header {
                open_header_menu(&mut s, id);
            } else {
                manage(&mut s, id);
                s.panel = Some(MENU.into());
                s.menu_at = Some([120.0, 120.0]);
            }
            let mut rt = Runtime::new(s, crate::view::view, (960.0, 720.0), Env::new(false, 1.0));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            rt
        };
        let has_text = |rt: &Runtime<State>, exact: &str| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(exact))
        };

        for from_header in [false, true] {
            for (address, busy) in [
                (Some("owner@example.invalid"), false),
                (Some("owner@example.invalid"), true),
                (None, false),
            ] {
                let mut mail = open_menu("m1", from_header, address, busy);
                assert!(has_text(&mail, "删除"));
                let (x, y) = mail.find("island-delete").expect("island-delete row");
                mail.pointer_down(x, y);
                mail.pointer_up(x, y);
                mail.frame(0.0);
                // A mailbox in the middle of something waits, a letter on its way with it.
                assert_eq!(mail.state.mail.confirming(), !busy);
                if !busy {
                    assert!(mail.state.island_dock.popup.is_none());
                    assert!(matches!(
                        &mail.state.mail.confirmation,
                        Some(Confirmation::DeleteMailbox(scope))
                            if scope.island == "m1" && scope.address.as_deref() == address
                    ));
                }
            }
        }

        let mut gh = open_menu("gh", false, None, false);
        assert!(has_text(&gh, "删除"));
        let (x, y) = gh.find("island-delete").expect("island-delete row");
        gh.pointer_down(x, y);
        gh.pointer_up(x, y);
        gh.frame(0.0);
        assert!(matches!(
            gh.state.island_dock.popup,
            Some(Popup::Bookmark {
                ref id,
                menu: Menu::Delete,
                ..
            }) if id == "gh"
        ));
    }
}
